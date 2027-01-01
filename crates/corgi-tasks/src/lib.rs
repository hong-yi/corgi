//! Local project intake. Clients send one JSON [`Command`] and receive one [`Reply`].
//! The supervisor owns core identity, terminals and fake runners. Only the store
//! chooses work and changes durable state. Clients cannot submit runner observations.
//! Limits below are protocol requirements for those implementations. Serde only
//! checks the shape of the data.

use anyhow::Result;
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
/// The transport bounds each encoded command and reply before decoding it.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// The store checks UTF-8 byte lengths before writing. Text includes line breaks.
pub const MAX_TEXT_BYTES: usize = 16 * 1024;
/// Also bounds each reason, pending action and wire error message.
pub const MAX_REPORT_BYTES: usize = 4096;
/// This covers each caller, key, project name and workspace ID.
pub const MAX_LABEL_BYTES: usize = 256;
pub const MAX_EVENTS: usize = 256;
/// Count queued and active requests per project.
pub const MAX_PENDING: usize = 64;
pub const LEAD_SLOTS: usize = 1;
pub const WORKER_SLOTS: usize = 4;

/// The store assigns stable positive IDs unique within the core, independent of names and paths.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct ProjectId(pub i64);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct RequestId(pub i64);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct TaskId(pub i64);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct AttemptId(pub i64);

/// A project event sequence. Zero precedes the first event. Gaps are allowed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct Cursor(pub i64);

/// Lead requests wait for the planning slot. Direct requests create a worker task
/// on submission, even while the lead is busy.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    Lead,
    Direct,
}

/// Each fake job finishes with a report after its gate opens. To fill a project,
/// submit one held lead, three held direct tasks and one direct approval task.
/// Text is opaque data and never selects behavior or becomes executable input.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fake {
    #[default]
    Complete,
    /// Wait for [`Command::Release`].
    Hold,
    /// Report one specific question and wait for [`Command::Approve`].
    Approval,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// The supervisor answers this before store access. Clients require a matching
    /// [`PROTOCOL_VERSION`] and nonempty matching core ID before sending other commands.
    Health,
    /// Return registered projects so a client can recover a binding after restart.
    Projects,
    /// The supervisor canonicalizes the existing local directory before calling the store.
    /// Return the new project. Workspace IDs belong to at most one project.
    Create {
        name: String,
        root: String,
        workspaces: Vec<String>,
    },
    /// Reopen by stable ID and optionally add a local binding. The client checks the
    /// workspace folder against the project root before reusing a binding.
    Open {
        project: ProjectId,
        workspace: Option<String>,
    },
    /// Commit the request and Saved event together. Before checking queue capacity,
    /// look up (project, caller, key). Return the original receipt on identical retry
    /// and reject any difference in text, route or fake behavior.
    Submit {
        project: ProjectId,
        caller: String,
        key: String,
        text: String,
        route: Route,
        #[serde(default)]
        fake: Fake,
    },
    Snapshot {
        project: ProjectId,
    },
    /// Return at most MAX_EVENTS in increasing order strictly after this cursor.
    Events {
        project: ProjectId,
        after: Cursor,
    },
    /// Acknowledge only this attempt's report, shared across clients.
    MarkRead {
        attempt: AttemptId,
    },
    /// Only valid for the current blocked approval attempt.
    Approve {
        attempt: AttemptId,
    },
    /// Only valid for a held fake attempt. This cannot grant an approval.
    Release {
        attempt: AttemptId,
    },
    /// Cancel never-started work immediately. Active attempts retain their
    /// reservations until the supervisor confirms termination.
    Cancel {
        request: RequestId,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Reply {
    Health {
        version: u32,
        core_id: String,
    },
    Projects {
        projects: Vec<Project>,
    },
    /// Both create and open return the current bindings.
    Project(Project),
    /// A durable submission receipt. Only direct submissions have a task at intake.
    Saved {
        request: RequestId,
        task: Option<TaskId>,
    },
    Snapshot(Snapshot),
    /// Advance to the last event returned, or keep the supplied cursor on an empty page.
    Events {
        events: Vec<Event>,
        cursor: Cursor,
    },
    /// The read, approval, release or cancellation intent has committed.
    Ok,
    /// The supervisor maps failures to a bounded user-facing message.
    Error {
        message: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub root: String,
    pub workspaces: Vec<String>,
}

/// A consistent project read, including its high-water cursor. Clients can replay
/// events from here and refresh on changes. Neither operation marks reports read.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub project: Project,
    pub cursor: Cursor,
    pub requests: Vec<RequestView>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RequestView {
    pub id: RequestId,
    pub text: String,
    pub route: Route,
    pub state: RequestState,
    /// A queued lead request has no task until reservation.
    pub tasks: Vec<TaskView>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    Queued,
    /// A lead attempt is outstanding.
    Planning,
    /// A direct attempt is outstanding.
    Dispatched,
    Succeeded,
    Failed,
    Cancelled,
}

/// The current or last attempt is enough to render a task. A queued task has none.
/// Reports become unread in the same transaction that records the outcome.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TaskView {
    pub id: TaskId,
    pub fake: Fake,
    pub state: TaskState,
    pub attempt: Option<AttemptId>,
    pub terminal: Option<String>,
    pub report: Option<String>,
    pub unread: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Queued,
    Starting,
    Running,
    Blocked { reason: String, action: String },
    Cancelling,
    Unknown { reason: String },
    Succeeded,
    Failed,
    Cancelled,
}

/// Events identify changes for replay. Fetch the snapshot for text, reports and
/// current approvals. Each consumer keeps its own cursor and ignores duplicates.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub cursor: Cursor,
    pub request: RequestId,
    pub kind: EventKind,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Saved,
    TaskChanged {
        task: TaskId,
        attempt: Option<AttemptId>,
        state: TaskState,
    },
    CancelRequested,
    Read {
        attempt: AttemptId,
    },
}

