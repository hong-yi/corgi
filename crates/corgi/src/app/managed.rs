//! Opt-in intake for local projects. The overlay owns input, but project
//! drafts, pending receipts and inboxes outlive it. Only App::handle applies IO results.

mod connection;
mod draft;
mod inbox;
mod storage;
mod view;

use super::{App, Conn, Mode, Msg};
use connection::{Binding, Choices, Opened, Remote, Writer};
use corgi_tasks::{Command, Dispatch, ProjectId, Provider, Reply, Snapshot, TaskId};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use draft::{Book, Editor, Link};
use inbox::Inbox;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use storage::Lease;
use tokio::sync::watch;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Compose,
    Inbox { back: bool },
}

#[derive(Default)]
enum Entry {
    #[default]
    Loading,
    Error(String),
    Choose(Choices),
    Open(ProjectId),
}

#[derive(Default)]
pub(super) struct State {
    generation: u64,
    prefix: bool,
    opening: Option<tokio::task::AbortHandle>,
    core: Option<String>,
    lease: Option<Arc<Lease>>,
    entry: Entry,
    sessions: BTreeMap<ProjectId, Session>,
}

pub struct Update(Change);

// Keep recent projects live for the Agents view without a poller per project ever visited.
const LIVE_PROJECTS: usize = 4;

enum Change {
    Opened(u64, String, Binding, Result<Opened, String>),
    Written(ProjectId, u64, Option<u64>, Option<String>),
    Reply(ProjectId, Option<u64>, Result<Reply, String>),
    Snapshot(
        ProjectId,
        watch::Receiver<Option<hc_proto::Client>>,
        Result<Snapshot, String>,
    ),
    Source(ProjectId, tokio::task::Id, Link, Option<String>),
}

/// Only a complete route is persisted. Confirmation is local to this view.
#[derive(Clone, Copy)]
enum Prompt {
    Worker,
    Lead(Provider),
    Handoff(Link),
    Review { retry: bool, scroll: usize },
}

struct Session {
    last_used: u64,
    remote: Remote,
    id: ProjectId,
    book: Book,
    prompt: Option<Prompt>,
    lookup: Option<tokio::task::AbortHandle>,
    writer: Writer,
    inbox: Inbox,
    wake: watch::Sender<Option<hc_proto::Client>>,
    sending: bool,
    controlling: bool,
    disk_error: Option<String>,
    offline: Option<String>,
    notice: String,
}

impl Session {
    fn start(remote: Remote, snapshot: Snapshot, lease: Arc<Lease>, book: Book) -> Self {
        let id = snapshot.project.id;
        let writer = remote.writer(id, lease);
        let wake = remote.follow(snapshot.project.clone(), snapshot.cursor);
        let mut s = Self {
            last_used: 0,
            remote,
            id,
            writer,
            wake,
            book,
            prompt: None,
            lookup: None,
            inbox: Inbox::default(),
            sending: false,
            controlling: false,
            disk_error: None,
            offline: None,
            notice: String::new(),
        };
        s.apply(snapshot);
        s
    }

    fn apply(&mut self, snapshot: Snapshot) {
        if snapshot.cursor < self.book.cursor {
            return;
        }
        self.offline = None;
        self.book.cursor = snapshot.cursor;
        self.inbox.apply(snapshot);
        self.persist();
    }

    fn persist(&self) {
        // Coalesce edits while a write is in flight. Every later version contains the
        // same pending payload until a matching receipt or an explicit correction.
        self.writer.save(&self.book);
    }

    fn written(&mut self, sequence: u64, revision: Option<u64>, error: Option<String>) {
        if error.is_none() {
            self.writer.saved = sequence;
        }
        self.disk_error = error;
        if self.disk_error.is_none()
            && self.offline.is_none()
            && !self.sending
            && let Some(n) = revision
            && let Some(command) = self.book.submit(self.id, n)
        {
            self.sending = true;
            let source = self.book.pending.as_ref().and_then(|p| {
                let link = p.draft.link?;
                let report = self.inbox.source_report(link)?;
                Some((
                    self.inbox.snapshot.as_ref()?.project.clone(),
                    self.book.cursor,
                    link,
                    report.to_owned(),
                ))
            });
            self.remote.send(self.id, revision, command, source);
        }
    }

