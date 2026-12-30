//! The folders listed under a path field while it's typed in: which match, which one is
//! chosen, and drawing them. A folder is read once, for as long as it's the one being listed:
//! [`Folders::wants`] says which, the app reads it ([`read`]) without holding up the keys, and
//! [`Folders::arrived`] takes what was in it. Everything else here is pure.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};

use crate::pane_title::truncate;
use crate::theme::Theme;

/// Rows the list takes in a dialog, however many match, so the dialog keeps still as they change.
pub const ROWS: u16 = 6;

/// What's in the folder being listed.
#[derive(Clone, Debug, Default)]
enum Inside {
    #[default]
    Wanted,
    Reading,
    /// Every folder in it, sorted, hidden ones too.
    Names(Vec<String>),
    /// Why it can't be listed.
    Failed(&'static str),
}

#[derive(Clone, Debug, Default)]
pub struct Folders {
    /// From typing in the field until it's left, submitted or closed with Esc.
    shown: bool,
    /// The folder being listed (`~` expanded, up to its last `/`), and what's typed after it.
    dir: String,
    part: String,
    inside: Inside,
    matches: Vec<String>,
    /// The one Tab fills in. None when nothing is typed after the folder: Tab then moves on.
    chosen: Option<usize>,
    /// First match shown (scrolling).
    top: usize,
    /// Where each match's row landed, for the mouse.
    hits: Vec<(Rect, usize)>,
}

impl Folders {
    /// The list takes up room under the field (with matches, or a word on why there are none).
    pub fn shown(&self) -> bool {
        self.shown
    }

    /// There are folders to choose from.
    pub fn open(&self) -> bool {
        !self.matches.is_empty()
    }

    pub fn chosen(&self) -> Option<&str> {
        self.chosen.and_then(|i| self.matches.get(i)).map(String::as_str)
    }

    pub fn close(&mut self) {
        *self = Folders::default();
    }

    /// The field now says `text`: show what it could go on to.
    pub fn typed(&mut self, text: &str, home: &str) {
        let (dir, _, part) = split(text, home);
        if dir != self.dir {
            self.inside = Inside::Wanted;
        }
        (self.shown, self.dir, self.part) = (true, dir, part);
        self.filter();
    }

    /// The folder to read now, if it hasn't been asked for yet.
    pub fn wants(&mut self) -> Option<String> {
        if !self.shown || self.dir.is_empty() || !matches!(self.inside, Inside::Wanted) {
            return None;
        }
        self.inside = Inside::Reading;
        Some(self.dir.clone())
    }

    /// What `read` found in `dir`. Ignored when another folder is being listed by now.
    pub fn arrived(&mut self, dir: &str, names: Result<Vec<String>, &'static str>) {
        if self.shown && dir == self.dir && matches!(self.inside, Inside::Reading) {
            self.inside = names.map_or_else(Inside::Failed, Inside::Names);
            self.filter();
        }
    }

