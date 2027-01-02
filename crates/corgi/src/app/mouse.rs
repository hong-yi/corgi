//! The mouse for the program in a pane or a popup: once it asks for mouse reports (vim's
//! `mouse=a`, lazygit, htop), its clicks, drags, motion and wheel are sent to it, in the format
//! it asked for; a button pressed in a pane keeps its drag and release there. Shift held: corgi's
//! own (select and copy, the menu), as terminals do. A full-screen program that didn't ask (less,
//! man) gets the wheel as arrow keys. An open popup is the only one that gets the mouse.

use super::*;
use corgi_vt::{Key, Mods, MouseAction, MouseButton as Btn, Named};
use crossterm::event::MouseEvent;

/// The buttons pressed in a pane (or popup) for its program.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Grab {
    pane: String,
    buttons: Vec<MouseButton>,
    /// Where in the pane the pointer was last.
    at: (u16, u16),
}

impl Grab {
    /// `b` was pressed in `pane`. Buttons held there already stay held.
    fn press(held: &mut Option<Grab>, pane: &str, b: MouseButton, at: (u16, u16)) {
        match held {
            Some(g) if g.pane == pane => {
                g.buttons.push(b);
                g.at = at;
            }
            _ => {
                *held = Some(Grab {
                    pane: pane.to_string(),
                    buttons: vec![b],
                    at,
                });
            }
        }
    }

    /// The pane `b` is held in.
    fn holder(held: &Option<Grab>, b: MouseButton) -> Option<&String> {
        held.as_ref().filter(|g| g.buttons.contains(&b)).map(|g| &g.pane)
    }

    /// `b` isn't held any more.
    fn let_go(held: &mut Option<Grab>, b: MouseButton) {
        if let Some(g) = held {
            g.buttons.retain(|x| *x != b);
            if g.buttons.is_empty() {
                *held = None;
            }
        }
    }
}

/// Where in `r` a point of the screen is, from its top left; outside it, its nearest edge.
fn within(r: Rect, (x, y): (u16, u16)) -> (u16, u16) {
    (
        x.saturating_sub(r.x).min(r.width.saturating_sub(1)),
        y.saturating_sub(r.y).min(r.height.saturating_sub(1)),
    )
}

fn vt_button(b: MouseButton) -> Btn {
    match b {
        MouseButton::Left => Btn::Left,
        MouseButton::Right => Btn::Right,
        MouseButton::Middle => Btn::Middle,
    }
}

impl App {
    /// The terminals the mouse reaches, and where each is: an open popup's alone, else the panes.
    fn mouse_rects(&self) -> Vec<(String, Rect)> {
        match (&self.popup, self.popup_box()) {
            (Some(p), Some((_, inner))) => vec![(p.addr.clone(), inner)],
            _ => self.rects(),
        }
    }

    /// True if the program in a pane, or in the popup, took it.
    pub(super) fn mouse_to_program(&mut self, m: MouseEvent) -> bool {
        let at = ratatui::layout::Position::new(m.column, m.row);
        let mut rects = self.mouse_rects().into_iter();
        let target = match m.kind {
            // A held button stays with the pane it was pressed in, wherever it goes and even if
            // Shift is held by now. One pressed elsewhere isn't the program's.
            MouseEventKind::Drag(b) | MouseEventKind::Up(b) => {
                let holder = Grab::holder(&self.grab, b).cloned();
                if let MouseEventKind::Up(_) = m.kind {
                    Grab::let_go(&mut self.grab, b);
                }
                rects.find(|(id, _)| holder.as_ref() == Some(id))
            }
            _ => {
                if let MouseEventKind::Down(b) = m.kind {
                    Grab::let_go(&mut self.grab, b);
                }
                if m.modifiers.contains(KeyModifiers::SHIFT) {
                    return false;
                }
                rects.find(|(_, r)| r.contains(at))
            }
        };
        let Some((id, r)) = target else { return false };
        if self.myself.as_deref() == Some(id.as_str()) {
            return false;
        }
        let Some(p) = self.panes.get_mut(&id).filter(|p| p.state == State::Live) else {
            return false;
        };
        if !p.vt.mouse_tracking() {
            // A full-screen program without the mouse: the wheel as arrow keys.
            let arrow = match m.kind {
                MouseEventKind::ScrollUp => Named::Up,
                MouseEventKind::ScrollDown => Named::Down,
                _ => return false,
            };
            if !p.vt.alternate_screen() {
                return false;
            }
            for _ in 0..3 {
                let bytes = p.vt.encode_key(&Key::Named(arrow, Mods::default()));
                p.input(&bytes);
            }
            return true;
        }
        let (action, btn) = match m.kind {
            MouseEventKind::Down(b) => (MouseAction::Press, Some(vt_button(b))),
            MouseEventKind::Up(b) => (MouseAction::Release, Some(vt_button(b))),
            MouseEventKind::Drag(b) => (MouseAction::Motion, Some(vt_button(b))),
            MouseEventKind::Moved => (MouseAction::Motion, None),
            MouseEventKind::ScrollUp => (MouseAction::Press, Some(Btn::WheelUp)),
            MouseEventKind::ScrollDown => (MouseAction::Press, Some(Btn::WheelDown)),
            MouseEventKind::ScrollLeft => (MouseAction::Press, Some(Btn::WheelLeft)),
            MouseEventKind::ScrollRight => (MouseAction::Press, Some(Btn::WheelRight)),
        };
        let mut mods = Mods::default();
        if m.modifiers.contains(KeyModifiers::CONTROL) {
            mods = Mods(mods.0 | Mods::CTRL.0);
        }
        if m.modifiers.contains(KeyModifiers::ALT) {
            mods = Mods(mods.0 | Mods::ALT.0);
        }
        // Where in the pane (dragged outside it: its nearest edge).
        let cell = within(r, (m.column, m.row));
        let pressed = matches!(m.kind, MouseEventKind::Drag(_));
        let bytes = p.vt.encode_mouse(action, btn, cell, mods, pressed);
        if !bytes.is_empty() {
            p.input(&bytes);
        }
        match m.kind {
            MouseEventKind::Down(b) => {
                Grab::press(&mut self.grab, &id, b, cell);
                // A click there gives it the keys too (an open popup has them).
                if self.popup.is_none() {
                    self.focus_pane(&id);
                }
            }
            MouseEventKind::Drag(_) => {
                if let Some(g) = &mut self.grab {
                    g.at = cell;
                }
            }
            _ => {}
        }
        true
    }