    fn reply(&mut self, revision: Option<u64>, reply: Result<Reply, String>) {
        let Some(n) = revision else {
            self.controlling = false;
            self.notice = match reply {
                Ok(Reply::Ok) => "Action saved".into(),
                Ok(Reply::Error { message }) | Err(message) => message,
                _ => "Unexpected action reply".into(),
            };
            self.wake.send_modify(|_| {});
            return;
        };
        if self.book.ready() != Some(n) {
            return;
        }
        self.sending = false;
        self.inbox.pinned = None;
        match reply {
            Ok(Reply::Saved { request, task }) => {
                let dispatch = self.book.pending.as_ref().and_then(|p| p.draft.dispatch);
                self.book.saved(n);
                self.notice = match task {
                    Some(t) => format!("Saved R{} · T{} queued", request.0, t.0),
                    None => format!("Saved R{} · queued for lead", request.0),
                };
                if let Some(d) = dispatch {
                    self.notice
                        .push_str(&format!(" · {} · text only", view::destination(d)));
                }
                self.persist();
                self.wake.send_modify(|_| {});
            }
            Ok(Reply::Error { message }) => {
                if let Some(p) = &mut self.book.pending {
                    p.rejected = Some(message);
                }
                self.persist();
            }
            // A lost receipt may already be committed. Only retry the identical payload.
            _ => {
                if let Some(p) = &mut self.book.pending {
                    p.uncertain = true;
                }
                self.persist();
            }
        }
    }

    fn allow_retry(&mut self) {
        if let Some(p) = &mut self.book.pending {
            p.uncertain = false;
            p.rejected = None;
        }
    }

    fn review_draft(&self, retry: bool) -> Option<&Editor> {
        if retry {
            Some(&self.book.pending.as_ref()?.draft)
        } else {
            Some(self.book.editor())
        }
    }

    fn dismiss_prompt(&mut self) -> bool {
        if let Some(job) = self.lookup.take() {
            job.abort();
        }
        let prompt = self.prompt.take();
        if matches!(prompt, Some(Prompt::Review { .. })) {
            self.inbox.pinned = None;
        }
        prompt.is_some()
    }

    fn review(&mut self, retry: bool) {
        self.prompt = Some(Prompt::Review { retry, scroll: 0 });
        let Some(link) = self.review_draft(retry).and_then(|e| e.link) else {
            return;
        };
        let Some(snap) = &self.inbox.snapshot else { return };
        self.inbox.pinned = None;
        match link.report(snap) {
            Ok(Some(report)) => self.inbox.pinned = Some((link, report.to_owned())),
            Ok(None) => {
                let remote = self.remote.clone();
                let project = snap.project.clone();
                let cursor = snap.cursor;
                let job = tokio::spawn(async move {
                    let report = remote.report(&project, cursor, link).await.ok();
                    remote.post(Change::Source(project.id, tokio::task::id(), link, report));
                });
                self.lookup = Some(job.abort_handle());
            }
            Err(_) => {}
        }
    }

    fn source(&mut self, job: tokio::task::Id, link: Link, report: Option<String>) {
        if !self.lookup.as_ref().is_some_and(|handle| handle.id() == job) {
            return;
        }
        self.lookup = None;
        if let Some(Prompt::Review { retry, .. }) = self.prompt
            && self.review_draft(retry).and_then(|e| e.link) == Some(link)
            && let Some(report) = report
            && let Some(snap) = &self.inbox.snapshot
            && link.report(snap).is_ok_and(|r| r.is_none_or(|r| r == report))
        {
            self.inbox.pinned = Some((link, report));
        }
    }

    fn handoff(&mut self, verify: bool) -> bool {
        let Some(link) = self.inbox.current().and_then(|r| r.link(verify)) else {
            return false;
        };
        if self.book.pending.is_some() || self.book.handoff.is_some() {
            self.notice = "Finish the pending submission or handoff first · Tab draft".into();
            return false;
        }
        self.prompt = Some(Prompt::Handoff(link));
        true
    }