/// A committed reservation. Only a fresh return from [`Store::reserve_next`] permits
/// one launch. The supervisor uses the root as cwd and labels the terminal with
/// these IDs. The fake runner needs no request text or shell command.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Launch {
    pub project: ProjectId,
    pub root: String,
    pub request: RequestId,
    pub task: TaskId,
    pub attempt: AttemptId,
    pub route: Route,
    pub fake: Fake,
}

/// The store records the corresponding command as durable intent. The supervisor
/// polls [`Store::active_attempts`] and delivers it idempotently to the verified
/// runner until completion. Cancellation takes precedence. Never type into a terminal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Release,
    Approve,
    Cancel,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ActiveAttempt {
    pub launch: Launch,
    pub state: TaskState,
    pub terminal: Option<String>,
    pub control: Option<Control>,
}

/// Evidence from launch, runner receipts or reconciliation. A terminal address
/// alone leaves the attempt starting. Only a verified handshake or reattachment
/// proves it is running. Missing or conflicting evidence means unknown.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Observation {
    Launched {
        terminal: String,
    },
    Running {
        terminal: String,
    },
    Blocked {
        reason: String,
        action: String,
    },
    Succeeded {
        report: String,
    },
    /// A proven launch rejection or final failure.
    Failed {
        report: String,
    },
    /// The owned runner has stopped or was proven never to have launched.
    Cancelled,
    Unknown {
        reason: String,
    },
}

/// The supervisor serializes calls to one writer per core. Times are Unix
/// milliseconds supplied by the supervisor. Event order comes from the store.
/// Each mutation commits its events atomically before returning.
pub trait Store {
    /// Handle all client commands except health. Return failures as anyhow errors.
    /// Apply byte and queue limits, validate IDs and make repeated controls idempotent.
    fn command(&mut self, command: Command, now_ms: i64) -> Result<Reply>;

    /// Rotate across ready requests and persist a new starting attempt and the
    /// fairness cursor before returning. Allow one active attempt per task and, per
    /// project, [`LEAD_SLOTS`] planning jobs plus [`WORKER_SLOTS`] direct jobs. Starting, blocked,
    /// cancelling and unknown attempts still occupy slots. None means no work fits.
    fn reserve_next(&mut self, now_ms: i64) -> Result<Option<Launch>>;

    /// Include every unresolved reservation, even those without addresses. On
    /// restart reconcile these against owned terminals and receipts before dispatch.
    /// Never repeat a launch from this list.
    fn active_attempts(&self) -> Result<Vec<ActiveAttempt>>;

