//! Workers: agents another terminal started (`hc run --bg claude "…"` from a lead agent's pane)
//! that have no pane of their own. Core records who started each terminal (`parent`); following
//! that up to the first terminal with a pane says where a worker belongs. Pure.
//!
//! A worker answers to the agent that started it, so one that finished a turn isn't "done" for
//! you to look at: only one that's blocked needs you.

use crate::layout::PaneId;
use crate::model::{Doc, L_NAME};
use crate::status::{self, Agent};
use hc_proto::Terminal;
use std::collections::BTreeMap;

/// Each pane's workers, in the order they were made.
pub type Workers = BTreeMap<PaneId, Vec<String>>;

type Terminals = BTreeMap<String, Terminal>;

/// How far up `parent` is followed: more than anyone nests, and an end if it ever goes round.
const DEPTH: usize = 32;

/// The terminals that started `addr`, nearest first. They're looked up as core names them: a
/// worker on another machine has this machine's `t1` as its parent when it was started from
/// here, and `vps/t1` when it was started there.
fn ancestors<'a>(terminals: &'a Terminals, addr: &str) -> impl Iterator<Item = &'a String> {
    let parent = |a: &str| terminals.get(a).and_then(|t| t.parent.as_ref());
    std::iter::successors(parent(addr), move |a| parent(a)).take(DEPTH)
}

/// A worker's state: an agent's, except that a finished turn is its lead's to look at.
pub fn state(t: &Terminal) -> Option<Agent> {
    // Codex can pause for folder trust before its first status, even with `reported` set.
    // A lead's labelled launch identifies the worker, but can't tell us if it's blocked.
    if t.status.is_none()
        && t.turn == 0
        && t.is_live()
        && t.parent.is_some()
        && t.labels.get(L_NAME).is_some_and(|name| !name.trim().is_empty())
        && t.argv
            .first()
            .is_some_and(|arg| arg.rsplit(['/', '\\']).next() == Some("codex"))
        && t.foreground.as_ref().is_none_or(|f| f.name == "codex")
    {
        return Some(Agent::Unknown);
    }
    status::agent(t).map(|a| if a == Agent::Done { Agent::Idle } else { a })
}

/// The pane `addr` works for: none if it has a pane itself, or nothing above it has one.
pub fn owner<'a>(doc: &Doc, terminals: &'a Terminals, addr: &str) -> Option<&'a PaneId> {
    if doc.locate(addr).is_some() {
        return None;
    }
    ancestors(terminals, addr).find(|a| doc.locate(a).is_some())
}

/// Every running agent that has no pane, under the pane it works for.
pub fn of(doc: &Doc, terminals: &Terminals) -> Workers {
    let mut out = Workers::new();
    for (addr, t) in terminals {
        if t.parent.is_none() || !t.is_live() || state(t).is_none() {
            continue;
        }
        if let Some(pane) = owner(doc, terminals, addr) {
            out.entry(pane.clone()).or_default().push(addr.clone());
        }
    }
    for list in out.values_mut() {
        *list = crate::tree::made_order(list.iter().collect())
            .into_iter()
            .cloned()
            .collect();
    }
    out
}

/// The most urgent state among the workers of `panes`.
pub fn rollup<'a>(
    workers: &Workers,
    terminals: &Terminals,
    panes: impl IntoIterator<Item = &'a PaneId>,
) -> Option<Agent> {
    panes
        .into_iter()
        .filter_map(|p| workers.get(p))
        .flatten()
        .filter_map(|a| terminals.get(a).and_then(state))
        .max()
}