    fn compose(&mut self, k: KeyEvent) -> Result<(), &'static str> {
        let ctrl = k.modifiers == KeyModifiers::CONTROL;
        if let Some(prompt) = self.prompt {
            match prompt {
                Prompt::Worker | Prompt::Lead(_) | Prompt::Handoff(_) if k.modifiers.is_empty() => {
                    let choice = match k.code {
                        KeyCode::Char('0') => None,
                        KeyCode::Char('1') => Some(Provider::Codex),
                        KeyCode::Char('2') => Some(Provider::Claude),
                        KeyCode::Char('3') => Some(Provider::Pi),
                        _ => return Ok(()),
                    };
                    if let Prompt::Handoff(link) = prompt {
                        let Some(worker) = choice else { return Ok(()) };
                        let draft = self.book.handoff.get_or_insert_with(Editor::default);
                        draft.link = Some(link);
                        draft.dispatch = Some(Dispatch { lead: None, worker });
                    } else if let Prompt::Lead(worker) = prompt {
                        self.book.editor_mut().dispatch = Some(Dispatch { lead: choice, worker });
                    } else if let Some(worker) = choice {
                        self.prompt = Some(Prompt::Lead(worker));
                        return Ok(());
                    } else {
                        self.book.editor_mut().dispatch = None;
                    }
                }
                Prompt::Review { retry, .. } if ctrl && k.code == KeyCode::Char('y') => {
                    let Some(draft) = self.review_draft(retry) else {
                        return Ok(());
                    };
                    if let Some(link) = draft.link
                        && self.inbox.source_report(link).is_none()
                    {
                        return Err("Source unavailable · check task history");
                    }
                    if retry {
                        self.allow_retry();
                    } else {
                        self.book.queue()?;
                    }
                }
                _ => return Ok(()),
            }
            self.notice.clear();
            self.prompt = None;
            self.persist();
            return Ok(());
        }
        match k.code {
            KeyCode::F(4) if k.modifiers.is_empty() => {
                self.prompt = Some(self.book.editor().link.map_or(Prompt::Worker, Prompt::Handoff));
                return Ok(());
            }
            KeyCode::Char('s') if ctrl => {
                if self.book.editor().dispatch.is_some() {
                    self.book.check_queue()?;
                    self.review(false);
                    return Ok(());
                }
                self.book.queue()?;
                self.notice.clear();
            }
            KeyCode::Char('r') if ctrl && !self.sending && self.book.correction.is_none() => {
                if self
                    .book
                    .pending
                    .as_ref()
                    .is_some_and(|p| (p.uncertain || p.rejected.is_some()) && p.draft.dispatch.is_some())
                {
                    self.review(true);
                    return Ok(());
                }
                self.allow_retry();
            }
            KeyCode::Char('e') if ctrl => self.book.correct(),
            KeyCode::Char('p' | 'n') if ctrl => self.book.recall(k.code == KeyCode::Char('p')),
            _ if !self.book.editor_mut().key(k)? => return Ok(()),
            _ => {}
        }
        self.persist();
        Ok(())
    }

    fn inbox_key(&mut self, k: KeyEvent, screen: ratatui::layout::Rect) {
        if !k.modifiers.is_empty() {
            return;
        }
        if self.inbox.report_open {
            if k.code == KeyCode::Char('c') {
                if let Some(report) = self.inbox.current().and_then(inbox::Row::report) {
                    let text = view::safe_text(report);
                    crate::term::host_write(&crate::host_notify::clipboard(
                        &text,
                        std::env::var_os("TMUX").is_some(),
                    ));
                    self.notice = "Copied full report".into();
                }
                return;
            }
            if k.code != KeyCode::Char('r') {
                view::report_key(&mut self.inbox, screen, k.code);
                return;
            }
        }
        match k.code {
            KeyCode::Enter if self.inbox.current().and_then(inbox::Row::report).is_some() => {
                self.inbox.confirm = None;
                self.inbox.report_open = true;
                self.inbox.scroll = 0;
            }
            KeyCode::Up | KeyCode::Char('k') => self.inbox.step(-1),
            KeyCode::Down | KeyCode::Char('j') => self.inbox.step(1),
            KeyCode::PageUp => self.inbox.scroll = self.inbox.scroll.saturating_sub(3),
            KeyCode::PageDown => self.inbox.scroll = self.inbox.scroll.saturating_add(3),
            KeyCode::Char('n') => self.inbox.next_attention(),
            KeyCode::Char(c) if !self.controlling && self.offline.is_none() => {
                if let Some(cmd) = self.inbox.action(c) {
                    self.controlling = true;
                    self.notice = "Sending…".into();
                    self.remote.send(self.id, None, cmd, None);
                }
            }
            _ => {}
        }
    }
}

impl State {
    fn make_room(&mut self) -> bool {
        if self.sessions.len() < LIVE_PROJECTS {
            return true;
        }
        // Dropping a clean session closes both watch channels. Its book, including
        // cursor and pending key, is already durable. Prefer idle projects first.
        let victim = self
            .sessions
            .values()
            .filter(|s| !s.sending && !s.controlling && s.book.ready().is_none() && s.writer.clean())
            .min_by_key(|s| (s.inbox.has_work(), s.inbox.rows().any(|r| r.needs_you()), s.last_used))
            .map(|s| s.id);
        let Some(id) = victim else { return false };
        if let Some(mut s) = self.sessions.remove(&id) {
            s.dismiss_prompt();
        }
        true
    }

    fn active(&mut self) -> Option<&mut Session> {
        let Entry::Open(id) = self.entry else { return None };
        self.sessions.get_mut(&id)
    }

    pub(super) fn paste(&mut self, page: Page, text: &str) {
        self.prefix = false;
        if page == Page::Compose
            && let Some(s) = self.active()
            && s.prompt.is_none()
        {
            match s.book.editor_mut().insert(text) {
                Ok(()) => s.persist(),
                Err(e) => s.notice = e.into(),
            }
        }
    }

    pub(super) fn reconnect(&mut self, client: Option<&hc_proto::Client>) {
        for s in self.sessions.values_mut() {
            s.remote.client = client.filter(|c| c.hello().core.id == s.remote.core).cloned();
            s.wake.send_replace(s.remote.client.clone());
            s.offline = Some(
                if s.remote.client.is_some() || client.is_none() {
                    "Reconnecting…"
                } else {
                    "Core identity changed"
                }
                .into(),
            );
            s.inbox.confirm = None;
            s.dismiss_prompt();
        }
    }

