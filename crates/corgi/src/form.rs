//! Modal forms (the New Workspace / New Window dialogs, …): fields, editing, focus,
//! validation messages, drawing. Pure: the app reads the folders a path field lists.
//!
//! Keys: Tab / S-Tab (or ↓ / ↑) move between fields, Enter submits, Esc cancels. Text and
//! path fields edit emacs-style (C-a C-e C-b C-f C-d C-k C-u C-w, arrows, Home/End). Typing in
//! a path field lists the folders that match (`crate::folders`): while there are some, ↓ / ↑
//! choose one, Tab fills it in (and moves on when none is chosen), and Esc closes the list.
//! Selects take ← / → (or Space); toggles Space.

mod field;
pub use field::{Field, Kind};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Widget};
use unicode_width::UnicodeWidthStr;

use crate::folders::Folders;
use crate::theme::Theme;

#[derive(Clone, Debug)]
pub struct Form {
    pub title: String,
    pub fields: Vec<Field>,
    pub focus: usize,
    /// What's wrong, after a submit that didn't validate.
    pub error: Option<String>,
    /// What Enter does, for the footer ("create").
    pub action: String,
    /// Where each field's row landed, for the mouse.
    pub hits: Vec<(Rect, usize)>,
    /// Lines above the fields; `true` for a warning.
    pub message: Vec<(String, bool)>,
    /// Under the focused path field: the folders that match what's typed.
    pub folders: Folders,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Cancel,
    Submit,
}

impl Form {
    pub fn new(title: &str, action: &str, fields: Vec<Field>) -> Form {
        Form {
            title: title.into(),
            fields,
            focus: 0,
            error: None,
            action: action.into(),
            hits: Vec::new(),
            message: Vec::new(),
            folders: Folders::default(),
        }
    }

    /// A question with no fields: Enter (or `y`) goes ahead, Esc (or `n`) doesn't.
    pub fn confirm(title: &str, action: &str, message: Vec<(String, bool)>) -> Form {
        Form {
            message,
            ..Form::new(title, action, Vec::new())
        }
    }

    pub fn get(&self, key: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.key == key)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Field> {
        self.fields.iter_mut().find(|f| f.key == key)
    }

    /// A field's value (`""` if there's no such field).
    pub fn value(&self, key: &str) -> String {
        self.get(key).map(Field::value).unwrap_or_default()
    }

    /// Show or hide a field (hiding the focused one moves the focus on).
    pub fn show(&mut self, key: &str, shown: bool) {
        if let Some(f) = self.get_mut(key) {
            f.hidden = !shown;
        }
        if self.fields.get(self.focus).is_some_and(|f| f.hidden) {
            self.step(1);
        }
    }

    fn step(&mut self, by: isize) {
        self.folders.close();
        let n = self.fields.len() as isize;
        for _ in 0..n {
            self.focus = (self.focus as isize + by).rem_euclid(n) as usize;
            if !self.fields[self.focus].hidden {
                break;
            }
        }
    }

    /// Put the chosen folder in the field, and list what's in it. False if none is chosen.
    fn fill(&mut self, home: &str) -> bool {
        let Some(f) = self.fields.get_mut(self.focus) else {
            return false;
        };
        let Some(text) = self.folders.filled(&f.text) else {
            return false;
        };
        f.cursor = text.chars().count();
        f.text = text;
        self.error = None;
        self.folders.typed(&f.text, home);
        true
    }

