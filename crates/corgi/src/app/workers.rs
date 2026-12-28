//! Workers in the app (see `crate::workers`): peeking at one in a popup, and noticing new ones.

use super::popup::Ask;
use super::*;
use crate::commands::Size;
use crate::workers::{self, Workers};

impl App {
    /// Each pane's workers now.
    pub(super) fn workers(&self) -> Workers {
        workers::of(&self.doc, &self.terminals)
    }

    /// The pane `addr` works for, if it's a worker.
    pub(super) fn worker_owner(&self, addr: &str) -> Option<String> {
        workers::owner(&self.doc, &self.terminals, addr).cloned()
    }

    /// A worker's terminal in a popup, to watch it or answer it. Closing the popup leaves the
    /// worker running.
    pub(super) fn peek(&mut self, addr: &str) {
        let Some(t) = self.terminals.get(addr).filter(|t| t.is_live()).cloned() else {
            self.notify(format!("{addr} has ended"));
            return;
        };
        match &self.popup {
            Some(p) if p.peek || p.toggle.is_some() => self.hide_popup(),
            Some(_) => {
                self.notify("a popup is open already".into());
                return;
            }
            None => {}
        }
        self.toasts.dismiss_pane(addr);
        let focus = self.window().map(|w| w.focus.clone()).unwrap_or_default();
        self.peeked = Some((addr.to_string(), focus));
        let ask = Ask {
            cmd: None,
            cwd: None,
            machine: None,
            width: Size::Percent(90),
            height: Size::Percent(90),
            title: format!("{} ({addr})", self.pane_summary(addr)),
            close: false,
            tmp: None,
            toggle: None,
        };
        self.popup_started(Ok(t), ask);
        if let Some(p) = &mut self.popup {
            p.peek = true;
        }
    }

    /// The worker peeked at last, while you're still in the pane you peeked from: where going
    /// to the next agent carries on from.
    pub(super) fn last_peeked(&self) -> Option<&String> {
        let focus = &self.window()?.focus;
        self.peeked.as_ref().filter(|(_, from)| from == focus).map(|(a, _)| a)
    }

    /// `addr` changed from `before`: a worker just started reporting, so its window opens in the
    /// tree (windows start closed), once; closing it again holds.
    pub(super) fn show_new_worker(&mut self, before: Option<&Terminal>, addr: &str) {
        let is = |t: &Terminal| t.is_live() && workers::state(t).is_some();
        if before.is_some_and(is) || !self.terminals.get(addr).is_some_and(is) {
            return;
        }
        let Some((si, wi)) = self.worker_owner(addr).and_then(|o| self.doc.locate(&o)) else {
            return;
        };
        let s = &self.doc.workspaces[si];
        let target = crate::tree::Target::Window {
            ws: s.id.clone(),
            win: s.windows[wi].id.clone(),
        };
        if !self.fold.is_open(&target) {
            self.fold.set(&target, true);
            self.save_view();
        }
    }
}
