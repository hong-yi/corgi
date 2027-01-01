//! Consistent registry and inbox reads. Replay is ordered by insertion sequence,
//! independent of wall clocks. Only MarkRead consumes a report.

use anyhow::{Context, Result, bail, ensure};
use corgi_tasks::*;
use rusqlite::{Connection, Row, params};

use crate::{fake, handoff::Handoff, intake::check_project, provider, route};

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

fn request(row: &Row<'_>, task_query: &mut rusqlite::Statement<'_>) -> Result<RequestView> {
    let request_state = match row.get::<_, String>("request_state")?.as_str() {
        "queued" => RequestState::Queued,
        "planning" => RequestState::Planning,
        "dispatched" => RequestState::Dispatched,
        "succeeded" => RequestState::Succeeded,
        "failed" => RequestState::Failed,
        "cancelled" => RequestState::Cancelled,
        _ => bail!("invalid request state"),
    };
    let id = RequestId(row.get("id")?);
    let handoff = Handoff::from_row(row)?;
    let cancelling = row.get::<_, bool>("cancelling")? || request_state == RequestState::Cancelled;
    let behavior = fake(&row.get::<_, String>("fake")?)?;
    let mut tasks = Vec::new();
    let mut rows = task_query.query([id.0])?;
    while let Some(task) = rows.next()? {
        let attempt = task.get::<_, Option<i64>>("attempt_id")?.map(AttemptId);
        let state = match attempt {
            Some(_) => state(task)?,
            None if cancelling => TaskState::Cancelled,
            None => TaskState::Queued,
        };
        tasks.push(TaskView {
            id: TaskId(task.get("task_id")?),
            fake: behavior,
            provider: provider(&task.get::<_, String>("provider")?)?,
            parent: task
                .get::<_, Option<i64>>("parent_id")?
                .map(TaskId)
                .or(handoff.map(|h| h.source)),
            session: task.get("session")?,
            state,
            attempt,
            terminal: task.get("terminal")?,
            report: task.get("report")?,
            unread: task.get("unread")?,
        });
    }
    Ok(RequestView {
        id,
        text: match handoff {
            Some(h) => format!("{} · {}", h.label(), row.get_ref("body")?.as_str()?),
            None => row.get("body")?,
        },
        route: route(&row.get::<_, String>("route")?)?,
        state: request_state,
        tasks,
    })
}

// Reserve space for the envelope, cursor and punctuation around a page.
const PAGE_BYTES: usize = MAX_FRAME_BYTES - 256;

pub(super) enum Page {
    Inbox,
    History(Option<RequestId>),
}

// Select whole requests before loading their tasks. Each indexed range is bounded
// by the page size plus at most MAX_PENDING skipped in-flight requests.
const INBOX: &str = "WITH live AS (
    SELECT id FROM requests WHERE project_id = ?1 AND state IN ('queued','planning','dispatched')
), unread AS (
    SELECT id FROM requests WHERE project_id = ?1 AND unread > 0 AND state IN ('succeeded','failed','cancelled')
    ORDER BY id DESC LIMIT ?2
), recent AS (
    SELECT id FROM requests WHERE project_id = ?1 AND state IN ('succeeded','failed','cancelled')
    ORDER BY id DESC LIMIT ?2
), selected AS (
    SELECT id FROM live UNION SELECT id FROM unread UNION SELECT id FROM recent
)
SELECT r.id, r.body, r.route, r.fake, r.state AS request_state, r.cancelling,
       r.source_attempt, r.verification, (SELECT task_id FROM attempts WHERE id = r.source_attempt) AS source_task,
       r.state IN ('queued','planning','dispatched') AS pending
FROM selected s JOIN requests r ON r.id = s.id
ORDER BY pending DESC, r.unread > 0 DESC, r.id DESC";

const HISTORY: &str = "SELECT id, body, route, fake, state AS request_state, cancelling, 0 AS pending,
        source_attempt, verification, (SELECT task_id FROM attempts WHERE id = source_attempt) AS source_task
    FROM requests WHERE project_id = ?1 AND id <= ?3 ORDER BY id DESC LIMIT ?2";

pub(super) fn snapshot(db: &Connection, id: ProjectId, page: Page) -> Result<Reply> {
    let project = project(db, id)?;
    let cursor = Cursor(db.query_row(
        "SELECT coalesce(max(sequence), 0) FROM events WHERE project_id = ?",
        [id.0],
        |r| r.get(0),
    )?);
    let mut task_query = db.prepare(
        "SELECT t.id AS task_id, t.provider, t.parent_id, a.session,
                a.id AS attempt_id, a.state, nullif(a.terminal, '') AS terminal, a.reason, a.action, a.report,
                a.report IS NOT NULL AND a.read_ms IS NULL AS unread
         FROM tasks t LEFT JOIN attempts a ON a.id = (SELECT max(id) FROM attempts WHERE task_id = t.id)
         WHERE t.request_id = ? ORDER BY t.id",
    )?;
    let mut query;
    let mut rows = match page {
        Page::Inbox => {
            query = db.prepare(INBOX)?;
            query.query(params![id.0, MAX_PENDING as i64])?
        }
        Page::History(before) => {
            ensure!(before.is_none_or(|id| id.0 > 0), "invalid history cursor");
            let through = before.map_or(i64::MAX, |id| id.0 - 1);
            query = db.prepare(HISTORY)?;
            query.query(params![id.0, MAX_PENDING as i64, through])?
        }
    };
    let mut bytes = serde_json::to_vec(&project)?.len();
    let mut requests = Vec::new();
    let mut completed = 0;
    while let Some(row) = rows.next()? {
        let pending: bool = row.get("pending")?;
        if !pending && completed == MAX_PENDING {
            break;
        }
        let view = request(row, &mut task_query)?;
        bytes += serde_json::to_vec(&view)?.len() + 1;
        if bytes > PAGE_BYTES {
            ensure!(!pending, "pending requests exceed snapshot limit");
            break;
        }
        requests.push(view);
        completed += usize::from(!pending);
    }
    if matches!(page, Page::Inbox) {
        requests.sort_unstable_by_key(|r| r.id);
    }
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
