//! Synthetic supervisor receipts only. No provider binaries, sessions or core.

use super::*;
use Provider::{Claude, Codex, Pi};

#[path = "follow_up.rs"]
mod follow_up;

fn dispatch(project: ProjectId, key: &str, lead: Option<Provider>, worker: Provider) -> Command {
    Command::Dispatch {
        project,
        caller: "client".into(),
        key: key.into(),
        text: " hold\n$HOME 雪\n".into(),
        dispatch: Dispatch { lead, worker },
    }
}

fn plan(tasks: &[&str]) -> Observation {
    Observation::Planned {
        session: "Lead_1.2-3".into(),
        report: "plan report".into(),
        tasks: tasks.iter().map(|s| s.to_string()).collect(),
    }
}

fn complete() -> Observation {
    Observation::Completed {
        session: "worker-7".into(),
        report: "worker report".into(),
    }
}

#[test]
fn all_pairs_recover_the_exact_launch_and_only_the_selected_worker() {
    for lead in [Codex, Claude, Pi] {
        for worker in [Codex, Claude, Pi] {
            let (dir, mut db) = database();
            let p = project(&mut db);
            let command = dispatch(p, "k", Some(lead), worker);
            let receipt = send(&mut db, command.clone());
            let parent = reserve(&mut db);
            assert_eq!(
                receipt,
                Reply::Saved {
                    request: parent.request,
                    task: None
                }
            );
            assert_eq!(parent.route, Route::Lead);
            assert_eq!(
                parent.job,
                Some(Job {
                    provider: lead,
                    text: " hold\n$HOME 雪\n".into()
                })
            );
            db.observe(parent.attempt, running(), 1).unwrap();
            let mut db = restart(&dir, db);
            assert_eq!(db.active_attempts().unwrap()[0].launch, parent);
            let start = snapshot(&mut db, p).cursor;
            let text = r#"{"provider":"other","parent":42,"write":true}"#;
            db.observe(parent.attempt, plan(&[text]), 2).unwrap();
            let view = snapshot(&mut db, p);
            let r = &view.requests[0];
            assert_eq!(r.state, RequestState::Dispatched);
            assert_eq!(r.tasks.len(), 2);
            assert_eq!(r.tasks[0].provider, Some(lead));
            assert_eq!(r.tasks[0].parent, None);
            assert_eq!(r.tasks[0].session.as_deref(), Some("Lead_1.2-3"));
            assert_eq!(r.tasks[1].provider, Some(worker));
            assert_eq!(r.tasks[1].parent, Some(parent.task));
            assert_eq!(r.tasks[1].state, TaskState::Queued);
            let (events, cursor) = replay(&mut db, p, start);
            assert_eq!(cursor, view.cursor);
            assert_eq!(events.len(), 2);
            assert_eq!(
                events[0].kind,
                EventKind::TaskChanged {
                    task: parent.task,
                    attempt: Some(parent.attempt),
                    state: TaskState::Succeeded,
                }
            );
            assert_eq!(
                events[1].kind,
                EventKind::TaskChanged {
                    task: r.tasks[1].id,
                    attempt: None,
                    state: TaskState::Queued,
                }
            );
            let mut db = restart(&dir, db);
            db.observe(parent.attempt, plan(&["replay"]), 3).unwrap();
            assert_eq!(snapshot(&mut db, p), view);
            let child = reserve(&mut db);
            assert_eq!(child.request, parent.request);
            assert_eq!(child.task, r.tasks[1].id);
            assert_eq!(child.route, Route::Direct);
            assert_eq!(
                child.job,
                Some(Job {
                    provider: worker,
                    text: text.into()
                })
            );
            let mut db = restart(&dir, db);
            assert_eq!(db.active_attempts().unwrap()[0].launch, child);
            assert!(db.reserve_next(3).unwrap().is_none());
            db.observe(child.attempt, complete(), 4).unwrap();
            let mut db = restart(&dir, db);
            assert_eq!(send(&mut db, command), receipt);
            let view = snapshot(&mut db, p);
            let r = &view.requests[0];
            assert_eq!(r.state, RequestState::Succeeded);
            assert_eq!(r.tasks[1].session.as_deref(), Some("worker-7"));
            assert!(r.tasks.iter().all(|t| t.unread));
            db.observe(child.attempt, failed(), 5).unwrap();
            assert_eq!(snapshot(&mut db, p), view);
        }
    }
}

