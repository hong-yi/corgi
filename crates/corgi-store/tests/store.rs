//! Store contract tests use scratch database files and verified fake observations.
//! Every reopen drops the writer. No test connects to a core or launches a job.

use std::path::Path;

use corgi_store::SqliteStore;
use corgi_tasks::*;
use rusqlite::Connection;
use tempfile::TempDir;

fn database() -> (TempDir, SqliteStore) {
    let dir = tempfile::tempdir().unwrap();
    let db = SqliteStore::open(&dir.path().join("tasks.db")).unwrap();
    (dir, db)
}

fn restart(dir: &TempDir, db: SqliteStore) -> SqliteStore {
    drop(db);
    SqliteStore::open(&dir.path().join("tasks.db")).unwrap()
}

fn send(db: &mut SqliteStore, command: Command) -> Reply {
    db.command(command, 42).unwrap()
}

fn create(workspaces: &[&str]) -> Command {
    Command::Create {
        name: "Shop".into(),
        root: "/local/Shop 雪".into(),
        workspaces: workspaces.iter().map(|w| (*w).to_owned()).collect(),
    }
}

fn project(db: &mut SqliteStore) -> ProjectId {
    let Reply::Project(p) = send(db, create(&[])) else {
        panic!()
    };
    assert!(p.id.0 > 0);
    p.id
}

fn draft(project: ProjectId, key: &str, route: Route, fake: Fake) -> Command {
    Command::Submit {
        project,
        caller: "client".into(),
        key: key.into(),
        text: " hold\n$HOME 雪\n".into(),
        route,
        fake,
    }
}

fn submit(db: &mut SqliteStore, p: ProjectId, key: &str, route: Route, fake: Fake) -> RequestId {
    let Reply::Saved { request, task } = send(db, draft(p, key, route, fake)) else {
        panic!()
    };
    assert!(request.0 > 0);
    assert_eq!(task.is_some(), route == Route::Direct);
    request
}

fn reserve(db: &mut SqliteStore) -> Launch {
    let launch = db.reserve_next(41).unwrap().unwrap();
    db.begin_launch(launch.attempt).unwrap();
    assert_eq!(launch.root, "/local/Shop 雪");
    assert!(launch.task.0 > 0 && launch.attempt.0 > 0);
    launch
}

fn snapshot(db: &mut SqliteStore, project: ProjectId) -> Snapshot {
    let Reply::Snapshot(s) = send(db, Command::Snapshot { project }) else {
        panic!()
    };
    s
}

fn replay(db: &mut SqliteStore, project: ProjectId, after: Cursor) -> (Vec<Event>, Cursor) {
    let Reply::Events { events, cursor } = send(db, Command::Events { project, after }) else {
        panic!()
    };
    assert!(events.windows(2).all(|pair| pair[0].cursor < pair[1].cursor));
    assert!(events.iter().all(|e| e.cursor > after));
    assert_eq!(cursor, events.last().map_or(after, |e| e.cursor));
    (events, cursor)
}

fn running() -> Observation {
    Observation::Running { terminal: "t3".into() }
}

fn question() -> Observation {
    Observation::Blocked {
        reason: "permission".into(),
        action: "finish review".into(),
    }
}

fn missing() -> Observation {
    Observation::Unknown {
        reason: "missing receipt".into(),
    }
}

fn done() -> Observation {
    Observation::Succeeded { report: "done".into() }
}

fn failed() -> Observation {
    Observation::Failed {
        report: "rejected".into(),
    }
}

#[test]
fn migrations_accept_only_the_owned_file_and_supported_version() {
    let (dir, db) = database();
    let path = dir.path().join("tasks.db");
    assert!(path.is_file());
    assert!(SqliteStore::open(dir.path()).is_err());
    assert!(SqliteStore::open(Path::new("")).is_err());
    assert!(SqliteStore::open(Path::new("relative/tasks.db")).is_err());
    assert!(SqliteStore::open(&dir.path().join("missing/sub.db")).is_err());
    assert!(!dir.path().join("missing").exists());
    drop(db);
    let raw = Connection::open(&path).unwrap();
    assert_eq!(
        raw.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        3
    );
    raw.execute_batch("PRAGMA user_version = 4").unwrap();
    assert!(SqliteStore::open(&path).is_err());
    assert_eq!(
        raw.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        4
    );
    let foreign = dir.path().join("other.db");
    Connection::open(&foreign)
        .unwrap()
        .execute_batch("CREATE TABLE other (id INTEGER)")
        .unwrap();
    assert!(SqliteStore::open(&foreign).is_err());
}