/// The other running agents that end when `panes` close: those started from them, with a pane
/// elsewhere or none. (Core ends a terminal's children with it.)
pub fn ending_with<'a>(terminals: &'a Terminals, panes: &[PaneId]) -> Vec<&'a Terminal> {
    terminals
        .iter()
        .filter(|(addr, t)| t.is_live() && !panes.contains(addr) && status::agent(t).is_some())
        .filter(|(addr, _)| ancestors(terminals, addr).any(|a| panes.contains(a)))
        .map(|(_, t)| t)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Window;

    fn doc() -> Doc {
        let mut d = Doc::new();
        d.add_workspace("s1".into(), "/p".into(), None, Window::new("w1".into(), "t1".into()));
        d.add_window("s1", Window::new("w2".into(), "t2".into()));
        d
    }

    fn term(addr: &str, parent: Option<&str>, state: Option<&str>) -> (String, Terminal) {
        let t = Terminal {
            address: addr.into(),
            state: "live".into(),
            parent: parent.map(str::to_string),
            status: state.map(|s| hc_proto::Status {
                state: s.into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        (addr.into(), t)
    }

    fn starting_codex() -> Terminal {
        serde_json::from_value(serde_json::json!({
            "address": "t119", "parent": "t118", "state": "live",
            "name": "fix-parser", "labels": {"corgi.name": "Fix parser"},
            "argv": ["codex", "--no-daemon"], "foreground": {"pid": 42, "name": "codex"},
            "reported": true, "status": null, "turn": 0
        }))
        .unwrap()
    }

    #[test]
    fn codex_is_selectable_under_its_lead_before_its_first_status() {
        use crate::chooser::{Chooser, Outcome};
        use crate::tree::{self, Role, Target};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use std::collections::HashMap;

        let mut d = Doc::new();
        d.add_workspace("s1".into(), "/p".into(), None, Window::new("w1".into(), "t118".into()));
        let t: Terminals = [term("t118", None, Some("working")), ("t119".into(), starting_codex())].into();
        let workers = of(&d, &t);
        assert_eq!(workers["t118"], ["t119"]);
        let i = tree::Inputs {
            doc: &d,
            terminals: &t,
            workers: &workers,
            name: &|p| crate::pane_title::text(crate::config::PaneTitle::Agent, t.get(p), None, "").unwrap(),
            branches: &HashMap::new(),
            current: ("s1", "w1", "t118"),
            repos: &HashMap::new(),
            label: &|s| tree::Label::plain(s.label()),
            folder: &|s| s.folder.clone(),
            machines: &[],
            host: "mac",
            base: 0,
        };
        let target = Target::Worker {
            ws: "s1".into(),
            win: "w1".into(),
            pane: "t118".into(),
            addr: "t119".into(),
        };
        let mut fold = tree::Fold::default();
        let folded = tree::rows(&i, &fold, "");
        let window = folded.last().unwrap();
        assert!(window.foldable && !window.open);
        assert_eq!(
            tree::rows(&i, &fold, "parser").last().unwrap().target.as_ref(),
            Some(&target)
        );
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let mut chooser = Chooser::new(window.target.clone());
        chooser.key(&key(KeyCode::Right), &folded, &mut fold);
        let rows = tree::rows(&i, &fold, "");
        let row = rows.last().unwrap();
        assert_eq!(row.target.as_ref(), Some(&target));
        assert_eq!(row.summary, "Fix parser");
        assert_eq!(row.role, Some(Role::Worker));
        assert_eq!(row.state, Some(Agent::Unknown));
        assert!(!crate::sidebar::needs_you(row.state));
        assert_eq!(rows[0].waiting, 0);
        assert_eq!(tree::agents(&i).last().unwrap().target.as_ref(), Some(&target));
        chooser.key(&key(KeyCode::Down), &rows, &mut fold);
        assert_eq!(chooser.key(&key(KeyCode::Enter), &rows, &mut fold), Outcome::Go(target));
    }

    #[test]
    fn codex_reports_replace_the_startup_state() {
        let mut t = starting_codex();
        t.reported = false;
        t.foreground = None;
        t.argv[0] = "/usr/local/bin/codex".into();
        assert_eq!(state(&t), Some(Agent::Unknown));
        t.reported = true;
        for (reported, expected) in [("working", Agent::Working), ("blocked", Agent::Blocked)] {
            t.status = Some(hc_proto::Status {
                state: reported.into(),
                ..Default::default()
            });
            assert_eq!(state(&t), Some(expected));
        }
        t.turn = 1;
        t.status.as_mut().unwrap().state = "done".into();
        assert_eq!(state(&t), Some(Agent::Idle));
        t.status = None;
        assert_eq!(state(&t), None, "cleared after a turn");
    }

    #[test]
    fn startup_requires_a_live_codex_child_with_a_task_label() {
        let mut t = starting_codex();
        t.state = "finished".into();
        assert_eq!(state(&t), None);
        let mut t = starting_codex();
        t.parent = None;
        assert_eq!(state(&t), None);
        let mut t = starting_codex();
        t.labels.clear();
        assert_eq!(state(&t), None);
        let mut t = starting_codex();
        t.foreground.as_mut().unwrap().name = "zsh".into();
        assert_eq!(state(&t), None);
        t.pid = Some(42);
        t.status = Some(hc_proto::Status {
            state: "blocked".into(),
            ..Default::default()
        });
        assert_eq!(state(&t), None, "stale report after returning to the shell");
        for program in ["sh", "sleep", "my-codex"] {
            let mut t = starting_codex();
            t.argv = vec![program.into(), "codex".into()];
            t.foreground = None;
            assert_eq!(state(&t), None, "{program}");
        }
    }

    #[test]
    fn workers_go_under_the_pane_that_started_them() {
        let mut t: Terminals = [
            term("t1", None, Some("working")),
            term("t2", Some("t1"), Some("working")),
            term("t12", Some("t1"), Some("working")),
            term("t3", Some("t1"), Some("blocked")),
            // Started by a worker, or by a plain program that isn't an agent.
            term("t4", Some("t3"), Some("idle")),
            term("t5", Some("t1"), None),
            term("t6", Some("t5"), Some("working")),
            // Nobody's, and one whose starter has no pane.
            term("t7", None, Some("working")),
            term("t8", Some("t7"), Some("working")),
            // On another machine: started from here, and started there.
            term("vps/t1", Some("t2"), Some("working")),
            term("vps/t2", Some("vps/t9"), Some("working")),
            term("vps/t9", None, Some("working")),
        ]
        .into();
        t.get_mut("t6").unwrap().state = "finished".into();
        let w = of(&doc(), &t);
        assert_eq!(w["t1"], ["t3", "t4", "t12"], "as made; t2 has a pane, t5 is no agent");
        assert_eq!(w["t2"], ["vps/t1"]);
        assert_eq!(w.len(), 2);
        assert_eq!(rollup(&w, &t, [&"t1".to_string()]), Some(Agent::Blocked));
        assert_eq!(rollup(&w, &t, [&"t9".to_string()]), None);
    }

    #[test]
    fn a_finished_turn_is_the_leads_to_look_at() {
        let (_, mut t) = term("t3", Some("t1"), Some("done"));
        t.turn = 2;
        assert_eq!(status::agent(&t), Some(Agent::Done));
        assert_eq!(state(&t), Some(Agent::Idle));
    }

    #[test]
    fn closing_a_lead_ends_what_it_started() {
        let t: Terminals = [
            term("t1", None, Some("idle")),
            term("t2", Some("t1"), Some("working")),
            term("t3", Some("t2"), Some("working")),
            term("t4", None, Some("working")),
        ]
        .into();
        let ends = |panes: &[&str]| -> Vec<String> {
            let panes: Vec<String> = panes.iter().map(|p| p.to_string()).collect();
            ending_with(&t, &panes).iter().map(|t| t.address.clone()).collect()
        };
        assert_eq!(ends(&["t1"]), ["t2", "t3"], "with a pane or not");
        assert_eq!(ends(&["t1", "t2"]), ["t3"], "not those closing themselves");
        assert!(ends(&["t4"]).is_empty());
    }

    #[test]
    fn parents_that_go_round_end() {
        let t: Terminals = [
            term("t8", Some("t9"), Some("idle")),
            term("t9", Some("t8"), Some("idle")),
        ]
        .into();
        assert!(of(&doc(), &t).is_empty());
    }
}
