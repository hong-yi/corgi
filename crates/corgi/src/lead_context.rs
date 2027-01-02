//! Read-only discovery for `corgi lead`. This is a snapshot, not a reservation. A promoted
//! agent without the launch brief is visible as a lead only while it has reporting workers.

use crate::model::{self, Doc, Window};
use crate::{lead, nesting, workers};
use anyhow::{Context as _, Result, ensure};
use hc_proto::{Client, Terminal, Transport};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::timeout;

#[derive(serde::Serialize)]
pub struct Context {
    pub role: String,
    pub terminal: Option<String>,
    pub leads: Vec<String>,
}

#[derive(serde::Deserialize)]
struct List {
    terminals: Vec<Terminal>,
}

pub async fn inspect(client: &Client, cwd: &Path) -> Result<Context> {
    let terminal = std::env::var_os("HC_TERMINAL_ID")
        .map(|id| id.into_string().map_err(|_| anyhow::anyhow!("invalid HC_TERMINAL_ID")))
        .transpose()?;
    let (list, layout) = timeout(Duration::from_secs(10), async {
        if let Some(id) = &terminal {
            check_session(client, id).await?;
        }
        let list: List = client
            .call_as("terminal.list", json!({}))
            .await
            .map_err(|_| anyhow::anyhow!("could not list hc terminals"))?;
        let layout = client
            .doc_get(model::DOC, None)
            .await
            .map_err(|_| anyhow::anyhow!("could not read the Corgi layout"))?;
        Ok::<_, anyhow::Error>((list, layout))
    })
    .await
    .context("hc lead discovery timed out")??;
    classify(cwd, terminal, list.terminals, layout)
}

// Agent tools can run in a new Unix session. Compare core identities through the socket
// inherited from the original terminal, falling back to Unix session ownership on older hc.
async fn check_session(client: &Client, id: &str) -> Result<()> {
    ensure!(local_id(id), "expected a local HC_TERMINAL_ID");
    let matches = if let Some(socket) = std::env::var_os("HC_TERMINAL_SOCKET") {
        let socket = PathBuf::from(socket);
        ensure!(socket.is_absolute(), "invalid HC_TERMINAL_SOCKET");
        let own = Client::connect(&Transport::Socket(socket))
            .await
            .map_err(|_| anyhow::anyhow!("could not verify HC_TERMINAL_SOCKET"))?;
        let core = &client.hello().core.id;
        let same = !core.is_empty() && core == &own.hello().core.id;
        own.close();
        same
    } else {
        nesting::own_terminal(client).await.as_deref() == Some(id)
    };
    ensure!(matches, "HC_TERMINAL_ID does not belong to the selected hc session");
    Ok(())
}

// hc 0.1.19 uses t1 through t19, then t1b, t1c, ... (see supervisor reconciliation).
fn local_id(id: &str) -> bool {
    matches!(id.as_bytes(), [b't', b'1'..=b'9', rest @ ..]
        if rest.iter().all(|b| b"0123456789bcdfghjkmnpqrstvwxyz".contains(b)))
}

fn classify(cwd: &Path, terminal: Option<String>, list: Vec<Terminal>, layout: hc_proto::Doc) -> Result<Context> {
    let mut doc = if layout.version == 0 && layout.value.is_null() {
        Doc::new()
    } else {
        serde_json::from_value(layout.value).map_err(|_| anyhow::anyhow!("invalid Corgi layout"))?
    };
    ensure!(doc.schema == model::SCHEMA, "unsupported Corgi layout");

    let mut live = BTreeMap::new();
    for t in list {
        if t.address.contains('/') || t.state == "finished" {
            continue;
        }
        ensure!(local_id(&t.address) && t.is_live(), "invalid local hc terminal");
        ensure!(live.insert(t.address.clone(), t).is_none(), "duplicate hc terminal");
    }
    if let Some(id) = &terminal {
        ensure!(live.contains_key(id), "HC_TERMINAL_ID is not a live local terminal");
    }

    // Treat independent hc roots like panes for worker ownership, even before the TUI
    // has ever opened. A child with its own pane is independent too. Never save this layout.
    for (id, t) in &live {
        if (t.parent.is_none() || nesting::is_corgi_pane(t)) && doc.locate(id).is_none() {
            doc.add_workspace(id.clone(), t.cwd.clone(), None, Window::new(id.clone(), id.clone()));
        }
    }
    let workers = workers::of(&doc, &live);
    let here = project(cwd)?;
    let mut leads = Vec::new();
    for (id, t) in &live {
        // The dedicated name is visible even before the agent reports its first status.
        let dedicated = t.name.as_deref().is_some_and(|n| n.starts_with("corgi-lead-"));
        if doc.locate(id).is_none() || !(dedicated || lead::leads(t, &workers, id)) {
            continue;
        }
        let dir = t
            .foreground
            .as_ref()
            .map(|f| &f.cwd)
            .filter(|s| !s.is_empty())
            .unwrap_or(&t.cwd);
        if project(Path::new(dir))? == here {
            leads.push(id.clone());
        } else {
            ensure!(
                terminal.as_ref() != Some(id),
                "current lead belongs to a different project"
            );
        }
    }
    let role = match &terminal {
        None => "outside",
        // Even an orphan or a child that hasn't reported status yet must not start a lead.
        Some(id) if doc.locate(id).is_none() => "worker",
        Some(id) if leads.contains(id) => "lead",
        Some(_) => "standalone",
    };
    Ok(Context {
        role: role.into(),
        terminal,
        leads,
    })
}

