//! Durable intake and scheduling for managed jobs. The supervisor owns the
//! directory, core lock and runner verification. No operation here launches work.
//!
//! A snapshot includes all pending requests plus at most another MAX_PENDING
//! finished requests, prioritizing unread reports within the frame budget.
//! Replay cursors are per project and point into a single append-only event log.

#![forbid(unsafe_code)]

mod attempts;
mod handoff;
mod intake;
mod policy;
mod read;

use std::path::Path;

use anyhow::{Result, bail, ensure};
use corgi_tasks::*;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};

/// One supervisor's registry. Only a new, committed reservation permits launch.
pub struct SqliteStore {
    db: Connection,
}

impl SqliteStore {
    /// Open a database file in an existing private directory. Migrations and
    /// version changes commit together. Paths are literal, not SQLite URIs.
    pub fn open(path: &Path) -> Result<Self> {
        ensure!(path.is_absolute(), "expected an absolute database path");
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
        let mut db = Connection::open_with_flags(path, flags)?;
        // Rebuilding tasks must not cascade to referencing tables. Check all
        // references before committing the migration, then enforce them on use.
        db.execute_batch("PRAGMA foreign_keys = OFF; PRAGMA synchronous = FULL;")?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let application: i64 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
        const APPLICATION: i64 = 0x434f5247;
        match (application, version) {
            (0, 0) => {
                let empty: bool = tx.query_row("SELECT NOT EXISTS (SELECT 1 FROM sqlite_schema)", [], |r| r.get(0))?;
                ensure!(empty, "expected an empty database");
                tx.execute_batch(include_str!("schema.sql"))?;
                tx.pragma_update(None, "application_id", APPLICATION)?;
            }
            (APPLICATION, 1..=3) => {}
            _ => bail!("unrecognized intake database or unsupported version {version}"),
        }
        if version < 2 {
            tx.execute_batch(include_str!("v2.sql"))?;
            ensure!(
                !tx.prepare("PRAGMA foreign_key_check")?.exists([])?,
                "invalid references in intake database"
            );
        }
        if version < 3 {
            tx.execute_batch(include_str!("v3.sql"))?;
            tx.pragma_update(None, "user_version", 3)?;
        }
        tx.commit()?;
        db.execute_batch("PRAGMA foreign_keys = ON;")?;
        Ok(Self { db })
    }
}

impl Store for SqliteStore {
    fn command(&mut self, command: Command, now_ms: i64) -> Result<Reply> {
        let behavior = match command {
            Command::Projects
            | Command::Open { workspace: None, .. }
            | Command::Snapshot { .. }
            | Command::History { .. }
            | Command::Events { .. } => TransactionBehavior::Deferred,
            _ => TransactionBehavior::Immediate,
        };
        let tx = self.db.transaction_with_behavior(behavior)?;
        let reply = match command {
            Command::Projects => read::projects(&tx)?,
            Command::Create { name, root, workspaces } => intake::create(&tx, name, root, workspaces, now_ms)?,
            Command::Open { project, workspace } => intake::open(&tx, project, workspace)?,
            Command::Submit {
                project,
                caller,
                key,
                text,
                route,
                fake,
            } => {
                let submission = intake::Submission {
                    project,
                    caller,
                    key,
                    text,
                    route,
                    fake,
                    dispatch: None,
                };
                submission.save(&tx, now_ms, None)?
            }
            Command::Dispatch {
                project,
                caller,
                key,
                text,
                dispatch,
            } => intake::Submission {
                project,
                caller,
                key,
                text,
                route: if dispatch.lead.is_some() {
                    Route::Lead
                } else {
                    Route::Direct
                },
                fake: Fake::Complete,
                dispatch: Some(dispatch),
            }
            .save(&tx, now_ms, None)?,
            Command::FollowUp {
                project,
                caller,
                key,
                source,
                worker,
                text,
                verify,
            } => intake::Submission {
                project,
                caller,
                key,
                text,
                route: Route::Direct,
                fake: Fake::Complete,
                dispatch: Some(Dispatch { lead: None, worker }),
            }
            .save(&tx, now_ms, Some(handoff::Handoff { source, verify }))?,
            Command::Snapshot { project } => read::snapshot(&tx, project, read::Page::Inbox)?,
            Command::History { project, before } => read::snapshot(&tx, project, read::Page::History(before))?,
            Command::Events { project, after } => read::events(&tx, project, after)?,
            Command::MarkRead { attempt } => attempts::mark_read(&tx, attempt, now_ms)?,
            Command::Approve { attempt } => attempts::control(&tx, attempt, Control::Approve, now_ms)?,
            Command::Release { attempt } => attempts::control(&tx, attempt, Control::Release, now_ms)?,
            Command::Cancel { request } => attempts::cancel(&tx, request, now_ms)?,
            Command::Health => bail!("health belongs to the supervisor"),
        };
        ensure!(
            serde_json::to_vec(&reply)?.len() <= MAX_FRAME_BYTES,
            "reply exceeds frame limit"
        );
        tx.commit()?;
        Ok(reply)
    }

    fn reserve_next(&mut self, now_ms: i64) -> Result<Option<Launch>> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let launch = attempts::reserve(&tx, now_ms)?;
        tx.commit()?;
        Ok(launch)
    }

    fn begin_launch(&mut self, attempt: AttemptId) -> Result<()> {
        // One autocommit statement, under the same FULL sync policy as reserve.
        let changed = self.db.execute(
            "UPDATE attempts SET terminal = NULL WHERE id = ? AND state = 'starting' AND terminal = ''",
            [attempt.0],
        )?;
        ensure!(changed == 1, "attempt is not awaiting launch");
        Ok(())
    }

    fn active_attempts(&self) -> Result<Vec<ActiveAttempt>> {
        attempts::active(&self.db)
    }

    fn observe(&mut self, attempt: AttemptId, observation: Observation, now_ms: i64) -> Result<()> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        attempts::observe(&tx, attempt, observation, now_ms)?;
        tx.commit()?;
        Ok(())
    }
}

fn event(db: &Connection, request: RequestId, kind: EventKind, now: i64) -> Result<()> {
    db.execute(
        "INSERT INTO events (project_id, request_id, kind, recorded_ms)
         SELECT project_id, id, ?2, ?3 FROM requests WHERE id = ?1",
        params![request.0, serde_json::to_string(&kind)?, now],
    )?;
    Ok(())
}

fn route(value: &str) -> Result<Route> {
    match value {
        "lead" => Ok(Route::Lead),
        "direct" => Ok(Route::Direct),
        _ => bail!("invalid route"),
    }
}

fn fake(value: &str) -> Result<Fake> {
    match value {
        "complete" => Ok(Fake::Complete),
        "hold" => Ok(Fake::Hold),
        "approval" => Ok(Fake::Approval),
        _ => bail!("invalid fake behavior"),
    }
}

fn provider(value: &str) -> Result<Option<Provider>> {
    match value {
        "fake" => Ok(None),
        "codex" => Ok(Some(Provider::Codex)),
        "claude" => Ok(Some(Provider::Claude)),
        "pi" => Ok(Some(Provider::Pi)),
        _ => bail!("invalid task provider"),
    }
}
