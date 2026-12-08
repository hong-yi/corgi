//! Exposé (`C-b E`, `expose`): every pane of every window, in every workspace, at once, each
//! in a tile showing what's on its screen, grouped under its workspace. Arrows move between
//! the tiles, Enter goes to the pane. Pure: where the tiles go, how the cursor moves and
//! scrolls, and which part of a pane's screen fits in its tile.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

/// One pane's tile, in the order they're laid out: workspaces, then their windows, then each
/// window's panes in layout order.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub ws: String,
    pub win: String,
    pub pane: String,
    /// Which group (workspace) it's in: an index into the groups as laid out.
    pub group: usize,
}

/// Where everything goes, in content coordinates: `y` from 0 at the first workspace's heading,
/// `x` from 0 at the left of the area. The view scrolls over it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grid {
    /// Each group's heading row.
    pub headers: Vec<Rect>,
    /// Each tile, in the order of the tiles given.
    pub tiles: Vec<Rect>,
    /// How tall it all is.
    pub height: u16,
}

/// The narrowest tile: room for a title and a prompt.
pub const MIN_W: u16 = 24;
/// The shortest tile: its box and a few rows.
pub const MIN_H: u16 = 6;
/// Blank columns between tiles side by side.
const GAP: u16 = 1;

/// Lay out groups of `counts` tiles in `width × height`, filling it. The number of columns is the
/// one that shows the most of each pane: `aspect` is a pane's rows per column (the panes' area on
/// screen), so a tile's inner width counts as far as its height would show a pane that shape.
/// The tiles then stretch to fill the area, a group's short last row across the whole width;
/// when even the shortest tiles don't fit on one screen, they keep that height and it scrolls.
pub fn grid(counts: &[usize], width: u16, height: u16, aspect: f32) -> Grid {
    let width = width.max(1);
    let max_cols = ((width + GAP) / (MIN_W + GAP)).max(1);
    // Headings, and the blank row between groups.
    let fixed = counts.len() as u16 * 2 - (!counts.is_empty()) as u16;
    let rows = |cols: u16| counts.iter().map(|&n| n.div_ceil(cols as usize) as u16).sum::<u16>();
    let room = height.saturating_sub(fixed);
    // How much of a pane `cols` across shows: its tiles' inner width, or as many columns as
    // their inner height shows of a pane shaped like the real ones, whichever is less.
    let fit = |cols: u16| {
        let w = (width - (cols - 1) * GAP) / cols;
        let h = room / rows(cols).max(1);
        (h >= MIN_H).then(|| (w.saturating_sub(2) as f32).min(h.saturating_sub(2) as f32 / aspect.max(0.01)))
    };
    // The best fit; on a tie, fewer columns (bigger tiles).
    let best =
        (1..=max_cols)
            .filter_map(|c| fit(c).map(|f| (c, f)))
            .fold(None::<(u16, f32)>, |best, (c, f)| match best {
                Some((_, b)) if b >= f => best,
                _ => Some((c, f)),
            });
    let (cols, fill) = match best {
        Some((c, _)) => (c, true),
        None => (max_cols, false),
    };
    let tile_rows = rows(cols).max(1);
    // Row `i` (counted across groups): the rows share what's left, the first ones a row more.
    let row_h = |i: u16| match fill {
        true => room / tile_rows + (i < room % tile_rows) as u16,
        false => MIN_H,
    };
    // `k` tiles across the whole width: the first ones a column wider.
    let across = |k: u16| {
        let total = width.saturating_sub((k - 1) * GAP);
        (0..k)
            .scan(0, move |x, i| {
                let w = total / k + (i < total % k) as u16;
                let r = (*x, w);
                *x += w + GAP;
                Some(r)
            })
            .collect::<Vec<_>>()
    };
    let mut g = Grid::default();
    let (mut y, mut row) = (0, 0);
    for (i, &n) in counts.iter().enumerate() {
        if i > 0 {
            y += 1;
        }
        g.headers.push(Rect::new(0, y, width, 1));
        y += 1;
        let mut left = n as u16;
        while left > 0 {
            let k = left.min(cols);
            let h = row_h(row);
            for (x, w) in across(k) {
                g.tiles.push(Rect::new(x, y, w, h));
            }
            (y, row, left) = (y + h, row + 1, left - k);
        }
    }
    g.height = y;
    g
}