#[test]
fn stable_projects_and_exclusive_bindings_survive_restart_and_conflicts() {
    let (dir, mut db) = database();
    let Reply::Project(mut first) = send(&mut db, create(&["w2", "w1", "w2"])) else {
        panic!()
    };
    assert_eq!(first.workspaces, ["w2", "w1"]);
    let second = project(&mut db);
    assert_ne!(first.id, second);
    let open = |project, w: &str| Command::Open {
        project,
        workspace: Some(w.into()),
    };
    assert!(db.command(open(second, "w1"), 0).is_err());
    assert!(db.command(create(&["free", "w2"]), 0).is_err());
    let mut db = restart(&dir, db);
    first.workspaces.push("free".into());
    for _ in 0..2 {
        assert_eq!(send(&mut db, open(first.id, "free")), Reply::Project(first.clone()));
    }
    let Reply::Projects { projects } = send(&mut db, Command::Projects) else {
        panic!()
    };
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0], first);
    assert_eq!(projects[1].id, second);
    assert!(projects[1].workspaces.is_empty());
    assert_eq!(
        send(
            &mut db,
            Command::Open {
                project: first.id,
                workspace: None
            }
        ),
        Reply::Project(first)
    );
}

#[test]
fn submission_retries_precede_capacity_and_preserve_original_receipts() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    let lead = draft(p, "one", Route::Lead, Fake::Hold);
    let direct = draft(p, "two", Route::Direct, Fake::Complete);
    let first = send(&mut db, lead.clone());
    let second = send(&mut db, direct.clone());
    let queued = snapshot(&mut db, p);
    assert!(queued.requests[0].tasks.is_empty());
    assert_eq!(queued.requests[1].tasks[0].attempt, None);
    assert_eq!(queued.requests[1].text, " hold\n$HOME 雪\n");
    let a = reserve(&mut db);
    let b = reserve(&mut db);
    assert_eq!(
        first,
        Reply::Saved {
            request: a.request,
            task: None
        }
    );
    assert_eq!(
        second,
        Reply::Saved {
            request: b.request,
            task: Some(b.task)
        }
    );
    for n in 2..MAX_PENDING {
        submit(&mut db, p, &n.to_string(), Route::Lead, Fake::Hold);
    }
    let mut db = restart(&dir, db);
    let before = snapshot(&mut db, p);
    assert_eq!(before.requests.len(), MAX_PENDING);
    assert_eq!(before.requests[0].state, RequestState::Planning);
    assert_eq!(before.requests[1].state, RequestState::Dispatched);
    assert_eq!(send(&mut db, lead.clone()), first);
    assert_eq!(send(&mut db, direct), second);
    let mut different = lead.clone();
    if let Command::Submit { text, .. } = &mut different {
        text.push(' ');
    }
    for conflict in [
        different,
        draft(p, "one", Route::Direct, Fake::Hold),
        draft(p, "one", Route::Lead, Fake::Approval),
    ] {
        assert!(db.command(conflict, 0).unwrap_err().to_string().contains("key"));
    }
    let mut other = lead;
    if let Command::Submit { caller, .. } = &mut other {
        *caller = "someone else".into();
    }
    assert!(db.command(other.clone(), 0).unwrap_err().to_string().contains("full"));
    assert_eq!(snapshot(&mut db, p), before);
    let q = project(&mut db);
    submit(&mut db, q, "one", Route::Lead, Fake::Hold);
    db.observe(b.attempt, done(), 1).unwrap();
    assert_ne!(send(&mut db, other), first);
    assert_eq!(
        replay(&mut db, p, Cursor(0))
            .0
            .iter()
            .filter(|e| e.kind == EventKind::Saved)
            .count(),
        MAX_PENDING + 1
    );
}

#[test]
fn only_preparing_reservations_prove_no_launch_across_restart() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    for key in ["interrupted", "cancelled", "uncertain", "later"] {
        submit(&mut db, p, key, Route::Lead, Fake::Complete);
    }
    let first = db.reserve_next(1).unwrap().unwrap();
    let mut db = restart(&dir, db);
    let active = &db.active_attempts().unwrap()[0];
    assert!(active.preparing && active.terminal.is_none());
    assert_eq!(snapshot(&mut db, p).requests[0].tasks[0].terminal, None);
    assert!(db.observe(first.attempt, running(), 2).is_err());
    db.observe(first.attempt, failed(), 2).unwrap();
    assert!(db.begin_launch(first.attempt).is_err());

    let second = db.reserve_next(3).unwrap().unwrap();
    send(
        &mut db,
        Command::Cancel {
            request: second.request,
        },
    );
    let mut db = restart(&dir, db);
    let active = &db.active_attempts().unwrap()[0];
    assert!(active.preparing && active.control == Some(Control::Cancel));
    assert!(db.begin_launch(second.attempt).is_err());
    db.observe(second.attempt, Observation::Cancelled, 4).unwrap();

    let third = reserve(&mut db);
    let mut db = restart(&dir, db);
    let active = &db.active_attempts().unwrap()[0];
    assert!(!active.preparing && active.terminal.is_none());
    assert!(db.begin_launch(third.attempt).is_err());
    send(&mut db, Command::Cancel { request: third.request });
    db.observe(third.attempt, missing(), 5).unwrap();
    assert!(!db.active_attempts().unwrap()[0].preparing);
    assert!(db.reserve_next(6).unwrap().is_none());
}