    /// A popup comes or goes: what the mouse was doing ends. The program a button was pressed in
    /// hears it let go, where the pointer was last, since the release itself won't reach it.
    pub(super) fn end_press(&mut self) {
        self.press = None;
        if std::mem::take(&mut self.dragging) {
            self.save_view();
        }
        let Some(g) = self.grab.take() else { return };
        let Some(p) = self.panes.get_mut(&g.pane).filter(|p| p.state == State::Live) else {
            return;
        };
        let cell = within(Rect::new(0, 0, p.size.0, p.size.1), g.at);
        for b in g.buttons {
            let up = MouseAction::Release;
            let bytes = p.vt.encode_mouse(up, Some(vt_button(b)), cell, Mods::default(), false);
            p.input(&bytes);
        }
    }

    /// The mouse over an open popup whose program didn't take it: the wheel scrolls its history,
    /// and the rest does nothing, in it or behind it.
    pub(super) fn popup_mouse(&mut self, m: MouseEvent) {
        let at = ratatui::layout::Position::new(m.column, m.row);
        if let Some((id, _)) = self.mouse_rects().into_iter().find(|(_, r)| r.contains(at)) {
            self.wheel(&id, m.kind);
        }
    }

    /// The wheel over a pane or popup that corgi keeps: its history.
    pub(super) fn wheel(&mut self, pane: &str, kind: MouseEventKind) {
        let lines = match kind {
            MouseEventKind::ScrollUp => -3,
            MouseEventKind::ScrollDown => 3,
            _ => return,
        };
        if let Some(p) = self.panes.get_mut(pane) {
            p.vt.scroll(lines);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_are_the_programs_own_and_stop_at_its_edges() {
        let r = Rect::new(10, 5, 20, 8);
        assert_eq!(within(r, (10, 5)), (0, 0));
        assert_eq!(within(r, (14, 7)), (4, 2));
        assert_eq!(within(r, (29, 12)), (19, 7), "its last cell");
        assert_eq!(within(r, (30, 13)), (19, 7), "just past it");
        assert_eq!(within(r, (0, 99)), (0, 7));
        assert_eq!(within(r, (99, 0)), (19, 0));
        // No room inside the border: no panic.
        assert_eq!(within(Rect::new(4, 4, 0, 0), (9, 9)), (0, 0));
    }

    #[test]
    fn buttons_are_held_where_they_were_pressed() {
        use MouseButton::{Left, Right};
        let mut held = None;
        assert_eq!(Grab::holder(&held, Left), None);
        Grab::press(&mut held, "t1", Left, (1, 1));
        Grab::press(&mut held, "t1", Right, (2, 2));
        assert_eq!(Grab::holder(&held, Left).unwrap(), "t1");
        // One let go: the other is still held there.
        Grab::let_go(&mut held, Left);
        assert_eq!(Grab::holder(&held, Left), None);
        assert_eq!(Grab::holder(&held, Right).unwrap(), "t1");
        Grab::let_go(&mut held, Right);
        assert_eq!(held, None);
        // Pressed in another pane: that one has it now.
        Grab::press(&mut held, "t1", Left, (0, 0));
        Grab::press(&mut held, "t2", Right, (0, 0));
        assert_eq!(Grab::holder(&held, Left), None);
        assert_eq!(Grab::holder(&held, Right).unwrap(), "t2");
    }
}
