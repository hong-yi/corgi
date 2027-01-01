//! The snapshot owns the rows. Replay invalidates it without generating duplicate
//! reports, changing the selected task or acknowledging anything on the user's behalf.

use super::draft::Link;
use corgi_tasks::{
    Command, Cursor, Event, Fake, RequestId, RequestState, RequestView, Route, Snapshot, TaskId, TaskState, TaskView,
};

pub(super) fn replay(after: Cursor, events: &[Event], cursor: Cursor) -> anyhow::Result<bool> {
    // A cursor can skip numbers. A duplicate or reordered event is already covered by
    // the next consistent snapshot, so only the greatest unseen sequence matters.
    let high = events.iter().map(|e| e.cursor).max().unwrap_or(after).max(after);
    anyhow::ensure!(high == cursor.max(after), "inconsistent project event cursor");
    Ok(high > after)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RowId(pub RequestId, pub Option<TaskId>);

#[derive(Clone, Copy)]
pub(super) struct Row<'a> {
    pub request: &'a RequestView,
    pub task: Option<&'a TaskView>,
}

impl<'a> Row<'a> {
    pub fn id(self) -> RowId {
        RowId(self.request.id, self.task.map(|t| t.id))
    }

    pub fn needs_you(self) -> bool {
        self.task
            .is_some_and(|t| t.unread || matches!(t.state, TaskState::Blocked { .. } | TaskState::Unknown { .. }))
    }

    pub fn report(self) -> Option<&'a str> {
        self.task?.report.as_deref()
    }

    pub fn link(self, verify: bool) -> Option<Link> {
        let t = self.task?;
        let attempt = t.attempt?;
        (t.state == TaskState::Succeeded && t.report.is_some()).then_some(Link {
            request: Some(self.request.id),
            source: t.id,
            attempt,
            verify,
        })
    }

    // The store prefixes linked direct requests. A planner's children also
    // have parents, but their request text is entirely user-supplied.
    pub fn linked_text(self) -> Option<(&'a str, &'a str)> {
        self.task?.parent?;
        if self.request.route != Route::Direct {
            return None;
        }
        self.request.text.split_once(" · ")
    }

    pub fn agent(self) -> Option<(crate::status::Agent, &'static str)> {
        use crate::status::Agent;
        let t = self.task?;
        Some(match t.state {
            TaskState::Blocked { .. } => (Agent::Blocked, "blocked"),
            TaskState::Unknown { .. } => (Agent::Blocked, "unknown"),
            TaskState::Failed if t.unread => (Agent::Done, "failed · unread"),
            _ if t.unread => (Agent::Done, "unread"),
            TaskState::Queued => (Agent::Idle, "queued"),
            TaskState::Starting => (Agent::Working, "starting"),
            TaskState::Running => (Agent::Working, "running"),
            TaskState::Cancelling => (Agent::Working, "cancelling"),
            _ => return None,
        })
    }

    pub fn label(self) -> String {
        let r = self.request;
        let Some(t) = self.task else {
            return format!("R{} {:?}", r.id.0, r.state);
        };
        let state = match t.state {
            TaskState::Blocked { .. } => "Blocked".into(),
            TaskState::Unknown { .. } => "Unknown".into(),
            _ => format!("{:?}", t.state),
        };
        let unread = if t.unread { " · unread" } else { "" };
        match (t.provider, t.parent) {
            (Some(p), Some(parent)) => match self.linked_text() {
                Some((label, _)) => format!("R{} {label} · T{} {state} · {p:?}{unread}", r.id.0, t.id.0),
                None => format!("  ↳ T{} · T{} {state} · {p:?}{unread}", parent.0, t.id.0),
            },
            (Some(p), None) => format!("R{} · T{} {state} · {p:?}{unread}", r.id.0, t.id.0),
            (None, _) => format!("R{} {:?} · T{} {state}{unread}", r.id.0, r.state, t.id.0),
        }
    }

    pub fn command(self, key: char) -> Option<Command> {
        let r = self.request;
        if key == 'x'
            && matches!(
                r.state,
                RequestState::Queued | RequestState::Planning | RequestState::Dispatched
            )
        {
            return Some(Command::Cancel { request: r.id });
        }
        let t = self.task?;
        let attempt = t.attempt?;
        match key {
            'a' if t.provider.is_none()
                && t.fake == Fake::Approval
                && matches!(&t.state, TaskState::Blocked { action, reason } if !action.is_empty() && !reason.is_empty()) =>
            {
                Some(Command::Approve { attempt })
            }
            'l' if t.provider.is_none() && t.fake == Fake::Hold && t.state == TaskState::Running => {
                Some(Command::Release { attempt })
            }
            'r' if t.unread && t.report.is_some() => Some(Command::MarkRead { attempt }),
            _ => None,
        }
    }
}

