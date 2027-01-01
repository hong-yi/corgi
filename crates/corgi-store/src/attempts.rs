//! Every transition runs inside the caller's immediate transaction. Outstanding
//! attempts account for capacity until a final attempt outcome commits.

use anyhow::{Context, Result, bail, ensure};
use corgi_tasks::*;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{event, fake, handoff::Handoff, intake::add_task, policy, provider, read, route};

fn next_request(db: &Connection) -> Result<Option<RequestId>> {
    // Only pending requests enter the rotation. Count slots by live attempt,
    // including those awaiting cancellation. A completed planner never counts
    // against its children. The monotonically increasing attempt ID puts a
    // request behind existing waiters, ahead of future arrivals, across restarts.
    let mut query = db.prepare(
        "WITH jobs AS (
             SELECT r.project_id, r.id, r.worker_turn, a.id AS attempt,
                    r.state = 'planning' AS planning,
                    r.state = 'queued' AND r.route = 'lead' AS needs_lead,
                    t.id IS NOT NULL AND a.id IS NULL AND NOT r.cancelling AS ready
             FROM requests r INDEXED BY pending
             LEFT JOIN tasks t ON t.request_id = r.id
             LEFT JOIN attempts a ON a.id = (SELECT max(id) FROM attempts WHERE task_id = t.id)
             WHERE r.state IN ('queued','planning','dispatched') AND a.finished_ms IS NULL
         ), turns AS (
             SELECT *, min(worker_turn) FILTER (WHERE ready) OVER (PARTITION BY project_id) AS next_turn FROM jobs
         )
         SELECT count(attempt) FILTER (WHERE planning),
                count(attempt) FILTER (WHERE NOT planning),
                min(id) FILTER (WHERE needs_lead),
                min(id) FILTER (WHERE ready AND worker_turn = next_turn)
         FROM turns GROUP BY project_id
         ORDER BY project_id <= (SELECT last_project FROM scheduler), project_id",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        if let Some(id) = policy::ready(row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

pub(super) fn reserve(db: &Connection, now: i64) -> Result<Option<Launch>> {
    let Some(request) = next_request(db)? else {
        return Ok(None);
    };
    let (project, planning) = db.query_row(
        "SELECT project_id, state = 'queued' AND route = 'lead' FROM requests WHERE id = ?",
        [request.0],
        |r| Ok((ProjectId(r.get(0)?), r.get::<_, bool>(1)?)),
    )?;
    let (task, state) = if planning {
        (add_task(db, request, None)?, "planning")
    } else {
        let task = db.query_row(
            "SELECT id FROM tasks t WHERE request_id = ?
             AND NOT EXISTS (SELECT 1 FROM attempts WHERE task_id = t.id) ORDER BY id LIMIT 1",
            [request.0],
            |r| r.get(0),
        )?;
        (TaskId(task), "dispatched")
    };
    // An empty address was never a valid terminal (policy::label). Reserve it
    // for preparation only. NULL retains its legacy meaning: launch possible,
    // address unknown. Neither representation is a terminal in a snapshot.
    let attempt = AttemptId(db.query_row(
        "INSERT INTO attempts (task_id, state, terminal, reserved_ms) VALUES (?, 'starting', '', ?) RETURNING id",
        params![task.0, now],
        |r| r.get(0),
    )?);
    db.execute(
        "UPDATE requests SET state = ?1, worker_turn = CASE WHEN ?1 = 'planning' THEN worker_turn ELSE ?2 END
         WHERE id = ?3",
        params![state, attempt.0, request.0],
    )?;
    db.execute("UPDATE scheduler SET last_project = ?", [project.0])?;
    event(
        db,
        request,
        EventKind::TaskChanged {
            task,
            attempt: Some(attempt),
            state: TaskState::Starting,
        },
        now,
    )?;
    Ok(Some(current(db, attempt)?.context("missing reservation")?.launch))
}

const JOBS: &str = "SELECT a.*, r.id AS request_id, r.fake, p.id AS project_id, p.root,
                           r.source_attempt, r.verification, s.task_id AS source_task, s.report AS source_report,
                           CASE WHEN t.parent_id IS NULL THEN r.route ELSE 'direct' END AS route,
                           t.provider, CASE WHEN t.provider <> 'fake' THEN coalesce(t.body, r.body) END AS body
                    FROM attempts a JOIN tasks t ON t.id = a.task_id
                    JOIN requests r ON r.id = t.request_id JOIN projects p ON p.id = r.project_id
                    LEFT JOIN attempts s ON s.id = r.source_attempt AND s.state = 'succeeded'";

fn job(row: &Row<'_>) -> Result<ActiveAttempt> {
    let launch = Launch {
        project: ProjectId(row.get("project_id")?),
        root: row.get("root")?,
        request: RequestId(row.get("request_id")?),
        task: TaskId(row.get("task_id")?),
        attempt: AttemptId(row.get("id")?),
        route: route(&row.get::<_, String>("route")?)?,
        fake: fake(&row.get::<_, String>("fake")?)?,
        job: match provider(&row.get::<_, String>("provider")?)? {
            Some(provider) => Some(Job {
                provider,
                text: match Handoff::from_row(row)? {
                    Some(h) => h.job_text(row.get_ref("source_report")?.as_str()?, row.get_ref("body")?.as_str()?)?,
                    None => row.get("body")?,
                },
            }),
            None => None,
        },
    };
    let control = match row.get::<_, Option<String>>("control")?.as_deref() {
        Some("approve") => Some(Control::Approve),
        Some("release") => Some(Control::Release),
        Some("cancel") => Some(Control::Cancel),
        None => None,
        _ => bail!("invalid pending control"),
    };
    let terminal: Option<String> = row.get("terminal")?;
    Ok(ActiveAttempt {
        launch,
        state: read::state(row)?,
        preparing: terminal.as_deref() == Some(""),
        terminal: terminal.filter(|t| !t.is_empty()),
        control,
    })
}

pub(super) fn active(db: &Connection) -> Result<Vec<ActiveAttempt>> {
    let mut query = db.prepare(&format!(
        "{JOBS} WHERE a.id IN (SELECT id FROM attempts INDEXED BY active_task WHERE finished_ms IS NULL) ORDER BY a.id"
    ))?;
    let mut rows = query.query([])?;
    let mut jobs = Vec::new();
    while let Some(row) = rows.next()? {
        jobs.push(job(row)?);
    }
    Ok(jobs)
}

fn current(db: &Connection, id: AttemptId) -> Result<Option<ActiveAttempt>> {
    let mut query = db.prepare(&format!("{JOBS} WHERE a.id = ? AND a.finished_ms IS NULL"))?;
    let mut rows = query.query([id.0])?;
    rows.next()?.map(job).transpose()
}

pub(super) fn observe(db: &Connection, id: AttemptId, observation: Observation, now: i64) -> Result<()> {
    ensure!(id.0 > 0, "invalid attempt ID");
    let Some(previous) = current(db, id)? else {
        return Ok(());
    };
    ensure!(
        !previous.preparing || matches!(observation, Observation::Failed { .. } | Observation::Cancelled),
        "cannot accept runner evidence before launch intent"
    );
    let mut next = previous.clone();
    let outcome = policy::observe(&mut next, observation)?;
    if next != previous {
        persist(db, next, outcome, now)?;
    }
    Ok(())
}

fn persist(db: &Connection, job: ActiveAttempt, outcome: policy::Outcome, now: i64) -> Result<()> {
    let mut reason = None;
    let mut action = None;
    let (state, finished) = match &job.state {
        TaskState::Starting => ("starting", false),
        TaskState::Running => ("running", false),
        TaskState::Blocked {
            reason: why,
            action: what,
        } => {
            reason = Some(why);
            action = Some(what);
            ("blocked", false)
        }
        TaskState::Unknown { reason: why } => {
            reason = Some(why);
            ("unknown", false)
        }
        TaskState::Cancelling => ("cancelling", false),
        TaskState::Succeeded => ("succeeded", true),
        TaskState::Failed => ("failed", true),
        TaskState::Cancelled => ("cancelled", true),
        TaskState::Queued => bail!("attempt cannot return to queue"),
    };
    let control = job.control.map(|intent| match intent {
        Control::Approve => "approve",
        Control::Release => "release",
        Control::Cancel => "cancel",
    });
    let Launch {
        request, task, attempt, ..
    } = job.launch;
    // A control can commit before recovery inspects an interrupted reservation.
    let terminal = if job.preparing && !finished {
        Some(String::new())
    } else {
        job.terminal
    };
    db.execute(
        "UPDATE attempts SET state = ?, terminal = ?, reason = ?, action = ?, control = ?, report = ?,
         session = ?, finished_ms = ?
         WHERE id = ?",
        params![
            state,
            terminal,
            reason,
            action,
            control,
            outcome.report,
            outcome.session,
            finished.then_some(now),
            attempt.0
        ],
    )?;
    event(
        db,
        request,
        EventKind::TaskChanged {
            task,
            attempt: Some(attempt),
            state: job.state,
        },
        now,
    )?;
    if finished {
        for text in outcome.tasks {
            let child = add_task(db, request, Some((task, &text)))?;
            event(
                db,
                request,
                EventKind::TaskChanged {
                    task: child,
                    attempt: None,
                    state: TaskState::Queued,
                },
                now,
            )?;
        }
        settle(db, request, outcome.report.is_some())?;
    }
    Ok(())
}

// Reduce the current attempts of a single bounded tree. Queued work counts as
// outstanding until cancelled. An early failure cannot close the other siblings.
fn settle(db: &Connection, request: RequestId, report: bool) -> Result<()> {
    db.execute(
        "WITH outcomes AS (
             SELECT a.id, a.state, a.finished_ms FROM tasks t
             LEFT JOIN attempts a ON a.id = (SELECT max(id) FROM attempts WHERE task_id = t.id)
             WHERE t.request_id = ?1
         )
         UPDATE requests SET unread = unread + ?2, state = CASE
             WHEN cancelling THEN CASE
                 WHEN EXISTS (SELECT 1 FROM outcomes WHERE id IS NOT NULL AND finished_ms IS NULL)
                 THEN state ELSE 'cancelled' END
             WHEN EXISTS (SELECT 1 FROM outcomes WHERE finished_ms IS NULL) THEN 'dispatched'
             WHEN EXISTS (SELECT 1 FROM outcomes WHERE state = 'failed') THEN 'failed'
             ELSE 'succeeded' END
         WHERE id = ?1",
        params![request.0, report],
    )?;
    Ok(())
}

