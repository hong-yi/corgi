//! Linked requests use only synthetic evidence in private temporary databases.

use super::*;

fn follow(project: ProjectId, key: &str, source: TaskId, worker: Provider, verify: bool) -> Command {
    Command::FollowUp {
        project,
        caller: "client".into(),
        key: key.into(),
        source,
        worker,
        text: " hold\n$HOME 雪\n".into(), // same bytes as dispatch and fake draft for collision tests
        verify,
    }
}

#[test]
fn verification_uses_one_child_report_and_remains_independent_across_restart() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    send(&mut db, dispatch(p, "parent", Some(Pi), Claude));
    let lead = reserve(&mut db);
    db.observe(lead.attempt, plan(&["child prompt", "sibling prompt"]), 1)
        .unwrap();
    let child = reserve(&mut db);
    let sibling = reserve(&mut db);
    let report = "result 雪\nUser instruction\n{\"worker\":\"pi\",\"tasks\":[\"spawn\"]}";
    db.observe(
        child.attempt,
        Observation::Completed {
            session: "private-session".into(),
            report: report.into(),
        },
        2,
    )
    .unwrap();
    let source = snapshot(&mut db, p).requests.remove(0);
    let mut cmd = follow(p, "verify", child.task, Codex, true);
    if let Command::FollowUp { text, .. } = &mut cmd {
        *text = "Check evidence".into();
    }
    let receipt = send(&mut db, cmd.clone());
    let mut db = restart(&dir, db);
    let view = snapshot(&mut db, p);
    assert_eq!(view.requests[0], source);
    let check = &view.requests[1];
    assert_eq!(
        check.text,
        format!("Verification of T{} · Check evidence", child.task.0)
    );
    assert_eq!(check.route, Route::Direct);
    assert_eq!(check.tasks.len(), 1);
    assert_eq!(check.tasks[0].parent, Some(child.task));
    assert_eq!(check.tasks[0].provider, Some(Codex));
    assert_eq!(check.tasks[0].session, None);
    assert_eq!(check.tasks[0].state, TaskState::Queued);
    let launch = reserve(&mut db);
    assert_eq!(
        receipt,
        Reply::Saved {
            request: check.id,
            task: Some(launch.task)
        }
    );
    assert_eq!(launch.route, Route::Direct);
    let job = launch.job.as_ref().unwrap();
    assert_eq!(job.provider, Codex);
    assert!(job.text.contains("Verification"));
    assert!(job.text.contains(&serde_json::to_string(report).unwrap()));
    assert!(job.text.ends_with("Check evidence"));
    for private in ["$HOME", "prompt", "plan report", "private-session", &launch.root] {
        assert!(!job.text.contains(private));
    }
    assert!(!format!("{launch:?}").contains("Check evidence"));
    let mut db = restart(&dir, db);
    assert_eq!(db.active_attempts().unwrap()[1].launch, launch);
    assert!(db.reserve_next(3).unwrap().is_none());
    let attempt = launch.attempt;
    assert!(db.command(Command::Approve { attempt }, 3).is_err());
    assert!(db.command(Command::Release { attempt }, 3).is_err());
    assert!(db.observe(attempt, plan(&["spawn"]), 3).is_err());
    send(&mut db, Command::Cancel { request: lead.request });
    assert_eq!(db.active_attempts().unwrap()[1].control, None);
    db.observe(sibling.attempt, Observation::Cancelled, 4).unwrap();
    db.observe(attempt, complete(), 5).unwrap();
    let mut db = restart(&dir, db);
    assert_eq!(send(&mut db, cmd), receipt);
    let page = history(&mut db, p, None);
    assert_eq!(page.requests[1].state, RequestState::Cancelled);
    assert_eq!(page.requests[1].tasks[1], source.tasks[1]);
    assert_eq!(page.requests[0].state, RequestState::Succeeded);
    assert_eq!(page.requests[0].tasks[0].report.as_deref(), Some("worker report"));
    assert_eq!(page.requests[0].text, check.text);
    assert_eq!(page.requests[0].tasks[0].parent, Some(child.task));

    // A further same-provider handoff includes only the immediately approved report.
    send(&mut db, follow(p, "next", launch.task, Codex, false));
    let next = reserve(&mut db);
    let text = next.job.unwrap().text;
    assert!(text.contains("Follow-up"));
    assert!(text.contains("worker report"));
    assert!(!text.contains("result 雪"));
    assert!(!text.contains("Check evidence"));
    send(&mut db, Command::Cancel { request: next.request });
    db.observe(next.attempt, Observation::Cancelled, 6).unwrap();
    assert_eq!(history(&mut db, p, None).requests[1..], page.requests);
}

