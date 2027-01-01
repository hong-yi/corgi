//! Headless managed jobs. A submission key belongs to the caller, so
//! it can repeat exactly the same command if the durable receipt is lost.

use anyhow::Result;
use clap::{
    Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
};
use corgi_tasks::{
    AttemptId, Command, Cursor, Dispatch, Fake, MAX_TEXT_BYTES, ProjectId, Provider, Reply, RequestId, Route,
};
use std::io::Read;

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
            Self::Providers => unreachable!("local query"),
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

pub fn error(message: String, status: i32) -> ! {
    // Clap may quote an accidentally supplied positional prompt in its diagnostic.
    let message = if status == 2
        && std::env::args_os()
            .zip(std::env::args_os().skip(1))
            .any(|(a, b)| a == "task" && b == "dispatch")
    {
        "Invalid arguments. See corgi task dispatch --help and pass trusted text via --stdin.".into()
    } else {
        message
    };
    println!("{}", serde_json::json!(Reply::Error { message }));
    std::process::exit(status)
}

pub fn run(transport: &hc_proto::Transport, action: Action) -> Result<()> {
    if matches!(action, Action::Providers) {
        println!("{}", corgi_supervisor::providers());
        return Ok(());
    }
    let result = action.command(std::io::stdin()).and_then(|cmd| {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        runtime.block_on(corgi_supervisor::call(transport, &crate::paths::state_dir(), cmd))
    });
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
