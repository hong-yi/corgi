//! Every transition runs inside the caller's immediate transaction. Outstanding
//! requests account for capacity until a final attempt outcome commits.

use anyhow::{Context, Result, bail, ensure};
use corgi_tasks::*;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{event, fake, intake::add_task, policy, read, route};

fn next_request(db: &Connection) -> Result<Option<RequestId>> {
    // Start strictly after the last admitted project, wrapping once. Only the
    // oldest queued request of each route can be eligible in this phase.
    let mut query = db.prepare(
        "SELECT count(*) FILTER (WHERE state = 'planning'),
                count(*) FILTER (WHERE state = 'dispatched'),
                min(id) FILTER (WHERE state = 'queued' AND route = 'lead'),
                min(id) FILTER (WHERE state = 'queued' AND route = 'direct')
         FROM requests WHERE state IN ('queued', 'planning', 'dispatched')
         GROUP BY project_id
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
    let (project, root, route_name, behavior) = db.query_row(
        "SELECT p.id, p.root, r.route, r.fake FROM requests r JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
        [request.0],
        |r| {
            Ok((
                ProjectId(r.get(0)?),
                r.get(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        },
    )?;
    let route = route(&route_name)?;
    let fake = fake(&behavior)?;
    let (task, state) = match route {
        Route::Lead => (add_task(db, request)?, "planning"),
        Route::Direct => {
            let task = db.query_row("SELECT id FROM tasks WHERE request_id = ?", [request.0], |r| r.get(0))?;
            (TaskId(task), "dispatched")
        }
    };
    let attempt = AttemptId(db.query_row(
        "INSERT INTO attempts (task_id, state, reserved_ms) VALUES (?, 'starting', ?) RETURNING id",
        params![task.0, now],
        |r| r.get(0),
    )?);
    db.execute("UPDATE requests SET state = ? WHERE id = ?", params![state, request.0])?;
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
    Ok(Some(Launch {
        project,
        root,
        request,
        task,
        attempt,
        route,
        fake,
    }))
}

const JOBS: &str = "SELECT a.*, r.id AS request_id, r.route, r.fake, p.id AS project_id, p.root
                    FROM attempts a JOIN tasks t ON t.id = a.task_id
                    JOIN requests r ON r.id = t.request_id JOIN projects p ON p.id = r.project_id";

fn job(row: &Row<'_>) -> Result<ActiveAttempt> {
    let launch = Launch {
        project: ProjectId(row.get("project_id")?),
        root: row.get("root")?,
        request: RequestId(row.get("request_id")?),
        task: TaskId(row.get("task_id")?),
        attempt: AttemptId(row.get("id")?),
        route: route(&row.get::<_, String>("route")?)?,
        fake: fake(&row.get::<_, String>("fake")?)?,
    };
    let control = match row.get::<_, Option<String>>("control")?.as_deref() {
        Some("approve") => Some(Control::Approve),
        Some("release") => Some(Control::Release),
        Some("cancel") => Some(Control::Cancel),
        None => None,
        _ => bail!("invalid pending control"),
    };
    Ok(ActiveAttempt {
        launch,
        state: read::state(row)?,
        terminal: row.get("terminal")?,
        control,
    })
}

pub(super) fn active(db: &Connection) -> Result<Vec<ActiveAttempt>> {
    let mut query = db.prepare(&format!("{JOBS} WHERE a.finished_ms IS NULL ORDER BY a.id"))?;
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
    let mut next = previous.clone();
    let report = policy::observe(&mut next, observation)?;
    if next != previous {
        persist(db, next, report, now)?;
    }
    Ok(())
}

fn persist(db: &Connection, job: ActiveAttempt, report: Option<String>, now: i64) -> Result<()> {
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
    db.execute(
        "UPDATE attempts SET state = ?, terminal = ?, reason = ?, action = ?, control = ?, report = ?, finished_ms = ?
         WHERE id = ?",
        params![
            state,
            job.terminal,
            reason,
            action,
            control,
            report,
            finished.then_some(now),
            attempt.0
        ],
    )?;
    if finished {
        db.execute("UPDATE requests SET state = ? WHERE id = ?", params![state, request.0])?;
    }
    event(
        db,
        request,
        EventKind::TaskChanged {
            task,
            attempt: Some(attempt),
            state: job.state,
        },
        now,
    )
}

pub(super) fn control(db: &Connection, id: AttemptId, intent: Control, now: i64) -> Result<Reply> {
    let mut job = current(db, id)?.context("attempt is not active")?;
    if job.control != Some(intent) {
        policy::control(&job, intent)?;
        job.control = Some(intent);
        if intent == Control::Cancel {
            job.state = TaskState::Cancelling;
        }
        persist(db, job, None, now)?;
    }
    Ok(Reply::Ok)
}

pub(super) fn cancel(db: &Connection, request: RequestId, now: i64) -> Result<Reply> {
    let (state, task, attempt, cancelling) = db
        .query_row(
            "SELECT r.state, t.id, a.id, a.control IS 'cancel'
         FROM requests r LEFT JOIN tasks t ON t.request_id = r.id
         LEFT JOIN attempts a ON a.task_id = t.id AND a.finished_ms IS NULL
         WHERE r.id = ?",
            [request.0],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, bool>(3)?,
                ))
            },
        )
        .context("unknown request")?;
    if cancelling || matches!(state.as_str(), "succeeded" | "failed" | "cancelled") {
        return Ok(Reply::Ok);
    }
    event(db, request, EventKind::CancelRequested, now)?;
    if let Some(id) = attempt {
        return control(db, AttemptId(id), Control::Cancel, now);
    }
    ensure!(state == "queued", "missing active reservation");
    db.execute("UPDATE requests SET state = 'cancelled' WHERE id = ?", [request.0])?;
    if let Some(id) = task {
        event(
            db,
            request,
            EventKind::TaskChanged {
                task: TaskId(id),
                attempt: None,
                state: TaskState::Cancelled,
            },
            now,
        )?;
    }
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
        event(db, request, EventKind::Read { attempt }, now)?;
    }
    Ok(Reply::Ok)
}
