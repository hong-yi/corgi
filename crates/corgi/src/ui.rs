//! Drawing helpers shared by every screen.
//!
//! Dialogs (key hints, the tree chooser, and every dialog after them) are drawn over the
//! whole window and placed with [`centered`], so they open in the same place whatever the
//! sidebar, status line and panes are doing.

use corgi_vt::{Frame, Rgb, Wide};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use std::borrow::Cow;
use unicode_width::UnicodeWidthStr;

fn color(c: Option<Rgb>) -> Color {
    c.map_or(Color::Reset, |Rgb(r, g, b)| Color::Rgb(r, g, b))
}

/// Copy an emulator frame into `area`, clipped to whichever is smaller.
/// Returns the cursor position in screen coordinates, if visible inside `area`.
pub fn draw_frame(buf: &mut Buffer, area: Rect, frame: &Frame) -> Option<Position> {
    let w = area.width.min(frame.cols);
    let h = area.height.min(frame.rows);
    for y in 0..h {
        for x in 0..w {
            let src = frame.cell(x, y);
            let Some(dst) = buf.cell_mut((area.x + x, area.y + y)) else {
                continue;
            };
            if src.wide == Wide::Tail {
                // The wide glyph to the left covers this column; ratatui's diff
                // skips it, the same way its own wide-text widgets leave it.
                dst.reset();
                continue;
            }
            let mut m = Modifier::empty();
            for (on, flag) in [
                (src.bold, Modifier::BOLD),
                (src.italic, Modifier::ITALIC),
                (src.faint, Modifier::DIM),
                (src.underline, Modifier::UNDERLINED),
                (src.inverse, Modifier::REVERSED),
                (src.strike, Modifier::CROSSED_OUT),
                (src.invisible, Modifier::HIDDEN),
            ] {
                if on {
                    m |= flag;
                }
            }
            // A wide glyph that doesn't fit in the last column would spill out of the pane.
            let text = if src.text.is_empty() || (src.wide == Wide::Wide && x + 1 == w) {
                Cow::Borrowed(" ")
            } else {
                fit(&src.text, if src.wide == Wide::Wide { 2 } else { 1 })
            };
            dst.set_symbol(&text);
            dst.set_style(Style::new().fg(color(src.fg)).bg(color(src.bg)).add_modifier(m));
        }
    }
    let c = frame.cursor?;
    (c.x < w && c.y < h).then(|| Position::new(area.x + c.x, area.y + c.y))
}

/// `text` as a symbol exactly `cols` wide by ratatui's measure, so its diff agrees with the
/// emulator's grid. When they disagree, the diff skips a column the grid uses (or writes one too
/// many), the real terminal's cursor drifts from ratatui's, and cells it believes are blank keep
/// old characters until a full redraw. The emulator puts an emoji with a presentation selector
/// (`☁️`) in one column, where ratatui counts two: drop the selector. A wide cell ratatui counts
/// narrower (a lone flag half) is padded with spaces; anything else that won't fit is a blank.
fn fit(text: &str, cols: usize) -> Cow<'_, str> {
    if text.width() == cols {
        return Cow::Borrowed(text);
    }
    let mut t: String = text.chars().filter(|&c| c != '\u{fe0f}').collect();
    let have = t.width();
    if have == 0 || have > cols {
        t.clear();
    }
    let have = t.width();
    t.extend(std::iter::repeat_n(' ', cols - have));
    Cow::Owned(t)
}

/// A `w × h` box in the middle of `area`, shrunk to fit if `area` is smaller.
pub fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let (w, h) = (w.min(area.width), h.min(area.height));
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

#[cfg(test)]
mod tests {
    #[test]
    fn centered_boxes() {
        use super::centered;
        use ratatui::layout::Rect;
        let screen = Rect::new(0, 0, 100, 30);
        assert_eq!(centered(screen, 40, 10), Rect::new(30, 10, 40, 10));
        assert_eq!(
            centered(screen, 41, 11),
            Rect::new(29, 9, 41, 11),
            "odd sizes: within a cell"
        );
        assert_eq!(centered(screen, 200, 50), screen, "too big: the whole area");
        assert_eq!(
            centered(Rect::new(10, 5, 20, 10), 10, 4),
            Rect::new(15, 8, 10, 4),
            "offset areas"
        );
    }