    fn filter(&mut self) {
        let part = self.part.to_lowercase();
        self.matches = match &self.inside {
            Inside::Names(names) => names
                .iter()
                .filter(|n| n.to_lowercase().starts_with(&part) && (part.starts_with('.') || !n.starts_with('.')))
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        self.top = 0;
        // The first, unless one is exactly what's typed (`Work` and `work` can be two folders).
        self.chosen =
            (!part.is_empty() && self.open()).then(|| self.matches.iter().position(|n| *n == self.part).unwrap_or(0));
    }

    pub fn down(&mut self) {
        let last = self.matches.len().saturating_sub(1);
        self.chosen = self.open().then(|| self.chosen.map_or(0, |i| (i + 1).min(last)));
    }

    /// Up from the first chooses none.
    pub fn up(&mut self) {
        self.chosen = self.chosen.and_then(|i| i.checked_sub(1));
    }

    /// Choose the match under the mouse. True if there is one.
    pub fn click(&mut self, at: Position) -> bool {
        let hit = self.hits.iter().find(|(r, _)| r.contains(at)).map(|h| h.1);
        if hit.is_some() {
            self.chosen = hit;
        }
        hit.is_some()
    }

    /// `text` with the chosen folder filled in, as it was typed up to there (so `~/` stays).
    pub fn filled(&self, text: &str) -> Option<String> {
        let (_, typed, _) = split(text, "");
        self.chosen().map(|name| format!("{typed}{name}/"))
    }

    /// Why there's nothing to choose from.
    fn why(&self) -> &'static str {
        match &self.inside {
            _ if self.dir.is_empty() => "type / or ~/ to start",
            Inside::Wanted | Inside::Reading => "reading…",
            Inside::Failed(why) => why,
            Inside::Names(_) if self.part == ".." => "the folder above",
            Inside::Names(_) if !self.part.is_empty() => "no folder starts like that",
            Inside::Names(names) if names.is_empty() => "no folders in it",
            Inside::Names(_) => "only hidden folders (type a .)",
        }
    }