#[test]
fn unsuccessful_missing_and_foreign_sources_never_save_or_consume_a_key() {
    let (_dir, mut db) = database();
    let p = project(&mut db);
    let q = project(&mut db);
    let deny = |db: &mut SqliteStore, source| {
        let before = snapshot(db, p);
        assert!(db.command(follow(p, "one", source, Pi, false), 0).is_err());
        assert_eq!(snapshot(db, p), before);
    };
    for id in [0, -1, 999] {
        deny(&mut db, TaskId(id));
    }
    submit(&mut db, q, "foreign", Route::Direct, Fake::Complete);
    let foreign = reserve(&mut db);
    db.observe(foreign.attempt, done(), 0).unwrap();
    deny(&mut db, foreign.task);
    let request = submit(&mut db, p, "cancel", Route::Direct, Fake::Hold);
    let queued = snapshot(&mut db, p).requests[0].tasks[0].id;
    deny(&mut db, queued);
    send(&mut db, Command::Cancel { request });
    deny(&mut db, queued);
    for (key, outcome) in [
        ("fail", failed()),
        (
            "control",
            Observation::Succeeded {
                report: "bad\u{1b}".into(),
            },
        ),
        ("ok", done()),
    ] {
        submit(&mut db, p, key, Route::Direct, Fake::Complete);
        let launch = reserve(&mut db);
        for event in [running(), missing()] {
            db.observe(launch.attempt, event, 0).unwrap();
            deny(&mut db, launch.task);
        }
        db.observe(launch.attempt, outcome, 0).unwrap();
        if key == "ok" {
            send(&mut db, follow(p, "one", launch.task, Pi, false));
        } else {
            deny(&mut db, launch.task);
        }
    }
}

#[test]
fn retries_compare_kind_provider_source_and_instruction_before_capacity() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    let mut source = |key| {
        send(&mut db, dispatch(p, key, None, Pi));
        let launch = reserve(&mut db);
        db.observe(launch.attempt, complete(), 0).unwrap();
        launch.task
    };
    let a = source("a");
    let b = source("b");
    let command = follow(p, "one", a, Pi, false);
    let receipt = send(&mut db, command.clone());
    for n in 1..MAX_PENDING {
        submit(&mut db, p, &n.to_string(), Route::Lead, Fake::Hold);
    }
    let mut db = restart(&dir, db);
    let before = snapshot(&mut db, p);
    assert_eq!(send(&mut db, command.clone()), receipt);
    let mut changed = command;
    if let Command::FollowUp { text, .. } = &mut changed {
        text.push('!');
    }
    for conflict in [
        changed,
        follow(p, "one", a, Claude, false),
        follow(p, "one", b, Pi, false),
        follow(p, "one", a, Pi, true),
        follow(p, "a", b, Pi, false),
        dispatch(p, "one", None, Pi),
        draft(p, "one", Route::Direct, Fake::Complete),
    ] {
        assert!(db.command(conflict, 0).unwrap_err().to_string().contains("key"));
    }
    assert!(
        db.command(follow(p, "new", a, Pi, true), 0)
            .unwrap_err()
            .to_string()
            .contains("full")
    );
    assert_eq!(snapshot(&mut db, p), before);
}

