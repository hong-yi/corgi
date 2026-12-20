//! Sharing panes with the herdr desktop app (`desktop.share`). The app shows a terminal only
//! when its `herdr.space` label names a space, so each pane gets one: a space per workspace
//! and a tab per window. Pure: which panes still need the labels is a function of the layout
//! and the terminals core reports.
//!
//! A pane is shared once, and `corgi.shared` records it. From then on the app may move the
//! pane or take it off its screen (which clears its labels), and corgi leaves that alone.

use crate::model::Doc;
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
}
