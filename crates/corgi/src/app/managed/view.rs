//! The managed overlay uses the whole window, including on narrow terminals.
//! Detail scrolling and the editor viewport are independent of the selected row.

use super::{Entry, Page, Session, State, draft::Editor, inbox::Inbox};
use crate::{theme::Theme, ui};
use corgi_tasks::{Command, TaskState};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, Widget};
use unicode_width::UnicodeWidthChar;

pub(super) fn fits(screen: Rect) -> bool {
    screen.width >= 26 && screen.height >= 11
}

struct Panel<'a> {
    buf: &'a mut Buffer,
    area: Rect,
    theme: &'a Theme,
}

impl Panel<'_> {
    fn line(&mut self, y: u16, text: &str, style: Style) {
        if y < self.area.height {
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

    fn compose(&mut self, s: &Session) -> Option<Position> {
        let e = s.book.editor();
        let h = self.area.height;
        let compact = self.area.width < 62;
        let foot = if compact { 3 } else { 2 };
        let heading = if s.book.correction.is_some() {
            "Edit rejected"
        } else {
            "Draft"
        };
        self.line(
            0,
            &format!("{heading} · F2 {:?} · F3 {:?}", e.route(), e.fake),
            self.hint(),
        );
        let mut top = 1;
        if let Some(p) = &s.book.pending {
            let state = if p.rejected.is_some() { "Rejected" } else { "Pending" };
            self.line(
                top,
                &format!("{state} #{} · {}", p.revision, crate::toast::clean(&p.draft.text)),
                self.normal(),
            );
            top += 1;
        }
        let needs = s.inbox.rows().filter(|r| r.needs_you()).count();
        self.line(
            h - foot - 1,
            &format!("Needs you {needs} · Tab inbox · Esc close"),
            self.hint(),
        );
        if compact {
            self.line(h - 3, "Enter newline · ^S submit", self.hint());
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
        let room = ((h - footer) / 3).max(1) as usize;
        let at = inbox.rows().position(|r| Some(r.id()) == inbox.selected).unwrap_or(0);
        let start = (at + 1).saturating_sub(room);
        let mut y = 0;
        for row in inbox.rows().skip(start).take(room) {
            let on = row.id() == selected.id();
            let style = if on { self.selected() } else { self.normal() };
            let label = format!("{} · {}", row.label(), row.request.text.lines().next().unwrap_or(""));
            self.line(y, &label, style);
            y += 1;
        }
        let mut detail = selected.label();
        detail.push_str(&format!(" · Fake {:?} ", selected.request.route));
        if let Some(t) = selected.task {
            detail.push_str(&format!("{:?}", t.fake));
            if let Some(a) = t.attempt {
                detail.push_str(&format!(" · A{}", a.0));
            }
        }
        if let Some(s) = &inbox.snapshot {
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
            ('x', "x cancel"),
        ]
        .into_iter()
        .filter_map(|(key, label)| selected.command(key).map(|_| label))
        .collect::<Vec<_>>()
        .join(" · ");
        let prompt = match &inbox.confirm {
            Some(Command::Approve { attempt }) => format!("Approve A{}? y yes · Esc no", attempt.0),
            Some(Command::Cancel { request }) => format!("Cancel R{}? y yes · Esc no", request.0),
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
                line.push(if c.is_control() { '�' } else { c });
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
        let mut title = format!(" {title} · local fake only ");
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
            .title(title);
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
                p.line(4, "n create local fake project", p.hint());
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
                    .or_else(|| s.retry.as_ref().map(|e| format!("Receipt unknown · ^R retry · {e}")))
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