#[test]
fn reservations_rotate_durably_and_skip_only_saturated_routes() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    let q = project(&mut db);
    let r = project(&mut db);
    for id in [p, q, r] {
        submit(&mut db, id, "lead", Route::Lead, Fake::Hold);
        submit(&mut db, id, "later", Route::Lead, Fake::Complete);
        submit(&mut db, id, "worker", Route::Direct, Fake::Hold);
    }
    let first = reserve(&mut db);
    assert_eq!(first.project, p);
    let mut db = restart(&dir, db);
    assert_eq!(
        db.active_attempts().unwrap()[0],
        ActiveAttempt {
            launch: first.clone(),
            preparing: false,
            terminal: None,
            state: TaskState::Starting,
            control: None
        }
    );
    for id in [q, r, p, q, r] {
        assert_eq!(reserve(&mut db).project, id);
    }
    assert!(db.reserve_next(0).unwrap().is_none());
    db.observe(first.attempt, failed(), 7).unwrap();
    let next = reserve(&mut db);
    assert_eq!((next.project, next.route), (p, Route::Lead));
    assert!(next.attempt > first.attempt);
    assert!(db.reserve_next(9).unwrap().is_none());
}

#[test]
fn pending_blocked_unknown_and_cancelling_hold_slots_across_crashes() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    submit(&mut db, p, "lead", Route::Lead, Fake::Hold);
    submit(&mut db, p, "next lead", Route::Lead, Fake::Complete);
    for (i, fake) in [Fake::Hold, Fake::Approval, Fake::Hold, Fake::Hold, Fake::Complete]
        .into_iter()
        .enumerate()
    {
        submit(&mut db, p, &i.to_string(), Route::Direct, fake);
    }
    let lead = reserve(&mut db);
    let pending = reserve(&mut db);
    let blocked = reserve(&mut db);
    let unknown = reserve(&mut db);
    let cancel = reserve(&mut db);
    db.observe(lead.attempt, missing(), 5).unwrap();
    db.observe(blocked.attempt, running(), 5).unwrap();
    db.observe(blocked.attempt, question(), 5).unwrap();
    db.observe(unknown.attempt, missing(), 5).unwrap();
    send(
        &mut db,
        Command::Release {
            attempt: cancel.attempt,
        },
    );
    send(
        &mut db,
        Command::Cancel {
            request: cancel.request,
        },
    );
    let before = db.active_attempts().unwrap();
    assert_eq!(before.len(), 5);
    assert_eq!(before[1].launch, pending);
    assert!(matches!(before[2].state, TaskState::Blocked { .. }));
    assert!(matches!(before[3].state, TaskState::Unknown { .. }));
    assert_eq!(before[4].state, TaskState::Cancelling);
    assert_eq!(before[4].control, Some(Control::Cancel));
    let mut db = restart(&dir, db);
    assert_eq!(db.active_attempts().unwrap(), before);
    assert!(
        db.command(
            Command::Release {
                attempt: cancel.attempt
            },
            10
        )
        .is_err()
    );
    for evidence in [running(), missing(), done(), failed()] {
        db.observe(cancel.attempt, evidence, 6).unwrap();
        send(
            &mut db,
            Command::Cancel {
                request: cancel.request,
            },
        );
        assert!(db.reserve_next(1000).unwrap().is_none());
        assert_eq!(db.active_attempts().unwrap()[4].control, Some(Control::Cancel));
    }
    db.observe(cancel.attempt, Observation::Cancelled, 7).unwrap();
    let next = reserve(&mut db);
    assert_eq!(next.route, Route::Direct);
    assert!(db.reserve_next(7).unwrap().is_none());
    let view = snapshot(&mut db, p);
    assert_eq!(view.requests[5].state, RequestState::Cancelled);
    assert_eq!(view.requests[5].tasks[0].state, TaskState::Cancelled);
    assert_eq!(
        replay(&mut db, p, Cursor(0))
            .0
            .iter()
            .filter(|e| e.kind == EventKind::CancelRequested)
            .count(),
        1
    );
}