/// Project identity for comparison and naming, never a working directory. Use the common
/// Git directory for linked checkouts, like Corgi's repository grouping. Outside Git, an
/// installed project skill marks the root. Otherwise use the directory itself.
pub(crate) fn project(dir: &Path) -> Result<PathBuf> {
    ensure!(dir.is_absolute(), "missing absolute project directory");
    let dir = dir.canonicalize().context("cannot resolve project directory")?;
    ensure!(dir.is_dir(), "expected a project directory");
    let mut installed = None;
    for root in dir.ancestors() {
        let git = root.join(".git");
        if git.try_exists()? {
            if git.is_dir() {
                return Ok(git.canonicalize()?);
            }
            ensure!(git.is_file(), "invalid .git entry");
            let out = std::process::Command::new("git")
                .current_dir(root)
                .env_clear()
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
                .output()?;
            ensure!(out.status.success(), "cannot resolve Git worktree");
            let path = std::str::from_utf8(&out.stdout)?
                .strip_suffix('\n')
                .context("invalid Git path")?;
            let path = Path::new(path);
            ensure!(path.is_absolute() && path.is_dir(), "invalid Git directory");
            return Ok(path.canonicalize()?);
        }
        if installed.is_none() && root.join(".agents/skills/corgi-lead/SKILL.md").try_exists()? {
            installed = Some(root.to_owned());
        }
    }
    Ok(installed.unwrap_or(dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn empty() -> hc_proto::Doc {
        hc_proto::Doc {
            version: 0,
            value: json!(null),
        }
    }

    fn agent(dir: &Path, id: &str, parent: Option<&str>) -> Terminal {
        Terminal {
            address: id.into(),
            parent: parent.map(str::to_owned),
            cwd: dir.to_str().unwrap().into(),
            state: "live".into(),
            status: Some(hc_proto::Status {
                state: "working".into(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn lead(dir: &Path, id: &str) -> Terminal {
        Terminal {
            foreground: Some(hc_proto::Foreground {
                name: "codex".into(),
                argv: vec![
                    "codex".into(),
                    "You are the lead agent of this project. Private task".into(),
                ],
                ..Default::default()
            }),
            ..agent(dir, id, None)
        }
    }

    #[test]
    fn only_local_live_leads_in_the_foreground_project_and_only_ids() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path();
        let other = here.join("other");
        fs::create_dir_all(other.join(".git")).unwrap();
        let mut moved = lead(here, "t2");
        moved.foreground.as_mut().unwrap().cwd = other.to_str().unwrap().into();
        let mut gone = lead(here, "t3");
        gone.state = "finished".into();
        let mut shell = lead(here, "t4");
        shell.status = None;
        let mut starting = agent(here, "t5", None);
        starting.status = None;
        starting.name = Some("corgi-lead-example".into());
        let list = vec![lead(here, "t1b"), moved, gone, shell, starting, lead(here, "vps/t7")];
        let ctx = classify(here, None, list.clone(), empty()).unwrap();
        assert_eq!(
            serde_json::to_value(ctx).unwrap(),
            json!({"role":"outside","terminal":null,"leads":["t1b","t5"]})
        );
        let ctx = classify(here, Some("t1b".into()), list, empty()).unwrap();
        assert_eq!(
            serde_json::to_value(ctx).unwrap(),
            json!({"role":"lead","terminal":"t1b","leads":["t1b","t5"]})
        );
    }

    #[test]
    fn independent_agent_without_a_layout_is_promoted_by_live_workers_only() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path();
        let mut child = agent(here, "t2", Some("t1"));
        child.status = None;
        let mut list = vec![agent(here, "t1", None), child, agent(here, "t3", Some("t2"))];
        let check = |id: &str, list: &[Terminal]| classify(here, Some(id.into()), list.to_vec(), empty()).unwrap();
        assert_eq!(check("t1", &list).role, "lead");
        assert_eq!(check("t2", &list).role, "worker");
        assert_eq!(check("t3", &list).leads, ["t1"]);
        list[2].state = "finished".into();
        assert_eq!(check("t1", &list).role, "standalone");
        assert!(check("t1", &list).leads.is_empty());
    }

    #[test]
    fn children_with_panes_are_independent_but_orphans_and_unplaced_children_are_workers() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path();
        let mut doc = Doc::new();
        doc.add_workspace("s1".into(), String::new(), None, Window::new("w1".into(), "t2".into()));
        let layout = hc_proto::Doc {
            version: 1,
            value: json!(doc),
        };
        let mut labeled = agent(here, "t3", Some("t1"));
        labeled.labels.insert(model::L_WORKSPACE.into(), "s1".into());
        let mut orphan = lead(here, "t4");
        orphan.parent = Some("t9".into());
        let list = vec![agent(here, "t1", None), agent(here, "t2", Some("t1")), labeled, orphan];
        for (id, role) in [
            ("t1", "standalone"),
            ("t2", "standalone"),
            ("t3", "standalone"),
            ("t4", "worker"),
        ] {
            let ctx = classify(here, Some(id.into()), list.clone(), layout.clone()).unwrap();
            assert_eq!(ctx.role, role);
            assert!(ctx.leads.is_empty());
        }
    }

    #[test]
    fn bad_discovery_never_means_no_leads() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path();
        let mut ended = agent(here, "t1", None);
        ended.state = "finished".into();
        for id in ["t1", "t2", "", "vps/t1"] {
            assert!(
                classify(
                    here,
                    Some(id.into()),
                    vec![ended.clone(), lead(here, "vps/t1")],
                    empty()
                )
                .is_err()
            );
        }
        let bad = hc_proto::Doc {
            version: 1,
            value: json!({}),
        };
        assert!(classify(here, None, vec![], bad).is_err());
        assert!(serde_json::from_value::<List>(json!({})).is_err());
        let t = agent(here, "t1", None);
        assert!(classify(here, None, vec![t.clone(), t], empty()).is_err());
        assert!(classify(here, None, vec![lead(&here.join("missing"), "t1")], empty()).is_err());
    }

    #[test]
    fn non_git_folders_are_distinct_until_initialized() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path();
        let sub = here.join("sub");
        fs::create_dir(&sub).unwrap();
        assert_ne!(project(here).unwrap(), project(&sub).unwrap());
        let skill = here.join(".agents/skills/corgi-lead/SKILL.md");
        fs::create_dir_all(skill.parent().unwrap()).unwrap();
        fs::write(skill, "").unwrap();
        assert_eq!(project(here).unwrap(), project(&sub).unwrap());
    }

    #[test]
    fn subdirs_aliases_and_linked_worktrees_share_the_repository() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .env_clear()
                .current_dir(here)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.org"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        git(&["init", "repo"]);
        git(&["-C", "repo", "commit", "--allow-empty", "-m", "test"]);
        git(&["-C", "repo", "worktree", "add", "--detach", "../linked tree"]);
        let root = here.join("repo");
        let sub = here.join("linked tree/src");
        fs::create_dir(&sub).unwrap();
        let alias = here.join("alias");
        std::os::unix::fs::symlink(&sub, &alias).unwrap();
        let ctx = classify(&alias, None, vec![lead(&root, "t1")], empty()).unwrap();
        assert_eq!(ctx.leads, ["t1"]);
        fs::create_dir(sub.join(".git")).unwrap();
        assert_ne!(project(&root).unwrap(), project(&alias).unwrap());
    }
}