impl Link {
    // Missing from this page is different from present with a superseded attempt.
    pub fn report(self, page: &Snapshot) -> anyhow::Result<Option<&str>> {
        for request in &page.requests {
            if let Some(task) = request.tasks.iter().find(|t| t.id == self.source) {
                anyhow::ensure!(
                    self.request.is_none_or(|id| id == request.id)
                        && task.attempt == Some(self.attempt)
                        && task.state == TaskState::Succeeded
                        && task.report.is_some(),
                    "handoff source changed"
                );
                return Ok(task.report.as_deref());
            }
        }
        Ok(None)
    }
}

#[derive(Default)]
pub(super) struct Inbox {
    pub snapshot: Option<Snapshot>,
    pub selected: Option<RowId>,
    pub scroll: usize,
    pub report_open: bool,
    pub confirm: Option<Command>,
    // One approved-context preview, never part of the serialized draft or the row list.
    pub pinned: Option<(Link, String)>,
}

impl Inbox {
    pub fn has_work(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|s| {
            s.requests.iter().any(|r| {
                matches!(
                    r.state,
                    RequestState::Queued | RequestState::Planning | RequestState::Dispatched
                )
            })
        })
    }

    pub fn rows(&self) -> impl Iterator<Item = Row<'_>> {
        self.snapshot.iter().flat_map(|s| s.requests.iter()).flat_map(|r| {
            (0..r.tasks.len().max(1)).map(move |i| Row {
                request: r,
                task: r.tasks.get(i),
            })
        })
    }

    pub fn current(&self) -> Option<Row<'_>> {
        self.rows().find(|r| Some(r.id()) == self.selected)
    }

    pub fn source_report(&self, link: Link) -> Option<&str> {
        let (pinned, report) = self.pinned.as_ref()?;
        (*pinned == link).then_some(report)
    }

    pub fn apply(&mut self, s: Snapshot) {
        if let Some((link, report)) = &self.pinned
            && !link.report(&s).is_ok_and(|r| r.is_none_or(|r| r == report))
        {
            self.pinned = None;
        }
        let old = self.snapshot.replace(s);
        let row = self
            .current()
            .or_else(|| self.rows().find(|r| Some(r.request.id) == self.selected.map(|id| id.0)))
            .or_else(|| self.rows().find(|r| r.needs_you()))
            .or_else(|| self.rows().next());
        let id = row.map(Row::id);
        let before = old
            .as_ref()
            .and_then(|s| s.requests.iter().find(|r| Some(r.id) == self.selected.map(|id| id.0)));
        // A sibling finishing invalidates a request-wide confirmation, but must
        // not move the reader or close the selected attempt's report.
        let previous = before.and_then(|r| r.tasks.iter().find(|t| Some(t.id) == self.selected.and_then(|id| id.1)));
        let current = row.and_then(|r| r.task);
        if self.selected != id || previous.map(|t| (t.attempt, &t.report)) != current.map(|t| (t.attempt, &t.report)) {
            self.select(id);
        } else if before != row.map(|r| r.request) {
            self.confirm = None;
        }
    }

    pub fn select(&mut self, id: Option<RowId>) {
        self.selected = id;
        self.scroll = 0;
        self.report_open = false;
        self.confirm = None;
    }

    pub fn step(&mut self, delta: isize) {
        let i = self.rows().position(|r| Some(r.id()) == self.selected).unwrap_or(0);
        let next = self.rows().nth(i.saturating_add_signed(delta)).map(Row::id);
        if next.is_some() {
            self.select(next);
        }
    }

    pub fn next_attention(&mut self) {
        let mut needs = self.rows().filter(|r| r.needs_you()).map(Row::id);
        let first = needs.next();
        let next = if first == self.selected {
            needs.next()
        } else {
            needs.find(|id| Some(*id) == self.selected).and_then(|_| needs.next())
        };
        drop(needs);
        if first.is_some() {
            self.select(next.or(first));
        }
    }

    pub fn select_task(&mut self, task: TaskId) {
        let id = self.rows().find(|r| r.id().1 == Some(task)).map(Row::id);
        self.select(id);
    }

    pub fn action(&mut self, key: char) -> Option<Command> {
        let pending = self.confirm.take();
        let row = self.current()?;
        if key == 'y' {
            return pending
                .filter(|cmd| row.command('a').as_ref() == Some(cmd) || row.command('x').as_ref() == Some(cmd));
        }
        let cmd = row.command(key)?;
        if matches!(cmd, Command::Approve { .. } | Command::Cancel { .. }) {
            self.confirm = Some(cmd);
            None
        } else {
            Some(cmd)
        }
    }
}