#[test]
fn queued_cancellation_is_final_without_reservation() {
    let (_dir, mut db) = database();
    let p = project(&mut db);
    for (key, route) in [("lead", Route::Lead), ("worker", Route::Direct)] {
        let request = submit(&mut db, p, key, route, Fake::Complete);
        send(&mut db, Command::Cancel { request });
        let after = snapshot(&mut db, p);
        send(&mut db, Command::Cancel { request });
        assert_eq!(snapshot(&mut db, p), after);
    }
    assert!(db.reserve_next(7).unwrap().is_none());
    let view = snapshot(&mut db, p);
    assert!(view.requests.iter().all(|r| r.state == RequestState::Cancelled));
    assert!(view.requests[0].tasks.is_empty());
    let task = &view.requests[1].tasks[0];
    assert_eq!(task.state, TaskState::Cancelled);
    assert_eq!(task.attempt, None);
}

#[test]
fn approval_requires_a_current_question_and_survives_reconciliation() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    submit(&mut db, p, "approval", Route::Direct, Fake::Approval);
    let attempt = reserve(&mut db).attempt;
    let approve = Command::Approve { attempt };
    assert!(db.command(approve.clone(), 0).is_err());
    let launched = Observation::Launched { terminal: "t3".into() };
    db.observe(attempt, launched.clone(), 0).unwrap();
    assert_eq!(db.active_attempts().unwrap()[0].state, TaskState::Starting);
    db.observe(attempt, running(), 1).unwrap();
    assert!(db.command(approve.clone(), 1).is_err());
    db.observe(attempt, question(), 2).unwrap();
    let blocked = snapshot(&mut db, p);
    assert_eq!(
        blocked.requests[0].tasks[0].state,
        TaskState::Blocked {
            reason: "permission".into(),
            action: "finish review".into()
        }
    );
    assert!(db.command(Command::Release { attempt }, 2).is_err());
    for stale in [launched, running(), question(), done(), Observation::Cancelled] {
        db.observe(attempt, stale, 3).unwrap();
    }
    assert_eq!(snapshot(&mut db, p), blocked);
    send(&mut db, approve.clone());
    let approved = snapshot(&mut db, p);
    send(&mut db, approve);
    assert_eq!(snapshot(&mut db, p), approved);
    db.observe(attempt, missing(), 4).unwrap();
    let mut db = restart(&dir, db);
    assert_eq!(db.active_attempts().unwrap()[0].control, Some(Control::Approve));
    db.observe(attempt, running(), 5).unwrap();
    db.observe(attempt, question(), 6).unwrap();
    assert_eq!(db.active_attempts().unwrap()[0].state, TaskState::Running);
    db.observe(attempt, done(), 7).unwrap();
    let finished = snapshot(&mut db, p);
    assert_eq!(finished.requests[0].state, RequestState::Succeeded);
    for stale in [
        done(),
        failed(),
        question(),
        missing(),
        running(),
        Observation::Cancelled,
    ] {
        db.observe(attempt, stale, 8).unwrap();
    }
    db.observe(AttemptId(999), running(), 10).unwrap();
    assert_eq!(snapshot(&mut db, p), finished);
    assert!(db.active_attempts().unwrap().is_empty());
}

#[test]
fn uncertain_launch_never_retries_and_release_cannot_approve() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    submit(&mut db, p, "held", Route::Lead, Fake::Hold);
    let attempt = reserve(&mut db).attempt;
    let mut db = restart(&dir, db);
    db.observe(attempt, missing(), 0).unwrap();
    assert!(db.reserve_next(i64::MAX).unwrap().is_none());
    db.observe(attempt, running(), 0).unwrap();
    db.observe(attempt, question(), 0).unwrap();
    assert!(db.command(Command::Approve { attempt }, 0).is_err());
    assert_eq!(db.active_attempts().unwrap()[0].state, TaskState::Running);
    db.observe(attempt, Observation::Running { terminal: "t4".into() }, 1)
        .unwrap();
    let uncertain = &db.active_attempts().unwrap()[0];
    assert_eq!(uncertain.terminal.as_deref(), Some("t3"));
    assert!(matches!(uncertain.state, TaskState::Unknown { .. }));
    db.observe(attempt, running(), 2).unwrap();
    send(&mut db, Command::Release { attempt });
    let cursor = snapshot(&mut db, p).cursor;
    send(&mut db, Command::Release { attempt });
    assert_eq!(snapshot(&mut db, p).cursor, cursor);
    db.observe(attempt, missing(), 2).unwrap();
    let mut db = restart(&dir, db);
    assert_eq!(db.active_attempts().unwrap()[0].control, Some(Control::Release));
    db.observe(attempt, done(), 2).unwrap();
    assert_eq!(snapshot(&mut db, p).requests[0].state, RequestState::Succeeded);
}