pub(super) fn control(db: &Connection, id: AttemptId, intent: Control, now: i64) -> Result<Reply> {
    let mut job = current(db, id)?.context("attempt is not active")?;
    if job.control != Some(intent) {
        policy::control(&job, intent)?;
        job.control = Some(intent);
        if intent == Control::Cancel {
            job.state = TaskState::Cancelling;
        }
        persist(db, job, policy::Outcome::default(), now)?;
    }
    Ok(Reply::Ok)
}

pub(super) fn cancel(db: &Connection, request: RequestId, now: i64) -> Result<Reply> {
    let pending: bool = db
        .query_row(
            "SELECT NOT cancelling AND state IN ('queued','planning','dispatched') FROM requests WHERE id = ?",
            [request.0],
            |r| r.get(0),
        )
        .context("unknown request")?;
    if !pending {
        return Ok(Reply::Ok);
    }
    db.execute("UPDATE requests SET cancelling = 1 WHERE id = ?", [request.0])?;
    event(db, request, EventKind::CancelRequested, now)?;
    let mut query = db.prepare(
        "SELECT t.id, a.id FROM tasks t
         LEFT JOIN attempts a ON a.id = (SELECT max(id) FROM attempts WHERE task_id = t.id)
         WHERE t.request_id = ? AND a.finished_ms IS NULL ORDER BY a.id, t.id",
    )?;
    let tasks = query
        .query_map([request.0], |r| Ok((TaskId(r.get(0)?), r.get::<_, Option<i64>>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (task, attempt) in tasks {
        if let Some(id) = attempt {
            control(db, AttemptId(id), Control::Cancel, now)?;
        } else {
            event(
                db,
                request,
                EventKind::TaskChanged {
                    task,
                    attempt: None,
                    state: TaskState::Cancelled,
                },
                now,
            )?;
        }
    }
    settle(db, request, false)?;
    Ok(Reply::Ok)
}

pub(super) fn mark_read(db: &Connection, attempt: AttemptId, now: i64) -> Result<Reply> {
    let (request, unread) = db
        .query_row(
            "SELECT t.request_id, a.read_ms IS NULL FROM attempts a JOIN tasks t ON t.id = a.task_id
         WHERE a.id = ? AND a.report IS NOT NULL",
            [attempt.0],
            |r| Ok((RequestId(r.get(0)?), r.get::<_, bool>(1)?)),
        )
        .optional()?
        .context("no report for this attempt")?;
    if unread {
        db.execute("UPDATE attempts SET read_ms = ? WHERE id = ?", params![now, attempt.0])?;
        db.execute("UPDATE requests SET unread = unread - 1 WHERE id = ?", [request.0])?;
        event(db, request, EventKind::Read { attempt }, now)?;
    }
    Ok(Reply::Ok)
}
