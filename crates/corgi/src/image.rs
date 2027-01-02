//! Images for the preview, the deciding part: what an image file says of itself, and what a
//! renderer printed, as cells.
//!
//! Both come from outside and are trusted with nothing. An image's kind and size are read from
//! its first bytes, before any program sees it ([`header`]). What the program prints is never
//! passed on: [`Drawing::read`] takes characters, line breaks and colours out of it, into cells
//! that fit the preview, and drops everything else.

use ratatui::style::{Color, Modifier};
use unicode_width::UnicodeWidthChar;

/// The biggest image file; `clipboard::MAX` holds for the clipboard and other machines.
pub const FILE_MAX: usize = 32 * 1024 * 1024;
/// How much of a file [`header`] is given: a JPEG's size can come after its thumbnail.
pub const HEAD: usize = 1024 * 1024;
/// The most pixels along one side, and in all.
const SIDE_MAX: u32 = 10_000;
const PIXELS_MAX: u64 = 50_000_000;
/// A cell's size in pixels where the terminal doesn't say.
pub const CELL: [u16; 2] = [10, 20];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Header {
    /// `PNG`, `JPEG`, `GIF` or `WebP`.
    pub kind: &'static str,
    /// Its width and height in pixels, as they're stored; unknown if they come too late in it.
    pub size: Option<(u32, u32)>,
}

/// What an image's first bytes say: an error if it isn't one that's shown, or has too many pixels.
pub fn header(b: &[u8]) -> Result<Header, String> {
    let (kind, size) = match crate::clipboard::sniff(b) {
        Some("png") => ("PNG", png(b)),
        Some("jpg") => ("JPEG", jpeg(b)),
        Some("gif") => ("GIF", gif(b)),
        Some("webp") => ("WebP", webp(b)),
        _ => return Err("it isn't a PNG, JPEG, GIF or WebP image".into()),
    };
    match size {
        Some((0, _) | (_, 0)) => Err("it has no pixels".into()),
        Some((w, h)) if w > SIDE_MAX || h > SIDE_MAX || w as u64 * h as u64 > PIXELS_MAX => {
            Err(format!("it has too many pixels ({w}x{h})"))
        }
        size => Ok(Header { kind, size }),
    }
}

fn le16(b: &[u8], at: usize) -> Option<u32> {
    Some(u16::from_le_bytes(*b.get(at..)?.first_chunk()?) as u32)
}

fn be16(b: &[u8], at: usize) -> Option<u32> {
    Some(u16::from_be_bytes(*b.get(at..)?.first_chunk()?) as u32)
}

fn png(b: &[u8]) -> Option<(u32, u32)> {
    let side = |at: usize| Some(u32::from_be_bytes(*b.get(at..)?.first_chunk()?));
    (b.get(12..16)? == b"IHDR").then_some(())?;
    Some((side(16)?, side(20)?))
}

fn gif(b: &[u8]) -> Option<(u32, u32)> {
    Some((le16(b, 6)?, le16(b, 8)?))
}

fn webp(b: &[u8]) -> Option<(u32, u32)> {
    match b.get(12..16)? {
        b"VP8X" => {
            let side = |at: usize| Some((le16(b, at)? | (*b.get(at + 2)? as u32) << 16) + 1);
            Some((side(24)?, side(27)?))
        }
        b"VP8L" => {
            let n = le16(b, 21)? | le16(b, 23)? << 16;
            Some(((n & 0x3fff) + 1, (n >> 14 & 0x3fff) + 1))
        }
        b"VP8 " => Some((le16(b, 26)? & 0x3fff, le16(b, 28)? & 0x3fff)),
        _ => None,
    }
}

/// A JPEG is a row of segments; the one that starts the frame has its size.
fn jpeg(b: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    loop {
        (*b.get(at)? == 0xff).then_some(())?;
        match *b.get(at + 1)? {
            // Padding, and markers with nothing after them.
            0xff => at += 1,
            0x01 | 0xd0..=0xd8 => at += 2,
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                return Some((be16(b, at + 7)?, be16(b, at + 5)?));
            }
            // The pixels themselves, or the end: no frame came first.
            0xd9 | 0xda => return None,
            _ => at += 2 + be16(b, at + 2)?.max(2) as usize,
        }
    }
}

