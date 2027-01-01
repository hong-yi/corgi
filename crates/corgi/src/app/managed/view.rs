//! The managed overlay uses the whole window, including on narrow terminals.
//! Detail scrolling and the editor viewport are independent of the selected row.

use super::{Entry, Page, Prompt, Session, State, draft::Editor, inbox::Inbox};
use crate::{theme::Theme, ui};
use corgi_tasks::{Command, Dispatch, Route, TaskState};
use crossterm::event::KeyCode;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, Widget};
use unicode_width::UnicodeWidthChar;

pub(super) fn fits(screen: Rect) -> bool {
    screen.width >= 26 && screen.height >= 11
}

pub(super) fn destination(d: Dispatch) -> String {
    match d.lead {
        Some(lead) => format!("{lead:?} → {:?}", d.worker),
        None => format!("Direct → {:?}", d.worker),
    }
}

fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Keep line breaks and tabs when explicitly copying a report. Raw escape
/// sequences and bidirectional overrides must never reach the terminal.
pub(super) fn safe_text(text: &str) -> String {
    text.replace(|c| unsafe_char(c) && !matches!(c, '\n' | '\t'), "�")
}

pub(super) fn report_key(inbox: &mut Inbox, screen: Rect, key: KeyCode) {
    let Some(text) = inbox.current().and_then(super::inbox::Row::report) else {
        return;
    };
    inbox.scroll = scroll_text(text, screen, 6, inbox.scroll, key);
}

fn handoff_text(inbox: &Inbox, draft: &Editor) -> Option<String> {
    let link = draft.link?;
    let report = inbox.source_report(link)?;
    let kind = if link.verify { "Verification" } else { "Follow-up" };
    Some(format!(
        "{kind} T{}\nReport {report:?}\nInstruction {:?}",
        link.source.0, draft.text
    ))
}

pub(super) fn review_key(s: &mut Session, screen: Rect, key: KeyCode) {
    if let Some(Prompt::Review { retry, scroll }) = s.prompt
        && let Some(draft) = s.review_draft(retry)
        && let Some(text) = handoff_text(&s.inbox, draft)
    {
        s.prompt = Some(Prompt::Review {
            retry,
            scroll: scroll_text(&text, screen, 9, scroll, key),
        });
    }
}

fn scroll_text(text: &str, screen: Rect, reserved: u16, scroll: usize, key: KeyCode) -> usize {
    let outer = ui::centered(screen, 92, 27);
    let page = (outer.height - reserved) as usize;
    let last = wrap(text, outer.width - 2, None).0.len().saturating_sub(page);
    let at = scroll.min(last);
    match key {
        KeyCode::Home => 0,
        KeyCode::End => last,
        KeyCode::Up | KeyCode::Char('k') => at.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => (at + 1).min(last),
        KeyCode::PageUp => at.saturating_sub(page),
        KeyCode::PageDown => (at + page).min(last),
        _ => at,
    }
}

struct Panel<'a> {
    buf: &'a mut Buffer,
    area: Rect,
    theme: &'a Theme,
}

