//! The strip over a zoomed pane: every pane in its window, so you can see what's there while
//! one fills it. Each is numbered as `C-b q` numbers it, with its name and its agent's state;
//! the one on screen is lit. Pure: entries in, cells and click targets out.

use crate::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

/// One pane in the window, in the window's order.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    /// Its agent's state: the glyph and its colour.
    pub glyph: Option<(&'static str, Color)>,
    /// The zoomed pane, the one on screen.
    pub shown: bool,
}

/// Before the entries.
const LEAD: &str = " ◫";
/// At the right, when there's room.
const TAIL: &str = " zoomed ";
/// Names are cut to no shorter than this before panes are left out.
const MIN_NAME: u16 = 6;

/// An entry's width with a name `name` columns wide: ` 2 ● name `.
fn width(i: usize, e: &Entry, name: u16) -> u16 {
    let glyph = e.glyph.map_or(0, |(g, _)| g.width() as u16 + 1);
    1 + digits(i) + 1 + glyph + name + 1
}

fn digits(i: usize) -> u16 {
    i.to_string().len() as u16
}

/// Where each entry goes: which entries are drawn (`from..to`) and the width every name is
/// cut to. The names are cut first (evenly, down to [`MIN_NAME`]), then entries are left out
/// from the end, keeping the shown one in.
fn fit(entries: &[Entry], room: u16) -> (usize, usize, u16) {
    let n = entries.len();
    let total = |from: usize, to: usize, cap: u16| -> u16 {
        (from..to)
            .map(|i| width(i, &entries[i], (entries[i].name.width() as u16).min(cap)))
            .sum::<u16>()
            + (to - from).saturating_sub(1) as u16
            // `…` before and `+N` after, for entries left out.
            + if from > 0 { 2 } else { 0 }
            + if to < n { 1 + digits(n - to) + 2 } else { 0 }
    };
    let longest = entries.iter().map(|e| e.name.width() as u16).max().unwrap_or(0);
    // The widest cut that fits them all.
    if let Some(cap) = (MIN_NAME.min(longest)..=longest)
        .rev()
        .find(|&c| total(0, n, c) <= room)
    {
        return (0, n, cap);
    }
    let shown = entries.iter().position(|e| e.shown).unwrap_or(0);
    // As many as fit at the shortest names, starting as early as still shows the shown one.
    let cap = MIN_NAME;
    for from in 0..=shown {
        let to = (shown + 1..=n).rev().find(|&to| total(from, to, cap) <= room);
        if let Some(to) = to {
            return (from, to, cap);
        }
    }
    (shown, shown + 1, cap)
}

