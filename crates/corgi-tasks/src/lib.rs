//! Local project intake. Clients send one JSON [`Command`] and receive one [`Reply`].
//! The supervisor owns core identity, terminals and runners. Only the store
//! chooses work and changes durable state. Clients cannot submit runner observations.
//! Limits below are protocol requirements for those implementations. Serde only
//! checks the shape of the data.

use anyhow::Result;
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 3;
/// The transport bounds each encoded command and reply before decoding it.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// The store checks UTF-8 byte lengths before writing. Text includes line breaks.
pub const MAX_TEXT_BYTES: usize = 16 * 1024;
/// Also bounds each planned task, reason, pending action and wire error message.
pub const MAX_REPORT_BYTES: usize = 4096;
/// This covers each caller, key, project name, workspace ID and provider session ID.
pub const MAX_LABEL_BYTES: usize = 256;
pub const MAX_EVENTS: usize = 256;
/// Count queued and active requests per project.
pub const MAX_PENDING: usize = 64;
pub const LEAD_SLOTS: usize = 1;
pub const WORKER_SLOTS: usize = 4;
/// A single planning turn can create this many leaf tasks, independent of capacity.
pub const MAX_PLANNED_TASKS: usize = 4;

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

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Codex,
    Claude,
    Pi,
}

/// Only the submitter selects providers. Without a lead, the worker gets the request directly.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dispatch {
    pub lead: Option<Provider>,
    pub worker: Provider,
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

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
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
    /// Explicit provider execution. Idempotency includes both provider choices.
    Dispatch {
        project: ProjectId,
        caller: String,
        key: String,
        text: String,
        dispatch: Dispatch,
    },
    /// Send only after the user approves sharing this successful task's report
    /// with the selected worker. The store resolves the report in this project
    /// and returns [`Reply::Saved`] for an independent [`Route::Direct`] request.
    /// Set `verify` for a separate evidence review. The instruction and framed
    /// report together must fit [`MAX_TEXT_BYTES`]. No provider session resumes.
    FollowUp {
        project: ProjectId,
        caller: String,
        key: String,
        source: TaskId,
        worker: Provider,
        text: String,
        verify: bool,
    },
    Snapshot {
        project: ProjectId,
    },
    /// Newest first, strictly before the supplied request, at most MAX_PENDING.
    /// Continue with the last returned ID until the page is empty.
    History {
        project: ProjectId,
        before: Option<RequestId>,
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

// A command may contain a private instruction, caller, key or local path.
impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Health => "Health",
            Self::Projects => "Projects",
            Self::Create { .. } => "Create",
            Self::Open { .. } => "Open",
            Self::Submit { .. } => "Submit",
            Self::Dispatch { .. } => "Dispatch",
            Self::FollowUp { .. } => "FollowUp",
            Self::Snapshot { .. } => "Snapshot",
            Self::History { .. } => "History",
            Self::Events { .. } => "Events",
            Self::MarkRead { .. } => "MarkRead",
            Self::Approve { .. } => "Approve",
            Self::Release { .. } => "Release",
            Self::Cancel { .. } => "Cancel",
        };
        f.debug_struct(name).finish_non_exhaustive()
    }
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
    /// Handoffs prefix the instruction with the kind and source task ID.
    /// The source report stays on its original task.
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
    /// One or more workers are outstanding, including queued siblings.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    /// For a lead request, the planner. For a linked direct request, the
    /// source task in a separate request, independent for cancellation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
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

/// Private runner input of at most [`MAX_TEXT_BYTES`]. Never copy text to terminal labels, argv or logs.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub provider: Provider,
    pub text: String,
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Job")
            .field("provider", &self.provider)
            .finish_non_exhaustive()
    }
}

/// A committed reservation. Only a fresh return from [`Store::reserve_next`] followed
/// by [`Store::begin_launch`] permits one launch. The supervisor labels the terminal with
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
    /// None runs a fake. For provider jobs, Lead plans and Direct executes one leaf.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<Job>,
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
    /// Positive proof that no launch RPC was permitted. Legacy attempts lack this proof.
    #[serde(default)]
    pub preparing: bool,
    pub terminal: Option<String>,
    pub control: Option<Control>,
}