impl Panel<'_> {
    fn line(&mut self, y: u16, text: &str, style: Style) {
        if y < self.area.height {
            let cleaned;
            let text = if text.contains(unsafe_char) {
                cleaned = text.replace(unsafe_char, "�");
                &cleaned
            } else {
                text
            };
            self.buf
                .set_stringn(self.area.x, self.area.y + y, text, self.area.width as usize, style);
        }
    }

    fn normal(&self) -> Style {
        Style::new().fg(self.theme.fg)
    }

    fn hint(&self) -> Style {
        Style::new().fg(self.theme.prefix)
    }

    fn selected(&self) -> Style {
        Style::new()
            .fg(self.theme.accent_fg)
            .bg(self.theme.accent)
            .add_modifier(Modifier::BOLD)
    }

    fn message(&mut self, y: u16, text: &str, max: u16) {
        let (lines, _) = wrap(text, self.area.width, None);
        for (i, text) in lines.iter().take(max as usize).enumerate() {
            self.line(y + i as u16, text, self.normal());
        }
    }

    fn editor(&mut self, e: &Editor, first: u16, height: u16) -> Option<Position> {
        let (lines, (x, y)) = wrap(&e.text, self.area.width, Some(e.at));
        let start = (y + 1).saturating_sub(height as usize);
        for (i, line) in lines.iter().skip(start).take(height as usize).enumerate() {
            self.line(first + i as u16, line, self.normal());
        }
        let pos = Position::new(self.area.x + x, self.area.y + first + (y - start) as u16);
        self.area.contains(pos).then_some(pos)
    }

    fn prompt(&mut self, s: &Session, prompt: Prompt) {
        let h = self.area.height;
        match prompt {
            Prompt::Worker | Prompt::Lead(_) | Prompt::Handoff(_) => {
                let (title, zero) = match prompt {
                    Prompt::Lead(worker) => (format!("Lead for {worker:?} worker"), "0 Direct · no lead"),
                    Prompt::Handoff(link) => (format!("T{} · choose worker", link.source.0), "Reconstructed handoff"),
                    _ => ("Choose worker".into(), "0 Local fake"),
                };
                self.line(0, &title, self.hint());
                for (i, label) in [zero, "1 Codex", "2 Claude", "3 Pi"].iter().enumerate() {
                    self.line(1 + i as u16, label, self.normal());
                }
                self.line(5, "Real · trusted text only", self.hint());
                self.line(6, "No files, tools, writes", self.hint());
                let keys = if matches!(prompt, Prompt::Handoff(_)) {
                    "1–3"
                } else {
                    "0–3"
                };
                self.line(h - 1, &format!("{keys} choose · Esc back"), self.hint());
            }
            Prompt::Review { retry, scroll } => {
                let Some(draft) = s.review_draft(retry) else { return };
                let Some(d) = draft.dispatch else { return };
                let title = if retry {
                    "Retry saved submission?"
                } else {
                    "Send to real providers?"
                };
                self.line(0, title, self.hint());
                self.line(1, &destination(d), self.selected());
                if draft.link.is_some() {
                    let Some(text) = handoff_text(&s.inbox, draft) else {
                        self.line(
                            2,
                            if s.lookup.is_some() {
                                "Loading source…"
                            } else {
                                "Source unavailable"
                            },
                            self.hint(),
                        );
                        self.line(3, "Esc back", self.hint());
                        return;
                    };
                    self.line(2, "Reconstructed handoff", self.hint());
                    self.line(3, "Text only · no resume", self.hint());
                    let lines = wrap(&text, self.area.width, None).0;
                    let page = (h - 6) as usize;
                    let start = scroll.min(lines.len().saturating_sub(page));
                    for (i, l) in lines.iter().skip(start).take(page).enumerate() {
                        self.line(4 + i as u16, l, self.normal());
                    }
                    self.line(
                        h - 2,
                        &format!("↑↓ PgUp/Dn · {}/{}", start + 1, lines.len()),
                        self.hint(),
                    );
                } else {
                    self.line(2, "Trusted text only", self.hint());
                    self.line(3, "No files, tools, writes", self.hint());
                    let scope = if d.lead.is_some() {
                        "Lead → 0–4 worker tasks"
                    } else {
                        "One worker task"
                    };
                    self.line(4, scope, self.normal());
                    self.message(5, &draft.text, h - 6);
                }
                self.line(h - 1, "^Y confirm · Esc back", self.hint());
            }
        }
    }

    fn compose(&mut self, s: &Session) -> Option<Position> {
        if let Some(prompt) = s.prompt {
            self.prompt(s, prompt);
            return None;
        }
        let e = s.book.editor();
        let h = self.area.height;
        let compact = self.area.width < 62;
        let foot = if compact { 3 } else { 2 };
        let heading = if s.book.correction.is_some() {
            "Edit rejected"
        } else {
            "Draft"
        };
        let mut top = 1;
        if let Some(link) = e.link
            && let Some(d) = e.dispatch
        {
            let kind = if link.verify { "Verification" } else { "Follow-up" };
            self.line(0, &format!("{kind} T{}", link.source.0), self.hint());
            self.line(1, &format!("Real · {:?} · F4 worker", d.worker), self.hint());
            self.line(h - 2, "^S review · Tab inbox", self.hint());
            self.line(h - 1, "Esc discard handoff", self.hint());
            return self.editor(e, 2, h - 4);
        }
        if let Some(d) = e.dispatch {
            self.line(0, &format!("Real · {}", destination(d)), self.hint());
            self.line(1, &format!("{heading} · text only · F4 destination"), self.hint());
            top += 1;
        } else {
            self.line(
                0,
                &format!(
                    "{heading} · F2 {:?} · F3 {:?} · Fake · F4 destination",
                    e.route(),
                    e.fake
                ),
                self.hint(),
            );
        }
        if let Some(p) = &s.book.pending {
            let state = if p.rejected.is_some() { "Rejected" } else { "Pending" };
            let target = p.draft.dispatch.map_or_else(|| "Fake".into(), destination);
            self.line(top, &format!("{state} #{} · {target}", p.revision), self.normal());
            top += 1;
        }
        let needs = s.inbox.rows().filter(|r| r.needs_you()).count();
        self.line(
            h - foot - 1,
            &format!("Needs you {needs} · Tab inbox · Esc close"),
            self.hint(),
        );
        if compact {
            self.line(h - 3, "^S submit · F4 route", self.hint());
            self.line(h - 2, "^P/^N history · ^R retry", self.hint());
            self.line(h - 1, "^E edit / discard edits", self.hint());
        } else {
            self.line(h - 2, "Enter newline · ^S submit · ^P/^N history", self.hint());
            self.line(h - 1, "^R retry · ^E edit / discard edits", self.hint());
        }
        self.editor(e, top, (h - foot - 1).saturating_sub(top))
    }

    fn inbox(&mut self, inbox: &Inbox) {
        let h = self.area.height;
        let narrow = self.area.width < 62;
        let footer = if narrow { 3 } else { 2 };
        let Some(selected) = inbox.current() else {
            self.line(0, "No requests yet", self.normal());
            self.line(h - 1, "Tab draft · Esc back", self.hint());
            return;
        };
        if inbox.report_open
            && let Some(text) = selected.report()
        {
            let lines = wrap(text, self.area.width, None).0;
            let page = (h - 3) as usize;
            let start = inbox.scroll.min(lines.len().saturating_sub(page));
            self.line(
                0,
                &format!("{}/{} · {}", start + 1, lines.len(), selected.label()),
                self.hint(),
            );
            for (i, line) in lines.iter().skip(start).take(page).enumerate() {
                self.line(1 + i as u16, line, self.normal());
            }
            let hint = if selected.link(false).is_some() {
                "f follow-up · v verify · ↑↓ PgUp/Dn Home End"
            } else {
                "↑↓ PgUp/Dn Home End"
            };
            self.line(h - 2, hint, self.hint());
            let mark = if selected.command('r').is_some() {
                " · r read"
            } else {
                ""
            };
            self.line(h - 1, &format!("c copy all{mark} · Esc"), self.hint());
            return;
        }
        let room = ((h - footer) / 3).max(1) as usize;
        let at = inbox.rows().position(|r| Some(r.id()) == inbox.selected).unwrap_or(0);
        let start = (at + 1).saturating_sub(room);
        let mut y = 0;
        for row in inbox.rows().skip(start).take(room) {
            let on = row.id() == selected.id();
            let style = if on { self.selected() } else { self.normal() };
            let body = row.linked_text().map_or(row.request.text.as_str(), |(_, body)| body);
            let label = format!("{} · {}", row.label(), body.lines().next().unwrap_or(""));
            self.line(y, &label, style);
            y += 1;
        }
        let mut detail = selected.label();
        if let Some(t) = selected.task {
            if t.provider.is_some() {
                let role = if t.parent.is_none() && selected.request.route == Route::Lead {
                    "Lead"
                } else {
                    "Worker"
                };
                detail.push_str(&format!(
                    " · {role} · text only · R{} {:?}",
                    selected.request.id.0, selected.request.state
                ));
            } else {
                detail.push_str(&format!(" · Fake {:?} {:?}", selected.request.route, t.fake));
            }
            if let Some(a) = t.attempt {
                detail.push_str(&format!(" · A{}", a.0));
            }
            if let Some(addr) = &t.terminal {
                detail.push_str(&format!(" · hc {addr}"));
            }
        }
        if selected.task.is_some_and(|t| t.provider.is_none())
            && let Some(s) = &inbox.snapshot
        {
            detail.push_str(&format!("\nRepo  {}", s.project.root));
        }
        if let Some(t) = selected.task {
            match &t.state {
                TaskState::Blocked { reason, action } => {
                    detail.push_str(&format!("\nReason  {reason}\nAction  {action}"))
                }
                TaskState::Unknown { reason } => detail.push_str(&format!("\nReason  {reason}")),
                _ => {}
            }
            if let Some(report) = &t.report {
                let marker = if t.unread { "unread" } else { "read" };
                detail.push_str(&format!("\nReport ({marker})  {report}"));
            }
        }
        detail.push_str(&format!("\nRequest  {}", selected.request.text));
        let (lines, _) = wrap(&detail, self.area.width, None);
        let available = (h - footer - y) as usize;
        let from = inbox.scroll.min(lines.len().saturating_sub(available));
        for l in lines.iter().skip(from).take(available) {
            self.line(y, l, self.normal());
            y += 1;
        }
        let actions = [
            ('a', "a approve"),
            ('l', "l release"),
            ('r', "r read"),
            ('x', if narrow { "x cancel" } else { "x cancel request" }),
        ]
        .into_iter()
        .filter_map(|(key, label)| selected.command(key).map(|_| label))
        .collect::<Vec<_>>()
        .join(" · ");
        let prompt = match &inbox.confirm {
            Some(Command::Approve { attempt }) => format!("Approve A{}? y yes · Esc no", attempt.0),
            Some(Command::Cancel { request }) => format!("Cancel all R{}? y / Esc", request.0),
            _ if selected.report().is_some() && narrow => format!("↵ view {actions}"),
            _ if selected.report().is_some() && actions.is_empty() => "Enter report".into(),
            _ if selected.report().is_some() => format!("Enter report · {actions}"),
            _ => actions,
        };
        self.line(h - footer, &prompt, self.hint());
        if narrow {
            self.line(h - 2, "↑↓ rows · PgUp/Dn details", self.hint());
            self.line(h - 1, "n needs · Tab draft · Esc back", self.hint());
        } else {
            self.line(
                h - 1,
                "↑↓ rows · PgUp/Dn details · n needs · Tab draft · Esc back",
                self.hint(),
            );
        }
    }
}