/// Draw the strip in `area` (its first row). Returns where each entry landed, with its index.
pub fn render(entries: &[Entry], area: Rect, buf: &mut Buffer, t: &Theme) -> Vec<(Rect, usize)> {
    let mut hits = Vec::new();
    if area.width == 0 || area.height == 0 || entries.is_empty() {
        return hits;
    }
    let row = Rect::new(area.x, area.y, area.width, 1);
    let base = Style::new().bg(t.surface).fg(t.fg);
    let muted = base.fg(t.muted);
    buf.set_style(row, base);
    let end = row.right();
    let put = |buf: &mut Buffer, x: u16, s: &str, style: Style| -> u16 {
        if x >= end {
            return x;
        }
        let (nx, _) = buf.set_stringn(x, row.y, s, (end - x) as usize, style);
        nx
    };
    let lead = LEAD.width() as u16;
    let tail_w = TAIL.width() as u16;
    let room = row.width.saturating_sub(lead);
    // The tail only when everything fits beside it.
    let (from, to, cap, tail) = match fit(entries, room.saturating_sub(tail_w)) {
        (0, to, cap) if to == entries.len() => (0, to, cap, true),
        _ => {
            let (f, t2, c) = fit(entries, room);
            (f, t2, c, false)
        }
    };
    let mut x = put(buf, row.x, LEAD, muted);
    if from > 0 {
        x = put(buf, x, "… ", muted);
    }
    for (i, e) in entries.iter().enumerate().take(to).skip(from) {
        if i > from {
            x = put(buf, x, "│", muted);
        }
        let style = if e.shown {
            Style::new().bg(t.accent).fg(t.accent_fg).add_modifier(Modifier::BOLD)
        } else {
            base
        };
        let start = x;
        x = put(buf, x, &format!(" {i} "), if e.shown { style } else { muted });
        if let Some((g, c)) = e.glyph {
            x = put(
                buf,
                x,
                &format!("{g} "),
                style.fg(if e.shown { t.accent_fg } else { c }),
            );
        }
        x = put(buf, x, &crate::pane_title::truncate(&e.name, cap), style);
        x = put(buf, x, " ", style);
        hits.push((Rect::new(start, row.y, x - start, 1), i));
    }
    if to < entries.len() {
        x = put(buf, x, &format!(" +{} ", entries.len() - to), muted);
    }
    if tail && x + tail_w <= end {
        put(buf, end - tail_w, TAIL, muted);
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::builtin;

    fn entry(name: &str, shown: bool) -> Entry {
        Entry {
            name: name.into(),
            glyph: None,
            shown,
        }
    }

    fn line(entries: &[Entry], w: u16) -> (String, Vec<(Rect, usize)>, Buffer) {
        let t = builtin("catppuccin-mocha").unwrap();
        let mut buf = Buffer::empty(Rect::new(0, 0, w, 1));
        let hits = render(entries, Rect::new(0, 0, w, 3), &mut buf, &t);
        let s = (0..w).map(|x| buf[(x, 0)].symbol().to_string()).collect::<String>();
        (s, hits, buf)
    }

    #[test]
    fn every_pane_numbered_with_the_shown_one_lit() {
        let es = [entry("nvim", false), entry("zsh", false), entry("claude", true)];
        let (s, hits, buf) = line(&es, 60);
        assert!(s.starts_with(" ◫ 0 nvim │ 1 zsh │ 2 claude "), "{s:?}");
        assert!(s.ends_with(" zoomed "), "the tail at the right: {s:?}");
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[1], (Rect::new(11, 0, 7, 1), 1), "` 1 zsh `, after `│`");
        let t = builtin("catppuccin-mocha").unwrap();
        let shown = hits[2].0;
        assert_eq!(buf[(shown.x + 3, 0)].bg, t.accent, "the shown pane is lit");
        assert_ne!(buf[(hits[0].0.x + 3, 0)].bg, t.accent);
    }

    #[test]
    fn agents_show_their_state() {
        let mut es = vec![entry("zsh", true), entry("claude", false)];
        es[1].glyph = Some(("●", Color::Red));
        let (s, hits, buf) = line(&es, 40);
        assert!(s.starts_with(" ◫ 0 zsh │ 1 ● claude "), "{s:?}");
        assert_eq!(buf[(hits[1].0.x + 3, 0)].fg, Color::Red);
    }

    #[test]
    fn tight_names_are_cut_then_panes_left_out_keeping_the_shown_one() {
        let es: Vec<Entry> = (0..3).map(|i| entry("a-long-program-name", i == 1)).collect();
        let (s, hits, _) = line(&es, 40);
        assert_eq!(hits.len(), 3, "{s:?}");
        assert_eq!(s.matches("a-long").count(), 3, "all three, cut evenly: {s:?}");
        assert_eq!(s.matches("…").count(), 3, "{s:?}");
        assert!(!s.contains("zoomed"), "no room for the tail");

        let es: Vec<Entry> = (0..8).map(|i| entry("program", i == 6)).collect();
        let (s, hits, _) = line(&es, 40);
        assert!(hits.iter().any(|&(_, i)| i == 6), "the shown one stays: {s:?}");
        assert!(s.contains("+1") || s.contains("… "), "{s:?}");
        assert!(s.width() <= 40);
    }

    #[test]
    fn nothing_to_draw_in_no_room() {
        let (_, hits, _) = line(&[], 20);
        assert!(hits.is_empty());
        let t = builtin("catppuccin-mocha").unwrap();
        let mut buf = Buffer::empty(Rect::new(0, 0, 1, 1));
        render(&[entry("x", true)], Rect::new(0, 0, 0, 1), &mut buf, &t);
    }
}