    pub(super) async fn flush(self) -> anyhow::Result<()> {
        let mut result = Ok(());
        for mut s in self.sessions.into_values() {
            s.dismiss_prompt();
            result = result.and(s.writer.finish().await);
        }
        result
    }

    pub(super) fn add_agents(&self, rows: &mut Vec<crate::tree::Row>) {
        use crate::tree::{Row, Target};
        if self.sessions.is_empty() {
            return;
        }
        let mut terminals = HashSet::new();
        let mut managed = Vec::new();
        for s in self.sessions.values() {
            for r in s.inbox.rows() {
                let Some(t) = r.task else { continue };
                if let Some(addr) = &t.terminal {
                    terminals.insert(addr);
                }
                let Some((state, status)) = r.agent() else { continue };
                managed.push(Row {
                    target: Some(Target::Managed {
                        project: s.id,
                        task: t.id,
                    }),
                    state: Some(state),
                    summary: format!("R{} T{} {status}", r.request.id.0, t.id.0),
                    workspace: format!("P{}", s.id.0),
                    agent: t.provider.map_or_else(|| "Fake".into(), |p| format!("{p:?}")),
                    ..Row::default()
                });
            }
        }
        rows.retain(|row| match &row.target {
            Some(Target::Worker { addr, .. } | Target::Pane { pane: addr, .. }) => !terminals.contains(addr),
            _ => true,
        });
        rows.extend(managed);
    }
}

impl App {
    fn project_binding(&self) -> Result<Binding, String> {
        let s = self.doc.workspace(&self.view).ok_or("No workspace")?;
        if !cfg!(unix)
            || s.machine.is_some()
            || s.windows
                .iter()
                .flat_map(|w| w.root.panes())
                .any(|a| crate::machines::of(a).is_some())
        {
            return Err("Managed projects require a local Unix workspace".into());
        }
        let core = &self.client.hello().core.id;
        if self.conn != Conn::Up || core.trim().is_empty() || self.managed.core.as_ref().is_some_and(|id| core != id) {
            return Err("No matching local core identity".into());
        }
        Ok(Binding {
            workspace: s.id.clone(),
            folder: self.live_folder(s),
            name: self.ws_label(s),
        })
    }

    fn project_remote(&self) -> Remote {
        Remote {
            client: Some(self.client.clone()),
            core: self.client.hello().core.id.clone(),
            out: self.out.clone(),
        }
    }

    pub(super) fn open_project(&mut self, inbox: bool) {
        self.sidebar_focus = None;
        self.mode = Mode::Managed(if inbox {
            Page::Inbox { back: false }
        } else {
            Page::Compose
        });
        self.sync();
        self.discover(None);
    }

    fn discover(&mut self, choice: Option<(String, Command)>) {
        let binding = match self.project_binding() {
            Ok(b) => b,
            Err(e) => {
                self.managed.entry = Entry::Error(e);
                return;
            }
        };
        if choice.is_some()
            && let Entry::Choose(list) = &self.managed.entry
            && (list.binding.workspace != binding.workspace || list.binding.folder != binding.folder)
        {
            self.managed.entry = Entry::Error("Workspace changed · reopen project".into());
            return;
        }
        self.managed.entry = Entry::Loading;
        self.managed.generation += 1;
        let generation = self.managed.generation;
        let remote = self.project_remote();
        let base = crate::paths::state_dir();
        let lease = self.managed.lease.clone();
        let opening = tokio::spawn(async move {
            let opened = remote
                .open(binding.clone(), choice, lease, base)
                .await
                .map_err(|e| e.to_string());
            remote.post(Change::Opened(generation, remote.core.clone(), binding, opened));
        });
        self.managed.opening = Some(opening.abort_handle());
    }

    pub(super) fn show_project_task(&mut self, project: ProjectId, task: TaskId) {
        if let Err(e) = self.project_binding() {
            self.notify(e);
            return;
        }
        let Some(s) = self.managed.sessions.get_mut(&project) else {
            return;
        };
        self.managed.generation += 1;
        s.last_used = self.managed.generation;
        s.inbox.select_task(task);
        self.managed.entry = Entry::Open(project);
        self.sidebar_focus = None;
        self.mode = Mode::Managed(Page::Inbox { back: false });
        self.sync();
    }