/// How many cells (columns, rows) an image takes: a column for each pixel across, or the most of
/// `room` that keeps its shape on cells of `cell` pixels.
pub fn fit(size: (u32, u32), cell: [u16; 2], room: (u16, u16)) -> (u16, u16) {
    // Rows for each column.
    let shape = size.1.max(1) as f64 / size.0.max(1) as f64 * cell[0].max(1) as f64 / cell[1].max(1) as f64;
    let cols = (size.0 as f64).min(room.0 as f64).min(room.1 as f64 / shape);
    let whole = |n: f64, most: u16| (n.round() as u16).clamp(1, most.max(1));
    (whole(cols, room.0), whole(cols * shape, room.1))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub symbol: char,
    /// `None`: whatever the preview is drawn with.
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    pub style: Modifier,
    /// Foreground and background change places.
    pub reversed: bool,
}

const BLANK: Cell = Cell {
    symbol: ' ',
    fg: None,
    bg: None,
    style: Modifier::empty(),
    reversed: false,
};

/// An image as a renderer drew it.
#[derive(Debug, Default, PartialEq)]
pub struct Drawing {
    pub cols: u16,
    pub rows: u16,
    /// Row by row, `cols` each.
    pub cells: Vec<Cell>,
}

impl Drawing {
    /// What a renderer printed, clipped to `room` (columns, rows). Only characters one column
    /// wide, line breaks and the colours and styles of `ESC [ … m` mean anything; every other
    /// control character and escape sequence, whole or cut off, is dropped with what's in it.
    pub fn read(out: &[u8], room: (u16, u16)) -> Drawing {
        let text = String::from_utf8_lossy(out);
        let mut lines: Vec<Vec<Cell>> = vec![Vec::new()];
        let mut pen = BLANK;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\n' => {
                    if lines.len() >= room.1 as usize {
                        break;
                    }
                    lines.push(Vec::new());
                }
                '\u{1b}' => match chars.peek() {
                    Some('[') => {
                        chars.next();
                        control(&mut chars, &mut pen);
                    }
                    Some(']' | 'P' | '_' | '^' | 'X') => {
                        chars.next();
                        skip_string(&mut chars);
                    }
                    // A short one: any number of spaces to slashes, and one more character.
                    Some(_) => {
                        while chars.next_if(|c| (' '..='/').contains(c)).is_some() {}
                        chars.next_if(|c| ('0'..='~').contains(c));
                    }
                    None => {}
                },
                // The same, as single characters.
                '\u{9b}' => control(&mut chars, &mut pen),
                '\u{90}' | '\u{98}' | '\u{9d}'..='\u{9f}' => skip_string(&mut chars),
                c if shows(c) => {
                    let line = lines.last_mut().expect("there's always a line");
                    if line.len() < room.0 as usize {
                        line.push(Cell { symbol: c, ..pen });
                    }
                }
                _ => {}
            }
        }
        while lines.last().is_some_and(Vec::is_empty) {
            lines.pop();
        }
        let cols = lines.iter().map(Vec::len).max().unwrap_or(0);
        let rows = lines.len() as u16;
        for l in &mut lines {
            l.resize(cols, BLANK);
        }
        Drawing {
            cols: cols as u16,
            rows,
            cells: lines.concat(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }
}