    /// Apply verified evidence only to the current attempt. Ignore duplicates
    /// and stale results, preserve pending controls across reconnects and release
    /// capacity only on a definitive outcome.
    fn observe(&mut self, attempt: AttemptId, observation: Observation, now_ms: i64) -> Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, to_value};

    fn round_trip<T: Serialize + serde::de::DeserializeOwned + Eq + std::fmt::Debug>(value: T) {
        let bytes = serde_json::to_vec(&value).unwrap();
        assert_eq!(serde_json::from_slice::<T>(&bytes).unwrap(), value);
    }

    #[test]
    fn submission_preserves_the_draft_and_defaults_to_completion() {
        let mut wire = json!({
            "command": "submit", "project": 7, "caller": "ui", "key": "revision-3",
            "text": "hold\n$HOME 雪", "route": "lead"
        });
        let submit = from_value::<Command>(wire.clone()).unwrap();
        wire["fake"] = json!("complete");
        assert_eq!(to_value(submit).unwrap(), wire);
        wire["route"] = json!("direct");
        wire["fake"] = json!("approval");
        round_trip(from_value::<Command>(wire.clone()).unwrap());
        wire["argv"] = json!(["sh"]);
        assert!(from_value::<Command>(wire).is_err());
        assert!(from_value::<Command>(json!({"command": "succeeded", "attempt": 9})).is_err());
    }

    #[test]
    fn receipts_and_errors_have_distinct_wire_shapes() {
        assert_eq!(
            to_value(Reply::Saved {
                request: RequestId(2),
                task: None
            })
            .unwrap(),
            json!({"reply": "saved", "request": 2, "task": null})
        );
        assert_eq!(
            from_value::<Reply>(json!({"reply": "error", "message": "queue full"})).unwrap(),
            Reply::Error {
                message: "queue full".into()
            }
        );
        round_trip(Reply::Health {
            version: PROTOCOL_VERSION,
            core_id: "local".into(),
        });
    }

    #[test]
    fn snapshot_and_replay_keep_the_report_and_read_marker_separate() {
        let attempt = AttemptId(9);
        let request = RequestId(2);
        let snapshot = Reply::Snapshot(Snapshot {
            project: Project {
                id: ProjectId(7),
                name: "Shop".into(),
                root: "/shop".into(),
                workspaces: vec!["s1".into(), "s3".into()],
            },
            cursor: Cursor(10),
            requests: vec![RequestView {
                id: request,
                text: "review".into(),
                route: Route::Direct,
                state: RequestState::Succeeded,
                tasks: vec![TaskView {
                    id: TaskId(5),
                    fake: Fake::Complete,
                    state: TaskState::Succeeded,
                    attempt: Some(attempt),
                    terminal: Some("t3".into()),
                    report: Some("done".into()),
                    unread: true,
                }],
            }],
        });
        round_trip(snapshot);
        round_trip(Command::MarkRead { attempt });
        round_trip(Command::Events {
            project: ProjectId(7),
            after: Cursor(10),
        });
        let page = Reply::Events {
            events: vec![Event {
                cursor: Cursor(12),
                request,
                kind: EventKind::Read { attempt },
            }],
            cursor: Cursor(12),
        };
        assert_eq!(
            to_value(&page).unwrap(),
            json!({"reply": "events", "cursor": 12, "events": [
                {"cursor": 12, "request": 2, "kind": {"read": {"attempt": 9}}}
            ]})
        );
        round_trip(page);
    }

    #[test]
    fn recovery_keeps_the_attempt_and_explicit_control() {
        let attempt = AttemptId(9);
        let state = TaskState::Blocked {
            reason: "permission".into(),
            action: "finish fake review".into(),
        };
        round_trip(ActiveAttempt {
            launch: Launch {
                project: ProjectId(7),
                root: "/shop".into(),
                request: RequestId(2),
                task: TaskId(5),
                attempt,
                route: Route::Direct,
                fake: Fake::Approval,
            },
            state,
            terminal: Some("t3".into()),
            control: Some(Control::Approve),
        });
        round_trip(Command::Approve { attempt });
        round_trip(Command::Release { attempt: AttemptId(8) });
        round_trip(Command::Cancel { request: RequestId(2) });
        round_trip(Observation::Unknown {
            reason: "missing receipt".into(),
        });
        round_trip(Observation::Cancelled);
    }
}
