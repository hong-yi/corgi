//! The status line: the mode badge, the window tabs, usage segments and a message, in one row.
//!
//! It draws only what it's given, so it can be rendered into a plain buffer in tests, and it returns
//! where the clickable parts landed for the mouse.

use crate::sidebar::visible_tabs;
use crate::theme::Theme;
use crate::usage::{GAP, PAD};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};
use unicode_width::UnicodeWidthStr;

/// The most cells a tab's name takes; an agent's summary of what it's doing can run long.
const TAB_NAME: u16 = 24;

/// What a click on the status line lands on.
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    Window(String),
    NewWindow,
    /// The usage segments: their details.
    Usage,
}

/// One window's tab.
pub struct Tab {
    /// Its number as shown (the preset's base index already added).
    pub number: usize,
    pub name: String,
    /// `Z` zoomed, `*` active, `-` last, or nothing.
    pub flag: &'static str,
    pub active: bool,
    /// Its status glyph and colour, when its panes have an agent.
    pub dot: Option<(String, Color)>,
    pub id: String,
}

/// A placed usage segment: its text, whether its reading is stale, its colours.
pub type Placed = (String, bool, Style);

pub struct View<'a> {
    pub theme: &'a Theme,
    /// The mode badge's label and colour; an empty label hides it.
    pub badge: (&'a str, Color),
    /// A prompt's label and text: it takes the whole row after the badge.
    pub prompt: Option<(&'a str, &'a str)>,
    /// The workspace's windows, or `None` when there's no workspace.
    pub tabs: Option<&'a [Tab]>,
    /// Which of `tabs` is active: it's always kept in view.
    pub active: usize,
    /// Shown right-aligned, cut to fit; empty for none.
    pub message: &'a str,
    /// The usage segments that fit in the given number of columns.
    pub usage: &'a dyn Fn(usize) -> Vec<Placed>,
}

