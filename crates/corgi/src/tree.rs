//! Workspaces › windows › panes as a foldable tree of rows, shared by the
//! sidebar and the tree chooser (C-b w) so both group, fold and filter the
//! same way. Pure.

use crate::model::Doc;
use crate::status::{self, Agent};
use hc_proto::Terminal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    /// A machine's group of workspaces (`""`: this machine). Only there once other machines are.
    Machine(String),
    /// A repository's group of workspaces (its own checkout and its worktrees), or a plain
    /// folder's: the git key of the repository's own checkout, else of the folder.
    Repo(String),
    Workspace(String),
    /// Managed attempts have no interactive pane. Navigation always resolves the current attempt.
    Managed {
        project: corgi_tasks::ProjectId,
        task: corgi_tasks::TaskId,
    },
    Window {
        ws: String,
        win: String,
    },
    Pane {
        ws: String,
        win: String,
        pane: String,
    },
    /// An agent with no pane of its own (`addr`), started from `pane` (see `crate::workers`).
    Worker {
        ws: String,
        win: String,
        pane: String,
        addr: String,
    },
}

/// Which rows are open. Workspaces start open (show their windows); windows start closed.
/// Stored in this client's view file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Fold {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub closed_machines: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub closed_repos: BTreeSet<String>,
    #[serde(default)]
    pub closed_workspaces: BTreeSet<String>,
    #[serde(default)]
    pub open_windows: BTreeSet<String>,
}

impl Fold {
    pub fn is_open(&self, t: &Target) -> bool {
        match t {
            Target::Machine(m) => !self.closed_machines.contains(m),
            Target::Repo(r) => !self.closed_repos.contains(r),
            Target::Workspace(id) => !self.closed_workspaces.contains(id),
            Target::Window { win, .. } => self.open_windows.contains(win),
            Target::Managed { .. } | Target::Pane { .. } | Target::Worker { .. } => false,
        }
    }

    pub fn set(&mut self, t: &Target, open: bool) {
        match t {
            Target::Machine(m) if open => {
                self.closed_machines.remove(m);
            }
            Target::Machine(m) => {
                self.closed_machines.insert(m.clone());
            }
            Target::Repo(r) if open => {
                self.closed_repos.remove(r);
            }
            Target::Repo(r) => {
                self.closed_repos.insert(r.clone());
            }
            Target::Workspace(id) if open => {
                self.closed_workspaces.remove(id);
            }
            Target::Workspace(id) => {
                self.closed_workspaces.insert(id.clone());
            }
            Target::Window { win, .. } if open => {
                self.open_windows.insert(win.clone());
            }
            Target::Window { win, .. } => {
                self.open_windows.remove(win);
            }
            Target::Managed { .. } | Target::Pane { .. } | Target::Worker { .. } => {}
        }
    }

    pub fn toggle(&mut self, t: &Target) {
        let open = self.is_open(t);
        self.set(t, !open);
    }
}

/// An agent's part in a project (`{role}`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Hands work to others: started as a lead, or has workers.
    Lead,
    /// Started by another agent, without a pane.
    Worker,
}

/// One line of the tree. The string fields feed the row templates' tokens.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub target: Option<Target>,
    pub depth: u8,
    /// Has children to show or hide.
    pub foldable: bool,
    pub open: bool,
    /// Where you are: the active workspace, its active window, that window's focused pane.
    pub current: bool,
    pub state: Option<Agent>,
    /// On an agent's row, and its window's when that's the only pane.
    pub role: Option<Role>,
    pub workspace: String,
    pub branch: Option<String>,
    pub machine: Option<String>,
    /// `index:name` on window and pane rows.
    pub window: String,
    pub pane: String,
    pub agent: String,
    /// On a pane row: what its tab says (its name, an agent's summary, else what it runs).
    pub summary: String,
    pub title: Option<String>,
    pub labels: BTreeMap<String, String>,
    /// On a workspace row: in a linked git worktree.
    pub worktree: bool,
    /// On a workspace row: in its repository's own checkout (`⌂`).
    pub home: bool,
    /// On a workspace row: its whole name (`corgi-fix-login`), which `workspace` shortens
    /// under its repository's heading (`fix-login`) and a filter still matches.
    pub full: String,
    /// On a repository heading: its folder (the repository's own checkout, else the folder).
    pub folder: String,
    /// On a repository heading: how many of its agents are waiting for you.
    pub waiting: usize,
    /// On a window row: how many panes it has, how they're arranged (none for one), and
    /// whether one is zoomed to fill it.
    pub panes: usize,
    pub shape: Option<crate::layout::Shape>,
    pub zoomed: bool,
    /// On a machine row: its line (none for this machine).
    pub link: Option<crate::machines::Link>,
    /// On a machine whose line is down: what's shown is what was last seen.
    pub down: bool,
    /// On a pane row, and a one-pane window's: only a shell at its prompt (no agent, nothing
    /// running, not named).
    pub idle: bool,
}

impl Row {
    /// What a filter matches against.
    fn haystack(&self) -> String {
        match &self.target {
            Some(Target::Machine(_)) => self.machine.clone().unwrap_or_default(),
            Some(Target::Repo(_)) => format!("{} {}", self.workspace, self.folder),
            Some(Target::Workspace(_)) => format!(
                "{} {} {}",
                self.full,
                self.workspace,
                self.branch.clone().unwrap_or_default()
            ),
            Some(Target::Window { .. }) => self.window.clone(),
            _ => format!(
                "{} {} {}",
                self.pane,
                self.agent,
                self.title.clone().unwrap_or_default()
            ),
        }
        .to_lowercase()
    }
}