#[test]
fn reports_are_unread_until_this_attempt_is_acknowledged_across_clients() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    submit(&mut db, p, "one", Route::Lead, Fake::Complete);
    submit(&mut db, p, "two", Route::Direct, Fake::Complete);
    let a = reserve(&mut db).attempt;
    let b = reserve(&mut db).attempt;
    let mark = Command::MarkRead { attempt: a };
    assert!(db.command(mark.clone(), 0).is_err());
    let start = snapshot(&mut db, p).cursor;
    db.observe(a, failed(), 0).unwrap();
    db.observe(b, done(), 0).unwrap();
    let mut db = restart(&dir, db);
    let (changes, high) = replay(&mut db, p, start);
    assert_eq!(changes.len(), 2);
    let before = snapshot(&mut db, p);
    assert_eq!(before.cursor, high);
    assert!(before.requests.iter().all(|r| r.tasks[0].unread));
    assert_eq!(before.requests[0].state, RequestState::Failed);
    assert_eq!(before.requests[0].tasks[0].report.as_deref(), Some("rejected"));
    assert_eq!(before.requests[1].tasks[0].report.as_deref(), Some("done"));
    send(&mut db, mark.clone());
    let mut db = restart(&dir, db);
    send(&mut db, mark);
    let after = snapshot(&mut db, p);
    assert!(!after.requests[0].tasks[0].unread);
    assert!(after.requests[1].tasks[0].unread);
    let (changes, end) = replay(&mut db, p, high);
    assert_eq!(end, after.cursor);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].kind, EventKind::Read { attempt: a });
    assert_eq!(replay(&mut db, p, end), (vec![], end));
}

#[test]
fn failed_event_writes_roll_back_intake_reservation_outcome_and_acknowledgement() {
    let (dir, mut db) = database();
    let raw = Connection::open(dir.path().join("tasks.db")).unwrap();
    let fail = || {
        raw.execute_batch(
            "CREATE TRIGGER reject BEFORE INSERT ON events BEGIN SELECT raise(ABORT, 'event write failed'); END;",
        )
        .unwrap()
    };
    let recover = || raw.execute_batch("DROP TRIGGER reject").unwrap();
    let p = project(&mut db);
    let q = project(&mut db);
    let submit = draft(p, "key", Route::Lead, Fake::Complete);
    fail();
    assert!(db.command(submit.clone(), 0).is_err());
    assert!(snapshot(&mut db, p).requests.is_empty());
    recover();
    send(&mut db, submit);
    send(&mut db, draft(q, "key", Route::Direct, Fake::Complete));
    let queued = snapshot(&mut db, p);
    fail();
    assert!(db.reserve_next(1).is_err());
    assert_eq!(snapshot(&mut db, p), queued);
    assert!(db.active_attempts().unwrap().is_empty());
    recover();
    let launch = reserve(&mut db);
    assert_eq!(launch.project, p);
    let starting = snapshot(&mut db, p);
    fail();
    assert!(db.observe(launch.attempt, done(), 2).is_err());
    assert_eq!(snapshot(&mut db, p), starting);
    recover();
    db.observe(launch.attempt, done(), 2).unwrap();
    let finished = snapshot(&mut db, p);
    fail();
    assert!(
        db.command(
            Command::MarkRead {
                attempt: launch.attempt
            },
            3
        )
        .is_err()
    );
    assert_eq!(snapshot(&mut db, p), finished);
}