    /// `home` is what `~` stands for in a path field.
    pub fn key(&mut self, k: &KeyEvent, home: &str) -> Outcome {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let Some(f) = self.fields.get_mut(self.focus) else {
            return match k.code {
                KeyCode::Enter | KeyCode::Char('y' | 'Y') if !ctrl => Outcome::Submit,
                KeyCode::Esc | KeyCode::Char('n' | 'N' | 'q') if !ctrl => Outcome::Cancel,
                KeyCode::Char('c' | 'g') if ctrl => Outcome::Cancel,
                _ => Outcome::Stay,
            };
        };
        match k.code {
            KeyCode::Esc if self.folders.open() => self.folders.close(),
            KeyCode::Esc => return Outcome::Cancel,
            KeyCode::Char('c' | 'g') if ctrl => return Outcome::Cancel,
            // What's in the field, never what's only chosen in the list.
            KeyCode::Enter => {
                self.folders.close();
                return Outcome::Submit;
            }
            KeyCode::Tab => {
                if !self.fill(home) {
                    self.step(1);
                }
            }
            KeyCode::Down if self.folders.open() => self.folders.down(),
            KeyCode::Up if self.folders.open() => self.folders.up(),
            KeyCode::BackTab | KeyCode::Up => self.step(-1),
            KeyCode::Char('p') if ctrl => self.step(-1),
            KeyCode::Down => self.step(1),
            KeyCode::Char('n') if ctrl => self.step(1),
            _ => match &mut f.kind {
                Kind::Select { options, at } => match k.code {
                    KeyCode::Left => *at = (*at + options.len().max(1) - 1) % options.len().max(1),
                    KeyCode::Right | KeyCode::Char(' ') => *at = (*at + 1) % options.len().max(1),
                    _ => {}
                },
                Kind::Toggle(on) => {
                    if matches!(k.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right) {
                        *on = !*on;
                    }
                }
                Kind::Text | Kind::Path { .. } => {
                    let before = f.text.clone();
                    if f.edit(k) {
                        self.error = None;
                    }
                    if f.kind == (Kind::Path { local: true }) && f.text != before {
                        self.folders.typed(&f.text, home);
                    }
                }
            },
        }
        Outcome::Stay
    }

    /// A paste, into the focused field if it takes text; anything else ignores it.
    pub fn paste(&mut self, text: &str, home: &str) {
        let Some(f) = self.fields.get_mut(self.focus) else {
            return;
        };
        if f.paste(text) {
            self.error = None;
            if f.kind == (Kind::Path { local: true }) {
                self.folders.typed(&f.text, home);
            }
        }
    }

    /// A click: fill in the listed folder under it, or focus the field. True if it hit one.
    pub fn click(&mut self, x: u16, y: u16, home: &str) -> bool {
        let at = ratatui::layout::Position::new(x, y);
        if self.folders.click(at) {
            return self.fill(home);
        }
        match self.hits.iter().find(|(r, _)| r.contains(at)) {
            Some(&(_, i)) => {
                if self.focus != i {
                    self.folders.close();
                }
                self.focus = i;
                if let Some(Kind::Toggle(on)) = self.fields.get_mut(i).map(|f| &mut f.kind) {
                    *on = !*on;
                }
                true
            }
            None => false,
        }
    }

