//! Sharing panes with the herdr desktop app, each way.
//!
//! `desktop.share` shows corgi's panes in the app. The app shows a terminal only
//! when its `herdr.space` label names a space, so each pane gets one: a space per workspace
//! and a tab per window. Pure: which panes still need the labels is a function of the layout
//! and the terminals core reports.
//!
//! A pane is shared once, and `corgi.shared` records it. From then on the app may move the
//! pane or take it off its screen (which clears its labels), and corgi leaves that alone.
//!
//! `desktop.adopt` shows the app's terminals in corgi: those with a `herdr.space` that aren't
//! in the layout get a window, a workspace per space. Also pure, and also once: the labels it
//! asks for make the terminal a pane like any other.

use crate::model::{Doc, L_WINDOW, L_WORKSPACE};
use hc_proto::Terminal;
use std::collections::BTreeMap;

pub const L_SPACE: &str = "herdr.space";
pub const L_TAB: &str = "herdr.tab";
/// Set on a pane once corgi has shared it.
pub const L_SHARED: &str = "corgi.shared";

/// The labels that put a pane of this workspace and window in the app. The ids are the app's
/// own namespace, hence the prefix.
fn labels(ws: &str, win: &str) -> BTreeMap<String, String> {
    [
        (L_SPACE, format!("corgi-{ws}")),
        (L_TAB, format!("corgi-{win}")),
        (L_SHARED, "1".into()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
}

/// The live panes not shared yet, each with the labels to write. One the app already has a
/// place for keeps it.
pub fn unshared(doc: &Doc, terminals: &BTreeMap<String, Terminal>) -> Vec<(String, BTreeMap<String, String>)> {
    let mut out = Vec::new();
    for s in &doc.workspaces {
        for w in &s.windows {
            for pane in w.root.panes() {
                let Some(t) = terminals.get(pane) else { continue };
                if t.is_live() && !t.labels.contains_key(L_SHARED) && !t.labels.contains_key(L_SPACE) {
                    out.push((pane.to_string(), labels(&s.id, &w.id)));
                }
            }
        }
    }
    out
}

/// Put the app's terminals that aren't in the layout into it, each returned with the labels to
/// write. One goes beside what the layout already has of its tab, else of its space, else in a
/// workspace of its own. Never the terminal this corgi runs in (`myself`) or another corgi's,
/// which would show corgi inside corgi, and only this machine's: another's labels are for the
/// corgi there.
pub fn adopt(
    doc: &mut Doc,
    terminals: &BTreeMap<String, Terminal>,
    myself: Option<&str>,
) -> Vec<(String, BTreeMap<String, String>)> {
    let mut out = Vec::new();
    for (addr, t) in terminals {
        let Some(space) = t.labels.get(L_SPACE).filter(|s| !s.is_empty()) else {
            continue;
        };
        let runs_corgi = t.foreground.as_ref().is_some_and(|f| f.name == "corgi");
        if !t.is_live()
            || t.labels.contains_key(L_WORKSPACE)
            || crate::machines::of(addr).is_some()
            || myself == Some(addr.as_str())
            || runs_corgi
            || doc.locate(addr).is_some()
        {
            continue;
        }
        let tab = t.labels.get(L_TAB).filter(|s| !s.is_empty());
        let (ws, win) = place(doc, terminals, space, tab);
        let ws = ws.unwrap_or_else(|| doc.alloc('s'));
        let win = win.unwrap_or_else(|| doc.alloc('w'));
        doc.adopt(addr, &ws, &win, &t.cwd);
        let labels = [(L_WORKSPACE, ws), (L_WINDOW, win), (L_SHARED, "1".into())];
        out.push((
            addr.clone(),
            labels.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        ));
    }
    out
}

/// The workspace and window that hold an app space's and tab's other terminals.
fn place(
    doc: &Doc,
    terminals: &BTreeMap<String, Terminal>,
    space: &str,
    tab: Option<&String>,
) -> (Option<String>, Option<String>) {
    let mut ws = None;
    for s in &doc.workspaces {
        for w in &s.windows {
            for pane in w.root.panes() {
                // Another machine's app has spaces of its own.
                if crate::machines::of(pane).is_some() {
                    continue;
                }
                let Some(t) = terminals.get(pane) else { continue };
                if t.labels.get(L_SPACE).map(String::as_str) != Some(space) {
                    continue;
                }
                if tab.is_some() && t.labels.get(L_TAB) == tab {
                    return (Some(s.id.clone()), Some(w.id.clone()));
                }
                ws.get_or_insert_with(|| s.id.clone());
            }
        }
    }
    (ws, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Window;

    fn term(addr: &str, state: &str, labels: &[(&str, &str)]) -> (String, Terminal) {
        let t = Terminal {
            address: addr.into(),
            state: state.into(),
            labels: labels.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            ..Default::default()
        };
        (addr.into(), t)
    }

    #[test]
    fn shares_each_live_pane_once() {
        let mut d = Doc::new();
        d.add_workspace("s1".into(), "/src".into(), None, Window::new("w2".into(), "t1".into()));
        for (win, pane) in [("w3", "t2"), ("w4", "t3"), ("w5", "t4"), ("w6", "t5"), ("w7", "vps/t1")] {
            d.add_window("s1", Window::new(win.into(), pane.into()));
        }
        let mut live = BTreeMap::from([
            term("t1", "live", &[]),
            term("t2", "live", &[(L_SPACE, "mine")]),
            // Shared before, then taken off the app's screen there.
            term("t3", "live", &[(L_SHARED, "1")]),
            term("t4", "finished", &[]),
            // t5 isn't reported yet.
            term("vps/t1", "live", &[]),
            // Not a pane of corgi's.
            term("t9", "live", &[]),
        ]);
        let got = unshared(&d, &live);
        assert_eq!(
            got.iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>(),
            ["t1", "vps/t1"]
        );
        assert_eq!(got[0].1[L_SPACE], "corgi-s1");
        assert_eq!(got[0].1[L_TAB], "corgi-w2");

        for (addr, labels) in got {
            live.get_mut(&addr).unwrap().labels.extend(labels);
        }
        assert!(unshared(&d, &live).is_empty(), "once is enough");
    }

    #[test]
    fn adopts_the_apps_terminals_by_space_and_tab() {
        let mut d = Doc::new();
        d.add_workspace("s1".into(), "/src".into(), None, Window::new("w2".into(), "t1".into()));
        let mut corgi = term("t7", "live", &[(L_SPACE, "sp2"), (L_TAB, "c")]);
        corgi.1.foreground = Some(hc_proto::Foreground {
            name: "corgi".into(),
            ..Default::default()
        });
        let mut live = BTreeMap::from([
            // corgi's own, shared with the app.
            term(
                "t1",
                "live",
                &[(L_WORKSPACE, "s1"), (L_SPACE, "corgi-s1"), (L_TAB, "corgi-w2")],
            ),
            // A new tab in that space, and a split of corgi's tab.
            term("t2", "live", &[(L_SPACE, "corgi-s1"), (L_TAB, "a")]),
            term("t3", "live", &[(L_SPACE, "corgi-s1"), (L_TAB, "corgi-w2")]),
            // A space of the app's: two tabs, the first split.
            term("t4", "live", &[(L_SPACE, "sp1"), (L_TAB, "x")]),
            term("t5", "live", &[(L_SPACE, "sp1"), (L_TAB, "x")]),
            term("t6", "live", &[(L_SPACE, "sp1"), (L_TAB, "y")]),
            // Left alone: a corgi, this corgi, a finished one, nobody's, another machine's.
            corgi,
            term("t8", "live", &[(L_SPACE, "sp2")]),
            term("t9", "finished", &[(L_SPACE, "sp2")]),
            term("ta", "live", &[]),
            term("vps/t1", "live", &[(L_SPACE, "sp1"), (L_TAB, "x")]),
        ]);
        let got = adopt(&mut d, &live, Some("t8"));
        assert_eq!(
            got.iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>(),
            ["t2", "t3", "t4", "t5", "t6"]
        );
        let layout: Vec<Vec<Vec<&str>>> = d
            .workspaces
            .iter()
            .map(|s| {
                s.windows
                    .iter()
                    .map(|w| w.root.panes().into_iter().map(String::as_str).collect())
                    .collect()
            })
            .collect();
        assert_eq!(
            layout,
            [vec![vec!["t1", "t3"], vec!["t2"]], vec![vec!["t4", "t5"], vec!["t6"]]]
        );
        assert_eq!(d.workspaces[0].active, "w2", "what you're looking at stays");
        assert_eq!(got[0].1[L_WORKSPACE], "s1");
        assert_eq!(got[2].1[L_WINDOW], d.workspaces[1].windows[0].id);

        for (addr, labels) in got {
            live.get_mut(&addr).unwrap().labels.extend(labels);
        }
        assert!(adopt(&mut d, &live, Some("t8")).is_empty(), "once is enough");
        // Taken off the app's screen there: it isn't shared back.
        live.get_mut("t4").unwrap().labels.remove(L_SPACE);
        assert!(unshared(&d, &live).iter().all(|(a, _)| a != "t4"));
    }
}