/// Evidence from launch, runner receipts or reconciliation. A terminal address
/// alone leaves the attempt starting. Only a verified handshake or reattachment
/// proves it is running. Missing or conflicting evidence means unknown.
/// Session IDs are opaque, nonempty ASCII alphanumerics plus '.', '_' and '-'.
/// Provider text permits tabs and line breaks, excluding other controls.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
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
    /// Fake success only.
    Succeeded {
        report: String,
    },
    /// Provider lead only. At most [`MAX_PLANNED_TASKS`] leaf descriptions.
    /// An empty list returns a clarification in the report.
    Planned {
        session: String,
        report: String,
        tasks: Vec<String>,
    },
    /// Provider worker only. Workers cannot delegate.
    Completed {
        session: String,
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

    /// Rotate across ready requests and persist a preparing reservation and the
    /// fairness cursor before returning. Allow one active attempt per task and, per
    /// project, [`LEAD_SLOTS`] planning jobs plus [`WORKER_SLOTS`] direct jobs. Starting, blocked,
    /// cancelling and unknown attempts still occupy slots. None means no work fits.
    fn reserve_next(&mut self, now_ms: i64) -> Result<Option<Launch>>;

    /// Durably clear `preparing` exactly once, immediately before the launch RPC.
    /// After this commits a missing terminal is ambiguous, even across a crash.
    fn begin_launch(&mut self, attempt: AttemptId) -> Result<()>;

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
    fn dispatch_is_explicit_and_plans_only_supply_text() {
        let mut wire = json!({
            "command":"dispatch", "project":7, "caller":"ui", "key":"one", "text":"plan",
            "dispatch":{"lead":"claude", "worker":"pi"}
        });
        assert_eq!(to_value(from_value::<Command>(wire.clone()).unwrap()).unwrap(), wire);
        wire["dispatch"]["model"] = json!("invalid");
        assert!(from_value::<Command>(wire).is_err());
        round_trip(Command::History {
            project: ProjectId(7),
            before: Some(RequestId(42)),
        });
        let mut receipt = json!({"planned":{"session":"s-1", "report":"planned", "tasks":["check"]}});
        round_trip(from_value::<Observation>(receipt.clone()).unwrap());
        receipt["planned"]["parent"] = json!(12);
        assert!(from_value::<Observation>(receipt).is_err());
        round_trip(Observation::Completed {
            session: "s-2".into(),
            report: "done".into(),
        });
    }

    #[test]
    fn follow_up_requires_explicit_routing_and_accepts_no_external_evidence() {
        let wire = json!({
            "command":"follow_up", "project":7, "caller":"ui", "key":"one",
            "source":42, "worker":"pi", "text":"private instruction", "verify":false
        });
        let command = from_value::<Command>(wire.clone()).unwrap();
        assert_eq!(to_value(&command).unwrap(), wire);
        assert!(!format!("{command:?}").contains("private"));
        for field in ["source", "worker", "verify", "text"] {
            let mut invalid = wire.clone();
            invalid.as_object_mut().unwrap().remove(field);
            assert!(from_value::<Command>(invalid).is_err());
        }
        for field in ["session", "report", "transcript", "model", "lead", "tasks"] {
            let mut invalid = wire.clone();
            invalid[field] = json!("external");
            assert!(from_value::<Command>(invalid).is_err());
        }
    }

    #[test]
    fn v1_fake_launch_and_view_are_unchanged() {
        let wire = json!({"project":7,"root":"/shop","request":2,"task":5,"attempt":9,"route":"lead","fake":"hold"});
        let mut launch = from_value::<Launch>(wire.clone()).unwrap();
        assert_eq!(to_value(&launch).unwrap(), wire);
        launch.job = Some(Job {
            provider: Provider::Codex,
            text: "private".into(),
        });
        assert!(!format!("{launch:?}").contains("private"));
        round_trip(launch);
        let view =
            json!({"id":5,"fake":"hold","state":"running","attempt":9,"terminal":"t3","report":null,"unread":false});
        assert_eq!(to_value(from_value::<TaskView>(view.clone()).unwrap()).unwrap(), view);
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
                    provider: None,
                    parent: None,
                    session: None,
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
                job: None,
            },
            state,
            preparing: false,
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