    /// Draw centred in `area`, over a dimmed background. Returns where the text cursor goes.
    pub fn render(&mut self, area: Rect, buf: &mut Buffer, t: &Theme) -> Option<(u16, u16)> {
        // Everything behind the dialog steps back.
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                if let Some(c) = buf.cell_mut((x, y)) {
                    c.modifier.insert(Modifier::DIM);
                }
            }
        }
        let label_w = self.fields.iter().map(|f| f.label.width()).max().unwrap_or(4) as u16;
        // Wide enough for its longest message line (within the screen), else up to 72.
        let longest = self.message.iter().map(|(l, _)| l.width()).max().unwrap_or(0) as u16 + 6;
        let w = area
            .width
            .saturating_sub(4)
            .clamp(30, 72)
            .max(longest.min(area.width.saturating_sub(4)));
        let shown = self.fields.iter().filter(|f| !f.hidden).count() as u16;
        // Border, a gap, the fields, a gap, the error, the footer.
        let message = self.message.len() as u16 + u16::from(!self.message.is_empty() && !self.fields.is_empty());
        let h = (message + shown + 2 + 1 + u16::from(self.error.is_some()) + 2).min(area.height);
        let mut rect = crate::ui::centered(area, w, h);
        // The list of folders makes the dialog longer, always by as much: its top stays where it
        // is (unless the screen ends), and nothing moves while the list changes. On a screen too
        // short for both, the list goes before the fields after it.
        let mut list_h = 0;
        if self.folders.shown() {
            list_h = (area.height - h).clamp(3, crate::folders::ROWS);
            rect.height = (h + list_h).min(area.height);
            rect.y = rect.y.min(area.bottom() - rect.height);
        }
        Clear.render(rect, buf);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(t.border_type())
            .border_style(Style::new().fg(t.prefix))
            .style(Style::new().bg(t.surface).fg(t.fg))
            .title(Line::from(vec![
                Span::raw(" "),
                Span::styled(
                    self.title.clone(),
                    Style::new().fg(t.prefix).add_modifier(Modifier::BOLD),
                ),
                Span::raw(" "),
            ]));
        let inner = block.inner(rect);
        block.render(rect, buf);
        if inner.height == 0 || inner.width < label_w + 6 {
            return None;
        }
        self.hits.clear();
        // The footer has the last row.
        let bottom = inner.bottom() - 1;
        let mut cursor = None;
        let mut y = inner.y + 1;
        for (line, warn) in &self.message {
            if y >= inner.bottom() {
                break;
            }
            let style = if *warn {
                Style::new().fg(t.blocked).bg(t.surface).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(t.fg).bg(t.surface)
            };
            buf.set_stringn(inner.x + 2, y, line, inner.width.saturating_sub(4) as usize, style);
            y += 1;
        }
        if !self.message.is_empty() && !self.fields.is_empty() {
            y += 1;
        }
        let vx = inner.x + 2 + label_w + 2;
        let vw = inner.right().saturating_sub(vx + 2);
        for (i, f) in self.fields.iter().enumerate() {
            if f.hidden {
                continue;
            }
            if y >= bottom {
                break;
            }
            let focused = i == self.focus;
            let row = Rect::new(inner.x, y, inner.width, 1);
            self.hits.push((row, i));
            let label = Style::new().fg(if focused { t.prefix } else { t.muted });
            let label = if focused {
                label.add_modifier(Modifier::BOLD)
            } else {
                label
            };
            buf.set_stringn(
                inner.x + 2,
                y,
                format!("{:>w$}", f.label, w = label_w as usize),
                label_w as usize,
                label,
            );
            let field_bg = if focused { t.accent } else { t.border };
            let field = Style::new().bg(field_bg).fg(if focused { t.accent_fg } else { t.fg });
            let value_rect = Rect::new(vx, y, vw, 1);
            buf.set_style(value_rect, field);
            match &f.kind {
                Kind::Text | Kind::Path { .. } => {
                    let shown_w = vw.saturating_sub(2) as usize;
                    // Keep the cursor in view: scroll the text left when it's long.
                    let chars: Vec<char> = f.text.chars().collect();
                    let start = f.cursor.saturating_sub(shown_w.saturating_sub(1));
                    let visible: String = chars[start.min(chars.len())..].iter().collect();
                    if f.text.is_empty() && !f.placeholder.is_empty() {
                        buf.set_stringn(
                            vx + 1,
                            y,
                            &f.placeholder,
                            shown_w,
                            field.add_modifier(Modifier::DIM | Modifier::ITALIC),
                        );
                    } else {
                        buf.set_stringn(vx + 1, y, &visible, shown_w, field);
                    }
                    if focused {
                        let before: String = chars[start.min(chars.len())..f.cursor.min(chars.len())]
                            .iter()
                            .collect();
                        cursor = Some((vx + 1 + (before.width() as u16).min(shown_w as u16), y));
                    }
                }
                Kind::Select { options, at } => {
                    let label = options.get(*at).map(|o| o.1.as_str()).unwrap_or("");
                    let arrows = if options.len() > 1 {
                        ("‹ ", " ›")
                    } else {
                        ("  ", "  ")
                    };
                    let s = format!("{}{label}{}", arrows.0, arrows.1);
                    buf.set_stringn(vx, y, s, vw as usize, field);
                }
                Kind::Toggle(on) => {
                    let s = if *on { " [x] yes" } else { " [ ] no" };
                    buf.set_stringn(vx, y, s, vw as usize, field);
                }
            }
            y += 1;
            if focused && self.folders.shown() {
                let list = Rect::new(vx, y, vw, list_h.min(bottom.saturating_sub(y)));
                self.folders.render(list, buf, t);
                y += list.height;
            }
        }
        y += 1;
        if let Some(e) = &self.error
            && y < bottom
        {
            buf.set_stringn(
                inner.x + 2,
                y,
                format!("✗ {e}"),
                inner.width.saturating_sub(4) as usize,
                Style::new().fg(t.blocked).bg(t.surface).add_modifier(Modifier::BOLD),
            );
        }
        let footer = if self.fields.is_empty() {
            format!("Enter or y: {} · Esc or n: cancel", self.action)
        } else if self.folders.open() {
            let tab = if self.folders.chosen().is_some() {
                "Tab fill in"
            } else {
                "Tab next"
            };
            // What Esc does stays readable when it's narrow: the rest goes first.
            [
                format!("↑↓ choose · {tab} · Enter {} · Esc close list", self.action),
                format!("{tab} · Enter {} · Esc close list", self.action),
            ]
            .into_iter()
            .find(|s| s.width() <= inner.width as usize)
            .unwrap_or_else(|| format!("{tab} · Esc close list"))
        } else if self.fields.len() == 1 {
            format!("Enter {} · Esc cancel", self.action)
        } else {
            format!("Tab next · Enter {} · Esc cancel", self.action)
        };
        let fw = (footer.width() as u16).min(inner.width);
        buf.set_stringn(
            inner.x + (inner.width - fw) / 2,
            inner.bottom() - 1,
            &footer,
            fw as usize,
            Style::new().fg(t.muted).bg(t.surface),
        );
        cursor
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }
    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }
    fn typ(f: &mut Form, s: &str) {
        for c in s.chars() {
            f.key(&key(KeyCode::Char(c)), "/home");
        }
    }

    fn form() -> Form {
        Form::new(
            "New Window",
            "create",
            vec![
                Field::text("name", "Name", "", "auto"),
                Field::select(
                    "prog",
                    "Program",
                    vec![("".into(), "shell".into()), ("claude".into(), "claude".into())],
                    0,
                ),
                Field::toggle("wt", "Worktree", false),
            ],
        )
    }

    #[test]
    fn editing_emacs_style() {
        let mut f = form();
        typ(&mut f, "hello world");
        assert_eq!(f.value("name"), "hello world");
        f.key(&ctrl('w'), "/home");
        assert_eq!(f.value("name"), "hello ");
        f.key(&ctrl('a'), "/home");
        typ(&mut f, ">");
        f.key(&ctrl('e'), "/home");
        typ(&mut f, "x");
        assert_eq!(f.value("name"), ">hello x");
        f.key(&key(KeyCode::Left), "/home");
        f.key(&key(KeyCode::Left), "/home");
        f.key(&ctrl('k'), "/home");
        assert_eq!(f.value("name"), ">hello");
        f.key(&ctrl('u'), "/home");
        assert_eq!(f.value("name"), "");
        typ(&mut f, "é—x");
        f.key(&key(KeyCode::Backspace), "/home");
        assert_eq!(f.value("name"), "é—", "by characters, not bytes");
    }

    #[test]
    fn moving_selecting_toggling_submitting() {
        let mut f = form();
        assert_eq!(f.key(&key(KeyCode::Tab), "/home"), Outcome::Stay);
        assert_eq!(f.focus, 1);
        f.key(&key(KeyCode::Right), "/home");
        assert_eq!(f.value("prog"), "claude");
        f.key(&key(KeyCode::Right), "/home");
        assert_eq!(f.value("prog"), "", "wraps");
        f.key(&key(KeyCode::Down), "/home");
        f.key(&key(KeyCode::Char(' ')), "/home");
        assert_eq!(f.value("wt"), "true");
        f.key(&key(KeyCode::Tab), "/home");
        assert_eq!(f.focus, 0, "wraps to the first");
        f.key(&key(KeyCode::BackTab), "/home");
        assert_eq!(f.focus, 2);
        assert_eq!(f.key(&key(KeyCode::Enter), "/home"), Outcome::Submit);
        assert_eq!(f.key(&key(KeyCode::Esc), "/home"), Outcome::Cancel);
    }

    /// A key in a form whose folders are `disk`: (folder, what's in it).
    fn press(f: &mut Form, k: KeyEvent, disk: &[(&str, &[&str])]) -> Outcome {
        let out = f.key(&k, "/home");
        read(f, disk);
        out
    }
    fn read(f: &mut Form, disk: &[(&str, &[&str])]) {
        if let Some(dir) = f.folders.wants() {
            let names = disk.iter().find(|(d, _)| *d == dir).ok_or("no such folder");
            f.folders
                .arrived(&dir, names.map(|(_, n)| n.iter().map(|n| n.to_string()).collect()));
        }
    }
    fn typ_on(f: &mut Form, s: &str, disk: &[(&str, &[&str])]) {
        for c in s.chars() {
            press(f, key(KeyCode::Char(c)), disk);
        }
    }

    const DISK: &[(&str, &[&str])] = &[
        ("/home/", &["notes", "work"]),
        ("/home/work/", &["cookbook", "core-tools", "Corgi"]),
        ("/home/work/Corgi/", &["crates", "docs"]),
        ("/home/work/cookbook/", &[]),
    ];

    /// The fields of New Workspace, with Worktree on.
    fn new_workspace(folder: &str) -> Form {
        let one = |l: &str| vec![(String::new(), l.to_string())];
        Form::new(
            "New Workspace",
            "create",
            vec![
                Field::path("folder", "Folder", folder, true),
                Field::text("name", "Name", "", "the folder's name"),
                Field::select("machine", "Machine", one("this machine"), 0),
                Field::select("program", "Program", one("shell"), 0),
                Field::toggle("worktree", "Worktree", true),
                Field::text("branch", "Branch", "", "a new one: worktree/…"),
                Field::path("path", "Path", "", true),
            ],
        )
    }

    fn screen(f: &mut Form, w: u16, h: u16) -> Vec<String> {
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        f.render(area, &mut buf, &crate::theme::builtin("terminal").unwrap());
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect()
    }

    #[test]
    fn typing_a_folder_lists_and_tab_fills_in() {
        let mut f = new_workspace("~");
        assert!(!f.folders.shown(), "closed until something's typed");
        typ_on(&mut f, "/work/CO", DISK);
        assert_eq!(f.folders.chosen(), Some("cookbook"), "whatever the case");
        press(&mut f, key(KeyCode::Down), DISK);
        press(&mut f, key(KeyCode::Down), DISK);
        assert_eq!((f.focus, f.folders.chosen()), (0, Some("Corgi")), "↓ stays in the list");
        f.error = Some("~/work/CO isn't a folder here".into());
        press(&mut f, key(KeyCode::Tab), DISK);
        assert_eq!(f.value("folder"), "~/work/Corgi/");
        assert_eq!(f.error, None);
        // On into it: what's inside, with none chosen yet, so another Tab is done here.
        assert!(f.folders.open() && f.folders.chosen().is_none());
        press(&mut f, key(KeyCode::Down), DISK);
        assert_eq!(f.folders.chosen(), Some("crates"));
        press(&mut f, key(KeyCode::Up), DISK);
        press(&mut f, key(KeyCode::Tab), DISK);
        assert_eq!((f.focus, f.folders.shown()), (1, false), "the next field");
        assert_eq!(f.value("folder"), "~/work/Corgi/");
    }

    #[test]
    fn enter_submits_what_is_typed_not_what_is_chosen() {
        let mut f = new_workspace("");
        typ_on(&mut f, "~/work/c", DISK);
        press(&mut f, key(KeyCode::Down), DISK);
        assert_eq!(f.folders.chosen(), Some("core-tools"));
        assert_eq!(press(&mut f, key(KeyCode::Enter), DISK), Outcome::Submit);
        assert_eq!(f.value("folder"), "~/work/c");
        assert!(!f.folders.shown());
    }

    #[test]
    fn leaving_a_folder_field() {
        // Untouched, Tab, Enter and the arrows are as quick as in any field.
        let mut f = new_workspace("~/work");
        press(&mut f, key(KeyCode::Tab), DISK);
        assert_eq!((f.focus, f.value("folder").as_str()), (1, "~/work"));
        f.focus = 0;
        press(&mut f, key(KeyCode::Down), DISK);
        assert_eq!(f.focus, 1);
        // With the list open: S-Tab and C-p back, C-n on; what's typed stays as it is.
        for (k, to) in [(key(KeyCode::BackTab), 6), (ctrl('p'), 6), (ctrl('n'), 1)] {
            let mut f = new_workspace("");
            typ_on(&mut f, "~/work/c", DISK);
            press(&mut f, k, DISK);
            assert_eq!((f.focus, f.folders.shown()), (to, false), "{k:?}");
            assert_eq!(f.value("folder"), "~/work/c");
        }
        // Esc closes the list, then the dialog; C-c closes the dialog at once.
        let mut f = new_workspace("");
        typ_on(&mut f, "~/work/c", DISK);
        assert_eq!(press(&mut f, ctrl('c'), DISK), Outcome::Cancel);
        assert_eq!(press(&mut f, key(KeyCode::Esc), DISK), Outcome::Stay);
        assert!(!f.folders.shown());
        assert_eq!(press(&mut f, key(KeyCode::Esc), DISK), Outcome::Cancel);
        // Nothing to choose from: Esc, Tab and ↓ do what they do without a list.
        for (k, out, to) in [
            (KeyCode::Esc, Outcome::Cancel, 0),
            (KeyCode::Tab, Outcome::Stay, 1),
            (KeyCode::Down, Outcome::Stay, 1),
        ] {
            let mut f = new_workspace("");
            typ_on(&mut f, "~/zz", DISK);
            assert_eq!(press(&mut f, key(k), DISK), out);
            assert_eq!(f.focus, to);
        }
    }

    #[test]
    fn no_list_for_another_machines_folder() {
        let mut f = Form::new("x", "go", vec![Field::path("dir", "Folder", "", false)]);
        typ_on(&mut f, "/", DISK);
        assert!(!f.folders.shown() && f.folders.wants().is_none());
        assert_eq!(f.value("dir"), "/");
    }

    #[test]
    fn the_list_makes_the_dialog_longer_once() {
        let mut f = new_workspace("~");
        for k in ["worktree", "branch", "path"] {
            f.show(k, k == "worktree");
        }
        let edges = |s: &[String]| {
            let at = |c: &str| s.iter().position(|l| l.contains(c)).unwrap();
            (at("New Workspace"), at("Esc"))
        };
        let closed = edges(&screen(&mut f, 80, 24));
        typ_on(&mut f, "/work/c", DISK);
        let s = screen(&mut f, 80, 24);
        let open = edges(&s);
        assert_eq!(open, (closed.0, closed.1 + 6), "the same top\n{}", s.join("\n"));
        let at = |c: &str| s.iter().position(|l| l.contains(c)).unwrap();
        assert!(at("~/work/c") + 1 == at("> cookbook/") && at("Corgi/") < at("Name"));
        assert!(
            s[open.1 - 1..]
                .iter()
                .any(|l| l.contains("Tab fill in · Enter create · Esc close list")),
            "{}",
            s.join("\n")
        );
        // Fewer matches, none, another folder: the same size, in the same place.
        for more in ["o", "r", "x", "/"] {
            typ_on(&mut f, more, DISK);
            assert_eq!(edges(&screen(&mut f, 80, 24)), open, "{}", f.value("folder"));
        }
    }

    #[test]
    fn the_list_on_small_screens() {
        let wide = "아주아주아주아주긴이름의폴더";
        let many: Vec<String> = (0..40)
            .map(|i| format!("folder-{i:02}-with-quite-a-long-name"))
            .collect();
        let mut names: Vec<&str> = vec![wide];
        names.extend(many.iter().map(String::as_str));
        let disk: &[(&str, &[&str])] = &[("/d/", &names)];
        // All seven fields, on 80x24, narrow, and too short for the fields and the list both.
        for (w, h, rows) in [(80, 24, 5), (40, 20, 5), (34, 14, 2), (80, 10, 2)] {
            let mut f = new_workspace("");
            typ_on(&mut f, "/d/", disk);
            press(&mut f, key(KeyCode::Down), disk);
            let s = screen(&mut f, w, h);
            let all = s.join("\n");
            assert!(s.iter().any(|l| l.contains("> 아")), "{all}");
            assert_eq!(s.iter().filter(|l| l.contains("folder-")).count(), rows - 1, "{all}");
            assert!(all.contains(&format!("… {} more", 41 - rows)), "{all}");
            assert!(all.contains("Tab fill in") && all.contains("Esc close list"), "{all}");
            // The last field of all, where there's room for it.
            assert_eq!(all.contains("Path"), h >= 14, "{all}");
        }
    }

    #[test]
    fn a_click_fills_in_a_listed_folder() {
        let mut f = new_workspace("");
        typ_on(&mut f, "~/work/co", DISK);
        let s = screen(&mut f, 80, 24);
        let y = s.iter().position(|l| l.contains("Corgi/")).unwrap() as u16;
        assert!(f.click(40, y, "/home"));
        read(&mut f, DISK);
        assert_eq!((f.focus, f.value("folder").as_str()), (0, "~/work/Corgi/"));
        assert!(f.folders.open(), "and on into it");
        let s = screen(&mut f, 80, 24);
        let y = s.iter().position(|l| l.contains("Name")).unwrap() as u16;
        assert!(f.click(40, y, "/home"));
        assert_eq!((f.focus, f.folders.shown()), (1, false));
    }

    #[test]
    fn a_paste_goes_in_at_the_cursor() {
        let mut f = form();
        typ(&mut f, "ab");
        f.key(&key(KeyCode::Left), "/home");
        f.error = Some("a name is needed".into());
        f.paste("é \x1b\tx \r\nsecond\r", "/home");
        assert_eq!(
            f.value("name"),
            "aé x b",
            "one line, spaces and all, no control characters"
        );
        assert_eq!(f.error, None);
        typ(&mut f, "|");
        assert_eq!(f.value("name"), "aé x |b", "the cursor is after it");
        f.paste("1\r2", "/home");
        assert_eq!(f.value("name"), "aé x |1b", "a bare CR ends a line");
        // Nothing to put in: nothing changes, the error neither.
        f.error = Some("e".into());
        for empty in ["", "\n", "\x07"] {
            f.paste(empty, "/home");
        }
        assert_eq!((f.value("name").as_str(), f.error.as_deref()), ("aé x |1b", Some("e")));
        // Other kinds of fields, and a question, ignore it.
        for (at, name) in [(1, "prog"), (2, "wt")] {
            f.focus = at;
            let before = f.value(name);
            f.paste(" y", "/home");
            assert_eq!((f.value(name), f.fields[at].text.as_str()), (before, ""));
        }
        let mut q = Form::confirm("Close Pane", "close", Vec::new());
        q.paste("y\r", "/home");
        assert!(q.fields.is_empty() && !q.folders.shown());
    }

    #[test]
    fn a_pasted_folder_is_listed() {
        for text in ["~/work/CO", "  ~/work/CO ", "\r\n\t~/work/CO \r\n/other\n"] {
            let mut f = new_workspace("");
            f.paste(text, "/home");
            read(&mut f, DISK);
            assert_eq!(f.value("folder"), "~/work/CO", "{text:?}");
            assert_eq!(f.folders.chosen(), Some("cookbook"));
        }
        // On from what's there, and with spaces inside it.
        let mut f = new_workspace("~/work/");
        f.paste("my notes\n", "/home");
        assert_eq!(f.value("folder"), "~/work/my notes");
        // Another machine's: nothing to list.
        let mut f = Form::new("x", "go", vec![Field::path("dir", "Folder", "", false)]);
        f.paste(" /srv \n", "/home");
        assert_eq!((f.value("dir").as_str(), f.folders.shown()), ("/srv", false));
    }

    #[test]
    fn hidden_fields_are_skipped() {
        let mut f = form();
        f.show("prog", false);
        f.key(&key(KeyCode::Tab), "/");
        assert_eq!(f.focus, 2, "over the hidden one");
        f.focus = 1;
        f.show("prog", false);
        assert_eq!(f.focus, 2, "hiding the focused field moves on");
        let theme = crate::theme::builtin("terminal").unwrap();
        let area = Rect::new(0, 0, 60, 14);
        let mut buf = Buffer::empty(area);
        f.render(area, &mut buf, &theme);
        let all: String = (0..14)
            .map(|y| (0..60).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n")
            .collect();
        assert!(!all.contains("Program") && all.contains("Worktree"), "{all}");
    }

    #[test]
    fn confirm_questions() {
        let mut f = Form::confirm(
            "Close Pane",
            "close",
            vec![("Close t3?".into(), false), ("⚠ claude is working".into(), true)],
        );
        assert_eq!(f.key(&key(KeyCode::Char('x')), "/"), Outcome::Stay);
        assert_eq!(f.key(&key(KeyCode::Char('y')), "/"), Outcome::Submit);
        assert_eq!(f.key(&key(KeyCode::Enter), "/"), Outcome::Submit);
        assert_eq!(f.key(&key(KeyCode::Char('n')), "/"), Outcome::Cancel);
        assert_eq!(f.key(&key(KeyCode::Esc), "/"), Outcome::Cancel);
        let theme = crate::theme::builtin("terminal").unwrap();
        let area = Rect::new(0, 0, 60, 14);
        let mut buf = Buffer::empty(area);
        f.render(area, &mut buf, &theme);
        let text: Vec<String> = (0..14)
            .map(|y| (0..60).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect();
        let at = text
            .iter()
            .position(|l| l.contains("⚠ claude is working"))
            .expect("the warning");
        assert_eq!(
            buf[(
                text[at].find('⚠').map(|b| text[at][..b].chars().count()).unwrap() as u16,
                at as u16
            )]
                .fg,
            theme.blocked
        );
        assert!(text.iter().any(|l| l.contains("Enter or y: close")), "{text:#?}");
    }

    #[test]
    fn renders_fields_error_and_footer() {
        let theme = crate::theme::builtin("terminal").unwrap();
        let area = Rect::new(0, 0, 80, 20);
        let mut buf = Buffer::empty(area);
        let mut f = form();
        typ(&mut f, "logs");
        f.error = Some("no such folder".into());
        let cursor = f.render(area, &mut buf, &theme);
        let text: Vec<String> = (0..20)
            .map(|y| (0..80).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect();
        let all = text.join("\n");
        assert!(all.contains("New Window"), "{all}");
        assert!(text.iter().any(|l| l.contains("Name") && l.contains("logs")), "{all}");
        assert!(
            text.iter().any(|l| l.contains("Program") && l.contains("‹ shell ›")),
            "{all}"
        );
        assert!(
            text.iter().any(|l| l.contains("Worktree") && l.contains("[ ] no")),
            "{all}"
        );
        assert!(all.contains("✗ no such folder"));
        assert!(all.contains("Enter create"));
        let (cx, cy) = cursor.unwrap();
        assert!(text[cy as usize].contains("logs"));
        assert_eq!(
            &text[cy as usize][..].chars().nth(cx as usize - 1),
            &Some('s'),
            "after the text"
        );
        // Clicking a row focuses it.
        let (r, i) = f.hits[2];
        assert!(f.click(r.x + 3, r.y, "/home"));
        assert_eq!(f.focus, i);
        assert_eq!(f.value("wt"), "true", "and flips a toggle");
    }
}