#[cfg(test)]
pub(super) fn fixture() -> Snapshot {
    use corgi_tasks::{AttemptId, Project, ProjectId, Route};
    Snapshot {
        project: Project {
            id: ProjectId(4),
            name: "Shop".into(),
            root: "/shop".into(),
            workspaces: vec!["s1".into()],
        },
        cursor: Cursor(7),
        requests: vec![RequestView {
            id: RequestId(2),
            text: "review".into(),
            state: RequestState::Dispatched,
            route: Route::Direct,
            tasks: vec![TaskView {
                id: TaskId(12),
                provider: None,
                parent: None,
                session: None,
                fake: Fake::Approval,
                state: TaskState::Blocked {
                    reason: "permission".into(),
                    action: "finish fake review".into(),
                },
                attempt: Some(AttemptId(9)),
                terminal: None,
                report: None,
                unread: false,
            }],
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use corgi_tasks::{AttemptId, EventKind};

    #[test]
    fn replay_deduplicates_sequences_and_allows_gaps() {
        let e = Event {
            cursor: Cursor(7),
            request: RequestId(2),
            kind: EventKind::Saved,
        };
        assert!(replay(Cursor(2), &[e.clone(), e.clone()], Cursor(7)).unwrap());
        assert!(!replay(Cursor(7), &[e], Cursor(7)).unwrap());
        assert!(replay(Cursor(7), &[], Cursor(8)).is_err());
    }

    #[test]
    fn linked_requests_keep_their_own_identity_and_cancellation() {
        use corgi_tasks::Provider;
        let mut snapshot = fixture();
        let r = &mut snapshot.requests[0];
        let t = &mut r.tasks[0];
        t.provider = Some(Provider::Pi);
        t.state = TaskState::Running;
        t.parent = Some(TaskId(5));
        for kind in ["Follow-up to T5", "Verification of T5"] {
            r.text = format!("{kind} · recheck · all");
            let row = Row {
                request: r,
                task: r.tasks.first(),
            };
            assert_eq!(row.label(), format!("R2 {kind} · T12 Running · Pi"));
            assert_eq!(row.linked_text(), Some((kind, "recheck · all")));
            assert_eq!(row.command('x'), Some(Command::Cancel { request: RequestId(2) }));
        }
        r.route = Route::Lead;
        let child = Row {
            request: r,
            task: r.tasks.first(),
        };
        assert!(child.linked_text().is_none());
        assert!(!child.label().contains("Verification"));
    }

    #[test]
    fn approval_cannot_cross_attempts_and_read_is_explicit() {
        let mut i = Inbox::default();
        let mut s = fixture();
        i.apply(s.clone());
        assert!(i.action('l').is_none());
        assert!(i.action('a').is_none());
        s.requests[0].tasks[0].attempt = Some(AttemptId(10));
        i.apply(s.clone());
        assert!(i.action('y').is_none());
        assert!(i.action('a').is_none());
        assert_eq!(i.action('y'), Some(Command::Approve { attempt: AttemptId(10) }));
        let t = &mut s.requests[0].tasks[0];
        t.state = TaskState::Running;
        t.fake = Fake::Hold;
        i.apply(s.clone());
        assert!(i.action('a').is_none());
        assert_eq!(i.action('l'), Some(Command::Release { attempt: AttemptId(10) }));
        i.action('x');
        assert_eq!(i.action('y'), Some(Command::Cancel { request: RequestId(2) }));
        let t = &mut s.requests[0].tasks[0];
        t.state = TaskState::Succeeded;
        t.unread = true;
        t.report = Some("ok".into());
        i.apply(s.clone());
        i.apply(s);
        assert_eq!(i.rows().count(), 1);
        assert_eq!(i.action('r'), Some(Command::MarkRead { attempt: AttemptId(10) }));
        assert!(i.current().unwrap().needs_you());
    }
}