#[test]
fn direct_receipts_and_routing_conflicts_survive_a_full_queue() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    let direct = dispatch(p, "one", None, Pi);
    let routed = dispatch(p, "two", Some(Codex), Claude);
    let a = send(&mut db, direct.clone());
    let b = send(&mut db, routed.clone());
    for i in 2..MAX_PENDING {
        submit(&mut db, p, &i.to_string(), Route::Lead, Fake::Hold);
    }
    let mut db = restart(&dir, db);
    assert_eq!(send(&mut db, direct), a);
    assert_eq!(send(&mut db, routed), b);
    for conflict in [
        draft(p, "one", Route::Direct, Fake::Complete),
        dispatch(p, "one", Some(Codex), Pi),
        dispatch(p, "one", None, Claude),
        draft(p, "two", Route::Lead, Fake::Complete),
        dispatch(p, "two", Some(Claude), Claude),
        dispatch(p, "two", Some(Codex), Pi),
    ] {
        assert!(db.command(conflict, 0).unwrap_err().to_string().contains("key"));
    }
    let worker = reserve(&mut db);
    assert_eq!(
        a,
        Reply::Saved {
            request: worker.request,
            task: Some(worker.task)
        }
    );
    assert_eq!(worker.route, Route::Direct);
    assert_eq!(
        worker.job,
        Some(Job {
            provider: Pi,
            text: " hold\n$HOME 雪\n".into()
        })
    );
    let planner = reserve(&mut db);
    db.observe(planner.attempt, plan(&[]), 1).unwrap();
    let view = snapshot(&mut db, p);
    assert_eq!(view.requests[1].state, RequestState::Succeeded);
    assert_eq!(view.requests[1].tasks.len(), 1);
    assert!(view.requests[1].tasks[0].unread);
}

#[test]
fn only_valid_role_specific_outcomes_can_commit_a_whole_plan() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    for text in ["  ", "bad\0text", &"é".repeat(MAX_TEXT_BYTES / 2 + 1)] {
        let mut bad = dispatch(p, "bad", None, Pi);
        if let Command::Dispatch { text: body, .. } = &mut bad {
            *body = text.into();
        }
        assert!(db.command(bad, 0).is_err());
    }
    send(&mut db, dispatch(p, "lead", Some(Codex), Pi));
    submit(&mut db, p, "fake", Route::Direct, Fake::Complete);
    let lead = reserve(&mut db).attempt;
    let fake = reserve(&mut db).attempt;
    let before = snapshot(&mut db, p);
    for invalid in [plan(&["child"]), complete()] {
        assert!(db.observe(fake, invalid, 0).is_err());
    }
    let over = "é".repeat(MAX_REPORT_BYTES / 2 + 1);
    for invalid in [
        done(),
        complete(),
        question(),
        plan(&["valid", " "]),
        plan(&["bad\u{1b}"]),
        plan(&["valid", &over]),
        plan(&["a"; MAX_PLANNED_TASKS + 1]),
        Observation::Planned {
            session: "s".into(),
            report: over.clone(),
            tasks: vec![],
        },
    ] {
        assert!(db.observe(lead, invalid, 0).is_err());
    }
    let raw = Connection::open(dir.path().join("tasks.db")).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER reject BEFORE INSERT ON tasks WHEN NEW.body = 'two'
        BEGIN SELECT raise(ABORT, 'injected failure'); END;",
    )
    .unwrap();
    assert!(db.observe(lead, plan(&["one", "two"]), 0).is_err());
    assert_eq!(snapshot(&mut db, p), before);
    raw.execute_batch("DROP TRIGGER reject").unwrap();
    let max = "é".repeat(MAX_REPORT_BYTES / 2);
    db.observe(lead, plan(&[&max]), 1).unwrap();
    let attempt = reserve(&mut db).attempt;
    let before = snapshot(&mut db, p);
    for attempt in [fake, attempt] {
        assert!(db.command(Command::Approve { attempt }, 0).is_err());
        assert!(db.command(Command::Release { attempt }, 0).is_err());
    }
    for invalid in [done(), plan(&[]), plan(&["grandchild"]), question()] {
        assert!(db.observe(attempt, invalid, 0).is_err());
    }
    for session in ["", "a b", "a/b", "é", "a\0", "ok\n", &"a".repeat(MAX_LABEL_BYTES + 1)] {
        assert!(
            db.observe(
                attempt,
                Observation::Completed {
                    session: session.into(),
                    report: "valid".into()
                },
                0
            )
            .is_err()
        );
    }
    for report in ["", "  ", &over] {
        assert!(
            db.observe(
                attempt,
                Observation::Completed {
                    session: "s".into(),
                    report: report.into()
                },
                0
            )
            .is_err()
        );
    }
    assert_eq!(snapshot(&mut db, p), before);
    db.observe(
        attempt,
        Observation::Completed {
            session: "a".repeat(MAX_LABEL_BYTES),
            report: max,
        },
        2,
    )
    .unwrap();
    assert_eq!(snapshot(&mut db, p).requests[0].state, RequestState::Succeeded);
}

