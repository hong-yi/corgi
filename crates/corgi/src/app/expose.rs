//! The exposé (`C-b E`): every pane at once, in tiles under their workspaces. The layout and
//! the keys are `crate::expose`'s; here the tiles are gathered from the layout, the panes in
//! view attached (see `App::sync`), and drawn.

use super::*;
use crate::expose::{Expose, Grid, Outcome, Tile};
use crate::status;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use unicode_width::UnicodeWidthStr;

/// Below this the panes' shape isn't known yet: tiles four columns to a row.
const ASPECT: f32 = 0.25;

impl App {
    /// Every pane, by workspace, then window, then where it is in the window.
    fn expose_tiles(&self) -> (Vec<Tile>, Vec<usize>) {
        let mut tiles = Vec::new();
        let mut counts = Vec::new();
        for s in &self.doc.workspaces {
            let group = counts.len();
            let before = tiles.len();
            for w in &s.windows {
                for p in w.root.panes() {
                    tiles.push(Tile {
                        ws: s.id.clone(),
                        win: w.id.clone(),
                        pane: p.clone(),
                        group,
                    });
                }
            }
            if tiles.len() > before {
                counts.push(tiles.len() - before);
            }
        }
        (tiles, counts)
    }

    /// Where the tiles go: the whole screen, less a row for the title, one for the keys, and
    /// a column each side.
    fn expose_view(&self) -> Rect {
        let s = self.screen;
        Rect::new(
            s.x + 1.min(s.width),
            s.y + 1.min(s.height),
            s.width.saturating_sub(2),
            s.height.saturating_sub(2),
        )
    }

    fn expose_grid(&self) -> (Vec<Tile>, Grid, Rect) {
        let (tiles, counts) = self.expose_tiles();
        let view = self.expose_view();
        let area = self.tiling().area;
        let aspect = if area.width > 0 && area.height > 0 {
            area.height as f32 / area.width as f32
        } else {
            ASPECT
        };
        let g = crate::expose::grid(&counts, view.width, view.height, aspect);
        (tiles, g, view)
    }

    /// The panes whose tiles are in view now, while the exposé is up.
    pub(super) fn expose_in_view(&self) -> Vec<String> {
        let Mode::Expose(e) = &self.mode else { return Vec::new() };
        let (tiles, g, view) = self.expose_grid();
        tiles
            .into_iter()
            .zip(&g.tiles)
            .filter(|(_, r)| crate::expose::on_screen(**r, e.top, view).is_some())
            .map(|(t, _)| t.pane)
            .collect()
    }

    /// The size to look at a pane out of the layout with: the terminal's own (so attaching
    /// changes nothing), else what its window would give it.
    pub(super) fn peek_size(&self, id: &str) -> (u16, u16) {
        if let Some(t) = self.terminals.get(id)
            && t.cols > 0
            && t.rows > 0
        {
            return (t.cols, t.rows);
        }
        let area = self.tiling().area;
        let laid = self.doc.locate(id).and_then(|(si, wi)| {
            let w = &self.doc.workspaces[si].windows[wi];
            let frames = w.root.geometry_with(area, self.tiling().sep).0;
            self.inside(frames).into_iter().find(|(p, _)| p == id).map(|(_, r)| r)
        });
        laid.map_or((80, 24), |r| (r.width.max(1), r.height.max(1)))
    }

    pub(super) fn open_expose(&mut self) {
        let here = self.window().map(|w| w.focus.clone());
        let mut e = Expose::new(here);
        let (tiles, g, view) = self.expose_grid();
        let at = e.index(&tiles);
        e.select(&tiles, &g, at, view.height);
        self.mode = Mode::Expose(e);
    }

    pub(super) fn expose_key(&mut self, mut e: Expose, k: KeyEvent) {
        let (tiles, g, view) = self.expose_grid();
        match e.key(&k, &tiles, &g, view.height) {
            Outcome::Close => self.sync(),
            Outcome::Go(i) => self.expose_go(&tiles[i]),
            Outcome::Stay => {
                self.mode = Mode::Expose(e);
                self.sync();
            }
        }
    }