/// Wrap by terminal columns and locate the exact insertion boundary, including
/// a final empty line and the cell just past a completely filled row.
fn wrap(text: &str, width: u16, cursor: Option<usize>) -> (Vec<String>, (u16, usize)) {
    let mut lines = vec![String::new()];
    let (mut x, mut pos) = (0, (0, 0));
    for (i, c) in text.char_indices() {
        let w = match c {
            '\t' => 2,
            '\n' => 0,
            _ if unsafe_char(c) => 1,
            _ => c.width().unwrap_or(1) as u16,
        };
        if x + w > width {
            x = 0;
            lines.push(String::new());
        }
        if cursor == Some(i) {
            pos = (x, lines.len() - 1);
        }
        if c == '\n' {
            lines.push(String::new());
            x = 0;
        } else {
            let line = lines.last_mut().unwrap();
            if c == '\t' {
                line.push_str("  ");
            } else {
                line.push(if unsafe_char(c) { '�' } else { c });
            }
            x += w;
        }
    }
    if cursor == Some(text.len()) {
        pos = (x, lines.len() - 1);
    }
    if pos.0 >= width {
        pos = (0, pos.1 + 1);
        if pos.1 == lines.len() {
            lines.push(String::new());
        }
    }
    (lines, pos)
}

impl State {
    pub(in crate::app) fn render(&self, page: Page, screen: Rect, buf: &mut Buffer, t: &Theme) -> Option<Position> {
        let outer = ui::centered(screen, 92, 27);
        let title = match page {
            Page::Compose => "Composer",
            Page::Inbox { .. } => "Inbox",
        };
        let mut title = format!(" {title} · local ");
        if let Entry::Open(id) = self.entry
            && let Some(lease) = &self.lease
        {
            let name = self.sessions.get(&id)?.inbox.snapshot.as_ref()?.project.name.as_str();
            title.push_str(&format!(
                "· P{} · client {} · {} ",
                id.0,
                crate::toast::clean(&lease.name),
                crate::toast::clean(name)
            ));
        }
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(t.border_type())
            .border_style(Style::new().fg(t.prefix))
            .style(Style::new().bg(t.surface).fg(t.fg))
            .title(title.replace(unsafe_char, "�"));
        let area = block.inner(outer);
        Clear.render(outer, buf);
        block.render(outer, buf);
        let mut p = Panel { buf, area, theme: t };
        if !fits(screen) {
            p.line(0, "Resize · Esc back", p.hint());
            return None;
        }
        match &self.entry {
            Entry::Loading => p.line(0, "Opening project… · Esc back", p.normal()),
            Entry::Error(e) => {
                p.message(0, e, area.height - 1);
                p.line(area.height - 1, "Enter retry · Esc back", p.hint());
            }
            Entry::Choose(list) => {
                p.line(0, "Enable managed project", p.hint());
                p.line(
                    1,
                    &format!("Workspace {} · {}", list.binding.workspace, list.binding.name),
                    p.normal(),
                );
                p.message(2, &list.root, 2);
                p.line(4, "n create local fake project · F4 to opt in per draft", p.hint());
                let room = area.height as usize - 7;
                let start = (list.at + 1).saturating_sub(room);
                for (i, item) in list.projects.iter().enumerate().skip(start).take(room) {
                    let style = if list.at == i { p.selected() } else { p.normal() };
                    p.line(
                        5 + (i - start) as u16,
                        &format!("P{} · {}", item.id.0, item.name),
                        style,
                    );
                }
                if !list.projects.is_empty() {
                    p.line(area.height - 2, "↑↓ select · Enter open", p.hint());
                }
                p.line(area.height - 1, "Esc back", p.hint());
            }
            Entry::Open(id) => {
                let s = self.sessions.get(id)?;
                let error = s
                    .disk_error
                    .as_ref()
                    .map(|e| format!("Draft write failed · {e}"))
                    .or_else(|| {
                        s.book
                            .pending
                            .as_ref()
                            .filter(|p| p.uncertain)
                            .map(|_| "Receipt unknown · ^R retry".into())
                    })
                    .or_else(|| s.book.rejected().map(|e| format!("Rejected · {e}")))
                    .or_else(|| s.offline.as_ref().map(|e| format!("Offline · {e}")));
                let style = if error.is_some() {
                    Style::new().fg(t.blocked)
                } else {
                    p.normal()
                };
                if self.prefix {
                    p.line(area.height - 1, "Prefix · detach or change view", p.hint());
                } else {
                    p.line(area.height - 1, error.as_deref().unwrap_or(&s.notice), style);
                }
                p.area.height -= 1;
                match page {
                    Page::Compose => return p.compose(s),
                    Page::Inbox { .. } => p.inbox(&s.inbox),
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sibling_outcomes_keep_full_report_and_cancel_targets_entire_request() {
        use corgi_tasks::{AttemptId, Provider, RequestId, TaskId};
        let mut snap = super::super::inbox::fixture();
        let req = &mut snap.requests[0];
        req.route = Route::Lead;
        let lead = &mut req.tasks[0];
        lead.provider = Some(Provider::Codex);
        lead.state = TaskState::Succeeded;
        lead.report = Some("plan".into());
        lead.unread = true;
        for n in 1..=4 {
            let mut child = req.tasks[0].clone();
            child.id = TaskId(12 + n);
            child.parent = Some(TaskId(12));
            child.provider = Some(Provider::Pi);
            child.attempt = Some(AttemptId(9 + n));
            child.terminal = Some(format!("t{n}"));
            child.state = TaskState::Running;
            child.report = None;
            child.unread = false;
            req.tasks.push(child);
        }
        let failed = &mut req.tasks[1];
        failed.state = TaskState::Failed;
        failed.unread = true;
        failed.report = Some(format!("\x1b]52;c;abc\x07\u{202e}\n{}last line", "雪\n".repeat(900)));
        let mut inbox = Inbox::default();
        inbox.apply(snap.clone());
        assert_eq!(inbox.rows().count(), 5);
        inbox.next_attention();
        let area = Rect::new(0, 0, 90, 24);
        let theme = crate::theme::builtin("terminal").unwrap();
        let draw = |inbox: &Inbox| {
            let mut buf = Buffer::empty(area);
            Panel {
                buf: &mut buf,
                area,
                theme: &theme,
            }
            .inbox(inbox);
            buf.content.iter().map(|cell| cell.symbol()).collect::<String>()
        };
        let text = draw(&inbox);
        for label in [
            "T12 Succeeded · Codex",
            "↳ T12 · T13 Failed · Pi · unread",
            "T16 Running",
            "hc t1",
        ] {
            assert!(text.contains(label), "{label}");
        }
        assert!(!text.contains(unsafe_char));
        let report = safe_text(inbox.current().unwrap().report().unwrap());
        assert!(report.ends_with("last line"));
        assert!(!report.contains(['\x1b', '\x07', '\u{202e}']));
        inbox.report_open = true;
        let screen = Rect::new(0, 0, 92, 27);
        report_key(&mut inbox, screen, KeyCode::End);
        snap.requests[0].tasks[2].state = TaskState::Cancelled;
        inbox.apply(snap);
        assert!(inbox.report_open && draw(&inbox).contains("last line"));
        assert_eq!(inbox.action('r'), Some(Command::MarkRead { attempt: AttemptId(10) }));
        inbox.step(1);
        assert!(!inbox.report_open);
        assert!(inbox.action('x').is_none());
        assert!(draw(&inbox).contains("Cancel all R2?"));
        assert_eq!(inbox.action('y'), Some(Command::Cancel { request: RequestId(2) }));
    }

    #[test]
    fn narrow_and_wide_dialogs_keep_cursor_and_action_visible() {
        let t = crate::theme::builtin("terminal").unwrap();
        for width in [32, 80] {
            let area = Rect::new(0, 0, width, 22);
            let mut buf = Buffer::empty(area);
            let mut p = Panel {
                buf: &mut buf,
                area,
                theme: &t,
            };
            let mut editor = Editor::default();
            editor.insert("a\n雪").unwrap();
            assert_eq!(p.editor(&editor, 1, 4), Some(Position::new(2, 2)));
            let mut inbox = Inbox::default();
            inbox.apply(super::super::inbox::fixture());
            p.inbox(&inbox);
            let text = buf.content.iter().map(|cell| cell.symbol()).collect::<String>();
            for part in [
                "T12 Blocked",
                "A9",
                "/shop",
                "permission",
                "finish fake review",
                "a approve",
            ] {
                assert!(text.contains(part), "{part}: {text}");
            }
        }
        assert_eq!(wrap("abcd", 4, Some(4)).1, (0, 1));
    }
}
