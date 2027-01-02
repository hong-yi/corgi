//! The image preview: a box over the whole window with an image drawn in it, or why there's
//! none. This is its state and its drawing; `app/image.rs` gets the image and has it drawn.

use crate::image::Drawing;
use crate::process::Cancel;
use crate::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// How long the window must keep its size before the image is drawn again for it: a window
/// dragged by its corner goes through many.
const SETTLE: Duration = Duration::from_millis(150);

/// Where the image's bytes are.
#[derive(Clone, Debug)]
pub enum Source {
    /// On their way here.
    Coming,
    /// In a file on this machine, opened anew for each drawing.
    File(PathBuf),
    /// Here, while the preview is open.
    Bytes(Arc<Vec<u8>>),
}

/// What's in the box.
#[derive(Debug)]
pub enum Shown {
    Nothing,
    Image {
        drawing: Drawing,
        /// The image's kind and size, and what drew it.
        about: String,
    },
    Error(String),
}

#[derive(Debug)]
pub struct View {
    /// The machine the image is on, if that's another.
    machine: Option<String>,
    title: String,
    pub source: Source,
    pub shown: Shown,
    /// The work under way: its number, which its answer must carry, and the way to end it.
    pub job: u64,
    pub cancel: Cancel,
    /// The columns and rows there are for the image.
    pub room: (u16, u16),
    /// When to draw it again, after a resize.
    redraw: Option<Instant>,
}

impl View {
    pub fn new(machine: Option<&str>, title: &str, source: Source, job: u64, screen: Rect) -> View {
        View {
            machine: machine.map(crate::toast::clean),
            title: crate::toast::clean(title),
            source,
            shown: Shown::Nothing,
            job,
            cancel: Cancel::default(),
            room: room(screen),
            redraw: None,
        }
    }

    /// When the image is to be drawn again for a new size, if it is.
    pub fn deadline(&self) -> Option<Instant> {
        self.redraw
    }

    /// Whether it's time to draw it again; said once.
    pub fn due(&mut self, now: Instant) -> bool {
        let due = self.redraw.is_some_and(|at| at <= now);
        if due {
            self.redraw = None;
        }
        // An image still on its way is drawn for the size there is when it comes, and one that
        // couldn't be drawn isn't tried again.
        due && !matches!(self.source, Source::Coming) && !matches!(self.shown, Shown::Error(_))
    }

    /// The title in at most `w` columns: a long path loses its start, never its machine.
    fn title(&self, w: usize) -> String {
        let machine = self.machine.as_ref().map(|m| format!("{m}:")).unwrap_or_default();
        let rest = tail(&self.title, w.saturating_sub(machine.width()));
        machine + &rest
    }

    pub fn render(&mut self, screen: Rect, now: Instant, buf: &mut Buffer, t: &Theme) {
        let room = room(screen);
        if self.room != room {
            self.room = room;
            self.redraw = Some(now + SETTLE);
        }
        let (mut w, h, about) = match &self.shown {
            Shown::Nothing => (20, 3, String::new()),
            Shown::Image { drawing: d, about } => (d.cols, d.rows, format!("{about} · ")),
            Shown::Error(e) => {
                let w = (e.width() as u16).min(60);
                (w, (e.width() as u16).div_ceil(w.max(1)) + 2, String::new())
            }
        };
        let footer = format!(" {about}Esc closes ");
        w = w
            .max(footer.width() as u16)
            .max((self.title(usize::MAX).width() as u16 + 2).min(40));
        let outer = crate::ui::centered(screen, w.min(room.0).saturating_add(2), h.min(room.1).saturating_add(2));
        let title = Style::new().fg(t.prefix).add_modifier(Modifier::BOLD);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(t.border_type())
            .border_style(Style::new().fg(t.prefix))
            .style(Style::new().bg(t.surface).fg(t.fg))
            .title(Span::styled(
                format!(" {} ", self.title(outer.width.saturating_sub(4) as usize)),
                title,
            ))
            .title_bottom(Line::styled(footer, Style::new().fg(t.muted)).right_aligned());
        let inner = block.inner(outer);
        Clear.render(outer, buf);
        block.render(outer, buf);
        match &self.shown {
            Shown::Nothing => {
                let at = crate::ui::centered(inner, 8, 1);
                Paragraph::new("loading…")
                    .style(Style::new().fg(t.muted))
                    .render(at, buf);
            }
            Shown::Error(e) => {
                let at = crate::ui::centered(inner, inner.width.min(w), h.saturating_sub(2).max(1));
                Paragraph::new(e.as_str()).wrap(Wrap { trim: true }).render(at, buf);
            }
            Shown::Image { drawing, .. } => paint(drawing, inner, buf, t),
        }
    }
}

