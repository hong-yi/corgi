//! Consistent registry and inbox reads. Replay is ordered by insertion sequence,
//! independent of wall clocks. Only MarkRead consumes a report.

use anyhow::{Context, Result, bail, ensure};
use corgi_tasks::*;
use rusqlite::{Connection, Row, params};

use crate::{fake, intake::check_project, route};

pub(super) fn projects(db: &Connection) -> Result<Reply> {
    let mut query = db.prepare(
        "SELECT p.id, p.name, p.root, w.workspace FROM projects p
         LEFT JOIN workspaces w ON w.project_id = p.id ORDER BY p.id, w.rowid",
    )?;
    let mut rows = query.query([])?;
    let mut projects: Vec<Project> = Vec::new();
    while let Some(row) = rows.next()? {
        let id = ProjectId(row.get(0)?);
        if projects.last().is_none_or(|p| p.id != id) {
            projects.push(Project {
                id,
                name: row.get(1)?,
                root: row.get(2)?,
                workspaces: Vec::new(),
            });
        }
        if let Some(workspace) = row.get(3)? {
            projects.last_mut().unwrap().workspaces.push(workspace);
        }
    }
    Ok(Reply::Projects { projects })
}

pub(super) fn project(db: &Connection, id: ProjectId) -> Result<Project> {
    let (name, root) = db
        .query_row("SELECT name, root FROM projects WHERE id = ?", [id.0], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .context("unknown project")?;
    let workspaces = db
        .prepare("SELECT workspace FROM workspaces WHERE project_id = ? ORDER BY rowid")?
        .query_map([id.0], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Project {
        id,
        name,
        root,
        workspaces,
    })
}

pub(super) fn state(row: &Row<'_>) -> Result<TaskState> {
    Ok(match row.get::<_, String>("state")?.as_str() {
        "starting" => TaskState::Starting,
        "running" => TaskState::Running,
        "blocked" => TaskState::Blocked {
            reason: row.get("reason")?,
            action: row.get("action")?,
        },
        "cancelling" => TaskState::Cancelling,
        "unknown" => TaskState::Unknown {
            reason: row.get("reason")?,
        },
        "succeeded" => TaskState::Succeeded,
        "failed" => TaskState::Failed,
        "cancelled" => TaskState::Cancelled,
        _ => bail!("invalid attempt state"),
    })
}

fn request(row: &Row<'_>) -> Result<RequestView> {
    let request_state = match row.get::<_, String>("request_state")?.as_str() {
        "queued" => RequestState::Queued,
        "planning" => RequestState::Planning,
        "dispatched" => RequestState::Dispatched,
        "succeeded" => RequestState::Succeeded,
        "failed" => RequestState::Failed,
        "cancelled" => RequestState::Cancelled,
        _ => bail!("invalid request state"),
    };
    let mut tasks = Vec::new();
    if let Some(task) = row.get("task_id")? {
        let attempt = row.get::<_, Option<i64>>("attempt_id")?.map(AttemptId);
        let state = match attempt {
            Some(_) => state(row)?,
            None if request_state == RequestState::Cancelled => TaskState::Cancelled,
            None => TaskState::Queued,
        };
        tasks.push(TaskView {
            id: TaskId(task),
            fake: fake(&row.get::<_, String>("fake")?)?,
            state,
            attempt,
            terminal: row.get("terminal")?,
            report: row.get("report")?,
            unread: row.get("unread")?,
        });
    }
    Ok(RequestView {
        id: RequestId(row.get("id")?),
        text: row.get("body")?,
        route: route(&row.get::<_, String>("route")?)?,
        state: request_state,
        tasks,
    })
}

// Reserve space for the envelope, cursor and punctuation around a page.
const PAGE_BYTES: usize = MAX_FRAME_BYTES - 256;

pub(super) fn snapshot(db: &Connection, id: ProjectId) -> Result<Reply> {
    let project = project(db, id)?;
    let cursor = Cursor(db.query_row(
        "SELECT coalesce(max(sequence), 0) FROM events WHERE project_id = ?",
        [id.0],
        |r| r.get(0),
    )?);
    // Keep every pending request. Fill a second window with unread results first,
    // then recent history. A long-lived job cannot age out of the inbox.
    let mut query = db.prepare(
        "WITH pending AS (
             SELECT id FROM requests WHERE project_id = ?1 AND state IN ('queued','planning','dispatched')
         ), unread AS (
             SELECT t.request_id AS id FROM attempts a
             JOIN tasks t ON t.id = a.task_id JOIN requests r ON r.id = t.request_id
             WHERE a.report IS NOT NULL AND a.read_ms IS NULL AND r.project_id = ?1
             ORDER BY a.id DESC LIMIT ?2
         ), recent AS (
             SELECT id FROM requests WHERE project_id = ?1 AND state IN ('succeeded','failed','cancelled')
             ORDER BY id DESC LIMIT ?2
         ), selected AS (
             SELECT id FROM pending UNION SELECT id FROM unread UNION SELECT id FROM recent
         )
         SELECT r.id, r.body, r.route, r.fake, r.state AS request_state, t.id AS task_id,
                a.id AS attempt_id, a.state, a.terminal, a.reason, a.action, a.report,
                a.report IS NOT NULL AND a.read_ms IS NULL AS unread,
                r.state IN ('queued','planning','dispatched') AS pending
         FROM selected s JOIN requests r ON r.id = s.id LEFT JOIN tasks t ON t.request_id = r.id
         LEFT JOIN attempts a ON a.id = (SELECT max(id) FROM attempts WHERE task_id = t.id)
         ORDER BY pending DESC, unread DESC, r.id DESC",
    )?;
    let mut rows = query.query(params![id.0, MAX_PENDING as i64])?;
    let mut bytes = serde_json::to_vec(&project)?.len();
    let mut requests = Vec::new();
    let mut completed = 0;
    while let Some(row) = rows.next()? {
        let pending: bool = row.get("pending")?;
        if !pending && completed == MAX_PENDING {
            break;
        }
        let view = request(row)?;
        bytes += serde_json::to_vec(&view)?.len() + 1;
        if bytes > PAGE_BYTES {
            ensure!(!pending, "pending requests exceed snapshot limit");
            break;
        }
        requests.push(view);
        completed += usize::from(!pending);
    }
    requests.sort_unstable_by_key(|r| r.id);
    Ok(Reply::Snapshot(Snapshot {
        project,
        cursor,
        requests,
    }))
}

pub(super) fn events(db: &Connection, project: ProjectId, after: Cursor) -> Result<Reply> {
    ensure!(after.0 >= 0, "invalid event cursor");
    check_project(db, project)?;
    let mut query = db.prepare(
        "SELECT sequence, request_id, kind FROM events WHERE project_id = ? AND sequence > ? ORDER BY sequence LIMIT ?",
    )?;
    let mut rows = query.query(params![project.0, after.0, MAX_EVENTS as i64])?;
    let mut events = Vec::new();
    let mut cursor = after;
    let mut bytes = 0;
    while let Some(row) = rows.next()? {
        let event = Event {
            cursor: Cursor(row.get(0)?),
            request: RequestId(row.get(1)?),
            kind: serde_json::from_str(&row.get::<_, String>(2)?)?,
        };
        bytes += serde_json::to_vec(&event)?.len() + 1;
        if bytes > PAGE_BYTES {
            break;
        }
        cursor = event.cursor;
        events.push(event);
    }
    Ok(Reply::Events { events, cursor })
}