    /// Draw in `area`: a match a row, the chosen one marked `>`, and when they don't all fit,
    /// how many more there are on the last row.
    pub fn render(&mut self, area: Rect, buf: &mut Buffer, t: &Theme) {
        self.hits.clear();
        if area.height == 0 || area.width < 4 {
            return;
        }
        let muted = Style::new().fg(t.muted).bg(t.surface);
        let text_w = area.width - 2;
        if !self.open() {
            buf.set_string(area.x + 1, area.y, truncate(self.why(), text_w), muted);
            return;
        }
        let (n, room) = (self.matches.len(), area.height as usize);
        let rows = if n > room && room > 1 { room - 1 } else { room };
        let at = self.chosen.unwrap_or(0);
        self.top = self.top.min(at).max((at + 1).saturating_sub(rows));
        self.top = self.top.min(n.saturating_sub(rows));
        for (i, name) in self.matches.iter().enumerate().skip(self.top).take(rows) {
            let row = Rect::new(area.x, area.y + (i - self.top) as u16, area.width, 1);
            let (mark, style) = if self.chosen == Some(i) {
                let s = Style::new().fg(t.fg).bg(t.border).add_modifier(Modifier::BOLD);
                (">", s)
            } else {
                (" ", Style::new().fg(t.fg).bg(t.surface))
            };
            buf.set_style(row, style);
            buf.set_string(row.x + 1, row.y, truncate(&format!("{mark} {name}/"), text_w), style);
            self.hits.push((row, i));
        }
        let (above, below) = (self.top, n.saturating_sub(self.top + rows));
        if rows < room && n > rows {
            let more = match (above, below) {
                (0, b) => format!("… {b} more"),
                (a, 0) => format!("… {a} more above"),
                (a, b) => format!("… {a} above, {b} below"),
            };
            buf.set_string(area.x + 1, area.bottom() - 1, truncate(&more, text_w), muted);
        }
    }
}

/// `text` in a path field, as the folder to list (`~` expanded), that folder as typed, and what's
/// typed after it. Nothing typed is no folder at all.
fn split(text: &str, home: &str) -> (String, String, String) {
    let text = if text == "~" { "~/" } else { text };
    match text.rfind('/') {
        Some(i) => {
            let (typed, part) = text.split_at(i + 1);
            (expand_home(typed, home), typed.into(), part.into())
        }
        None if text.is_empty() => Default::default(),
        None => ("./".into(), String::new(), text.into()),
    }
}

/// `~` and `~/…` as `home`.
pub fn expand_home(text: &str, home: &str) -> String {
    if text == "~" {
        home.to_string()
    } else if let Some(rest) = text.strip_prefix("~/") {
        format!("{}/{rest}", home.trim_end_matches('/'))
    } else {
        text.to_string()
    }
}

/// The folders in `dir`, sorted without regard to case, or why it can't be listed. This reads the
/// disk, and may take as long as the disk does.
pub fn read(dir: &str) -> Result<Vec<String>, &'static str> {
    use std::io::ErrorKind;
    let entries = std::fs::read_dir(dir).map_err(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => "no such folder",
        _ => "this folder can't be read",
    })?;
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        // Only a link needs another look at the disk, to see whether it leads to a folder.
        .filter(|e| {
            e.file_type()
                .is_ok_and(|t| t.is_dir() || (t.is_symlink() && e.path().is_dir()))
        })
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort_by_cached_key(|n| (n.to_lowercase(), n.clone()));
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(text: &str, names: &[&str]) -> Folders {
        let mut f = Folders::default();
        f.typed(text, "/home/me");
        let dir = f.wants().expect("a folder to read");
        f.arrived(&dir, Ok(names.iter().map(|n| n.to_string()).collect()));
        f
    }

    fn rows(f: &mut Folders, w: u16, h: u16) -> Vec<String> {
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        f.render(area, &mut buf, &crate::theme::builtin("terminal").unwrap());
        (0..h)
            .map(|y| {
                let row: String = (0..w).map(|x| buf[(x, y)].symbol()).collect();
                row.trim_end().to_string()
            })
            .collect()
    }

    #[test]
    fn splits_what_is_typed() {
        let s = |text| {
            let (dir, typed, part) = split(text, "/home/me");
            format!("{dir}|{typed}|{part}")
        };
        assert_eq!(s("~/work/co"), "/home/me/work/|~/work/|co");
        assert_eq!(s("~"), "/home/me/|~/|", "home, not a folder called ~");
        assert_eq!(s("/et"), "/|/|et");
        assert_eq!(s("src"), "./||src");
        assert_eq!(s(""), "||");
    }

    #[test]
    fn matches_any_case_and_hides_dot_folders() {
        let names = [".config", "Cookbook", "core-tools", "corgi", "docs"];
        let mut f = list("~/CO", &names);
        assert_eq!(f.matches, ["Cookbook", "core-tools", "corgi"]);
        assert_eq!(f.chosen(), Some("Cookbook"));
        f.typed("~/", "/home/me");
        assert_eq!(f.matches.len(), 4, "not the hidden one");
        assert_eq!(f.chosen(), None, "nothing typed yet: none chosen");
        f.typed("~/.", "/home/me");
        assert_eq!(f.matches, [".config"]);
        assert_eq!(f.filled("~/.").as_deref(), Some("~/.config/"));
        // The one that's exactly it, where case tells two folders apart.
        assert_eq!(list("/x/work", &["Work", "work"]).chosen(), Some("work"));
    }

    #[test]
    fn a_folder_is_read_once_while_it_is_listed() {
        let mut f = list("~/", &["corgi", "docs"]);
        for text in ["~/c", "~/co", "~/c", "~/x"] {
            f.typed(text, "/home/me");
            assert_eq!(f.wants(), None, "{text}");
        }
        f.typed("~/corgi/", "/home/me");
        assert!(!f.open(), "nothing until it's read");
        assert_eq!(f.wants().as_deref(), Some("/home/me/corgi/"));
        assert_eq!(f.wants(), None, "asked for once");
        // A slow folder that arrives once another is listed, or after the list is closed.
        f.arrived("/home/me/", Ok(vec!["late".into()]));
        assert!(!f.open());
        f.arrived("/home/me/corgi/", Ok(vec!["src".into()]));
        assert_eq!(f.matches, ["src"]);
        f.close();
        f.arrived("/home/me/corgi/", Ok(vec!["src".into()]));
        assert!(!f.open() && !f.shown());
    }

    #[test]
    fn choosing_stops_at_the_ends() {
        let mut f = list("/", &["a", "b"]);
        f.down();
        assert_eq!(f.chosen(), Some("a"));
        f.down();
        f.down();
        assert_eq!(f.chosen(), Some("b"));
        f.up();
        f.up();
        assert_eq!(f.chosen(), None, "up from the first: none");
        f.up();
        assert_eq!(f.chosen(), None);
    }

    #[test]
    fn says_why_there_is_nothing() {
        let why = |text: &str, names: &[&str]| rows(&mut list(text, names), 40, 3)[0].clone();
        assert_eq!(why("/zz", &["a"]), " no folder starts like that");
        assert_eq!(why("/", &[]), " no folders in it");
        assert_eq!(why("/", &[".git"]), " only hidden folders (type a .)");
        assert_eq!(why("/a/..", &["b"]), " the folder above");
        let mut f = Folders::default();
        f.typed("", "/");
        assert_eq!(f.wants(), None, "nothing to read");
        assert_eq!(rows(&mut f, 40, 2)[0], " type / or ~/ to start");
        f.typed("/slow/", "/");
        assert_eq!(rows(&mut f, 40, 2)[0], " reading…");
        let dir = f.wants().unwrap();
        f.arrived(&dir, Err("this folder can't be read"));
        assert_eq!(rows(&mut f, 40, 2)[0], " this folder can't be read");
    }

    #[test]
    fn draws_the_choice_and_how_many_more() {
        let names: Vec<String> = (0..9).map(|i| format!("n{i}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut f = list("/n", &names);
        assert_eq!(rows(&mut f, 20, 4), [" > n0/", "   n1/", "   n2/", " … 6 more"]);
        for _ in 0..4 {
            f.down();
        }
        assert_eq!(
            rows(&mut f, 24, 4),
            ["   n2/", "   n3/", " > n4/", " … 2 above, 4 below"]
        );
        for _ in 0..9 {
            f.down();
        }
        assert_eq!(rows(&mut f, 20, 4), ["   n6/", "   n7/", " > n8/", " … 6 more above"]);
        // The rows that fit take the whole room; a single row shows the choice.
        assert_eq!(rows(&mut f, 20, 9)[8], " > n8/");
        assert_eq!(rows(&mut f, 20, 1), [" > n8/"]);
        // A click chooses the row under it, not the line that counts.
        rows(&mut f, 20, 4);
        assert!(f.click(Position::new(3, 0)));
        assert_eq!(f.chosen(), Some("n6"));
        assert!(!f.click(Position::new(3, 3)));
    }

    #[test]
    fn long_and_wide_names_are_cut() {
        let mut f = list("/", &["a-very-long-folder-name", "프로젝트폴더이름"]);
        let area = Rect::new(0, 0, 14, 2);
        let mut buf = Buffer::empty(Rect::new(0, 0, 16, 2));
        f.render(area, &mut buf, &crate::theme::builtin("terminal").unwrap());
        let row = |y| (0..16).map(|x| buf[(x, y)].symbol()).collect::<String>();
        assert!(row(0).starts_with("   a-very-lo…"), "{:?}", row(0));
        assert!(row(1).contains('프') && row(1).contains('…'), "{:?}", row(1));
        for y in 0..2 {
            assert_eq!(buf[(14, y)].symbol(), " ", "nothing past its edge");
        }
    }

    #[test]
    fn reads_folders_and_links_to_them() {
        let root = std::env::temp_dir().join(format!("corgi-folders-{}", std::process::id()));
        for d in ["b", "A", ".hidden"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("file"), "").unwrap();
        #[cfg(unix)]
        for (to, link) in [("b", "c-link"), ("file", "file-link")] {
            std::os::unix::fs::symlink(root.join(to), root.join(link)).unwrap();
        }
        let dir = format!("{}/", root.display());
        let names = read(&dir).unwrap();
        let want: &[&str] = if cfg!(unix) {
            &[".hidden", "A", "b", "c-link"]
        } else {
            &[".hidden", "A", "b"]
        };
        assert_eq!(names, want);
        assert_eq!(read(&format!("{dir}none/")), Err("no such folder"));
        assert_eq!(read(&format!("{dir}file/")), Err("no such folder"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
