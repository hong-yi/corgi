//! Headless local fake jobs. A submission key belongs to the caller, so
//! it can repeat exactly the same command if the durable receipt is lost.

use anyhow::Result;
use clap::Subcommand;
use corgi_tasks::{AttemptId, Command, Cursor, Fake, MAX_TEXT_BYTES, ProjectId, Reply, RequestId, Route};
use std::io::Read;

#[derive(Debug, Subcommand)]
pub enum Action {
    /// Start or check the local supervisor and show the core ID.
    Health,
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
    /// Request cancellation by request ID.
    Cancel {
        #[arg(long)]
        request: i64,
    },
}

impl Action {
    fn command(self) -> Result<Command> {
        Ok(match self {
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
            } => {
                let text = match text {
                    Some(t) => t,
                    None => {
                        let mut bytes = Vec::new();
                        std::io::stdin()
                            .take(MAX_TEXT_BYTES as u64 + 1)
                            .read_to_end(&mut bytes)?;
                        anyhow::ensure!(bytes.len() <= MAX_TEXT_BYTES, "request exceeds 16 KiB");
                        String::from_utf8(bytes)?
                    }
                };
                Command::Submit {
                    project: ProjectId(project),
                    caller,
                    key,
                    text,
                    route: if direct { Route::Direct } else { Route::Lead },
                    fake: match fake.as_str() {
                        "hold" => Fake::Hold,
                        "approval" => Fake::Approval,
                        _ => Fake::Complete,
                    },
                }
            }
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
    println!("{}", serde_json::json!(Reply::Error { message }));
    std::process::exit(status)
}

pub fn run(transport: &hc_proto::Transport, action: Action) -> Result<()> {
    let result = action.command().and_then(|cmd| {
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