#[test]
fn invalid_ids_labels_and_oversized_utf8_never_commit() {
    let (_dir, mut db) = database();
    let p = project(&mut db);
    let long = "é".repeat(MAX_LABEL_BYTES / 2 + 1);
    let mut bad = vec![
        Command::Health,
        Command::Open {
            project: p,
            workspace: Some(long.clone()),
        },
        Command::Snapshot { project: ProjectId(0) },
        Command::Cancel { request: RequestId(-1) },
        Command::Approve { attempt: AttemptId(0) },
        Command::Release {
            attempt: AttemptId(100),
        },
        Command::MarkRead { attempt: AttemptId(-1) },
        Command::Events {
            project: p,
            after: Cursor(-1),
        },
        Command::Events {
            project: ProjectId(99),
            after: Cursor(0),
        },
        draft(ProjectId(99), "key", Route::Lead, Fake::Hold),
        draft(p, &long, Route::Lead, Fake::Complete),
        create(&[""]),
        Command::Create {
            name: long.clone(),
            root: "/shop".into(),
            workspaces: vec![],
        },
        Command::Create {
            name: "Shop".into(),
            root: "relative".into(),
            workspaces: vec![],
        },
    ];
    let mut good = draft(p, "key", Route::Direct, Fake::Approval);
    if let Command::Submit { caller, text, .. } = &mut good {
        *caller = "x".repeat(MAX_LABEL_BYTES);
        *text = "é".repeat(MAX_TEXT_BYTES / 2);
    }
    let mut oversized = good.clone();
    let mut bad_caller = good.clone();
    if let Command::Submit { text, .. } = &mut oversized {
        text.push('!');
    }
    if let Command::Submit { caller, .. } = &mut bad_caller {
        caller.push('!');
    }
    bad.extend([oversized, bad_caller]);
    for command in bad {
        assert!(db.command(command, 0).is_err());
    }
    assert_eq!(snapshot(&mut db, p).cursor, Cursor(0));
    send(&mut db, good);
    let attempt = reserve(&mut db).attempt;
    db.observe(attempt, running(), 1).unwrap();
    let before = snapshot(&mut db, p);
    let over = "é".repeat(MAX_REPORT_BYTES / 2 + 1);
    for evidence in [
        Observation::Launched { terminal: long },
        Observation::Running {
            terminal: String::new(),
        },
        Observation::Blocked {
            reason: over.clone(),
            action: "ok".into(),
        },
        Observation::Blocked {
            reason: "ok".into(),
            action: over.clone(),
        },
        Observation::Unknown { reason: over.clone() },
        Observation::Failed { report: over.clone() },
        Observation::Succeeded { report: over },
    ] {
        assert!(db.observe(attempt, evidence, 1).is_err());
    }
    assert_eq!(snapshot(&mut db, p), before);
    db.observe(
        attempt,
        Observation::Failed {
            report: "é".repeat(MAX_REPORT_BYTES / 2),
        },
        2,
    )
    .unwrap();
}

#[test]
fn replay_pages_by_project_and_history_never_displaces_live_work() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    let q = project(&mut db);
    let first = submit(&mut db, p, "held", Route::Lead, Fake::Hold);
    reserve(&mut db);
    let other = submit(&mut db, q, "other", Route::Direct, Fake::Hold);
    send(&mut db, Command::Cancel { request: other });
    let unread = submit(&mut db, p, "unread", Route::Direct, Fake::Complete);
    let attempt = reserve(&mut db).attempt;
    db.observe(attempt, done(), 10).unwrap();
    for i in 0..MAX_EVENTS {
        let request = submit(&mut db, p, &i.to_string(), Route::Lead, Fake::Complete);
        send(&mut db, Command::Cancel { request });
    }
    let view = snapshot(&mut db, p);
    assert_eq!(view.requests.len(), 1 + MAX_PENDING);
    assert_eq!(view.requests[0].id, first);
    assert_eq!(view.requests[1].id, unread);
    let (page, after) = replay(&mut db, p, Cursor(0));
    assert_eq!(page.len(), MAX_EVENTS);
    assert!(!page.iter().any(|event| event.request == other));
    let mut db = restart(&dir, db);
    assert_eq!(replay(&mut db, p, Cursor(0)), (page, after));
    let (page, after) = replay(&mut db, p, after);
    assert_eq!(page.len(), MAX_EVENTS);
    let (page, end) = replay(&mut db, p, after);
    assert_eq!(page.len(), 5);
    assert_eq!(view.cursor, end);
    let future = Cursor(i64::MAX);
    assert_eq!(replay(&mut db, p, future), (vec![], future));
}

#[test]
fn worst_case_json_escaping_still_fits_the_transport_and_preserves_pending_work() {
    let (_dir, mut db) = database();
    let p = project(&mut db);
    for i in 0..MAX_PENDING + 32 {
        let mut command = draft(p, &i.to_string(), Route::Direct, Fake::Complete);
        if let Command::Submit { text, .. } = &mut command {
            *text = "\u{1}".repeat(MAX_TEXT_BYTES);
        }
        send(&mut db, command);
        if i < 32 {
            let attempt = reserve(&mut db).attempt;
            db.observe(
                attempt,
                Observation::Succeeded {
                    report: "\u{1}".repeat(MAX_REPORT_BYTES),
                },
                0,
            )
            .unwrap();
        }
    }
    let view = snapshot(&mut db, p);
    assert!(view.requests.len() < MAX_PENDING + 32);
    assert_eq!(
        view.requests.iter().filter(|r| r.state == RequestState::Queued).count(),
        MAX_PENDING
    );
    assert!(serde_json::to_vec(&Reply::Snapshot(view)).unwrap().len() <= MAX_FRAME_BYTES);
}