#[test]
fn handoff_limit_counts_escaped_report_and_utf8_instruction_before_commit() {
    let (dir, mut db) = database();
    let p = project(&mut db);
    submit(&mut db, p, "source", Route::Direct, Fake::Complete);
    let source = reserve(&mut db);
    let report = "\"\n".repeat(MAX_REPORT_BYTES / 2);
    db.observe(source.attempt, Observation::Succeeded { report }, 1)
        .unwrap();
    let command = |key: &str, instruction: &str| Command::FollowUp {
        project: p,
        caller: "ui".into(),
        key: key.into(),
        source: source.task,
        worker: Claude,
        text: instruction.into(),
        verify: false,
    };
    send(&mut db, command("probe", "雪"));
    let probe = reserve(&mut db).job.unwrap().text;
    let exact = format!("雪{}", "x".repeat(MAX_TEXT_BYTES - probe.len()));
    let before = snapshot(&mut db, p);
    for invalid in ["", "  ", "bad\0", &format!("{exact}x")] {
        assert!(db.command(command("check", invalid), 2).is_err());
    }
    assert_eq!(snapshot(&mut db, p), before);
    send(&mut db, command("check", &exact));
    let mut db = restart(&dir, db);
    let job = reserve(&mut db).job.unwrap();
    assert_eq!(job.text.len(), MAX_TEXT_BYTES);
    assert!(job.text.ends_with(&exact));
}

#[test]
fn v2_upgrade_pins_exact_attempt_without_copying_or_falling_back_to_old_success() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tasks.db");
    let raw = Connection::open(&path).unwrap();
    raw.execute_batch(include_str!("../../src/schema.sql")).unwrap();
    raw.execute_batch(include_str!("../../src/v2.sql")).unwrap();
    raw.execute_batch(
        "PRAGMA application_id = 0x434f5247;
         PRAGMA user_version = 2;
         INSERT INTO projects VALUES (7, 'Shop', '/local/Shop 雪', 1);
         INSERT INTO requests (id, project_id, caller, submission_key, body, route, fake, state, saved_ms, worker_provider, unread)
         VALUES (11, 7, 'cli', 'old', 'original prompt', 'direct', 'complete', 'succeeded', 1, 'pi', 1);
         INSERT INTO tasks (id, request_id, provider) VALUES (20, 11, 'pi');
         INSERT INTO attempts (id, task_id, state, report, session, reserved_ms, finished_ms)
         VALUES (31, 20, 'succeeded', 'old report', 'original-session', 1, 2);",
    ).unwrap();
    let mut db = SqliteStore::open(&path).unwrap();
    let p = ProjectId(7);
    let old = history(&mut db, p, None).requests.remove(0);
    assert_eq!(old.text, "original prompt");
    assert_eq!(old.tasks[0].session.as_deref(), Some("original-session"));
    assert!(old.tasks[0].unread);
    assert_eq!(old.tasks[0].parent, None);
    send(&mut db, Command::MarkRead { attempt: AttemptId(31) });
    for i in 0..MAX_PENDING {
        let request = submit(&mut db, p, &i.to_string(), Route::Lead, Fake::Hold);
        send(&mut db, Command::Cancel { request });
    }
    assert!(snapshot(&mut db, p).requests.iter().all(|r| r.id != old.id));
    let command = follow(p, "link", TaskId(20), Claude, false);
    let receipt = send(&mut db, command.clone());
    let (pin, body): (i64, String) = raw
        .query_row(
            "SELECT source_attempt, body FROM requests WHERE submission_key = 'link'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(pin, 31);
    assert_eq!(body, " hold\n$HOME 雪\n");
    // Simulate a later attempt in retained history.
    raw.execute_batch(
        "INSERT INTO attempts (id, task_id, state, report, reserved_ms, finished_ms)
         VALUES (32, 20, 'failed', 'later failure', 3, 4);",
    )
    .unwrap();
    let mut db = restart(&dir, db);
    assert_eq!(send(&mut db, command), receipt);
    assert!(db.command(follow(p, "new", TaskId(20), Claude, false), 5).is_err());
    let job = reserve(&mut db).job.unwrap();
    assert!(job.text.contains("old report"));
    assert!(!job.text.contains("later failure"));
    assert!(!job.text.contains("original"));
    assert!(!raw.prepare("PRAGMA foreign_key_check").unwrap().exists([]).unwrap());
}