/// Closed, or replaced: what was being done for it ends.
impl Drop for View {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// The columns and rows an image may take: the window, less the box's border and a margin that
/// shows it's over something.
fn room(screen: Rect) -> (u16, u16) {
    (
        screen.width.saturating_sub(6).max(1),
        screen.height.saturating_sub(4).max(1),
    )
}

/// Put a drawing in the middle of `area`, clipped to it. Where it has no colour, the box shows.
fn paint(d: &Drawing, area: Rect, buf: &mut Buffer, t: &Theme) {
    let at = crate::ui::centered(area, d.cols, d.rows);
    for (y, row) in d
        .cells
        .chunks(d.cols.max(1) as usize)
        .take(at.height as usize)
        .enumerate()
    {
        for (x, c) in row.iter().take(at.width as usize).enumerate() {
            let Some(dst) = buf.cell_mut((at.x + x as u16, at.y + y as u16)) else {
                continue;
            };
            let (mut fg, mut bg) = (c.fg.unwrap_or(t.fg), c.bg.unwrap_or(t.surface));
            if c.reversed {
                std::mem::swap(&mut fg, &mut bg);
            }
            dst.set_char(c.symbol);
            dst.set_style(Style::new().fg(fg).bg(bg).add_modifier(c.style));
        }
    }
}

/// The end of `s` in at most `w` columns, with `…` if it was cut: the file's name matters more
/// than where it is.
fn tail(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_string();
    }
    let mut left = w.saturating_sub(1);
    let kept: Vec<char> = s
        .chars()
        .rev()
        .take_while(|c| {
            let n = c.width().unwrap_or(0);
            let fits = n <= left;
            left = left.saturating_sub(n);
            fits
        })
        .collect();
    format!("…{}", kept.into_iter().rev().collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    fn rows(v: &mut View, w: u16, h: u16) -> (Vec<String>, Buffer) {
        rows_at(v, w, h, Instant::now())
    }

    fn rows_at(v: &mut View, w: u16, h: u16, now: Instant) -> (Vec<String>, Buffer) {
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let t = crate::theme::builtin("terminal").unwrap();
        v.render(area, now, &mut buf, &t);
        let text = (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>());
        (text.map(|l| l.trim_end().to_string()).collect(), buf)
    }

    fn view(title: &str, w: u16, h: u16) -> View {
        View::new(None, title, Source::File("x".into()), 1, Rect::new(0, 0, w, h))
    }

    #[test]
    fn an_image_sits_in_the_middle_with_its_facts() {
        let mut v = view("~/shots/a.png", 60, 12);
        assert!(rows(&mut v, 60, 12).0.iter().any(|l| l.contains("loading…")));
        v.shown = Shown::Image {
            drawing: Drawing::read(b"\x1b[38;2;9;8;7;44mab\x1b[7mcd\n\x1b[0m.x", v.room),
            about: "PNG · 4x2 · chafa".into(),
        };
        let (text, buf) = rows(&mut v, 60, 12);
        assert!(text[4].contains(" ~/shots/a.png "), "{text:#?}");
        assert!(text[7].contains(" PNG · 4x2 · chafa · Esc closes "), "{text:#?}");
        let x = text[5].chars().position(|c| c == 'a').unwrap() as u16;
        assert!(text[5].contains("abcd") && text[6].contains(".x"), "{text:#?}");
        assert_eq!(
            (buf[(x, 5)].fg, buf[(x, 5)].bg),
            (Color::Rgb(9, 8, 7), Color::Indexed(4))
        );
        assert_eq!(
            (buf[(x + 2, 5)].fg, buf[(x + 2, 5)].bg),
            (Color::Indexed(4), Color::Rgb(9, 8, 7))
        );
        assert_eq!(buf[(x, 6)].bg, buf[(x - 1, 6)].bg, "no colour: the box's");
    }

    #[test]
    fn errors_wrap_and_small_windows_hold() {
        let mut v = view("a\u{1b}[31m\nb.png", 50, 14);
        v.shown = Shown::Error("it's wrong in a way that takes a good many words to say, so it wraps".into());
        let (text, _) = rows(&mut v, 50, 14);
        assert!(text.iter().any(|l| l.contains("it's wrong in a way")), "{text:#?}");
        assert!(text.iter().any(|l| l.contains("wraps")), "{text:#?}");
        assert!(!text.concat().contains('\u{1b}'));
        v.shown = Shown::Image {
            drawing: Drawing::read("x".repeat(40).repeat(3).as_bytes(), (40, 3)),
            about: "GIF".into(),
        };
        for (w, h) in [(1, 1), (2, 2), (5, 3), (12, 4), (30, 5)] {
            rows(&mut v, w, h);
        }
    }

    #[test]
    fn a_new_size_is_drawn_once_it_settles() {
        let mut v = view("x", 80, 24);
        v.shown = Shown::Image {
            drawing: Drawing::read(b"x", v.room),
            about: String::new(),
        };
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        rows_at(&mut v, 80, 24, at(0));
        assert_eq!(v.deadline(), None, "the size it was opened at");
        // A corner dragged, a step every 30 ms: nothing is due until the last has settled.
        for (ms, w) in [(1000, 95), (1030, 90), (1060, 85), (1090, 80)] {
            assert!(!v.due(at(ms)), "{ms}");
            rows_at(&mut v, w, 30, at(ms));
            assert_eq!(v.deadline(), Some(at(ms) + SETTLE));
        }
        // Drawn meanwhile for something else, at the same size: that doesn't put it off.
        rows_at(&mut v, 80, 30, at(1200));
        assert!(!v.due(at(1239)), "not yet");
        assert!(v.due(at(1240)) && !v.due(at(1240)), "once");
        assert_eq!((v.room, v.deadline()), ((74, 26), None), "for where it ended");
        rows_at(&mut v, 80, 30, at(2000));
        assert_eq!(v.deadline(), None, "and then it's quiet");
        // Steps further apart than that are each drawn.
        for (ms, w) in [(3000, 70), (3200, 60)] {
            rows_at(&mut v, w, 24, at(ms));
            assert!(v.due(at(ms) + SETTLE), "{ms}");
        }
        // Not while it's on its way, nor after it failed.
        for (source, shown) in [
            (Source::Coming, Shown::Nothing),
            (Source::File("x".into()), Shown::Error("no".into())),
        ] {
            (v.source, v.shown) = (source, shown);
            rows(&mut v, 70, 24);
            let at = v.deadline().unwrap();
            assert!(!v.due(at));
            rows(&mut v, 60, 24);
        }
    }

    #[test]
    fn closing_it_ends_its_work() {
        let v = view("x", 80, 24);
        let cancel = v.cancel.clone();
        assert!(!cancel.cancelled());
        drop(v);
        assert!(cancel.cancelled());
    }

    #[test]
    fn long_titles_keep_their_end() {
        assert_eq!(tail("short.png", 20), "short.png");
        assert_eq!(tail("/a/long/way/to/shot.png", 10), "…/shot.png");
        assert_eq!(tail("中文中文.png", 8), "…文.png");
        let mut v = view("/a/long/way/to/shot.png", 80, 24);
        v.machine = Some("vps".into());
        assert_eq!(v.title(14), "vps:…/shot.png");
    }
}