#[test]
fn racing_writers_cannot_duplicate_an_intake_or_a_launch() {
    use std::sync::Barrier;
    use std::thread;

    let (dir, mut db) = database();
    let p = project(&mut db);
    let mut other = SqliteStore::open(&dir.path().join("tasks.db")).unwrap();
    let barrier = Barrier::new(2);
    let run = |store: &mut SqliteStore| {
        barrier.wait();
        let reply = send(store, draft(p, "same", Route::Direct, Fake::Complete));
        let launch = store.reserve_next(0).unwrap();
        (reply, launch)
    };
    let (a, b) = thread::scope(|scope| {
        let a = scope.spawn(|| run(&mut db));
        let b = run(&mut other);
        (a.join().unwrap(), b)
    });
    assert_eq!(a.0, b.0);
    assert_ne!(a.1.is_some(), b.1.is_some());
    assert_eq!(snapshot(&mut db, p).requests.len(), 1);
    assert_eq!(replay(&mut other, p, Cursor(0)).0.len(), 2);
    assert_eq!(db.active_attempts().unwrap().len(), 1);
}

#[path = "store/dispatch.rs"]
mod dispatch;

fn v1(dir: &TempDir) -> Connection {
    let raw = Connection::open(dir.path().join("tasks.db")).unwrap();
    raw.execute_batch(include_str!("../src/schema.sql")).unwrap();
    raw.execute_batch(
        "PRAGMA application_id = 0x434f5247;
         PRAGMA user_version = 1;
         INSERT INTO projects VALUES (7, 'Shop', '/shop', 1);
         INSERT INTO workspaces VALUES ('w', 7);
         INSERT INTO requests VALUES
             (2, 7, 'c', 'done', 'original', 'direct', 'complete', 'succeeded', 1),
             (4, 7, 'c', 'running', 'hold', 'lead', 'hold', 'planning', 2),
             (6, 7, 'c', 'queued', 'later', 'direct', 'complete', 'queued', 3);
         INSERT INTO tasks VALUES (3, 2, 'fake'), (5, 4, 'fake'), (7, 6, 'fake');
         INSERT INTO attempts (id, task_id, state, terminal, control, report, reserved_ms, finished_ms) VALUES
             (8, 3, 'succeeded', 't1', NULL, 'old report', 1, 2),
             (9, 5, 'cancelling', 't2', 'cancel', NULL, 2, NULL);
         INSERT INTO task_edges VALUES (5, 3);
         INSERT INTO worktree_leases VALUES (9, '/repo', '/work', 'sha', 'branch', 1, NULL);
         INSERT INTO events VALUES (13, 7, 2, json_quote('saved'), 1);
         INSERT INTO consumer_cursors VALUES (7, 'ui', 13);",
    )
    .unwrap();
    raw
}

#[test]
fn legacy_starting_without_an_address_is_still_ambiguous() {
    let dir = tempfile::tempdir().unwrap();
    let raw = v1(&dir);
    raw.execute_batch("UPDATE attempts SET state='starting', terminal=NULL, control=NULL WHERE id=9;")
        .unwrap();
    drop(raw);
    let mut db = SqliteStore::open(&dir.path().join("tasks.db")).unwrap();
    let active = &db.active_attempts().unwrap()[0];
    assert!(!active.preparing && active.terminal.is_none());
    assert!(db.begin_launch(AttemptId(9)).is_err());
    db.observe(AttemptId(9), missing(), 3).unwrap();
    assert!(matches!(
        db.active_attempts().unwrap()[0].state,
        TaskState::Unknown { .. }
    ));
}

