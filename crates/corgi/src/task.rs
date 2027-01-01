//! Headless managed jobs. A submission key belongs to the caller, so
//! it can repeat exactly the same command if the durable receipt is lost.

use anyhow::{Context, Result, bail, ensure};
use clap::{
    Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
};
use corgi_tasks::{
    AttemptId, Command, Cursor, Dispatch, Fake, MAX_LABEL_BYTES, MAX_TEXT_BYTES, ProjectId, Provider, Reply, RequestId,
    Route, TaskId, TaskState,
};
use std::io::Read;

mod review;
mod worktree;
pub(crate) use worktree::leased;

#[derive(Debug, Subcommand)]
pub enum Action {
    /// Start or check the local supervisor and show the core ID.
    Health,
    /// Show local provider capabilities without connecting to a core.
    Providers,
    /// List managed projects and their numeric IDs.
    Projects,
    /// Register an existing local folder.
    Create {
        #[arg(long)]
        name: String,
        #[arg(long, default_value = ".")]
        root: String,
        /// Local workspace ID to bind. Repeat to bind several.
        #[arg(long)]
        workspace: Vec<String>,
    },
    /// Show a project and optionally bind a local workspace ID.
    Open {
        #[arg(long)]
        project: i64,
        #[arg(long)]
        workspace: Option<String>,
    },
    /// Save a lead request or direct fake job. Retry with the identical payload, caller and key.
    Submit {
        #[arg(long)]
        project: i64,
        /// Stable name for the submitting client.
        #[arg(long)]
        caller: String,
        /// Unique submission key for this caller and project.
        #[arg(long)]
        key: String,
        /// Use a worker slot without waiting for the lead.
        #[arg(long)]
        direct: bool,
        #[arg(long, default_value = "complete", value_parser = ["complete", "hold", "approval"])]
        fake: String,
        /// Read up to 16 KiB of UTF-8 from stdin, preserving line breaks.
        #[arg(long, conflicts_with = "text")]
        stdin: bool,
        #[arg(required_unless_present = "stdin")]
        text: Option<String>,
    },
    /// Send trusted text to real providers. No project files, tools or writes.
    Dispatch {
        #[arg(long)]
        project: i64,
        #[arg(long)]
        caller: String,
        #[arg(long)]
        key: String,
        /// Optional planner. Omit to send directly to the worker.
        #[arg(long, value_parser = provider())]
        lead: Option<Provider>,
        /// Destination for direct work or up to four planned tasks.
        #[arg(long, value_parser = provider())]
        worker: Provider,
        /// Read the request only from stdin (up to 16 KiB UTF-8).
        #[arg(long, required = true)]
        stdin: bool,
    },
    /// Reconstruct a text-only handoff from one successful task report. Never resumes a session.
    FollowUp(FollowUp),
    /// List, preview, explicitly share or recheck a pinned GitHub PR diff.
    #[command(subcommand)]
    Review(review::Action),
    /// Preview, approve or release a worker patch in a new local worktree.
    Worktree(worktree::Args),
    /// Page through project history without marking reports read.
    History {
        #[arg(long)]
        project: i64,
        /// Return requests older than this request ID.
        #[arg(long)]
        before: Option<i64>,
    },
    /// Show requests, attempts, approvals and reports without marking them read.
    List {
        #[arg(long)]
        project: i64,
    },
    /// Get a page of events after a project cursor.
    Events {
        #[arg(long)]
        project: i64,
        #[arg(long, default_value_t = 0)]
        after: i64,
    },
    /// Mark an attempt's report read for everyone.
    Read {
        #[arg(long)]
        attempt: i64,
    },
    /// Approve the exact blocked fake attempt.
    Approve {
        #[arg(long)]
        attempt: i64,
    },
    /// Let a held fake attempt finish.
    Release {
        #[arg(long)]
        attempt: i64,
    },
    /// Request cancellation of a request and all its tasks.
    Cancel {
        #[arg(long)]
        request: i64,
    },
}

#[derive(Debug, clap::Args)]
#[command(group(clap::ArgGroup::new("mode").required(true).args(["preview", "approve_handoff"])))]
pub struct FollowUp {
    #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
    project: i64,
    #[arg(long)]
    caller: String,
    /// Retry with the same key, caller, task, worker, verification flag and instruction.
    #[arg(long)]
    key: String,
    /// Numeric task ID in this project, including completed fake tasks.
    #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
    source: i64,
    #[arg(long, value_parser = provider())]
    worker: Provider,
    /// Read the instruction from stdin. The framed handoff must fit 16 KiB.
    #[arg(long, required = true)]
    stdin: bool,
    /// Ask for a separate verification of the supplied evidence.
    #[arg(long)]
    verify: bool,
    /// Print the destination, report and instruction locally without submitting.
    #[arg(long)]
    preview: bool,
    /// Authorize sharing that report and instruction with the selected real worker.
    #[arg(long)]
    approve_handoff: bool,
}