#[test]
fn four_slots_rotate_across_requests_and_preserve_success_after_failure() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    send(&mut db, dispatch(p, "a", Some(Pi), Claude));
    let a = reserve(&mut db);
    send(&mut db, dispatch(p, "b", None, Pi));
    send(&mut db, dispatch(p, "c", Some(Claude), Codex));
    db.observe(a.attempt, plan(&["1", "2", "3", "4"]), 0).unwrap();
    let first = reserve(&mut db);
    assert_eq!(first.request, a.request);
    let mut db = restart(&dir, db);
    let direct = reserve(&mut db);
    assert_eq!(direct.job.unwrap().provider, Pi);
    let second = reserve(&mut db);
    let third = reserve(&mut db);
    assert_eq!([second.request, third.request], [a.request; 2]);
    let c = reserve(&mut db);
    assert_eq!(c.route, Route::Lead);
    assert!(db.reserve_next(1).unwrap().is_none());
    db.observe(first.attempt, failed(), 2).unwrap();
    assert_eq!(snapshot(&mut db, p).requests[0].state, RequestState::Dispatched);
    let last = reserve(&mut db);
    assert_eq!(last.job.unwrap().text, "4");
    for attempt in [third.attempt, last.attempt, second.attempt] {
        db.observe(attempt, complete(), 3).unwrap();
    }
    let mut db = restart(&dir, db);
    let view = snapshot(&mut db, p);
    let r = &view.requests[0];
    assert_eq!(r.state, RequestState::Failed);
    assert_eq!(r.tasks.len(), 5);
    assert!(r.tasks.iter().all(|t| t.unread));
    assert_eq!(r.tasks[1].state, TaskState::Failed);
    assert!(
        r.tasks[2..]
            .iter()
            .all(|t| t.state == TaskState::Succeeded && t.report.as_deref() == Some("worker report"))
    );
    assert_eq!(db.active_attempts().unwrap().len(), 2);
}