/// A window's panes in the order they were made (`t3` before `t12`, grouped by machine), not
/// where they are on screen: swapping or rearranging panes doesn't reorder the tree.
pub fn made_order(mut panes: Vec<&String>) -> Vec<&String> {
    panes.sort_by_cached_key(|a| {
        let (machine, local) = a.rsplit_once('/').map_or(("", a.as_str()), |(m, l)| (m, l));
        let n: Option<u64> = local.strip_prefix('t').and_then(|d| d.parse().ok());
        (machine.to_string(), n.is_none(), n, local.to_string())
    });
    panes
}

/// A workspace's names: whole (status line, menus, window title), and as listed under its
/// repository's heading, which needn't repeat the repository's name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Label {
    pub full: String,
    pub short: String,
    /// In a linked git worktree (not the repository's own checkout).
    pub linked: bool,
}

impl Label {
    /// The same name both ways, not in a worktree.
    #[cfg(test)]
    pub fn plain(name: String) -> Self {
        Label {
            full: name.clone(),
            short: name,
            linked: false,
        }
    }
}

pub struct Inputs<'a> {
    pub doc: &'a Doc,
    pub terminals: &'a BTreeMap<String, Terminal>,
    /// Each pane's workers, listed under it.
    pub workers: &'a crate::workers::Workers,
    /// A pane's display name: its name, an agent's summary, else its title or program.
    pub name: &'a dyn Fn(&str) -> String,
    pub branches: &'a std::collections::HashMap<String, String>,
    /// (workspace, window, pane) you're at.
    pub current: (&'a str, &'a str, &'a str),
    /// Workspace folder → its git repository's own checkout: what workspaces are grouped by.
    pub repos: &'a std::collections::HashMap<String, String>,
    /// A workspace's names, and the folder it's in now (its first pane's), which the branch and
    /// the grouping go by.
    pub label: &'a dyn Fn(&crate::model::Workspace) -> Label,
    pub folder: &'a dyn Fn(&crate::model::Workspace) -> String,
    /// Core's other machines. With any (or a workspace on one), the tree's top level is
    /// machines: this one (called `host`) first, then the others in core's order.
    pub machines: &'a [crate::machines::Machine],
    pub host: &'a str,
    /// The number the first window is shown with (`KeyPreset::base_index`).
    pub base: usize,
}

/// One workspace in a group: its folder key (`Inputs::folder`) and names, worked out once.
struct Member<'d> {
    s: &'d crate::model::Workspace,
    folder: String,
    label: Label,
    /// As listed under the heading: `label.short`, with `#2`, `#3`… on a repeat.
    shown: String,
}

/// A repository's workspaces (or a plain folder's), under one heading.
struct Group<'d> {
    key: String,
    members: Vec<Member<'d>>,
}

/// The workspaces grouped by repository (its own checkout and its worktrees, on one machine),
/// else by folder. Groups go in the order of their first workspace, and workspaces keep their
/// order within one. One pass.
fn groups<'d>(i: &Inputs<'d>) -> Vec<Group<'d>> {
    let mut out: Vec<Group<'d>> = Vec::new();
    let mut at: std::collections::HashMap<(Option<&str>, String), usize> = std::collections::HashMap::new();
    for s in &i.doc.workspaces {
        let folder = (i.folder)(s);
        let key = i.repos.get(&folder).cloned().unwrap_or_else(|| folder.clone());
        let label = (i.label)(s);
        let k = *at.entry((s.machine.as_deref(), key.clone())).or_insert_with(|| {
            out.push(Group {
                key,
                members: Vec::new(),
            });
            out.len() - 1
        });
        let group = &mut out[k];
        let repeats = group.members.iter().filter(|m| m.label.short == label.short).count();
        let shown = match repeats {
            0 => label.short.clone(),
            n => format!("{} #{}", label.short, n + 1),
        };
        group.members.push(Member {
            s,
            folder,
            label,
            shown,
        });
    }
    out
}

/// The last part of a folder key (`~/src/corgi` → `corgi`; a machine's key too).
pub fn last_part(key: &str) -> String {
    let p = key
        .rsplit(crate::app::KEY_SEP)
        .next()
        .unwrap_or(key)
        .trim_end_matches('/');
    std::path::Path::new(p)
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| if p.is_empty() { "/".into() } else { p.to_string() })
}

/// A folder key's folder (without its machine's name).
fn folder_of(key: &str) -> String {
    key.rsplit(crate::app::KEY_SEP).next().unwrap_or(key).to_string()
}

/// A window as the tree and the agents list name it: `index:name`. A split window's panes have
/// rows of their own saying what each is doing, so unless you named it, it's just its number
/// (with `{panes}`: `1 ◫3`), not whichever pane has focus.
fn window_label(i: &Inputs, wi: usize, w: &crate::model::Window) -> String {
    match &w.name {
        Some(n) => format!("{}:{n}", wi + i.base),
        None if w.root.panes().len() > 1 => (wi + i.base).to_string(),
        None => format!("{}:{}", wi + i.base, (i.name)(&w.focus)),
    }
}