impl View<'_> {
    pub fn render(self, bar: Rect, buf: &mut Buffer) -> Vec<(Rect, Hit)> {
        let t = self.theme;
        let base = Style::new().bg(t.surface).fg(t.fg);
        let muted = Style::new().fg(t.muted).bg(t.surface);
        buf.set_style(bar, base);
        let mut hits = Vec::new();

        let (label, color) = self.badge;
        let mut lead = Vec::new();
        if !label.is_empty() {
            let style = Style::new().bg(color).fg(t.accent_fg).add_modifier(Modifier::BOLD);
            lead.push(Span::styled(format!(" {label} "), style));
            lead.push(Span::styled(" ", base));
        }
        let lead_w: u16 = lead.iter().map(|s| s.content.width() as u16).sum();
        if let Some((label, text)) = self.prompt {
            let mut spans = lead;
            spans.push(Span::styled(
                format!("{label} "),
                Style::new().fg(t.accent_fg).bg(t.prefix),
            ));
            spans.push(Span::raw(format!(" {text}")));
            Paragraph::new(Line::from(spans)).style(base).render(bar, buf);
            return hits;
        }
        Paragraph::new(Line::from(lead)).style(base).render(bar, buf);
        let bar = Rect::new(
            bar.x + lead_w.min(bar.width),
            bar.y,
            bar.width.saturating_sub(lead_w),
            1,
        );

        // Text at `x`, cut at the bar's end; `x` moves past it.
        let put = |buf: &mut Buffer, x: &mut u16, text: &str, style: Style| -> Rect {
            let w = (text.width() as u16).min(bar.right().saturating_sub(*x));
            let r = Rect::new(*x, bar.y, w, 1);
            Paragraph::new(text.to_string()).style(style).render(r, buf);
            *x += w;
            r
        };
        let right = self.message;
        let right_w = if right.is_empty() { 0 } else { right.width() as u16 + 2 };
        let mut x = bar.x;
        let Some(tabs) = self.tabs else {
            put(buf, &mut x, &format!(" {right} "), muted);
            return hits;
        };

        // Window tabs, scrolled to keep the active one in view, then a "+". Each is a block: the active one on the
        // accent, the others a step off the bar's background in plain text, a column of the bar between them.
        let style = |tab: &Tab| {
            if tab.active {
                Style::new().bg(t.accent).fg(t.accent_fg).add_modifier(Modifier::BOLD)
            } else {
                Style::new().bg(t.tab).fg(t.fg)
            }
        };
        let label = |tab: &Tab| {
            format!(
                " {}:{}{}",
                tab.number,
                crate::pane_title::truncate(&tab.name, TAB_NAME),
                tab.flag
            )
        };
        let widths: Vec<u16> = tabs
            .iter()
            .map(|tab| label(tab).width() as u16 + 2 + tab.dot.as_ref().map_or(0, |(g, _)| g.width() as u16 + 1))
            .collect();
        // Tabs come first: the right side only reserves a short minimum.
        let reserve = right_w.min(14);
        let avail = bar.right().saturating_sub(x).saturating_sub(reserve + 3);
        let (start, end) = visible_tabs(&widths, self.active, avail);
        if start > 0 {
            put(buf, &mut x, "‹", muted);
        }
        for (i, tab) in tabs[start..end].iter().enumerate() {
            if i > 0 {
                put(buf, &mut x, " ", base);
            }
            let style = style(tab);
            let mut r = put(buf, &mut x, &label(tab), style);
            // Inside the tab, on its background: the active tab's block takes it in too.
            if let Some((g, color)) = &tab.dot {
                r.width += put(buf, &mut x, " ", style).width;
                r.width += put(buf, &mut x, g, style.fg(*color)).width;
            }
            r.width += put(buf, &mut x, " ", style).width;
            hits.push((r, Hit::Window(tab.id.clone())));
        }
        if end < tabs.len() {
            put(buf, &mut x, "›", muted);
        }
        let plus = put(buf, &mut x, " + ", muted);
        hits.push((plus, Hit::NewWindow));

        // Usage, right-aligned before the message, in what the tabs leave (never over them).
        let right_x = bar.right().saturating_sub(right_w.min(bar.right().saturating_sub(x)));
        let free = right_x.saturating_sub(x + 2) as usize;
        let placed = (self.usage)(free);
        if !placed.is_empty() {
            // Blocks, each on its own colours, a column apart.
            let total: usize = placed.iter().map(|(t, ..)| t.width() + PAD).sum::<usize>() + GAP * (placed.len() - 1);
            let mut ux = right_x.saturating_sub(total as u16 + 1);
            let start = ux;
            for (i, (text, stale, style)) in placed.iter().enumerate() {
                if i > 0 {
                    put(buf, &mut ux, &" ".repeat(GAP), Style::new().bg(t.surface));
                }
                let style = if *stale {
                    style.add_modifier(Modifier::DIM)
                } else {
                    *style
                };
                put(buf, &mut ux, &format!(" {text} "), style);
            }
            hits.push((Rect::new(start, bar.y, ux - start, 1), Hit::Usage));
        }

        // Right-aligned in what the tabs left: the message, cut to fit.
        let room = bar.right().saturating_sub(x);
        let right_w = right_w.min(room);
        let mut rx = bar.right().saturating_sub(right_w).max(x);
        let fit = bar.right().saturating_sub(rx) as usize;
        if !right.is_empty() {
            let mut text = format!(" {right} ");
            if text.width() > fit && fit > 1 {
                text = text.chars().take(fit - 1).collect::<String>() + "…";
            }
            put(buf, &mut rx, &text, muted);
        }
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::builtin;

    fn tab(number: usize, name: &str, active: bool) -> Tab {
        Tab {
            number,
            name: name.into(),
            flag: if active { "*" } else { "" },
            active,
            dot: None,
            id: format!("w{number}"),
        }
    }

    fn none(_: usize) -> Vec<Placed> {
        Vec::new()
    }

    /// No badge, no prompt, no message, no usage; the first tab active.
    fn view<'a>(theme: &'a Theme, tabs: Option<&'a [Tab]>) -> View<'a> {
        View {
            theme,
            badge: ("", Color::Reset),
            prompt: None,
            tabs,
            active: 0,
            message: "",
            usage: &none,
        }
    }

    /// The row's text and the hits, drawn `width` columns wide.
    fn draw(view: View, width: u16) -> (String, Vec<(Rect, Hit)>) {
        let area = Rect::new(0, 0, width, 1);
        let mut buf = Buffer::empty(area);
        let hits = view.render(area, &mut buf);
        let text = (0..width).map(|x| buf[(x, 0)].symbol()).collect();
        (text, hits)
    }

    fn theme() -> Theme {
        builtin("catppuccin-mocha").unwrap()
    }

    #[test]
    fn badge_tabs_and_new_window_button() {
        let t = theme();
        let tabs = [tab(0, "zsh", true), tab(1, "vim", false)];
        let v = View {
            badge: ("NORMAL", Color::Green),
            ..view(&t, Some(&tabs))
        };
        let (text, hits) = draw(v, 40);
        assert_eq!(text.trim_end(), " NORMAL   0:zsh*   1:vim  +");
        let kinds: Vec<_> = hits.iter().map(|(_, h)| h.clone()).collect();
        assert_eq!(
            kinds,
            [Hit::Window("w0".into()), Hit::Window("w1".into()), Hit::NewWindow]
        );
        // Each tab's hit covers its label and the space after it, not the column between tabs.
        assert_eq!(hits[0].0, Rect::new(9, 0, 8, 1));
        assert_eq!(hits[1].0, Rect::new(18, 0, 7, 1));
    }

    #[test]
    fn inactive_tabs_are_blocks_of_plain_text_a_column_apart() {
        let t = theme();
        let tabs = [tab(0, "zsh", true), tab(1, "vim", false), tab(2, "git", false)];
        let area = Rect::new(0, 0, 30, 1);
        let mut buf = Buffer::empty(area);
        view(&t, Some(&tabs)).render(area, &mut buf);
        // " 0:zsh* " is 0..8, " 1:vim " 9..16, " 2:git " 17..24.
        assert_eq!((buf[(0, 0)].bg, buf[(1, 0)].fg), (t.accent, t.accent_fg));
        for x in [9, 10, 15, 17, 23] {
            assert_eq!(buf[(x, 0)].bg, t.tab, "inactive tab at {x}");
        }
        assert_eq!(buf[(10, 0)].fg, t.fg);
        for x in [8, 16, 24] {
            assert_eq!(buf[(x, 0)].bg, t.surface, "bar between tabs at {x}");
        }
        assert_ne!(t.tab, t.surface);
    }

    #[test]
    fn a_long_tab_name_is_cut() {
        let t = theme();
        let tabs = [
            tab(0, "Refactoring the parser to handle nested blocks", true),
            tab(1, "vim", false),
        ];
        let (text, _) = draw(view(&t, Some(&tabs)), 60);
        assert_eq!(text.trim_end(), " 0:Refactoring the parser …*   1:vim  +");
    }

    #[test]
    fn a_prompt_takes_the_row() {
        let t = theme();
        let tabs = [tab(0, "zsh", true)];
        let v = View {
            badge: ("RENAME", Color::Blue),
            prompt: Some(("name:", "work")),
            message: "hello",
            ..view(&t, Some(&tabs))
        };
        let (text, hits) = draw(v, 40);
        assert_eq!(text.trim_end(), " RENAME  name:  work");
        assert!(hits.is_empty());
    }

    #[test]
    fn without_a_workspace_only_the_message_shows() {
        let t = theme();
        let v = View {
            message: "core: reconnecting…",
            ..view(&t, None)
        };
        let (text, hits) = draw(v, 40);
        assert_eq!(text.trim_end(), " core: reconnecting…");
        assert!(hits.is_empty());
    }

    #[test]
    fn the_message_is_right_aligned_and_cut_before_the_tabs() {
        let t = theme();
        let tabs = [tab(0, "zsh", true)];
        let v = View {
            message: "saved",
            ..view(&t, Some(&tabs))
        };
        assert_eq!(draw(v, 30).0, " 0:zsh*  +              saved ");
        let v = View {
            message: "config reloaded from disk",
            ..view(&t, Some(&tabs))
        };
        assert_eq!(draw(v, 20).0, " 0:zsh*  +  config …");
    }

    #[test]
    fn tabs_that_dont_fit_scroll_to_the_active_one() {
        let t = theme();
        let tabs: Vec<Tab> = (0..8).map(|i| tab(i, "shell", i == 6)).collect();
        let v = View {
            active: 6,
            ..view(&t, Some(&tabs))
        };
        let (text, hits) = draw(v, 30);
        assert!(text.starts_with('‹'), "{text}");
        assert!(text.contains("6:shell*"), "{text}");
        assert!(hits.iter().any(|(_, h)| *h == Hit::Window("w6".into())));
        assert!(!hits.iter().any(|(_, h)| *h == Hit::Window("w0".into())));
        assert_eq!(hits.last().map(|(_, h)| h), Some(&Hit::NewWindow));
    }

    #[test]
    fn a_status_dot_sits_inside_its_tab() {
        let t = theme();
        let mut claude = tab(0, "claude", false);
        claude.dot = Some(("●".into(), Color::Yellow));
        let tabs = [claude];
        let (text, hits) = draw(view(&t, Some(&tabs)), 30);
        assert_eq!(text.trim_end(), " 0:claude ●  +");
        assert_eq!(hits[0].0, Rect::new(0, 0, 12, 1));
    }

    #[test]
    fn usage_goes_right_of_the_tabs_and_left_of_the_message() {
        let t = theme();
        let tabs = [tab(0, "zsh", true)];
        let asked = std::cell::Cell::new(0);
        let usage = |free: usize| {
            asked.set(free);
            vec![
                ("5h 40%".to_string(), false, Style::new()),
                ("2 agents".to_string(), true, Style::new()),
            ]
        };
        let v = View {
            message: "hi",
            usage: &usage,
            ..view(&t, Some(&tabs))
        };
        let (text, hits) = draw(v, 50);
        assert_eq!(text, " 0:zsh*  +                 5h 40%   2 agents   hi ");
        // Between the "+" (ending at 11) and the message (from 46), less a column on each side.
        assert_eq!(asked.get(), 46 - 11 - 2);
        let (r, h) = hits.last().unwrap();
        assert_eq!(*h, Hit::Usage);
        assert_eq!(*r, Rect::new(26, 0, 19, 1));
    }
}