    pub(super) fn managed_update(&mut self, update: Update) -> bool {
        let state = &mut self.managed;
        match update.0 {
            Change::Opened(generation, core, binding, result) => {
                if state.generation != generation || !matches!(self.mode, Mode::Managed(_)) {
                    return false;
                }
                state.opening = None;
                if core != self.client.hello().core.id
                    || !self
                        .project_binding()
                        .is_ok_and(|b| b.workspace == binding.workspace && b.folder == binding.folder)
                {
                    self.managed.entry = Entry::Error("Workspace changed · reopen project".into());
                    return true;
                }
                let remote = self.project_remote();
                let state = &mut self.managed;
                state.entry = match result {
                    Err(e) => Entry::Error(e),
                    Ok(Opened::Choose(list)) => Entry::Choose(list),
                    Ok(Opened::Ready(snap, lease, book)) => {
                        let id = snap.project.id;
                        state.core = Some(remote.core.clone());
                        state.lease = Some(lease.clone());
                        if let Some(s) = state.sessions.get_mut(&id) {
                            s.apply(snap);
                            s.last_used = generation;
                            Entry::Open(id)
                        } else if state.make_room() {
                            let mut s = Session::start(remote, snap, lease, *book);
                            s.last_used = generation;
                            state.sessions.insert(id, s);
                            Entry::Open(id)
                        } else {
                            Entry::Error("Other project drafts still pending · retry after saving".into())
                        }
                    }
                };
            }
            Change::Written(id, sequence, revision, error) => {
                let Some(s) = state.sessions.get_mut(&id) else {
                    return false;
                };
                let redraw = error.is_some() || s.disk_error.is_some() || revision.is_some() && !s.sending;
                s.written(sequence, revision, error);
                return redraw;
            }
            Change::Reply(id, revision, result) => {
                if let Some(s) = state.sessions.get_mut(&id) {
                    s.reply(revision, result);
                }
            }
            Change::Source(id, job, link, report) => {
                if let Some(s) = state.sessions.get_mut(&id) {
                    s.source(job, link, report);
                }
            }
            Change::Snapshot(id, origin, result) => {
                let Some(s) = state.sessions.get_mut(&id) else {
                    return false;
                };
                // A response can outlive its watch if a project is evicted and reopened.
                if origin.has_changed().is_err() || s.remote.client.is_none() {
                    return false;
                }
                match result {
                    Ok(snap) => s.apply(snap),
                    Err(e) => {
                        s.offline = Some(e);
                        s.inbox.confirm = None;
                    }
                }
            }
        }
        true
    }