#[test]
fn cancellation_covers_the_whole_request_and_waits_for_each_termination() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    send(&mut db, dispatch(p, "a", Some(Pi), Claude));
    let lead = reserve(&mut db);
    db.observe(lead.attempt, plan(&["done", "running", "uncertain", "queued"]), 0)
        .unwrap();
    let finished = reserve(&mut db);
    db.observe(finished.attempt, complete(), 1).unwrap();
    let first = reserve(&mut db);
    let second = reserve(&mut db);
    db.observe(first.attempt, running(), 1).unwrap();
    db.observe(second.attempt, missing(), 2).unwrap();
    send(&mut db, dispatch(p, "other", Some(Codex), Pi));
    let cancel = Command::Cancel { request: lead.request };
    let start = snapshot(&mut db, p).cursor;
    send(&mut db, cancel.clone());
    let before = snapshot(&mut db, p);
    let r = &before.requests[0];
    assert_eq!(r.state, RequestState::Dispatched);
    assert_eq!(r.tasks[1].state, TaskState::Succeeded);
    assert_eq!(r.tasks[4].state, TaskState::Cancelled);
    assert_eq!(r.tasks[4].attempt, None);
    let (events, _) = replay(&mut db, p, start);
    assert_eq!(events.len(), 4);
    assert_eq!(events[0].kind, EventKind::CancelRequested);
    assert_eq!(
        events[1].kind,
        EventKind::TaskChanged {
            task: r.tasks[4].id,
            attempt: None,
            state: TaskState::Cancelled
        }
    );
    let mut db = restart(&dir, db);
    send(&mut db, cancel);
    for active in db.active_attempts().unwrap() {
        assert_eq!(active.control, Some(Control::Cancel));
        db.observe(active.launch.attempt, complete(), 3).unwrap();
    }
    assert_eq!(snapshot(&mut db, p), before);
    let unrelated = reserve(&mut db);
    assert_eq!(unrelated.route, Route::Lead);
    assert!(db.reserve_next(0).unwrap().is_none());
    db.observe(second.attempt, Observation::Cancelled, 4).unwrap();
    assert_eq!(snapshot(&mut db, p).requests[0].state, RequestState::Dispatched);
    db.observe(first.attempt, Observation::Cancelled, 5).unwrap();
    let after = snapshot(&mut db, p);
    assert_eq!(after.requests[0].state, RequestState::Cancelled);
    assert_eq!(after.requests[0].tasks[..2], r.tasks[..2]);
    assert!(
        after.requests[0].tasks[2..]
            .iter()
            .all(|t| t.state == TaskState::Cancelled)
    );
    assert_eq!(db.active_attempts().unwrap()[0].control, None);
    send(
        &mut db,
        Command::Cancel {
            request: unrelated.request,
        },
    );
    db.observe(unrelated.attempt, plan(&["late"]), 6).unwrap();
    db.observe(unrelated.attempt, Observation::Cancelled, 7).unwrap();
    assert!(db.reserve_next(8).unwrap().is_none());
    assert_eq!(snapshot(&mut db, p).requests[1].tasks.len(), 1);
}

fn history(db: &mut SqliteStore, project: ProjectId, before: Option<RequestId>) -> Snapshot {
    let Reply::Snapshot(page) = send(db, Command::History { project, before }) else {
        panic!()
    };
    assert!(page.requests.windows(2).all(|w| w[0].id > w[1].id));
    page
}

#[test]
fn history_pages_whole_requests_without_displacing_unread_siblings() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    let q = project(&mut db);
    send(&mut db, dispatch(p, "old", Some(Pi), Codex));
    let parent = reserve(&mut db);
    db.observe(parent.attempt, plan(&["1", "2"]), 0).unwrap();
    let first = reserve(&mut db).attempt;
    let second = reserve(&mut db).attempt;
    for attempt in [first, second] {
        db.observe(attempt, complete(), 0).unwrap();
    }
    for attempt in [parent.attempt, first] {
        send(&mut db, Command::MarkRead { attempt });
    }
    let other = submit(&mut db, q, "skip", Route::Lead, Fake::Hold);
    for i in 0..MAX_PENDING {
        let request = submit(&mut db, p, &i.to_string(), Route::Lead, Fake::Hold);
        send(&mut db, Command::Cancel { request });
    }
    let mut db = restart(&dir, db);
    let inbox = snapshot(&mut db, p);
    assert_eq!(inbox.requests.len(), MAX_PENDING);
    assert_eq!(inbox.requests[0].id, parent.request);
    let recent = history(&mut db, p, None);
    assert_eq!(recent.cursor, inbox.cursor);
    assert_eq!(recent.requests.len(), MAX_PENDING);
    assert!(recent.requests.iter().all(|r| r.id > other));
    let old = history(&mut db, p, Some(recent.requests.last().unwrap().id));
    assert_eq!(old.requests, inbox.requests[..1]);
    assert!(history(&mut db, p, Some(parent.request)).requests.is_empty());
    assert!(
        db.command(
            Command::History {
                project: p,
                before: Some(RequestId(0))
            },
            0
        )
        .is_err()
    );
    assert_eq!(snapshot(&mut db, p), inbox);
    send(&mut db, Command::MarkRead { attempt: second });
    assert_ne!(snapshot(&mut db, p).requests[0].id, parent.request);
    let old = history(&mut db, p, Some(other));
    assert!(old.requests[0].tasks.iter().all(|t| !t.unread));
}