/// A pane's row (its depth and whether it's where you are aside).
fn pane_row(
    i: &Inputs,
    s: &crate::model::Workspace,
    w: &crate::model::Window,
    label: &str,
    window: &str,
    p: &String,
) -> Row {
    let t = i.terminals.get(p);
    Row {
        target: Some(Target::Pane {
            ws: s.id.clone(),
            win: w.id.clone(),
            pane: p.clone(),
        }),
        state: t.and_then(status::agent),
        role: t.filter(|t| crate::lead::leads(t, i.workers, p)).map(|_| Role::Lead),
        workspace: label.to_string(),
        machine: s.machine.clone(),
        window: window.to_string(),
        pane: p.clone(),
        agent: t
            .filter(|t| status::agent(t).is_some())
            .map(status::agent_name)
            .unwrap_or_else(|| (i.name)(p)),
        summary: (i.name)(p),
        title: t.and_then(|t| t.title.clone()),
        labels: t.map(|t| t.labels.clone()).unwrap_or_default(),
        idle: t.is_some_and(|t| {
            status::activity(t) == status::Activity::Prompt
                && t.labels.get(crate::model::L_NAME).is_none_or(|n| n.is_empty())
        }),
        ..Default::default()
    }
}

/// The rows of the workers started from pane `p`.
fn worker_rows(
    i: &Inputs,
    s: &crate::model::Workspace,
    w: &crate::model::Window,
    label: &str,
    window: &str,
    p: &String,
) -> Vec<Row> {
    let row = |addr: &String| Row {
        target: Some(Target::Worker {
            ws: s.id.clone(),
            win: w.id.clone(),
            pane: p.clone(),
            addr: addr.clone(),
        }),
        state: i.terminals.get(addr).and_then(crate::workers::state),
        role: Some(Role::Worker),
        ..pane_row(i, s, w, label, window, addr)
    };
    i.workers.get(p).into_iter().flatten().map(row).collect()
}

/// Every pane with an agent and every worker, folded away or not, in the tree's order (repositories, their
/// workspaces, windows, panes as made).
pub fn agents(i: &Inputs) -> Vec<Row> {
    let mut out = Vec::new();
    for m in groups(i).iter().flat_map(|g| &g.members) {
        let (s, label) = (m.s, &m.label.full);
        for (wi, w) in s.windows.iter().enumerate() {
            for p in made_order(w.root.panes()) {
                let window = window_label(i, wi, w);
                if i.terminals.get(p).and_then(status::agent).is_some() {
                    out.push(pane_row(i, s, w, label, &window, p));
                }
                out.extend(worker_rows(i, s, w, label, &window, p));
            }
        }
    }
    out
}

/// The visible rows. With a filter, everything that matches is shown with its parents, all open.
pub fn rows(i: &Inputs, fold: &Fold, filter: &str) -> Vec<Row> {
    let filter = filter.trim().to_lowercase();
    let groups = groups(i);
    if i.machines.is_empty() && i.doc.workspaces.iter().all(|s| s.machine.is_none()) {
        return groups
            .iter()
            .flat_map(|g| group_rows(i, g, fold, &filter, 0, false))
            .collect();
    }
    // This machine, the others core has, then any a workspace names that core doesn't (removed).
    let mut machines: Vec<Option<&str>> = vec![None];
    machines.extend(i.machines.iter().map(|m| Some(m.name.as_str())));
    for s in &i.doc.workspaces {
        if let Some(m) = s.machine.as_deref()
            && !machines.contains(&Some(m))
        {
            machines.push(Some(m));
        }
    }
    let mut out = Vec::new();
    for g in machines {
        let link = g.map(|name| {
            i.machines
                .iter()
                .find(|m| m.name == name)
                .map_or(crate::machines::Link::Other("removed".into()), |m| m.link())
        });
        let down = link.as_ref().is_some_and(|l| !l.is_up());
        let kids: Vec<Row> = groups
            .iter()
            .filter(|r| r.members[0].s.machine.as_deref() == g)
            .flat_map(|r| group_rows(i, r, fold, &filter, 1, down))
            .collect();
        let name = g.unwrap_or(i.host).to_string();
        if !filter.is_empty() && kids.is_empty() && !name.to_lowercase().contains(&filter) {
            continue;
        }
        let target = Target::Machine(g.unwrap_or_default().to_string());
        let state = kids
            .iter()
            .filter(|r| matches!(r.target, Some(Target::Repo(_))))
            .filter_map(|r| r.state)
            .max();
        let open = !kids.is_empty() && (!filter.is_empty() || fold.is_open(&target));
        out.push(Row {
            foldable: !kids.is_empty(),
            open,
            target: Some(target),
            depth: 0,
            state,
            machine: Some(name),
            link,
            down,
            ..Default::default()
        });
        if open {
            out.extend(kids);
        }
    }
    out
}