impl FollowUp {
    fn instruction(&self, input: impl Read) -> Result<String> {
        for label in [&self.caller, &self.key] {
            ensure!(
                !label.trim().is_empty() && label.len() <= MAX_LABEL_BYTES && !label.contains(char::is_control),
                "invalid caller or submission key"
            );
        }
        let text = read_text(input)?;
        ensure!(
            !text.trim().is_empty() && !text.chars().any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n')),
            "invalid instruction"
        );
        Ok(text)
    }

    // History pages are newest first. A task can be absent from the bounded inbox
    // even when its report is still available. Never forward a preview to the writer.
    fn preview(&self, input: impl Read, mut query: impl FnMut(Command) -> Result<Reply>) -> Result<String> {
        let instruction = self.instruction(input)?;
        let project = ProjectId(self.project);
        let mut before = None;
        let missing = "expected a successful source task with a report in this project";
        loop {
            let page = match query(Command::History { project, before })? {
                Reply::Snapshot(s) if s.project.id == project => s,
                Reply::Error { message } => bail!("{message}"),
                _ => bail!("unexpected project history"),
            };
            let last = page.requests.last().context(missing)?.id;
            ensure!(
                last.0 > 0 && before.is_none_or(|id| last < id),
                "invalid history cursor"
            );
            before = Some(last);
            let Some(task) = page
                .requests
                .iter()
                .flat_map(|r| &r.tasks)
                .find(|t| t.id == TaskId(self.source))
            else {
                continue;
            };
            ensure!(task.state == TaskState::Succeeded && task.attempt.is_some(), missing);
            let report = task.report.as_deref().context(missing)?;
            let preview = serde_json::json!({
                "reply": "preview", "context": "reconstructed handoff", "resumes_session": false,
                "project": project, "source": task.id, "attempt": task.attempt, "worker": self.worker,
                "verify": self.verify, "report": report, "instruction": instruction,
            });
            // JSON escapes C0. Also quote terminal controls and direction overrides
            // without changing either string when the user decodes the JSON.
            let mut out = String::new();
            for c in preview.to_string().chars() {
                if c.is_control()
                    || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                {
                    use std::fmt::Write;
                    write!(out, "\\u{:04x}", c as u32)?;
                } else {
                    out.push(c);
                }
            }
            return Ok(out);
        }
    }
}

fn provider() -> impl TypedValueParser<Value = Provider> {
    PossibleValuesParser::new(["codex", "claude", "pi"]).map(|name| match name.as_str() {
        "codex" => Provider::Codex,
        "claude" => Provider::Claude,
        "pi" => Provider::Pi,
        _ => unreachable!(),
    })
}

fn read_text(input: impl Read) -> Result<String> {
    let mut bytes = Vec::new();
    input.take(MAX_TEXT_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= MAX_TEXT_BYTES, "request exceeds 16 KiB");
    Ok(String::from_utf8(bytes)?)
}

impl Action {
    fn command(self, input: impl Read) -> Result<Command> {
        Ok(match self {
            Self::Providers | Self::Review(_) | Self::Worktree(_) => unreachable!("local operation"),
            Self::Health => Command::Health,
            Self::Projects => Command::Projects,
            Self::Create { name, root, workspace } => Command::Create {
                name,
                root,
                workspaces: workspace,
            },
            Self::Open { project, workspace } => Command::Open {
                project: ProjectId(project),
                workspace,
            },
            Self::Submit {
                project,
                caller,
                key,
                direct,
                fake,
                text,
                ..
            } => Command::Submit {
                project: ProjectId(project),
                caller,
                key,
                text: match text {
                    Some(t) => t,
                    None => read_text(input)?,
                },
                route: if direct { Route::Direct } else { Route::Lead },
                fake: match fake.as_str() {
                    "hold" => Fake::Hold,
                    "approval" => Fake::Approval,
                    _ => Fake::Complete,
                },
            },
            Self::Dispatch {
                project,
                caller,
                key,
                lead,
                worker,
                ..
            } => Command::Dispatch {
                project: ProjectId(project),
                caller,
                key,
                text: read_text(input)?,
                dispatch: Dispatch { lead, worker },
            },
            Self::FollowUp(f) => {
                ensure!(f.approve_handoff && !f.preview, "explicit handoff approval required");
                Command::FollowUp {
                    text: f.instruction(input)?,
                    project: ProjectId(f.project),
                    caller: f.caller,
                    key: f.key,
                    source: TaskId(f.source),
                    worker: f.worker,
                    verify: f.verify,
                }
            }
            Self::History { project, before } => Command::History {
                project: ProjectId(project),
                before: before.map(RequestId),
            },
            Self::List { project } => Command::Snapshot {
                project: ProjectId(project),
            },
            Self::Events { project, after } => Command::Events {
                project: ProjectId(project),
                after: Cursor(after),
            },
            Self::Read { attempt } => Command::MarkRead {
                attempt: AttemptId(attempt),
            },
            Self::Approve { attempt } => Command::Approve {
                attempt: AttemptId(attempt),
            },
            Self::Release { attempt } => Command::Release {
                attempt: AttemptId(attempt),
            },
            Self::Cancel { request } => Command::Cancel {
                request: RequestId(request),
            },
        })
    }
}