/// A character that takes one column and means the same everywhere: not a control, nothing
/// that's invisible or joins the one before, and none of the private ones, which a terminal may
/// give a meaning (an image's placeholder).
fn shows(c: char) -> bool {
    !c.is_control()
        && c.width() == Some(1)
        && c != char::REPLACEMENT_CHARACTER
        && !matches!(c, '\u{ad}' | '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..)
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// The rest of a control sequence, after `ESC [`: colours and styles change `pen`, the others
/// go. One that's broken off by a character that can't be in it ends before that.
fn control(chars: &mut Chars, pen: &mut Cell) {
    let mut params = String::new();
    while let Some(c) = chars.next_if(|c| (' '..='?').contains(c)) {
        params.push(c);
    }
    if chars.next_if(|c| ('@'..='~').contains(c)) != Some('m') || params.len() > 100 {
        return;
    }
    let numbers: Option<Vec<u8>> = params
        .split(';')
        .map(|p| if p.is_empty() { Some(0) } else { p.parse().ok() })
        .collect();
    if let Some(n) = numbers {
        colours(&n, pen);
    }
}

/// Up to the end of a string sequence (a title, an image, a clipboard): BEL or `ESC \`. Another
/// escape ends it too, and is left to be read for itself.
fn skip_string(chars: &mut Chars) {
    while let Some(&c) = chars.peek() {
        if c == '\u{1b}' {
            let mut after = chars.clone();
            after.next();
            if after.next() == Some('\\') {
                *chars = after;
            }
            return;
        }
        chars.next();
        if matches!(c, '\u{7}' | '\u{9c}' | '\u{18}' | '\u{1a}') {
            return;
        }
    }
}

/// The parameters of `ESC [ … m`. All of a colour's or none of it: a number left over isn't read
/// as something else.
fn colours(n: &[u8], pen: &mut Cell) {
    let mut at = 0;
    while let Some(&code) = n.get(at) {
        at += 1;
        match code {
            0 => *pen = BLANK,
            1 => pen.style |= Modifier::BOLD,
            2 => pen.style |= Modifier::DIM,
            3 => pen.style |= Modifier::ITALIC,
            4 => pen.style |= Modifier::UNDERLINED,
            7 => pen.reversed = true,
            22 => pen.style -= Modifier::BOLD | Modifier::DIM,
            23 => pen.style -= Modifier::ITALIC,
            24 => pen.style -= Modifier::UNDERLINED,
            27 => pen.reversed = false,
            30..=37 => pen.fg = Some(Color::Indexed(code - 30)),
            39 => pen.fg = None,
            40..=47 => pen.bg = Some(Color::Indexed(code - 40)),
            49 => pen.bg = None,
            90..=97 => pen.fg = Some(Color::Indexed(code - 90 + 8)),
            100..=107 => pen.bg = Some(Color::Indexed(code - 100 + 8)),
            38 | 48 => {
                let colour = match n[at..] {
                    [5, i, ..] => {
                        at += 2;
                        Color::Indexed(i)
                    }
                    [2, r, g, b, ..] => {
                        at += 4;
                        Color::Rgb(r, g, b)
                    }
                    _ => return,
                };
                if code == 38 {
                    pen.fg = Some(colour);
                } else {
                    pen.bg = Some(colour);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_come_from_the_first_bytes() {
        let size = |b: &[u8]| header(b).unwrap();
        let h = size(include_bytes!("../tests/fixtures/halves.png"));
        assert_eq!((h.kind, h.size), ("PNG", Some((64, 32))));
        let h = size(b"GIF89a\x6f\x03\x38\x02\xf7\0\0");
        assert_eq!((h.kind, h.size), ("GIF", Some((879, 568))));
        // A JPEG with a thumbnail's segment, a table and padding before its frame.
        let h = size(b"\xff\xd8\xff\xe1\0\x04ab\xff\xc4\0\x03x\xff\xff\xc2\0\x0b\x08\0\x64\0\xc8\x01\x01\x11\0");
        assert_eq!((h.kind, h.size), ("JPEG", Some((200, 100))));
        assert_eq!(size(b"\xff\xd8\xff\xe1\xff\xff").size, None, "further in than was read");
        assert_eq!(size(b"\xff\xd8\xff\xda\0\x02").size, None, "pixels before a frame");
        let h = size(b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0\xff\x01\0\x0f\0\0");
        assert_eq!((h.kind, h.size), ("WebP", Some((512, 16))));
        let h = size(b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f\x3f\xc0\x07\0");
        assert_eq!(h.size, Some((64, 32)));
        let h = size(b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9d\x01\x2a\x40\0\x20\0");
        assert_eq!(h.size, Some((64, 32)));
        assert_eq!(size(b"RIFF\0\0\0\0WEBPVP8X").size, None, "cut off");
    }

    #[test]
    fn refuses_other_files_and_huge_images() {
        for b in [&b"# Notes"[..], b"", b"BM..............", b"<svg/>"] {
            assert!(header(b).unwrap_err().contains("isn't a PNG"));
        }
        let png = |w: u32, h: u32| {
            [
                &b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..],
                &w.to_be_bytes(),
                &h.to_be_bytes(),
            ]
            .concat()
        };
        assert!(
            header(&png(10_001, 1))
                .unwrap_err()
                .contains("too many pixels (10001x1)")
        );
        assert!(
            header(&png(8000, 8000)).unwrap_err().contains("too many pixels"),
            "in all"
        );
        assert!(header(&png(0, 5)).unwrap_err().contains("no pixels"));
        assert!(header(&png(9000, 5000)).is_ok());
    }

    #[test]
    fn cells_keep_the_images_shape() {
        let cell = [10, 20];
        assert_eq!(fit((400, 200), cell, (80, 24)), (80, 20), "as wide as there's room for");
        assert_eq!(fit((1000, 4000), cell, (80, 24)), (12, 24), "as tall");
        assert_eq!(fit((16, 16), cell, (80, 24)), (16, 8), "a small one: a column a pixel");
        assert_eq!(fit((400, 200), [10, 10], (80, 50)), (80, 40), "square cells");
        assert_eq!(fit((10_000, 1), cell, (80, 24)), (80, 1), "never nothing");
        assert_eq!(fit((1, 10_000), cell, (80, 24)), (1, 24));
        assert_eq!(fit((5, 5), [0, 0], (0, 0)), (1, 1), "no room, no cell size");
    }

    fn rows(d: &Drawing) -> Vec<String> {
        d.cells
            .chunks(d.cols.max(1) as usize)
            .map(|r| r.iter().map(|c| c.symbol).collect())
            .collect()
    }

    #[test]
    fn colours_and_styles_are_read() {
        let d = Drawing::read(
            "\x1b[0m\x1b[38;2;1;2;3;48;5;200m▄\x1b[1;7mx\x1b[m.\r\n\x1b[31;102mab\x1b[39;49mc\n".as_bytes(),
            (10, 10),
        );
        assert_eq!((d.cols, d.rows), (3, 2));
        assert_eq!(rows(&d), ["▄x.", "abc"]);
        assert_eq!(d.cells[0].fg, Some(Color::Rgb(1, 2, 3)));
        assert_eq!(d.cells[0].bg, Some(Color::Indexed(200)));
        assert!(d.cells[1].reversed && d.cells[1].style == Modifier::BOLD);
        assert_eq!(d.cells[2], Cell { symbol: '.', ..BLANK });
        assert_eq!(
            (d.cells[3].fg, d.cells[3].bg),
            (Some(Color::Indexed(1)), Some(Color::Indexed(10)))
        );
        assert_eq!((d.cells[5].fg, d.cells[5].bg), (None, None));
    }

    #[test]
    fn everything_else_is_dropped() {
        for (what, hostile) in [
            (
                "moves, clears and modes",
                "\x1b[5;5H\x1b[2J\x1b[?1049l\x1b[?25l\x1b[>1u\x1b[6n\x1b[!p",
            ),
            (
                "a title, a clipboard, a link",
                "\x1b]0;evil\x07\x1b]52;c;ZXZpbA==\x1b\\\x1b]8;;http://evil\x1b\\",
            ),
            ("an image", "\x1b_Ga=T,f=32,s=1,v=1;AAAA\x1b\\"),
            ("a string another escape ends", "\x1b]0;evil\x1b[2J\x1b_x\x1b]y\x07"),
            ("a sixel, and a query", "\x1bPq#0~~\x1b\\\x1bP$qm\x1b\\"),
            ("resets and charsets", "\x1bc\x1b(0\x1b#8\x1b7\x1b="),
            (
                "the same in single characters",
                "\u{9b}2J\u{9d}0;evil\u{9c}\u{90}q~\u{9c}\u{9f}G;\u{9c}",
            ),
            ("controls", "\x07\x08\x0b\x0c\x0e\x0f\0\x7f\u{85}\r\t"),
            (
                "a placeholder, private and joining characters",
                "\u{10eeee}\u{305}\u{e000}\u{200d}\u{202e}\u{fe0f}\u{ad}",
            ),
            ("wide characters", "中📦"),
            (
                "colours that make no sense",
                "\x1b[38;2;999;0;0m\x1b[38:2::1:2:3m\x1b[38;2;1m\x1b[38;9;1m\x1b[1;2$m",
            ),
        ] {
            let d = Drawing::read(format!("a{hostile}b").as_bytes(), (20, 5));
            assert_eq!(rows(&d), ["ab"], "{what}");
            assert!(
                d.cells.iter().all(|c| *c
                    == Cell {
                        symbol: c.symbol,
                        ..BLANK
                    }),
                "{what}: {d:?}"
            );
        }
        // Cut off in the middle: nothing of it shows.
        for cut in [
            "\x1b",
            "\x1b[",
            "\x1b[38;2;1",
            "\x1b]0;evil",
            "\x1b_Ga=T;AAAA",
            "\x1b(",
            "\u{9b}1",
        ] {
            assert_eq!(
                rows(&Drawing::read(format!("ab{cut}").as_bytes(), (20, 5))),
                ["ab"],
                "{cut:?}"
            );
        }
        assert_eq!(
            rows(&Drawing::read(b"a\xff\xfeb\xe2\x96", (20, 5))),
            ["ab"],
            "not UTF-8"
        );
    }

    #[test]
    fn a_drawing_is_clipped_to_its_room() {
        let d = Drawing::read("x".repeat(500).as_bytes(), (7, 3));
        assert_eq!((d.cols, d.rows, d.cells.len()), (7, 1, 7));
        let d = Drawing::read("xy\n".repeat(500).as_bytes(), (7, 3));
        assert_eq!((d.cols, d.rows, d.cells.len()), (2, 3, 6));
        let d = Drawing::read(b"ab\n\nc\n\n\n", (7, 9));
        assert_eq!(
            rows(&d),
            ["ab", "  ", "c "],
            "short rows filled, blank ones at the end dropped"
        );
        assert!(Drawing::read(b"\x1b[2J\n\n", (7, 9)).is_empty());
        assert!(Drawing::read(b"ab", (0, 0)).is_empty());
    }
}