/// A repository's heading and its workspaces' rows, `shift` levels deep; none if the filter
/// matches nothing in it. A heading the filter matches shows all its workspaces.
fn group_rows(i: &Inputs, g: &Group, fold: &Fold, filter: &str, shift: u8, down: bool) -> Vec<Row> {
    let target = Target::Repo(g.key.clone());
    let panes: Vec<&String> = g
        .members
        .iter()
        .flat_map(|m| m.s.windows.iter())
        .flat_map(|w| w.root.panes())
        .collect();
    let states: Vec<Agent> = panes
        .iter()
        .filter_map(|p| i.terminals.get(*p).and_then(status::agent))
        .chain(
            panes
                .iter()
                .filter_map(|p| i.workers.get(*p))
                .flatten()
                .filter_map(|a| i.terminals.get(a).and_then(crate::workers::state)),
        )
        .collect();
    let mut heading = Row {
        foldable: true,
        open: fold.is_open(&target),
        target: Some(target),
        depth: shift,
        state: states.iter().copied().max(),
        workspace: last_part(&g.key),
        folder: folder_of(&g.key),
        machine: g.members[0].s.machine.clone(),
        waiting: states.iter().filter(|s| **s == Agent::Blocked).count(),
        down,
        ..Default::default()
    };
    let hit = !filter.is_empty() && heading.haystack().contains(filter);
    let kids: Vec<Row> = g
        .members
        .iter()
        .flat_map(|m| workspace_rows(i, m, fold, if hit { "" } else { filter }, shift + 1, down))
        .collect();
    if filter.is_empty() {
        let open = heading.open;
        let mut out = vec![heading];
        if open {
            out.extend(kids);
        }
        out
    } else if hit || !kids.is_empty() {
        heading.open = true;
        let mut out = vec![heading];
        out.extend(kids);
        out
    } else {
        Vec::new()
    }
}