pub fn error(mut message: String, status: i32) -> ! {
    // Clap may quote an accidentally supplied positional prompt in its diagnostic.
    if status == 2 {
        for (a, b) in std::env::args_os().zip(std::env::args_os().skip(1)) {
            if a == "task" && b == "review" {
                message = "Invalid arguments. See corgi task review --help.".into();
                break;
            }
            if a == "task" && b == "worktree" {
                message = "Invalid arguments. See corgi task worktree --help.".into();
                break;
            }
            if a == "task" && b == "follow-up" {
                message =
                    "Use --stdin and either --preview or --approve-handoff. See corgi task follow-up --help.".into();
                break;
            }
            if a == "task" && b == "dispatch" {
                message = "Invalid arguments. See corgi task dispatch --help and pass trusted text via --stdin.".into();
                break;
            }
        }
    }
    println!("{}", serde_json::json!(Reply::Error { message }));
    std::process::exit(status)
}

pub fn run(transport: &hc_proto::Transport, action: Action) -> Result<()> {
    if matches!(action, Action::Providers) {
        println!("{}", corgi_supervisor::providers());
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|e| error(e.to_string(), 1));
    if let Action::Review(args) = action {
        let reply = runtime
            .block_on(args.run(transport))
            .unwrap_or_else(|e| error(e.to_string(), 1));
        println!("{reply}");
        return Ok(());
    }
    let call = |cmd| runtime.block_on(corgi_supervisor::call(transport, &crate::paths::state_dir(), cmd));
    if let Action::Worktree(args) = action {
        let reply = args
            .run(&crate::paths::state_dir(), call)
            .unwrap_or_else(|e| error(e.to_string(), 1));
        println!("{reply}");
        return Ok(());
    }
    if let Action::FollowUp(f) = &action
        && f.preview
    {
        let preview = f
            .preview(std::io::stdin(), call)
            .unwrap_or_else(|e| error(format!("{e:#}"), 1));
        println!("{preview}");
        return Ok(());
    }
    let result = action.command(std::io::stdin()).and_then(call);
    match result {
        Err(e) => error(format!("{e:#}"), 1),
        Ok(Reply::Error { message }) => error(message, 1),
        Ok(reply) => println!("{}", serde_json::to_string(&reply)?),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn parse(args: &[&str]) -> Result<Action, clap::Error> {
        let cli = crate::Cli::try_parse_from(["corgi", "task"].into_iter().chain(args.iter().copied()))?;
        let Some(crate::Command::Task(action)) = cli.command else {
            panic!()
        };
        Ok(action)
    }

    #[test]
    fn real_dispatch_requires_stdin_and_explicit_worker() {
        let base = ["dispatch", "--project", "3", "--caller", "ui", "--key", "k"];
        for tail in [
            &["--stdin"][..],
            &["--worker", "pi"],
            &["--worker", "codex", "--stdin", "prompt"],
            &["--worker", "auto", "--stdin"],
            &["--worker", "pi", "--lead", "auto", "--stdin"],
        ] {
            assert!(parse(&[&base[..], tail].concat()).is_err());
        }
        let args = [&base[..], &["--worker", "claude", "--stdin"]].concat();
        let command = |args: &[&str]| parse(args).unwrap().command("one\n雪\n".as_bytes()).unwrap();
        let expected = |lead| Command::Dispatch {
            project: ProjectId(3),
            caller: "ui".into(),
            key: "k".into(),
            text: "one\n雪\n".into(),
            dispatch: Dispatch {
                lead,
                worker: Provider::Claude,
            },
        };
        assert_eq!(command(&args), expected(None));
        assert_eq!(
            command(&[&args[..], &["--lead", "pi"]].concat()),
            expected(Some(Provider::Pi))
        );
        assert_eq!(
            read_text(std::io::repeat(b'a').take(MAX_TEXT_BYTES as u64))
                .unwrap()
                .len(),
            MAX_TEXT_BYTES
        );
        assert!(read_text(std::io::repeat(b'a')).is_err());
        assert!(read_text(&[0xff][..]).is_err());
    }

    #[test]
    fn follow_up_requires_an_exclusive_mode_and_preserves_the_instruction() {
        let base = [
            "follow-up",
            "--project",
            "3",
            "--caller",
            "ui",
            "--key",
            "k",
            "--source",
            "9",
        ];
        let worker = ["--worker", "pi", "--stdin"];
        for tail in [
            &worker[..],
            &["--approve-handoff", "--stdin"],
            &["--approve-handoff", "--worker", "pi"],
            &["--preview", "--worker", "auto", "--stdin"],
            &["--preview", "--worker", "pi", "--stdin", "--approve-handoff"],
            &["--approve-handoff", "--worker", "pi", "--stdin", "secret"],
        ] {
            assert!(parse(&[&base[..], tail].concat()).is_err());
        }
        let action = |mode| parse(&[&base[..], &worker, &[mode, "--verify"]].concat()).unwrap();
        let input = "one\n雪\t\r\n".as_bytes();
        assert!(action("--preview").command(input).is_err());
        assert_eq!(
            action("--approve-handoff").command(input).unwrap(),
            Command::FollowUp {
                project: ProjectId(3),
                caller: "ui".into(),
                key: "k".into(),
                source: TaskId(9),
                worker: Provider::Pi,
                text: "one\n雪\t\r\n".into(),
                verify: true,
            }
        );
        for bad in [&b" \t"[..], b"\xff", b"no\x1b", b"\0", &vec![b'a'; MAX_TEXT_BYTES + 1]] {
            assert!(action("--approve-handoff").command(bad).is_err());
        }
    }

    #[test]
    fn preview_pages_only_this_projects_history_and_quotes_untrusted_data() {
        let Action::FollowUp(f) = parse(&[
            "follow-up",
            "--project",
            "3",
            "--caller",
            "ui",
            "--key",
            "k",
            "--source",
            "9",
            "--worker",
            "codex",
            "--stdin",
            "--preview",
        ])
        .unwrap() else {
            panic!()
        };
        let report = "old\n\t\"\\\u{009b}\u{202e}雪";
        let input = "check\r\n\u{2066}";
        let mut pages = [None, Some(RequestId(42))].into_iter();
        let out = f
            .preview(input.as_bytes(), |cmd| {
                let before = pages.next().unwrap();
                assert_eq!(
                    cmd,
                    Command::History {
                        project: ProjectId(3),
                        before
                    }
                );
                let old = before.is_some();
                Ok(serde_json::from_value(serde_json::json!({
                    "reply":"snapshot", "project":{"id":3,"name":"private","root":"/secret","workspaces":[]},
                    "cursor":5, "requests":[{"id":if old { 1 } else { 42 }, "text":"original prompt",
                        "route":"direct", "state":"succeeded", "tasks":[{
                            "id": if old { 9 } else { 42 }, "fake":"complete", "attempt":10, "state":"succeeded",
                            "report":if old { report } else { "unrelated" }, "session":"opaque", "unread":true
                        }]}]
                }))?)
            })
            .unwrap();
        assert!(!out.contains(['\n', '\r', '\t', '\u{009b}', '\u{202e}', '\u{2066}']));
        for secret in ["private", "secret", "original prompt", "unrelated", "opaque"] {
            assert!(!out.contains(secret));
        }
        let json: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(json["report"], report);
        assert_eq!(json["instruction"], input);
        assert_eq!(json["worker"], "codex");
        assert_eq!(json["verify"], false);
    }

    #[test]
    fn history_cursor_is_a_request_id() {
        let action = parse(&["history", "--project", "4", "--before", "9"]).unwrap();
        assert_eq!(
            action.command(std::io::empty()).unwrap(),
            Command::History {
                project: ProjectId(4),
                before: Some(RequestId(9))
            }
        );
        assert!(matches!(parse(&["providers"]), Ok(Action::Providers)));
    }
}