    fn expose_go(&mut self, t: &Tile) {
        self.go(crate::tree::Target::Pane {
            ws: t.ws.clone(),
            win: t.win.clone(),
            pane: t.pane.clone(),
        });
    }

    /// A click goes to the tile's pane; the wheel scrolls.
    pub(super) fn expose_mouse(&mut self, m: crossterm::event::MouseEvent) {
        let Mode::Expose(mut e) = std::mem::replace(&mut self.mode, Mode::Normal) else {
            return;
        };
        let (tiles, g, view) = self.expose_grid();
        let at = ratatui::layout::Position::new(m.column, m.row);
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let hit = g
                    .tiles
                    .iter()
                    .position(|r| crate::expose::on_screen(*r, e.top, view).is_some_and(|r| r.contains(at)));
                if let Some(i) = hit {
                    return self.expose_go(&tiles[i]);
                }
            }
            MouseEventKind::ScrollUp => e.wheel(&g, -3, view.height),
            MouseEventKind::ScrollDown => e.wheel(&g, 3, view.height),
            _ => {}
        }
        self.mode = Mode::Expose(e);
        self.sync();
    }

    pub(super) fn draw_expose(&mut self, f: &mut ratatui::Frame, e: &Expose) {
        let theme = self.theme;
        let screen = self.screen;
        f.render_widget(Clear, screen);
        let (tiles, g, view) = self.expose_grid();
        let at = e.index(&tiles);
        let ind = self.config.ui.indicators;
        let muted = Style::new().fg(theme.muted);
        let base = self.config.keys.preset.base_index();
        let here = self.window().map(|w| w.focus.clone());

        // The title row, and the keys at the bottom.
        let workspaces = g.headers.len();
        let title = format!(
            " Exposé · {} pane{} in {} workspace{}",
            tiles.len(),
            if tiles.len() == 1 { "" } else { "s" },
            workspaces,
            if workspaces == 1 { "" } else { "s" },
        );
        let top_row = Rect::new(screen.x, screen.y, screen.width, 1.min(screen.height));
        f.render_widget(
            Paragraph::new(Line::from(vec![Span::styled(
                title,
                Style::new().fg(theme.fg).add_modifier(Modifier::BOLD),
            )])),
            top_row,
        );
        if screen.height >= 2 {
            let keys = " ←↑↓→ move · Tab next workspace · 1-9 workspace · Enter go · Esc close";
            let bottom = Rect::new(screen.x, screen.bottom() - 1, screen.width, 1);
            f.render_widget(Paragraph::new(keys).style(muted), bottom);
        }
        if tiles.is_empty() {
            f.render_widget(Paragraph::new(" no panes").style(muted), view);
            return;
        }

        // A heading per workspace: its state, its name, its branch, how many panes.
        let mut group_ws: Vec<&str> = Vec::new();
        for t in &tiles {
            if group_ws.len() == t.group {
                group_ws.push(&t.ws);
            }
        }
        for (gi, h) in g.headers.iter().enumerate() {
            let Some(r) = crate::expose::on_screen(*h, e.top, view) else {
                continue;
            };
            let Some(s) = group_ws.get(gi).and_then(|id| self.doc.workspace(id)) else {
                continue;
            };
            let n = tiles.iter().filter(|t| t.group == gi).count();
            let state = status::rollup(
                s.windows
                    .iter()
                    .flat_map(|w| w.root.panes())
                    .filter_map(|p| self.terminals.get(p)),
            );
            let current = s.id == self.view;
            let mut spans = Vec::new();
            if gi < 9 {
                spans.push(Span::styled(format!("{} ", gi + 1), muted));
            }
            if let Some(a) = state {
                spans.push(Span::styled(
                    format!("{} ", status::glyph(a, ind)),
                    Style::new().fg(status::color(a, &theme)),
                ));
            }
            let name = Style::new()
                .fg(if current { theme.accent } else { theme.fg })
                .add_modifier(Modifier::BOLD);
            let label = self.ws_label(s);
            spans.push(Span::styled(label.clone(), name));
            let key = git_key(s.machine.as_deref(), &self.live_folder(s));
            if let Some(b) = self.branches.get(&key).filter(|b| **b != label) {
                spans.push(Span::styled(format!("  {b}"), muted));
            }
            if let Some(m) = &s.machine {
                spans.push(Span::styled(format!("  on {m}"), muted));
            }
            spans.push(Span::styled(
                format!(" · {n} pane{}", if n == 1 { "" } else { "s" }),
                muted,
            ));
            f.render_widget(Paragraph::new(Line::from(spans)), r);
        }

        // The tiles: each pane's screen, the bottom of it, in a box titled with its window.
        for (i, (t, r)) in tiles.iter().zip(&g.tiles).enumerate() {
            let Some(r) = crate::expose::on_screen(*r, e.top, view) else {
                continue;
            };
            let sel = i == at;
            let term = self.terminals.get(&t.pane);
            let agent = term.and_then(status::agent);
            let edge = if sel {
                theme.border_active
            } else {
                match agent {
                    Some(status::Agent::Blocked) => theme.blocked,
                    Some(status::Agent::Done) => theme.done,
                    _ => theme.border,
                }
            };
            let (wi, w) = self
                .doc
                .workspace(&t.ws)
                .and_then(|s| s.windows.iter().enumerate().find(|(_, w)| w.id == t.win))
                .map(|(wi, w)| (wi, Some(w)))
                .unwrap_or((0, None));
            let win_name = w.and_then(|w| w.name.clone());
            let summary = self.pane_summary(&t.pane);
            let mut label = format!("{}", wi + base);
            if let Some(n) = win_name.filter(|n| *n != summary) {
                label.push_str(&format!(":{n}"));
            }
            label.push_str(&format!(" › {summary}"));
            if here.as_deref() == Some(t.pane.as_str()) {
                label.push_str(" *");
            }
            let mut spans = vec![Span::raw(" ")];
            let mut room = r.width.saturating_sub(4);
            if let Some(a) = agent {
                let glyph = status::glyph(a, ind);
                spans.push(Span::styled(
                    format!("{glyph} "),
                    Style::new().fg(status::color(a, &theme)),
                ));
                room = room.saturating_sub(glyph.width() as u16 + 1);
            }
            let title_style = if sel {
                Style::new().fg(theme.fg).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(theme.fg)
            };
            spans.push(Span::styled(crate::pane_title::truncate(&label, room), title_style));
            spans.push(Span::raw(" "));
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(if sel { BorderType::Thick } else { theme.border_type() })
                .border_style(Style::new().fg(edge))
                .title(Line::from(spans));
            let inner = block.inner(r);
            f.render_widget(block, r);

            let down = self.down_machine(&t.pane).is_some();
            let shown = self.panes.get_mut(&t.pane).and_then(|p| {
                let state = p.state.clone();
                let frame = p.vt.frame().ok()?;
                let top = crate::expose::crop_top(frame.rows, inner.height, crate::ui::last_used_row(frame));
                crate::ui::draw_frame_from(f.buffer_mut(), inner, frame, top);
                Some(state)
            });
            if down {
                f.buffer_mut()
                    .set_style(inner, Style::new().fg(theme.muted).add_modifier(Modifier::DIM));
            }
            let say = match shown {
                None => Some("…".to_string()),
                Some(State::Live) => None,
                Some(State::Attaching) => Some("attaching…".into()),
                Some(State::Exited(_)) => Some("exited".into()),
                Some(State::Recovering(_)) => Some("waiting for its new shell…".into()),
                Some(State::Myself) => Some("corgi runs here".into()),
                Some(State::Offline) if down => Some("its machine is down".into()),
                Some(State::Offline) => Some("not attached".into()),
            };
            if let Some(msg) = say
                && inner.height > 0
            {
                let line = Rect::new(inner.x, inner.bottom() - 1, inner.width, 1);
                f.render_widget(Clear, line);
                f.render_widget(Paragraph::new(format!(" {msg}")).style(muted), line);
            }
        }
    }
}