/// The first row of a pane's screen to show in a tile `inner_h` rows tall: the bottom of what's
/// there (`anchor`, the cursor or the last row with text), so a shell shows its prompt and the
/// lines above it.
pub fn crop_top(rows: u16, inner_h: u16, anchor: u16) -> u16 {
    if rows <= inner_h {
        return 0;
    }
    (anchor + 1).saturating_sub(inner_h).min(rows - inner_h)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Move {
    Left,
    Right,
    Up,
    Down,
    NextGroup,
    PrevGroup,
    First,
    Last,
    /// The first tile of this group (0 is the first).
    Group(usize),
}

/// The tile `m` goes to from `at`. Left and right go through the tiles in order (so past a row's
/// end to the next row); up and down go to the nearest row above or below, whichever group
/// it's in, to the tile closest across.
pub fn step(tiles: &[Tile], g: &Grid, at: usize, m: Move) -> usize {
    let n = g.tiles.len();
    if n == 0 {
        return 0;
    }
    let at = at.min(n - 1);
    let mid = |r: &Rect| r.x as i32 + r.width as i32 / 2;
    let cur = g.tiles[at];
    let vertical = |above: bool| {
        let row = g
            .tiles
            .iter()
            .filter(|r| if above { r.y < cur.y } else { r.y > cur.y })
            .map(|r| r.y)
            .reduce(|a, b| if above { a.max(b) } else { a.min(b) });
        let Some(row) = row else { return at };
        (0..n)
            .filter(|&i| g.tiles[i].y == row)
            .min_by_key(|&i| (mid(&g.tiles[i]) - mid(&cur)).abs())
            .unwrap_or(at)
    };
    let first_of = |group: usize| tiles.iter().position(|t| t.group == group);
    match m {
        Move::Left => at.saturating_sub(1),
        Move::Right => (at + 1).min(n - 1),
        Move::Up => vertical(true),
        Move::Down => vertical(false),
        Move::First => 0,
        Move::Last => n - 1,
        Move::NextGroup => first_of(tiles[at].group + 1).unwrap_or(at),
        Move::PrevGroup => {
            let group = tiles[at].group;
            // In a group's first tile: the group before; else this group's first.
            match first_of(group) {
                Some(f) if f < at => f,
                _ if group > 0 => first_of(group - 1).unwrap_or(at),
                _ => at,
            }
        }
        Move::Group(i) => first_of(i).unwrap_or(at),
    }
}

/// The first content row to show in a view `view_h` tall, so the tile at `at` is in sight
/// (with its group's heading, when it's in the group's first row), moving as little as can be.
pub fn scroll(tiles: &[Tile], g: &Grid, at: usize, top: u16, view_h: u16) -> u16 {
    let max = g.height.saturating_sub(view_h);
    let Some(r) = g.tiles.get(at) else { return top.min(max) };
    let header = tiles.get(at).and_then(|t| g.headers.get(t.group));
    let first_row = header.is_some_and(|h| h.y + 1 == r.y);
    let want_top = if first_row { header.map_or(r.y, |h| h.y) } else { r.y };
    let top = if want_top < top {
        want_top
    } else if r.bottom() > top + view_h {
        r.bottom().saturating_sub(view_h)
    } else {
        top
    };
    top.min(max)
}

/// `r` moved up by `top` and onto `area`, if all of it is in view.
pub fn on_screen(r: Rect, top: u16, area: Rect) -> Option<Rect> {
    if r.y < top || r.bottom() > top + area.height || r.right() > area.width {
        return None;
    }
    Some(Rect::new(area.x + r.x, area.y + r.y - top, r.width, r.height))
}

/// The exposé's state: the tile under the cursor (by pane, so it stays put when panes come and
/// go), and how far down it's scrolled.
#[derive(Clone, Debug, Default)]
pub struct Expose {
    pub at: Option<String>,
    pub top: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Close,
    /// Go to this tile's pane.
    Go(usize),
}

impl Expose {
    /// Opened on this pane (the one you're in).
    pub fn new(at: Option<String>) -> Expose {
        Expose { at, top: 0 }
    }

    /// The cursor's tile: the pane it's on, else the first.
    pub fn index(&self, tiles: &[Tile]) -> usize {
        self.at
            .as_ref()
            .and_then(|p| tiles.iter().position(|t| &t.pane == p))
            .unwrap_or(0)
    }

    /// Put the cursor on tile `i`, scrolled into view.
    pub fn select(&mut self, tiles: &[Tile], g: &Grid, i: usize, view_h: u16) {
        if let Some(t) = tiles.get(i) {
            self.at = Some(t.pane.clone());
        }
        self.top = scroll(tiles, g, i, self.top, view_h);
    }

    /// Scroll by `rows` (the wheel), the cursor staying where it is.
    pub fn wheel(&mut self, g: &Grid, rows: i32, view_h: u16) {
        let max = g.height.saturating_sub(view_h) as i32;
        self.top = (self.top as i32 + rows).clamp(0, max) as u16;
    }

    pub fn key(&mut self, k: &KeyEvent, tiles: &[Tile], g: &Grid, view_h: u16) -> Outcome {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let at = self.index(tiles);
        let m = match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return Outcome::Close,
            KeyCode::Char('c' | 'g') if ctrl => return Outcome::Close,
            KeyCode::Enter | KeyCode::Char(' ') if !tiles.is_empty() => return Outcome::Go(at),
            KeyCode::Left | KeyCode::Char('h') => Move::Left,
            KeyCode::Right | KeyCode::Char('l') => Move::Right,
            KeyCode::Up | KeyCode::Char('k') => Move::Up,
            KeyCode::Down | KeyCode::Char('j') => Move::Down,
            KeyCode::Tab => Move::NextGroup,
            KeyCode::BackTab => Move::PrevGroup,
            KeyCode::Home | KeyCode::Char('g') => Move::First,
            KeyCode::End | KeyCode::Char('G') => Move::Last,
            KeyCode::Char(c @ '1'..='9') => Move::Group(c as usize - '1' as usize),
            _ => return Outcome::Stay,
        };
        let i = step(tiles, g, at, m);
        self.select(tiles, g, i, view_h);
        Outcome::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiles(counts: &[usize]) -> Vec<Tile> {
        counts
            .iter()
            .enumerate()
            .flat_map(|(g, &n)| {
                (0..n).map(move |i| Tile {
                    ws: format!("s{g}"),
                    win: "w".into(),
                    pane: format!("t{g}.{i}"),
                    group: g,
                })
            })
            .collect()
    }

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn one_pane_fills_the_screen() {
        let g = grid(&[1], 100, 40, 0.25);
        assert_eq!(g.headers, vec![Rect::new(0, 0, 100, 1)]);
        assert_eq!(g.tiles, vec![Rect::new(0, 1, 100, 39)]);
        assert_eq!(g.height, 40);
    }

    #[test]
    fn a_few_panes_fill_the_screen_two_across() {
        // One workspace, three panes, a 100 × 40 area, panes 4 columns per row.
        let g = grid(&[3], 100, 40, 0.25);
        assert_eq!(g.headers, vec![Rect::new(0, 0, 100, 1)]);
        // Two across shows the most of each: 50 and 49 wide, the 39 rows shared.
        assert_eq!(g.tiles[0], Rect::new(0, 1, 50, 20));
        assert_eq!(g.tiles[1], Rect::new(51, 1, 49, 20));
        assert_eq!(
            g.tiles[2],
            Rect::new(0, 21, 100, 19),
            "the third alone: the whole width"
        );
        assert_eq!(g.height, 40, "to the bottom");
    }

    #[test]
    fn more_panes_mean_more_columns_to_fit_one_screen() {
        let g = grid(&[4, 4], 120, 30, 0.25);
        // Two or three across leave tiles 6 rows tall; four across, one row each, shows the most.
        assert_eq!(g.tiles[0].width, 30);
        assert_eq!(g.tiles[3], Rect::new(91, 1, 29, 14));
        assert_eq!(g.height, 30);
        // The second group: a blank row, its heading, its tiles.
        let h = g.headers[1];
        assert_eq!(h.y, g.tiles[3].bottom() + 1);
        assert_eq!(g.tiles[4].y, h.y + 1);
    }

    #[test]
    fn too_many_to_fit_squeeze_then_scroll() {
        let g = grid(&[30], 80, 20, 0.25);
        // Three across at the narrowest, as short as a tile goes; taller than the view.
        assert_eq!(g.tiles[0].width, 26);
        assert_eq!(g.tiles[0].height, MIN_H);
        assert!(g.height > 20);
    }

    #[test]
    fn narrow_screens_have_one_column() {
        let g = grid(&[2], 30, 40, 0.25);
        assert_eq!(g.tiles[0], Rect::new(0, 1, 30, 20));
        assert_eq!(g.tiles[1], Rect::new(0, 21, 30, 19));
    }

    #[test]
    fn no_workspaces_no_tiles() {
        let g = grid(&[], 80, 20, 0.25);
        assert!(g.tiles.is_empty() && g.headers.is_empty());
        assert_eq!(g.height, 0);
    }

    #[test]
    fn crop_keeps_the_bottom_of_whats_there() {
        assert_eq!(crop_top(10, 20, 3), 0, "fits: from the top");
        assert_eq!(crop_top(50, 10, 4), 0, "text only near the top: from the top");
        assert_eq!(crop_top(50, 10, 30), 21, "the cursor on the last row shown");
        assert_eq!(crop_top(50, 10, 49), 40);
        assert_eq!(crop_top(50, 10, 200), 40, "never past the end");
    }

    #[test]
    fn arrows_move_across_rows_and_groups() {
        let t = tiles(&[3, 2]);
        let g = grid(&[3, 2], 100, 60, 0.25);
        // Two across: group 0 is [0 1] [2]; group 1 is [3 4].
        assert_eq!(step(&t, &g, 0, Move::Right), 1);
        assert_eq!(step(&t, &g, 1, Move::Right), 2, "past a row's end: the next row");
        assert_eq!(step(&t, &g, 0, Move::Left), 0, "stops at the first");
        assert_eq!(step(&t, &g, 4, Move::Right), 4, "and the last");
        assert_eq!(step(&t, &g, 1, Move::Down), 2, "the row below, nearest across");
        assert_eq!(step(&t, &g, 2, Move::Down), 3, "into the next group");
        assert_eq!(step(&t, &g, 4, Move::Up), 2);
        assert_eq!(step(&t, &g, 0, Move::Up), 0, "nothing above");
        assert_eq!(step(&t, &g, 1, Move::NextGroup), 3);
        assert_eq!(step(&t, &g, 4, Move::PrevGroup), 3, "this group's first");
        assert_eq!(step(&t, &g, 3, Move::PrevGroup), 0, "then the one before");
        assert_eq!(step(&t, &g, 0, Move::Group(1)), 3);
        assert_eq!(step(&t, &g, 0, Move::Group(5)), 0, "no such group");
        assert_eq!(step(&t, &g, 0, Move::Last), 4);
    }

    #[test]
    fn scrolling_keeps_the_cursor_and_its_heading_in_sight() {
        let t = tiles(&[30]);
        let g = grid(&[30], 80, 20, 0.25);
        // Down to the last row: scrolled so its bottom is the view's.
        let last = t.len() - 1;
        let top = scroll(&t, &g, last, 0, 20);
        assert_eq!(top, g.height - 20);
        // Back to the first: up to the heading.
        assert_eq!(scroll(&t, &g, 0, top, 20), 0);
        // Already in view: no move.
        assert_eq!(scroll(&t, &g, 4, 3, 20), 3);
    }

    #[test]
    fn on_screen_only_whole_tiles() {
        let area = Rect::new(2, 1, 50, 10);
        assert_eq!(on_screen(Rect::new(0, 3, 20, 5), 2, area), Some(Rect::new(2, 2, 20, 5)));
        assert_eq!(on_screen(Rect::new(0, 1, 20, 5), 2, area), None, "cut at the top");
        assert_eq!(on_screen(Rect::new(0, 8, 20, 5), 2, area), None, "cut at the bottom");
    }

    #[test]
    fn keys_move_go_and_close() {
        let t = tiles(&[3, 2]);
        let g = grid(&[3, 2], 100, 60, 0.25);
        let mut e = Expose::new(Some("t0.1".into()));
        assert_eq!(e.key(&key(KeyCode::Char('j')), &t, &g, 60), Outcome::Stay);
        assert_eq!(e.at.as_deref(), Some("t0.2"));
        e.key(&key(KeyCode::Tab), &t, &g, 60);
        assert_eq!(e.at.as_deref(), Some("t1.0"));
        e.key(&key(KeyCode::Char('1')), &t, &g, 60);
        assert_eq!(e.at.as_deref(), Some("t0.0"));
        assert_eq!(e.key(&key(KeyCode::Right), &t, &g, 60), Outcome::Stay);
        assert_eq!(e.key(&key(KeyCode::Enter), &t, &g, 60), Outcome::Go(1));
        assert_eq!(e.key(&key(KeyCode::Esc), &t, &g, 60), Outcome::Close);
        assert_eq!(e.key(&key(KeyCode::Char('q')), &t, &g, 60), Outcome::Close);
    }

    #[test]
    fn a_pane_that_went_away_puts_the_cursor_on_the_first() {
        let t = tiles(&[2]);
        let e = Expose::new(Some("gone".into()));
        assert_eq!(e.index(&t), 0);
    }

    #[test]
    fn the_wheel_scrolls_within_bounds() {
        let g = grid(&[30], 80, 20, 0.25);
        let mut e = Expose::default();
        e.wheel(&g, -3, 20);
        assert_eq!(e.top, 0);
        e.wheel(&g, 1000, 20);
        assert_eq!(e.top, g.height - 20);
    }
}