    use super::*;
    use corgi_vt::Vt;

    #[test]
    fn frame_lands_in_area_with_styles_and_wide_chars() {
        let mut vt = Vt::new(8, 2).unwrap();
        vt.write(b"\x1b[1;38;2;1;2;3mA\x1b[0m\xe4\xb8\xadz");
        let frame = vt.frame().unwrap();
        let mut buf = Buffer::empty(Rect::new(0, 0, 12, 4));
        let cursor = draw_frame(&mut buf, Rect::new(2, 1, 8, 2), frame);
        let a = &buf[(2, 1)];
        assert_eq!(a.symbol(), "A");
        assert_eq!(a.fg, Color::Rgb(1, 2, 3));
        assert!(a.modifier.contains(Modifier::BOLD));
        assert_eq!(buf[(3, 1)].symbol(), "中");
        assert_eq!(buf[(4, 1)].symbol(), " ");
        assert_eq!(buf[(5, 1)].symbol(), "z");
        assert_eq!(cursor, Some(Position::new(6, 1)));
    }

    #[test]
    fn symbols_are_as_wide_as_their_cells() {
        assert_eq!(fit("a", 1), "a");
        assert_eq!(fit("中", 2), "中");
        assert_eq!(
            fit("☁\u{fe0f}", 1),
            "☁",
            "the emulator gives a presentation selector one column"
        );
        assert_eq!(fit("🇸", 2), "🇸 ", "a lone flag half in a wide cell");
        assert_eq!(fit("\u{200d}", 1), " ", "nothing visible");
        assert_eq!(fit("中", 1), " ", "too wide");
    }

    /// The whole way out: a pane's frame, ratatui's diff of it, and the terminal it's written to
    /// (another emulator, clustering graphemes as Ghostty does). An emoji with a presentation
    /// selector used to make the diff skip the column after it, and a clear left that column's
    /// character on screen.
    #[test]
    fn the_screen_matches_the_pane_after_emoji_and_a_clear() {
        use ratatui::{Terminal, TerminalOptions, Viewport, backend::CrosstermBackend};
        use std::{cell::RefCell, rc::Rc};

        #[derive(Clone, Default)]
        struct Sink(Rc<RefCell<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let area = Rect::new(0, 0, 30, 2);
        let mut pane = Vt::new(area.width, area.height).unwrap();
        let mut host = Vt::new(area.width, area.height).unwrap();
        host.write(b"\x1b[?2027h");
        let sink = Sink::default();
        let viewport = Viewport::Fixed(area);
        let mut term =
            Terminal::with_options(CrosstermBackend::new(sink.clone()), TerminalOptions { viewport }).unwrap();
        let mut show = |pane: &mut Vt| {
            let frame = pane.frame().unwrap();
            term.draw(|f| {
                draw_frame(f.buffer_mut(), area, frame);
            })
            .unwrap();
            host.write(&std::mem::take(&mut *sink.0.borrow_mut()));
            host.screen_lines()
        };

        pane.write("on ☁\u{fe0f}b ⚠\u{fe0f}c 📦 d\r\n".as_bytes());
        // Every character in its column; the selectors are dropped, as `fit` says.
        assert_eq!(show(&mut pane), ["on ☁b ⚠c 📦 d", ""]);
        pane.write(b"\x1b[2J\x1b[H");
        assert_eq!(show(&mut pane), ["", ""], "nothing left behind");
    }

    #[test]
    fn clips_to_smaller_area() {
        let mut vt = Vt::new(10, 5).unwrap();
        vt.write(b"0123456789");
        let frame = vt.frame().unwrap();
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
        draw_frame(&mut buf, Rect::new(0, 0, 4, 1), frame);
        assert_eq!(buf[(3, 0)].symbol(), "3");
    }
}