/// One workspace's rows (itself, its windows, their panes, as folded or filtered), `shift`
/// levels deep; none if the filter matches nothing in it.
fn workspace_rows(i: &Inputs, m: &Member, fold: &Fold, filter: &str, shift: u8, down: bool) -> Vec<Row> {
    let (s, folder) = (m.s, m.folder.as_str());
    let mut out = Vec::new();
    let label = m.label.full.clone();
    let ws_current = s.id == i.current.0;
    let mut ws_terms = Vec::new();
    let mut ws_state = None;
    let mut windows = Vec::new();
    for (wi, w) in s.windows.iter().enumerate() {
        let window = window_label(i, wi, w);
        let win_current = ws_current && w.id == i.current.1;
        let mut panes = Vec::new();
        let mut win_terms = Vec::new();
        let made = made_order(w.root.panes());
        let count = made.len();
        let mut workers = 0;
        for p in made {
            let t = i.terminals.get(p);
            if let Some(t) = t {
                win_terms.push(t);
                ws_terms.push(t);
            }
            panes.push(Row {
                depth: 2 + shift,
                current: win_current && p.as_str() == i.current.2,
                ..pane_row(i, s, w, &label, &window, p)
            });
            // Under their pane; a window's only pane has no row, so there under the window.
            let depth = shift + if count > 1 { 3 } else { 2 };
            let started = worker_rows(i, s, w, &label, &window, p);
            workers += started.len();
            panes.extend(started.into_iter().map(|r| Row { depth, ..r }));
        }
        let state = status::rollup(win_terms).max(crate::workers::rollup(i.workers, i.terminals, w.root.panes()));
        ws_state = ws_state.max(state);
        let target = Target::Window {
            ws: s.id.clone(),
            win: w.id.clone(),
        };
        windows.push((
            Row {
                foldable: count > 1 || workers > 0,
                open: (count > 1 || workers > 0) && fold.is_open(&target),
                target: Some(target),
                depth: 1 + shift,
                current: win_current,
                state,
                role: panes[0].role.filter(|_| count == 1),
                workspace: label.clone(),
                machine: s.machine.clone(),
                window,
                idle: w.name.is_none() && count == 1 && panes[0].idle,
                panes: count,
                shape: w.root.shape(),
                zoomed: w.zoomed && count > 1,
                ..Default::default()
            },
            panes,
        ));
    }
    let target = Target::Workspace(s.id.clone());
    // What runs there: its first agent, else its first pane's program.
    let agent = ws_terms
        .iter()
        .find(|t| status::agent(t).is_some())
        .map(|t| status::agent_name(t))
        .or_else(|| {
            let w = s.windows.first()?;
            made_order(w.root.panes()).first().map(|p| (i.name)(p))
        })
        .unwrap_or_default();
    let ws_row = Row {
        foldable: !windows.is_empty(),
        open: fold.is_open(&target),
        target: Some(target),
        depth: shift,
        current: ws_current,
        state: ws_state,
        workspace: m.shown.clone(),
        full: label,
        branch: i.branches.get(folder).cloned(),
        machine: s.machine.clone(),
        worktree: m.label.linked,
        home: !m.label.linked && i.repos.contains_key(folder),
        agent,
        ..Default::default()
    };

    if filter.is_empty() {
        let open = ws_row.open;
        out.push(ws_row);
        if open {
            for (w, panes) in windows {
                let (show, only) = (w.open, w.panes == 1);
                out.push(w);
                if show {
                    // Its only pane is the window's own row: just its workers.
                    out.extend(panes.into_iter().skip(usize::from(only)));
                }
            }
        }
    } else {
        // Filtering: keep matches and the path to them, unfolded.
        let ws_hit = ws_row.haystack().contains(filter);
        let mut kept = Vec::new();
        for (mut w, panes) in windows {
            let hits: Vec<Row> = panes.into_iter().filter(|p| p.haystack().contains(filter)).collect();
            if ws_hit || w.haystack().contains(filter) || !hits.is_empty() {
                w.open = !hits.is_empty();
                kept.push(w);
                kept.extend(hits);
            }
        }
        if ws_hit || !kept.is_empty() {
            let mut ws_row = ws_row;
            ws_row.open = true;
            out.push(ws_row);
            out.extend(kept);
        }
    }
    for r in &mut out {
        r.down = down;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Dir;
    use crate::model::Window;
    use hc_proto::Status;
    use std::collections::HashMap;

    fn doc() -> Doc {
        let mut d = Doc::new();
        d.add_workspace(
            "s1".into(),
            "/src/corgi".into(),
            None,
            Window::new("w1".into(), "t1".into()),
        );
        d.split("s1", "w1", "t1", "t2".into(), Dir::Horizontal, 50);
        d.add_window("s1", Window::new("w2".into(), "t3".into()));
        d.add_workspace(
            "s2".into(),
            "/src/api".into(),
            None,
            Window::new("w3".into(), "t4".into()),
        );
        d
    }

    fn terms() -> BTreeMap<String, Terminal> {
        let mut m = BTreeMap::new();
        for a in ["t1", "t2", "t3", "t4"] {
            m.insert(
                a.to_string(),
                Terminal {
                    address: a.into(),
                    state: "live".into(),
                    ..Default::default()
                },
            );
        }
        let t2 = m.get_mut("t2").unwrap();
        t2.status = Some(Status {
            state: "blocked".into(),
            app: Some("claude-code".into()),
            ..Default::default()
        });
        t2.reported = true;
        m
    }

    fn texts(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| {
                let fold = if !r.foldable {
                    " "
                } else if r.open {
                    "▾"
                } else {
                    "▸"
                };
                let what = match &r.target {
                    Some(Target::Machine(_)) => r.machine.clone().unwrap_or_default(),
                    Some(Target::Repo(_) | Target::Workspace(_)) => r.workspace.clone(),
                    Some(Target::Window { .. }) => r.window.clone(),
                    _ => r.agent.clone(),
                };
                format!("{}{fold}{what}", "  ".repeat(r.depth as usize))
            })
            .collect()
    }

    fn run(fold: &Fold, filter: &str) -> Vec<Row> {
        let (d, t, b) = (doc(), terms(), HashMap::new());
        let name = |p: &str| format!("sh-{p}");
        let i = Inputs {
            doc: &d,
            terminals: &t,
            workers: &Default::default(),
            name: &name,
            branches: &b,
            current: ("s1", "w1", "t2"),
            repos: &HashMap::new(),
            label: &|s| Label::plain(s.label()),
            folder: &|s| s.folder.clone(),
            machines: &[],
            host: "mac",
            base: 0,
        };
        rows(&i, fold, filter)
    }

    #[test]
    fn a_split_window_goes_by_its_number_unless_named() {
        let r = run(&Fold::default(), "");
        let w1 = r
            .iter()
            .find(|r| matches!(&r.target, Some(Target::Window { win, .. }) if win == "w1"));
        assert_eq!(w1.unwrap().window, "0", "not its focused pane's name");
        let mut d = doc();
        d.workspaces[0].windows[0].name = Some("edit".into());
        let (t, b) = (terms(), HashMap::new());
        let name = |p: &str| format!("sh-{p}");
        let i = Inputs {
            doc: &d,
            terminals: &t,
            workers: &Default::default(),
            name: &name,
            branches: &b,
            current: ("s1", "w1", "t2"),
            repos: &HashMap::new(),
            label: &|s| Label::plain(s.label()),
            folder: &|s| s.folder.clone(),
            machines: &[],
            host: "mac",
            base: 0,
        };
        let r = rows(&i, &Fold::default(), "");
        let w1 = r
            .iter()
            .find(|r| matches!(&r.target, Some(Target::Window { win, .. }) if win == "w1"));
        assert_eq!(w1.unwrap().window, "0:edit", "a name you gave it stays");
    }

    #[test]
    fn workspaces_open_windows_closed_by_default() {
        let r = run(&Fold::default(), "");
        assert_eq!(
            texts(&r),
            [
                "▾corgi",
                "  ▾corgi",
                "    ▸0",
                "     1:sh-t3",
                "▾api",
                "  ▾api",
                "     0:sh-t4"
            ],
            "each under its folder's heading"
        );
        assert_eq!(r[0].state, Some(Agent::Blocked), "rolled up from t2");
        assert_eq!(r[2].state, Some(Agent::Blocked));
        assert!(!r[0].current, "a heading isn't where you are");
        assert!(r[1].current && r[2].current && !r[3].current);
        assert!(!r[3].foldable, "one pane: nothing to unfold");
        assert!(r[3].idle, "a one-pane window whose shell is at its prompt");
        assert!(!r[2].idle, "a split window isn't, whatever its panes are doing");
    }

    /// `doc()` with s3, a worktree of s1's repository, and s4, a second workspace at s1's
    /// folder, both added last; the inputs to list them, as `ws_names` would name them.
    fn with_worktree(f: impl FnOnce(&Inputs) -> Vec<Row>) -> Vec<Row> {
        let mut d = doc();
        d.add_workspace(
            "s3".into(),
            "/trees/corgi/feat".into(),
            None,
            Window::new("w9".into(), "t9".into()),
        );
        d.add_workspace(
            "s4".into(),
            "/src/corgi".into(),
            None,
            Window::new("w8".into(), "t8".into()),
        );
        let (t, b) = (terms(), HashMap::new());
        let repos: HashMap<String, String> = [
            ("/trees/corgi/feat".to_string(), "/src/corgi".to_string()),
            ("/src/corgi".to_string(), "/src/corgi".to_string()),
        ]
        .into();
        let name = |p: &str| format!("sh-{p}");
        let label = |s: &crate::model::Workspace| match s.id.as_str() {
            "s3" => Label {
                full: "corgi-feat".into(),
                short: "feat".into(),
                linked: true,
            },
            "s1" | "s4" => Label {
                full: "corgi".into(),
                short: "main".into(),
                linked: false,
            },
            _ => Label::plain(s.label()),
        };
        let i = Inputs {
            doc: &d,
            terminals: &t,
            workers: &Default::default(),
            name: &name,
            branches: &b,
            current: ("s1", "w1", "t2"),
            repos: &repos,
            label: &label,
            folder: &|s| s.folder.clone(),
            machines: &[],
            host: "mac",
            base: 0,
        };
        f(&i)
    }

    #[test]
    fn a_repository_s_workspaces_list_under_its_heading() {
        let mut f = Fold::default();
        for ws in ["s1", "s2", "s3", "s4"] {
            f.toggle(&Target::Workspace(ws.into()));
        }
        let r = with_worktree(|i| rows(i, &f, ""));
        assert_eq!(
            texts(&r),
            ["▾corgi", "  ▸main", "  ▸feat", "  ▸main #2", "▾api", "  ▸api"]
        );
        assert_eq!(r[0].target, Some(Target::Repo("/src/corgi".into())));
        assert_eq!(r[0].state, Some(Agent::Blocked), "rolled up from t2");
        assert_eq!(r[0].waiting, 1);
        assert_eq!(r[0].folder, "/src/corgi");
        let flags: Vec<(bool, bool)> = r.iter().map(|r| (r.home, r.worktree)).collect();
        assert_eq!(
            flags,
            [
                (false, false),
                (true, false),
                (false, true),
                (true, false),
                (false, false),
                (false, false)
            ],
            "⌂ at the repository's own checkout; api isn't in git"
        );
        assert_eq!(r[2].full, "corgi-feat");

        f.toggle(&Target::Repo("/src/corgi".into()));
        let r = with_worktree(|i| rows(i, &f, ""));
        assert_eq!(texts(&r), ["▸corgi", "▾api", "  ▸api"], "a heading folds");
    }

    #[test]
    fn a_filter_matches_whole_names_and_headings() {
        let f = Fold::default();
        let at = |r: &[Row]| {
            r.iter()
                .filter(|r| matches!(r.target, Some(Target::Workspace(_))))
                .map(|r| r.workspace.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            at(&with_worktree(|i| rows(i, &f, "corgi-feat"))),
            ["feat"],
            "the whole name, though it shows as feat"
        );
        assert_eq!(
            at(&with_worktree(|i| rows(i, &f, "corgi"))),
            ["main", "feat", "main #2"],
            "the heading: all of it"
        );
        let r = with_worktree(|i| rows(i, &f, "feat"));
        assert_eq!(r[0].target, Some(Target::Repo("/src/corgi".into())), "with its heading");
        assert!(r[0].open);
    }

    #[test]
    fn workers_are_listed_under_what_started_them() {
        let (d, mut t, b) = (doc(), terms(), HashMap::new());
        for (addr, parent, state) in [("t5", "t1", "working"), ("t6", "t3", "blocked"), ("t7", "t3", "done")] {
            t.insert(
                addr.into(),
                Terminal {
                    address: addr.into(),
                    state: "live".into(),
                    parent: Some(parent.into()),
                    turn: 1,
                    status: Some(Status {
                        state: state.into(),
                        app: Some(format!("w-{addr}")),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            );
        }
        let workers = crate::workers::of(&d, &t);
        let name = |p: &str| format!("sh-{p}");
        let i = Inputs {
            doc: &d,
            terminals: &t,
            workers: &workers,
            name: &name,
            branches: &b,
            current: ("s1", "w1", "t2"),
            repos: &HashMap::new(),
            label: &|s| Label::plain(s.label()),
            folder: &|s| s.folder.clone(),
            machines: &[],
            host: "mac",
            base: 0,
        };
        let mut f = Fold::default();
        for win in ["w1", "w2"] {
            f.toggle(&Target::Window {
                ws: "s1".into(),
                win: win.into(),
            });
        }
        let r = rows(&i, &f, "");
        assert_eq!(
            texts(&r)[..9],
            [
                "▾corgi",
                "  ▾corgi",
                "    ▾0",
                "       sh-t1",
                "         w-t5",
                "       claude-code",
                "    ▾1:sh-t3",
                "       w-t6",
                "       w-t7"
            ],
            "under its pane; under the window when that's its only pane"
        );
        assert_eq!(r[0].waiting, 2, "t2 and the worker t6");
        assert_eq!(r[6].state, Some(Agent::Blocked), "its worker waits for you");
        assert_eq!(r[6].panes, 1);
        assert_eq!(r[8].state, Some(Agent::Idle), "finished: its lead's to look at");
        assert!(
            r[3].role.is_none() && r[6].role.is_none(),
            "shells that started agents don't lead"
        );
        assert!([4, 7, 8].iter().all(|k| r[*k].role == Some(Role::Worker)));
        let names: Vec<String> = agents(&i).into_iter().map(|r| r.agent).collect();
        assert_eq!(names, ["w-t5", "claude-code", "w-t6", "w-t7"]);
        let found = rows(&i, &Fold::default(), "w-t6");
        assert_eq!(found.last().unwrap().agent, "w-t6", "the filter finds it folded away");
    }

    #[test]
    fn an_agent_with_workers_leads() {
        let (d, mut t, b) = (doc(), terms(), HashMap::new());
        let agent = |state: &str| {
            Some(Status {
                state: state.into(),
                ..Default::default()
            })
        };
        for (addr, parent) in [("t5", "t2"), ("t6", "t3")] {
            t.insert(
                addr.into(),
                Terminal {
                    address: addr.into(),
                    state: "live".into(),
                    parent: Some(parent.into()),
                    status: agent("working"),
                    ..Default::default()
                },
            );
        }
        for addr in ["t3", "t4"] {
            t.get_mut(addr).unwrap().status = agent("working");
        }
        let i = Inputs {
            doc: &d,
            terminals: &t,
            workers: &crate::workers::of(&d, &t),
            name: &|p| format!("sh-{p}"),
            branches: &b,
            current: ("s1", "w1", "t2"),
            repos: &HashMap::new(),
            label: &|s| Label::plain(s.label()),
            folder: &|s| s.folder.clone(),
            machines: &[],
            host: "mac",
            base: 0,
        };
        let mut f = Fold::default();
        f.toggle(&Target::Window {
            ws: "s1".into(),
            win: "w1".into(),
        });
        let r = rows(&i, &f, "");
        let role =
            |want: &dyn Fn(&Target) -> bool| r.iter().find(|r| r.target.as_ref().is_some_and(want)).unwrap().role;
        let window = |id: &'static str| move |t: &Target| matches!(t, Target::Window { win, .. } if win == id);
        assert_eq!(role(&window("w1")), None, "split: its pane's row says it");
        assert_eq!(
            role(&|t| matches!(t, Target::Pane { pane, .. } if pane == "t2")),
            Some(Role::Lead)
        );
        assert_eq!(role(&|t| matches!(t, Target::Pane { pane, .. } if pane == "t1")), None);
        assert_eq!(role(&window("w2")), Some(Role::Lead), "its only pane");
        assert_eq!(role(&window("w3")), None, "an agent on its own");
    }

    #[test]
    fn agents_go_in_the_tree_s_order() {
        let a = with_worktree(agents);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].workspace, "corgi", "the whole name");
        // t2 shares w1 with t1, which isn't an agent: the window is named by its number, not by
        // whichever of its panes has focus.
        assert_eq!(a[0].window, "0");
    }

    #[test]
    fn swapped_panes_keep_their_place_in_the_tree() {
        let mut f = Fold::default();
        f.toggle(&Target::Window {
            ws: "s1".into(),
            win: "w1".into(),
        });
        let before = texts(&run(&f, ""));
        let (mut d, t, b) = (doc(), terms(), HashMap::new());
        let w = d.workspace_mut("s1").unwrap().window_mut("w1").unwrap();
        w.root.swap("t1", "t2");
        assert_eq!(
            w.root.panes(),
            [&"t2".to_string(), &"t1".to_string()],
            "swapped on screen"
        );
        let name = |p: &str| format!("sh-{p}");
        let i = Inputs {
            doc: &d,
            terminals: &t,
            workers: &Default::default(),
            name: &name,
            branches: &b,
            current: ("s1", "w1", "t2"),
            repos: &HashMap::new(),
            label: &|s| Label::plain(s.label()),
            folder: &|s| s.folder.clone(),
            machines: &[],
            host: "mac",
            base: 0,
        };
        assert_eq!(texts(&rows(&i, &f, "")), before, "but not in the tree");
        let names = ["t12".to_string(), "t3".to_string(), "m/t1".to_string(), "x".to_string()];
        let order = made_order(names.iter().collect());
        assert_eq!(
            order,
            [&names[1], &names[0], &names[3], &names[2]],
            "by number, then other names, by machine"
        );
    }

    #[test]
    fn folding_opens_windows_and_closes_workspaces() {
        let mut f = Fold::default();
        f.toggle(&Target::Window {
            ws: "s1".into(),
            win: "w1".into(),
        });
        f.toggle(&Target::Workspace("s2".into()));
        let r = run(&f, "");
        assert_eq!(
            texts(&r),
            [
                "▾corgi",
                "  ▾corgi",
                "    ▾0",
                "       sh-t1",
                "       claude-code",
                "     1:sh-t3",
                "▾api",
                "  ▸api"
            ]
        );
        assert!(r[4].current, "the focused pane");
        assert!(r[3].idle && !r[4].idle, "a shell at its prompt is idle; an agent isn't");
        assert_eq!(
            r[4].target,
            Some(Target::Pane {
                ws: "s1".into(),
                win: "w1".into(),
                pane: "t2".into()
            })
        );
    }

    #[test]
    fn filter_shows_matches_with_their_parents() {
        let mut f = Fold::default();
        f.toggle(&Target::Workspace("s1".into()));
        assert_eq!(
            texts(&run(&f, "claude")),
            ["▾corgi", "  ▾corgi", "    ▾0", "       claude-code"],
            "found inside closed rows"
        );
        assert_eq!(
            texts(&run(&f, "API")),
            ["▾api", "  ▾api", "     0:sh-t4"],
            "case-insensitive; a workspace match keeps its windows"
        );
        assert!(run(&f, "nothing-like-this").is_empty());
    }

    #[test]
    fn machines_are_the_top_level_once_there_are_any() {
        let mut d = doc();
        d.add_workspace(
            "s5".into(),
            "/srv/app".into(),
            Some("vps".into()),
            Window::new("w5".into(), "vps/t1".into()),
        );
        let mut t = terms();
        t.insert(
            "vps/t1".into(),
            Terminal {
                address: "vps/t1".into(),
                state: "live".into(),
                ..Default::default()
            },
        );
        let machines = crate::machines::parse(&serde_json::json!({"machines": [
            {"name": "vps", "target": "me@vps", "state": "unreachable", "why": "timed out"},
            {"name": "spare", "target": "spare", "state": "connected"},
        ]}));
        let b = HashMap::new();
        let name = |p: &str| format!("sh-{p}");
        let i = Inputs {
            doc: &d,
            terminals: &t,
            workers: &Default::default(),
            name: &name,
            branches: &b,
            current: ("s1", "w1", "t2"),
            repos: &HashMap::new(),
            label: &|s| Label::plain(s.label()),
            folder: &|s| s.folder.clone(),
            machines: &machines,
            host: "mac",
            base: 0,
        };
        let mut f = Fold::default();
        f.toggle(&Target::Workspace("s1".into()));
        let r = rows(&i, &f, "");
        assert_eq!(
            texts(&r),
            [
                "▾mac",
                "  ▾corgi",
                "    ▸corgi",
                "  ▾api",
                "    ▾api",
                "       0:sh-t4",
                "▾vps",
                "  ▾app",
                "    ▾app",
                "       0:sh-vps/t1",
                " spare"
            ]
        );
        assert_eq!(r[0].target, Some(Target::Machine(String::new())));
        assert_eq!(r[0].state, Some(Agent::Blocked), "its workspaces' states roll up");
        assert!(r[0].link.is_none() && !r[0].down);
        assert_eq!(r[6].link, Some(crate::machines::Link::Unreachable));
        assert!(
            r[6].down && r[7].down && r[8].down && r[9].down,
            "a down machine's rows say so"
        );
        assert!(!r[10].foldable, "no workspaces on it");
        f.toggle(&Target::Machine("vps".into()));
        assert_eq!(texts(&rows(&i, &f, ""))[6..], ["▸vps", " spare"]);
        assert_eq!(
            texts(&rows(&i, &f, "app")),
            ["▾vps", "  ▾app", "    ▾app", "       0:sh-vps/t1"],
            "filtering opens it"
        );
    }

    #[test]
    fn grouping_looks_each_folder_up_once() {
        // 400 workspaces: half roots, half worktrees of a root far down the list.
        let mut d = Doc::new();
        let mut repos = HashMap::new();
        for k in 0..400 {
            let folder = if k % 2 == 0 {
                format!("/src/r{k}")
            } else {
                format!("/trees/t{k}")
            };
            if k % 2 == 1 {
                repos.insert(folder.clone(), format!("/src/r{}", 398 - (k - 1) % 398));
            }
            d.add_workspace(
                format!("s{k}"),
                folder,
                None,
                Window::new(format!("w{k}"), format!("t{k}")),
            );
        }
        let (t, b) = (BTreeMap::new(), HashMap::new());
        let calls = std::cell::Cell::new(0usize);
        let folder = |s: &crate::model::Workspace| {
            calls.set(calls.get() + 1);
            s.folder.clone()
        };
        let name = |p: &str| p.to_string();
        let i = Inputs {
            doc: &d,
            terminals: &t,
            workers: &Default::default(),
            name: &name,
            branches: &b,
            current: ("s0", "w0", "t0"),
            repos: &repos,
            label: &|s| Label::plain(s.label()),
            folder: &folder,
            machines: &[],
            host: "mac",
            base: 0,
        };
        let started = std::time::Instant::now();
        let r = rows(&i, &Fold::default(), "");
        assert_eq!(calls.get(), 400, "once each");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(200),
            "{:?}",
            started.elapsed()
        );
        // Each workspace under the heading it's listed after.
        let mut under: HashMap<String, String> = HashMap::new();
        let mut heading = String::new();
        for r in &r {
            match &r.target {
                Some(Target::Repo(k)) => heading = k.clone(),
                Some(Target::Workspace(_)) => {
                    assert!(under.insert(r.workspace.clone(), heading.clone()).is_none());
                }
                _ => {}
            }
        }
        assert_eq!(under.len(), 400, "every workspace once");
        assert_eq!(
            r.iter().filter(|r| matches!(r.target, Some(Target::Repo(_)))).count(),
            200
        );
        assert_eq!(under["t1"], "/src/r398", "a worktree under its repository's heading");
        assert_eq!(under["r398"], "/src/r398");
    }
}