    pub(super) fn project_key(&mut self, page: Page, k: KeyEvent) {
        self.mode = Mode::Managed(page);
        // The prefix permits detach and project navigation only. Even user-defined
        // root or prefix bindings must never forward draft keys to the terminal.
        if std::mem::take(&mut self.managed.prefix) {
            match self.keymap.lookup("prefix", &k).map(|b| &b.action) {
                Some(super::Action::Detach) => self.quit = true,
                Some(super::Action::ProjectCompose) => self.mode = Mode::Managed(Page::Compose),
                Some(super::Action::ProjectInbox) => {
                    self.mode = Mode::Managed(Page::Inbox {
                        back: page == Page::Compose,
                    })
                }
                _ => {}
            }
            if let Some(s) = self.managed.active() {
                s.inbox.confirm = None;
                s.dismiss_prompt();
            }
            return;
        }
        if self.keymap.prefix.matches(&k)
            && k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && !matches!(k.code, KeyCode::Char('s' | 'r' | 'e' | 'p' | 'n' | 'y'))
        {
            self.managed.prefix = true;
            return;
        }
        if k.code == KeyCode::Esc {
            if let Some(s) = self.managed.active() {
                if s.dismiss_prompt() || s.inbox.confirm.take().is_some() {
                    return;
                }
                if page == Page::Compose && s.book.handoff.take().is_some() {
                    s.persist();
                    return;
                }
                if matches!(page, Page::Inbox { .. }) && s.inbox.report_open {
                    s.inbox.report_open = false;
                    s.inbox.scroll = 0;
                    return;
                }
                if page == (Page::Inbox { back: true }) {
                    self.mode = Mode::Managed(Page::Compose);
                    return;
                }
            }
            self.managed.generation += 1;
            if let Some(job) = self.managed.opening.take() {
                job.abort();
            }
            self.mode = if let Some(p) = &self.popup {
                if let Some(pane) = self.panes.get_mut(&p.addr) {
                    pane.focus(self.host_focus);
                }
                Mode::Popup
            } else {
                Mode::Normal
            };
            self.sync();
            return;
        }
        if !view::fits(self.screen) {
            return;
        }
        match &mut self.managed.entry {
            Entry::Choose(list) if k.modifiers.is_empty() => match k.code {
                KeyCode::Up => list.at = list.at.saturating_sub(1),
                KeyCode::Down => list.at = (list.at + 1).min(list.projects.len().saturating_sub(1)),
                KeyCode::Char('n') | KeyCode::Enter => {
                    if let Some(cmd) = list.command(k.code == KeyCode::Char('n')) {
                        let root = list.root.clone();
                        self.discover(Some((root, cmd)));
                    }
                }
                _ => {}
            },
            Entry::Open(_) => {
                let Some(s) = self.managed.active() else { return };
                if k.code == KeyCode::Tab && k.modifiers.is_empty() {
                    s.inbox.confirm = None;
                    s.dismiss_prompt();
                    self.mode = Mode::Managed(match page {
                        Page::Compose => Page::Inbox { back: true },
                        Page::Inbox { .. } => Page::Compose,
                    });
                } else if page == Page::Compose {
                    if matches!(s.prompt, Some(Prompt::Review { .. })) && k.modifiers.is_empty() {
                        view::review_key(s, self.screen, k.code);
                    } else if let Err(e) = s.compose(k) {
                        s.notice = e.into();
                    }
                } else if s.inbox.report_open && k.modifiers.is_empty() && matches!(k.code, KeyCode::Char('f' | 'v')) {
                    if s.handoff(k.code == KeyCode::Char('v')) {
                        self.mode = Mode::Managed(Page::Compose);
                    }
                } else {
                    s.inbox_key(k, self.screen);
                }
            }
            Entry::Error(_) if k.code == KeyCode::Enter => self.discover(None),
            _ => {}
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use corgi_tasks::RequestId;

    fn fixture() -> (
        State,
        tokio::sync::mpsc::UnboundedReceiver<Msg>,
        Arc<Lease>,
        std::path::PathBuf,
    ) {
        let dir = std::env::temp_dir().join(format!(
            "corgi-receipt-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        let lease = Arc::new(Lease::acquire(&dir, "test", None).unwrap());
        let snap = inbox::fixture();
        let id = snap.project.id;
        let (out, rx) = tokio::sync::mpsc::unbounded_channel();
        let remote = Remote {
            core: "test".into(),
            client: None,
            out,
        };
        let writer = remote.writer(id, lease.clone());
        let (wake, _) = watch::channel(None);
        let mut state = State {
            entry: Entry::Open(id),
            ..State::default()
        };
        let mut session = Session {
            last_used: 0,
            id,
            remote,
            writer,
            wake,
            book: lease.load(id).unwrap(),
            prompt: None,
            lookup: None,
            inbox: Inbox::default(),
            sending: false,
            controlling: false,
            disk_error: None,
            offline: None,
            notice: String::new(),
        };
        session.inbox.apply(snap);
        state.sessions.insert(id, session);
        (state, rx, lease, dir)
    }

    #[tokio::test]
    async fn recovering_a_lost_handoff_receipt_requires_review_even_after_snapshot_writes() {
        let (mut state, _rx, lease, dir) = fixture();
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let s = state.active().unwrap();
        let mut snap = inbox::fixture();
        snap.requests[0].tasks[0].state = corgi_tasks::TaskState::Succeeded;
        snap.requests[0].tasks[0].report = Some("evidence".into());
        s.apply(snap.clone());
        assert!(s.handoff(false));
        s.compose(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE))
            .unwrap();
        s.book.editor_mut().insert("follow").unwrap();
        let link = s.book.editor().link.unwrap();
        snap.requests.clear();
        s.apply(snap.clone());
        s.compose(ctrl('s')).unwrap();
        assert!(s.compose(ctrl('y')).is_err());
        let job = s.lookup.as_ref().unwrap().id();
        s.source(job, link, Some("evidence".into()));
        s.compose(ctrl('y')).unwrap();
        let (id, remote) = (s.id, s.remote.clone());
        let original = s.book.submit(id, 1).unwrap();
        s.reply(Some(1), Err("reply lost".into()));
        s.book.draft.insert("next").unwrap();
        s.persist();
        assert!(!serde_json::to_string(&s.book).unwrap().contains("evidence"));
        state.flush().await.unwrap();

        let mut s = Session::start(remote, snap.clone(), lease.clone(), lease.load(id).unwrap());
        s.apply(snap);
        s.written(1, Some(1), None);
        assert!(!s.sending);
        assert!(s.book.submit(id, 1).is_none());
        s.compose(ctrl('r')).unwrap();
        assert!(matches!(s.prompt, Some(Prompt::Review { retry: true, .. })));
        assert!(s.compose(ctrl('y')).is_err());
        let job = s.lookup.as_ref().unwrap().id();
        s.source(job, link, Some("evidence".into()));
        assert!(s.book.ready().is_none());
        s.compose(ctrl('y')).unwrap();
        assert_eq!(s.book.submit(id, 1), Some(original));
        assert_eq!(s.book.draft.text, "next");
        s.writer.finish().await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn eviction_waits_for_the_latest_edit_and_closes_only_the_idle_watch() {
        let (mut state, mut rx, lease, dir) = fixture();
        let remote = state.active().unwrap().remote.clone();
        let watched = state.active().unwrap().wake.subscribe();
        for i in 1..LIVE_PROJECTS {
            let mut snap = inbox::fixture();
            let id = ProjectId(i as i64);
            snap.project.id = id;
            snap.requests.clear();
            let mut s = Session::start(remote.clone(), snap, lease.clone(), lease.load(id).unwrap());
            s.last_used = i as u64;
            s.book.draft.insert("left-right").unwrap();
            s.book.draft.at = 5;
            s.persist();
            state.sessions.insert(id, s);
        }
        state.active().unwrap().controlling = true;
        assert!(!state.make_room());
        while state.sessions.values().any(|s| !s.writer.clean()) {
            let Some(Msg::Managed(update)) = rx.recv().await else {
                panic!()
            };
            let Change::Written(id, seq, revision, error) = update.0 else {
                panic!()
            };
            assert!(error.is_none());
            state.sessions.get_mut(&id).unwrap().written(seq, revision, error);
        }
        state.active().unwrap().controlling = false;
        state.sessions.get(&ProjectId(1)).unwrap().persist();
        let idle = state.sessions[&ProjectId(2)].wake.subscribe();
        assert!(state.make_room());
        assert!(idle.has_changed().is_err());
        assert!(watched.has_changed().is_ok());
        assert_eq!(state.sessions.len(), LIVE_PROJECTS - 1);
        let b = lease.load(ProjectId(2)).unwrap();
        assert_eq!(b.cursor, inbox::fixture().cursor);
        assert_eq!((&*b.draft.text, b.draft.at), ("left-right", 5));
        state.flush().await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn handoff_reviews_one_attempt_and_suspends_the_composer_until_confirmation() {
        use corgi_tasks::{AttemptId, TaskState};
        use ratatui::{buffer::Buffer, layout::Rect};

        let (mut state, _rx, lease, dir) = fixture();
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let mut snap = inbox::fixture();
        let t = &mut snap.requests[0].tasks[0];
        t.state = TaskState::Succeeded;
        t.report = Some(format!("proof\n\u{202e}{}", "雪".repeat(600)));
        t.unread = true;
        state.paste(Page::Compose, "left-right");
        let s = state.active().unwrap();
        s.book.draft.at = 5;
        assert!(!s.handoff(true));
        s.apply(snap.clone());
        assert!(s.handoff(true));
        s.compose(key(KeyCode::Char('2'))).unwrap();
        state.paste(Page::Compose, "check\nthis");
        let s = state.active().unwrap();
        s.compose(ctrl('s')).unwrap();
        assert!(s.book.pending.is_none());
        let area = Rect::new(0, 0, 50, 16);
        let draw = |state: &State| {
            let mut buf = Buffer::empty(area);
            let theme = crate::theme::builtin("terminal").unwrap();
            state.render(Page::Compose, area, &mut buf, &theme);
            buf.content.iter().map(|cell| cell.symbol()).collect::<String>()
        };
        let start = draw(&state);
        for label in [
            "Claude",
            "Reconstructed handoff",
            "Verification T12",
            "proof\\n",
            "^Y confirm",
        ] {
            assert!(start.contains(label), "{label}");
        }
        assert!(!start.contains('\u{202e}'));
        state.paste(Page::Compose, "ignored");
        view::review_key(state.active().unwrap(), area, KeyCode::End);
        assert!(draw(&state).contains(r#"Instruction "check\nthis""#));
        let s = state.active().unwrap();
        let id = s.id;
        let mut changed = snap.clone();
        changed.requests[0].tasks[0].attempt = Some(AttemptId(10));
        s.apply(changed);
        assert!(s.compose(ctrl('y')).is_err());
        assert!(s.book.pending.is_none());
        state.flush().await.unwrap();

        let mut restored = lease.load(id).unwrap();
        assert_eq!(restored.editor().text, "check\nthis");
        assert!(restored.ready().is_none());
        assert_eq!(restored.draft.text, "left-right");
        assert_eq!(restored.draft.at, 5);
        // Reopen with the same source. There is no connected worker in this fixture.
        let (mut state, _rx, _lease, other) = fixture();
        let s = state.active().unwrap();
        restored.history.push(Editor::default());
        s.book = restored;
        s.apply(snap);
        s.compose(ctrl('p')).unwrap();
        s.compose(ctrl('s')).unwrap();
        s.compose(ctrl('y')).unwrap();
        let original = s.book.submit(id, 1).unwrap();
        assert!(
            matches!(&original, Command::FollowUp { source: TaskId(12), worker: Provider::Claude,
            verify: true, text, .. } if text == "check\nthis")
        );
        assert_eq!(s.book.editor().at, 5);
        s.book.editor_mut().insert("middle-").unwrap();
        s.reply(Some(1), Err("lost receipt".into()));
        s.compose(ctrl('r')).unwrap();
        assert!(s.book.ready().is_none());
        s.compose(ctrl('y')).unwrap();
        assert_eq!(s.book.submit(id, 1), Some(original));
        assert!(s.book.saved(1));
        assert_eq!(s.book.history.len(), 1);
        assert_eq!(s.book.editor().text, "left-middle-right");
        assert!(s.book.editor().dispatch.is_none());
        assert!(s.inbox.current().unwrap().needs_you());
        state.flush().await.unwrap();
        std::fs::remove_dir_all(other).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn every_real_destination_needs_confirmation_and_retries_the_saved_route() {
        let (mut state, _rx, lease, dir) = fixture();
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let providers = [('1', Provider::Codex), ('2', Provider::Claude), ('3', Provider::Pi)];
        for (w, worker) in providers {
            for (l, lead) in [('0', None)].into_iter().chain(providers.map(|(k, p)| (k, Some(p)))) {
                let s = state.active().unwrap();
                s.compose(key(KeyCode::F(4))).unwrap();
                s.compose(key(KeyCode::Char(w))).unwrap();
                s.compose(key(KeyCode::Char(l))).unwrap();
                s.compose(key(KeyCode::Char('雪'))).unwrap();
                s.compose(ctrl('s')).unwrap();
                assert!(s.book.pending.is_none());
                state.paste(Page::Compose, "hidden");
                let s = state.active().unwrap();
                s.compose(ctrl('y')).unwrap();
                let n = s.book.ready().unwrap();
                let sent = s.book.submit(s.id, n).unwrap();
                assert!(matches!(&sent, Command::Dispatch { dispatch, text, .. }
                    if *dispatch == Dispatch {lead, worker} && text == "雪"));
                assert!(s.book.draft.dispatch.is_none());
                s.reply(Some(n), Err("timeout".into()));
                s.compose(ctrl('r')).unwrap();
                assert!(s.book.ready().is_none());
                s.compose(ctrl('y')).unwrap();
                assert_eq!(s.book.ready(), Some(n));
                assert_eq!(s.book.submit(s.id, n), Some(sent));
                assert!(s.book.saved(n));
                s.book.recall(true);
                assert_eq!(s.book.editor().dispatch, Some(Dispatch { lead, worker }));
                s.book.recall(false);
            }
        }
        let s = state.active().unwrap();
        let (id, revision) = (s.id, s.book.revision);
        state.flush().await.unwrap();
        let recovered = lease.load(id).unwrap();
        assert!(recovered.pending.as_ref().unwrap().uncertain);
        assert!(recovered.submit(id, revision).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn pending_write_reply_and_detach_keep_the_latest_revision() {
        let (mut state, mut rx, lease, dir) = fixture();
        let id = state.active().unwrap().id;
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        state.paste(Page::Compose, "one");
        let s = state.active().unwrap();
        s.compose(ctrl('s')).unwrap();
        s.written(1, Some(1), Some("no space".into()));
        assert!(!s.sending);
        state.paste(Page::Inbox { back: true }, "ignored");
        state.paste(Page::Compose, "two\r\n雪");
        let s = state.active().unwrap();
        s.compose(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE)).unwrap();
        let Some(Msg::Managed(update)) = rx.recv().await else {
            panic!("missing disk result")
        };
        assert!(matches!(update.0, Change::Written(_, _, Some(1), None)));
        let original = lease.load(id).unwrap().submit(id, 1).unwrap();
        assert_eq!(s.book.submit(id, 1), Some(original.clone()));
        s.sending = true;
        s.reply(Some(1), Err("timeout".into()));
        assert!(s.book.pending.is_some());
        s.compose(ctrl('r')).unwrap();
        assert_eq!(s.book.submit(id, 1), Some(original));
        s.reply(
            Some(1),
            Ok(Reply::Saved {
                request: RequestId(1),
                task: None,
            }),
        );
        assert_eq!(s.notice, "Saved R1 · queued for lead");
        assert_eq!((&*s.book.draft.text, s.book.draft.at), ("two\n雪", 4));
        s.compose(ctrl('s')).unwrap();
        state.reconnect(None);
        state.paste(Page::Compose, "three");
        let s = state.active().unwrap();
        s.written(2, Some(2), None);
        assert!(!s.sending);
        state.active().unwrap().apply(inbox::fixture());
        let s = state.active().unwrap();
        s.reply(
            Some(1),
            Ok(Reply::Saved {
                request: RequestId(1),
                task: None,
            }),
        );
        assert_eq!(s.book.ready(), Some(2));
        s.reply(
            Some(2),
            Ok(Reply::Error {
                message: "queue full".into(),
            }),
        );
        let mut rows = Vec::new();
        state.add_agents(&mut rows);
        assert!(matches!(
            rows[0].target,
            Some(crate::tree::Target::Managed { task: TaskId(12), .. })
        ));
        state.flush().await.unwrap();
        let b = lease.load(id).unwrap();
        assert_eq!(b.rejected(), Some("queue full"));
        assert_eq!(b.pending.unwrap().draft.text, "two\n雪");
        assert_eq!((&*b.draft.text, b.draft.at), ("three", 5));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
