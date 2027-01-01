//! Project bindings and submission receipts share the writer transaction with
//! their validation. A retry looks up the original intake shape even after launch.

use std::path::Path;

use anyhow::{Result, ensure};
use corgi_tasks::*;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    event,
    handoff::Handoff,
    policy::{label, provider_text},
    read,
};

pub(super) fn create(db: &Connection, name: String, root: String, workspaces: Vec<String>, now: i64) -> Result<Reply> {
    label("project name", &name)?;
    ensure!(
        Path::new(&root).is_absolute() && !root.contains('\0') && root.len() <= MAX_TEXT_BYTES,
        "expected an absolute local project root"
    );
    let id = ProjectId(db.query_row(
        "INSERT INTO projects (name, root, created_ms) VALUES (?, ?, ?) RETURNING id",
        params![name, root, now],
        |r| r.get(0),
    )?);
    for workspace in workspaces {
        bind(db, id, &workspace)?;
    }
    registry_change(db, id)
}

pub(super) fn open(db: &Connection, project: ProjectId, workspace: Option<String>) -> Result<Reply> {
    if let Some(workspace) = workspace {
        check_project(db, project)?;
        bind(db, project, &workspace)?;
        registry_change(db, project)
    } else {
        Ok(Reply::Project(read::project(db, project)?))
    }
}

fn bind(db: &Connection, project: ProjectId, workspace: &str) -> Result<()> {
    label("workspace ID", workspace)?;
    let changed = db.execute(
        "INSERT INTO workspaces (workspace, project_id) VALUES (?, ?)
         ON CONFLICT (workspace) DO NOTHING",
        params![workspace, project.0],
    )?;
    if changed == 0 {
        let owner: i64 = db.query_row(
            "SELECT project_id FROM workspaces WHERE workspace = ?",
            [workspace],
            |r| r.get(0),
        )?;
        ensure!(owner == project.0, "workspace already belongs to another project");
    }
    Ok(())
}

fn registry_change(db: &Connection, id: ProjectId) -> Result<Reply> {
    // Projects has no paging. Leave room in a snapshot for every pending request,
    // including JSON escaping of control characters in the draft and evidence.
    let project = read::project(db, id)?;
    ensure!(
        serde_json::to_vec(&project)?.len() <= MAX_FRAME_BYTES / 8,
        "too many project bindings"
    );
    ensure!(
        serde_json::to_vec(&read::projects(db)?)?.len() <= MAX_FRAME_BYTES,
        "project registry full"
    );
    Ok(Reply::Project(project))
}

pub(super) fn check_project(db: &Connection, id: ProjectId) -> Result<()> {
    let found: bool = db.query_row("SELECT EXISTS (SELECT 1 FROM projects WHERE id = ?)", [id.0], |r| {
        r.get(0)
    })?;
    ensure!(found, "unknown project");
    Ok(())
}

pub(super) struct Submission {
    pub project: ProjectId,
    pub caller: String,
    pub key: String,
    pub text: String,
    pub route: Route,
    pub fake: Fake,
    pub dispatch: Option<Dispatch>,
}

fn name(provider: Provider) -> &'static str {
    match provider {
        Provider::Codex => "codex",
        Provider::Claude => "claude",
        Provider::Pi => "pi",
    }
}

impl Submission {
    pub fn save(self, db: &Connection, now: i64, handoff: Option<Handoff>) -> Result<Reply> {
        label("caller", &self.caller)?;
        label("submission key", &self.key)?;
        ensure!(
            !self.text.is_empty() && self.text.len() <= MAX_TEXT_BYTES,
            "request must be 1 to {MAX_TEXT_BYTES} bytes"
        );
        if self.dispatch.is_some() {
            provider_text("request", &self.text)?;
        }
        let lead = self.dispatch.and_then(|d| d.lead).map(name);
        let worker = self.dispatch.map(|d| name(d.worker));
        let route = match self.route {
            Route::Lead => "lead",
            Route::Direct => "direct",
        };
        let fake = match self.fake {
            Fake::Complete => "complete",
            Fake::Hold => "hold",
            Fake::Approval => "approval",
        };
        check_project(db, self.project)?;
        let verify = handoff.is_some_and(|h| h.verify);
        let fields = params![
            self.project.0,
            self.caller,
            self.key,
            self.text,
            route,
            fake,
            lead,
            worker,
            handoff.map(|h| h.source.0),
            verify
        ];
        let existing = db
            .query_row(
                "SELECT id, body = ?4 AND route = ?5 AND fake = ?6 AND lead_provider IS ?7 AND worker_provider IS ?8
                    AND (SELECT task_id FROM attempts WHERE id = source_attempt) IS ?9 AND verification = ?10
                 FROM requests WHERE project_id = ?1 AND caller = ?2 AND submission_key = ?3",
                fields,
                |r| Ok((RequestId(r.get(0)?), r.get::<_, bool>(1)?)),
            )
            .optional()?;
        if let Some((request, matches)) = existing {
            ensure!(matches, "submission key already used for a different request");
            let task = match self.route {
                Route::Lead => None,
                Route::Direct => Some(
                    db.query_row("SELECT id FROM tasks WHERE request_id = ?", [request.0], |r| {
                        Ok(TaskId(r.get(0)?))
                    })?,
                ),
            };
            return Ok(Reply::Saved { request, task });
        }

        let pending: i64 = db.query_row(
            "SELECT count(*) FROM requests WHERE project_id = ? AND state IN ('queued', 'planning', 'dispatched')",
            [self.project.0],
            |r| r.get(0),
        )?;
        ensure!(
            pending < MAX_PENDING as i64,
            "project queue full ({MAX_PENDING} pending requests)"
        );
        let source_attempt = handoff.map(|h| h.pin(db, self.project, &self.text)).transpose()?;
        let request = RequestId(db.query_row(
            "INSERT INTO requests (project_id, caller, submission_key, body, route, fake, lead_provider,
                                   worker_provider, state, saved_ms, worker_turn, source_attempt, verification)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'queued', ?, (SELECT coalesce(max(id), 0) FROM attempts), ?, ?)
             RETURNING id",
            params![
                self.project.0,
                self.caller,
                self.key,
                self.text,
                route,
                fake,
                lead,
                worker,
                now,
                source_attempt.map(|id| id.0),
                verify
            ],
            |r| r.get(0),
        )?);
        let task = match self.route {
            Route::Lead => None,
            Route::Direct => Some(add_task(db, request, None)?),
        };
        event(db, request, EventKind::Saved, now)?;
        Ok(Reply::Saved { request, task })
    }
}

pub(super) fn add_task(db: &Connection, request: RequestId, child: Option<(TaskId, &str)>) -> Result<TaskId> {
    Ok(TaskId(db.query_row(
        "INSERT INTO tasks (request_id, provider, parent_id, body)
         SELECT id, coalesce(CASE WHEN ?2 IS NULL AND route = 'lead' THEN lead_provider ELSE worker_provider END,
                             'fake'), ?2, ?3
         FROM requests WHERE id = ?1 RETURNING id",
        params![request.0, child.map(|(id, _)| id.0), child.map(|(_, text)| text)],
        |r| r.get(0),
    )?))
}