#[test]
fn v1_rebuild_preserves_references_and_inflight_fake_intent() {
    let dir = tempfile::tempdir().unwrap();
    drop(v1(&dir));
    let path = dir.path().join("tasks.db");
    let mut db = SqliteStore::open(&path).unwrap();
    let p = ProjectId(7);
    let before = snapshot(&mut db, p);
    assert_eq!(before.project.workspaces, ["w"]);
    assert_eq!(before.cursor, Cursor(13));
    assert_eq!(before.requests.len(), 3);
    let task = &before.requests[0].tasks[0];
    assert_eq!(task.report.as_deref(), Some("old report"));
    assert!(task.unread && task.provider.is_none());
    assert_eq!(replay(&mut db, p, Cursor(0)).0[0].kind, EventKind::Saved);
    let retry = Command::Submit {
        project: p,
        caller: "c".into(),
        key: "done".into(),
        text: "original".into(),
        route: Route::Direct,
        fake: Fake::Complete,
    };
    assert_eq!(
        send(&mut db, retry),
        Reply::Saved {
            request: RequestId(2),
            task: Some(TaskId(3))
        }
    );
    send(&mut db, Command::Cancel { request: RequestId(4) });
    assert_eq!(snapshot(&mut db, p), before);
    let active = db.active_attempts().unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].control, Some(Control::Cancel));
    assert_eq!(active[0].launch.attempt, AttemptId(9));
    assert!(active[0].launch.job.is_none());
    db.observe(AttemptId(9), Observation::Cancelled, 4).unwrap();
    send(&mut db, Command::MarkRead { attempt: AttemptId(8) });
    let launch = db.reserve_next(5).unwrap().unwrap();
    assert_eq!(
        (launch.task, launch.attempt, launch.job),
        (TaskId(7), AttemptId(10), None)
    );
    let mut db = restart(&dir, db);
    let after = snapshot(&mut db, p);
    assert!(!after.requests[0].tasks[0].unread);
    assert_eq!(after.requests[1].state, RequestState::Cancelled);
    let raw = Connection::open(path).unwrap();
    for table in ["task_edges", "worktree_leases", "consumer_cursors"] {
        assert_eq!(
            raw.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
    assert!(!raw.prepare("PRAGMA foreign_key_check").unwrap().exists([]).unwrap());
}

#[test]
fn invalid_v1_references_roll_back_the_entire_migration() {
    let dir = tempfile::tempdir().unwrap();
    let raw = v1(&dir);
    raw.execute_batch("PRAGMA foreign_keys = OFF; INSERT INTO task_edges VALUES (7, 99)")
        .unwrap();
    assert!(SqliteStore::open(&dir.path().join("tasks.db")).is_err());
    assert_eq!(
        raw.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        raw.query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert!(
        !raw.prepare("SELECT 1 FROM pragma_table_info('requests') WHERE name = 'worker_provider'")
            .unwrap()
            .exists([])
            .unwrap()
    );
}

#[test]
fn interrupted_v3_upgrade_leaves_v2_and_its_history_intact() {
    let dir = tempfile::tempdir().unwrap();
    let raw = v1(&dir);
    raw.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
    raw.execute_batch(include_str!("../src/v2.sql")).unwrap();
    // Make the second ALTER fail after the first one has run.
    raw.execute_batch("PRAGMA user_version = 2; ALTER TABLE requests ADD COLUMN verification INTEGER;")
        .unwrap();
    assert!(SqliteStore::open(&dir.path().join("tasks.db")).is_err());
    let state: (i64, bool, String) = raw
        .query_row(
            "SELECT user_version, EXISTS (SELECT 1 FROM pragma_table_info('requests') WHERE name = 'source_attempt'),
                    (SELECT report FROM attempts WHERE id = 8) FROM pragma_user_version",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(state, (2, false, "old report".into()));
}

#[test]
fn fake_history_keeps_the_footprint_db_contract() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    let command = |n: usize| Command::Submit {
        project: p,
        caller: "footprint".into(),
        key: n.to_string(),
        text: format!("small job {n:06}"),
        route: Route::Direct,
        fake: Fake::Complete,
    };
    let mut receipts = Vec::new();
    for n in 1..=72 {
        let reply = send(&mut db, command(n));
        let launch = reserve(&mut db);
        assert!(launch.job.is_none());
        assert_eq!(
            reply,
            Reply::Saved {
                request: launch.request,
                task: Some(launch.task)
            }
        );
        receipts.push(reply);
        for observation in [Observation::Launched { terminal: "t3".into() }, running(), done()] {
            db.observe(launch.attempt, observation, 10).unwrap();
        }
        if n == 1 {
            send(
                &mut db,
                Command::MarkRead {
                    attempt: launch.attempt,
                },
            );
        }
    }
    let mut db = restart(&dir, db);
    assert_eq!(send(&mut db, command(1)), receipts[0]);
    let view = snapshot(&mut db, p);
    assert_eq!(view.requests.len(), 64);
    assert_eq!(view.requests[0].id, RequestId(9));
    assert!(view.requests.iter().all(|r| r.tasks.len() == 1 && r.tasks[0].unread));
    let raw = Connection::open(dir.path().join("tasks.db")).unwrap();
    let counts = "SELECT (SELECT count(*) FROM sqlite_schema WHERE type='table'),
                         (SELECT count(*) FROM requests),
                         (SELECT count(*) FROM tasks),
                         (SELECT count(*) FROM attempts),
                         (SELECT count(*) FROM events),
                         (SELECT count(*) FROM requests r JOIN tasks t ON t.request_id=r.id
                          JOIN attempts a ON a.task_id=t.id
                          WHERE r.route='direct' AND r.fake='complete' AND t.provider='fake'
                            AND a.state='succeeded' AND a.report IS NOT NULL AND a.read_ms IS NULL)";
    let actual: [i64; 6] = raw
        .query_row(counts, [], |r| {
            Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?])
        })
        .unwrap();
    assert_eq!(actual, [10, 72, 72, 72, 5 * 72 + 1, 71]);
}
