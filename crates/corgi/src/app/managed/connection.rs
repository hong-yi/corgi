//! Only an explicit project action starts discovery. Each open project has one
//! replay loop and at most one submission and one inbox action in flight.

use super::{Change, Msg, Update, draft::Book, inbox, storage::Lease};
use anyhow::{Context, Result, bail, ensure};
use corgi_tasks::{Command, Cursor, Project, ProjectId, Reply, Snapshot};
use hc_proto::Client;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc::UnboundedSender, watch};

#[derive(Clone)]
pub(super) struct Remote {
    pub core: String,
    pub client: Option<Client>,
    pub out: UnboundedSender<Msg>,
}

#[derive(Clone)]
pub(super) struct Binding {
    pub workspace: String,
    pub folder: String,
    pub name: String,
}

pub(super) struct Choices {
    pub binding: Binding,
    pub root: String,
    pub projects: Vec<Project>,
    pub at: usize,
}

impl Choices {
    fn discover(binding: Binding, root: String, projects: Vec<Project>) -> Result<Self> {
        let mut bound = projects.iter().filter(|p| p.workspaces.contains(&binding.workspace));
        if let Some(p) = bound.next() {
            ensure!(
                p.root == root && bound.next().is_none(),
                "stale or ambiguous workspace binding"
            );
            return Ok(Self {
                binding,
                root,
                projects: vec![p.clone()],
                at: 0,
            });
        }
        let projects = projects.into_iter().filter(|p| p.root == root).collect();
        Ok(Self {
            binding,
            root,
            projects,
            at: 0,
        })
    }

    pub fn command(&self, create: bool) -> Option<Command> {
        let ws = self.binding.workspace.clone();
        Some(if create {
            Command::Create {
                name: self.binding.name.clone(),
                root: self.root.clone(),
                workspaces: vec![ws],
            }
        } else {
            Command::Open {
                project: self.projects.get(self.at)?.id,
                workspace: Some(ws),
            }
        })
    }
}

pub(super) enum Opened {
    Choose(Choices),
    Ready(Snapshot, Arc<Lease>, Box<Book>),
}

fn canonical(folder: &str) -> Result<String> {
    let path = Path::new(folder);
    ensure!(path.is_absolute() && path.is_dir(), "workspace needs a local folder");
    path.canonicalize()?
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("folder isn't UTF-8"))
}

impl Remote {
    pub fn post(&self, change: Change) {
        let _ = self.out.send(Msg::Managed(Box::new(Update(change))));
    }

    async fn checked(&self, command: Command) -> Result<Reply> {
        static CALLS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
        ensure!(!self.core.trim().is_empty(), "missing core identity");
        tokio::time::timeout(Duration::from_secs(10), async {
            let _permit = CALLS.acquire().await?;
            let client = self.client.as_ref().context("local core disconnected")?;
            ensure!(client.hello().core.id == self.core, "core identity changed");
            #[cfg(unix)]
            return corgi_supervisor::call_connected(client, &crate::paths::state_dir(), command).await;
            #[cfg(not(unix))]
            {
                let _ = command;
                bail!("managed projects require local Unix")
            }
        })
        .await
        .context("supervisor timed out")?
    }

    async fn query(&self, command: Command) -> Result<Reply> {
        match self.checked(command).await? {
            Reply::Error { message } => bail!("{message}"),
            r => Ok(r),
        }
    }

    async fn snapshot(&self, project: ProjectId, root: &str) -> Result<Snapshot> {
        let Reply::Snapshot(s) = self.query(Command::Snapshot { project }).await? else {
            bail!("missing project snapshot")
        };
        ensure!(
            s.project.id == project && s.project.root == root,
            "project binding changed"
        );
        Ok(s)
    }

    pub async fn open(
        &self,
        binding: Binding,
        choice: Option<(String, Command)>,
        lease: Option<Arc<Lease>>,
        base: PathBuf,
    ) -> Result<Opened> {
        let folder = binding.folder.clone();
        let root = tokio::task::spawn_blocking(move || canonical(&folder)).await??;
        let command = if let Some((expected, command)) = choice {
            ensure!(root == expected, "workspace folder changed");
            command
        } else {
            let Reply::Projects { projects } = self.query(Command::Projects).await? else {
                bail!("missing project list")
            };
            let list = Choices::discover(binding.clone(), root.clone(), projects)?;
            if !list
                .projects
                .first()
                .is_some_and(|p| p.workspaces.contains(&binding.workspace))
            {
                return Ok(Opened::Choose(list));
            }
            list.command(false).context("missing binding")?
        };
        let expected = match &command {
            Command::Open { project, .. } => Some(*project),
            _ => None,
        };
        let Reply::Project(p) = self.query(command).await? else {
            bail!("missing project")
        };
        ensure!(
            expected.is_none_or(|id| p.id == id) && p.root == root && p.workspaces.contains(&binding.workspace),
            "workspace binding mismatch"
        );
        let snap = self.snapshot(p.id, &root).await?;
        ensure!(
            snap.project.workspaces.contains(&binding.workspace),
            "workspace binding changed"
        );
        let core = self.core.clone();
        tokio::task::spawn_blocking(move || {
            let lease = match lease {
                Some(lease) => lease,
                None => {
                    let client = std::env::var("CORGI_DRAFT_CLIENT").ok();
                    Arc::new(Lease::acquire(&base, &core, client.as_deref())?)
                }
            };
            let book = lease.load(p.id)?;
            ensure!(snap.cursor >= book.cursor, "project cursor moved backwards");
            Ok(Opened::Ready(snap, lease, Box::new(book)))
        })
        .await?
    }

    pub fn send(&self, project: ProjectId, revision: Option<u64>, command: Command) {
        let remote = self.clone();
        tokio::spawn(async move {
            let reply = remote.checked(command).await.map_err(|e| e.to_string());
            remote.post(Change::Reply(project, revision, reply));
        });
    }

    async fn refresh(&self, p: &Project, after: Cursor, reconnect: bool) -> Result<Option<Snapshot>> {
        let mut required = after;
        if !reconnect {
            let Reply::Events { events, cursor } = self.query(Command::Events { project: p.id, after }).await? else {
                bail!("missing project events")
            };
            if !inbox::replay(after, &events, cursor)? {
                return Ok(None);
            }
            required = cursor;
        }
        let snap = self.snapshot(p.id, &p.root).await?;
        ensure!(snap.cursor >= required, "project cursor moved backwards");
        Ok(Some(snap))
    }

    pub fn follow(&self, p: Project, mut after: Cursor) -> watch::Sender<Option<Client>> {
        let mut remote = self.clone();
        let (wake, mut rx) = watch::channel(self.client.clone());
        tokio::spawn(async move {
            let mut reconnect = false;
            loop {
                remote.client = rx.borrow().clone();
                if remote.client.is_some() {
                    match remote.refresh(&p, after, reconnect).await {
                        Ok(Some(snap)) => {
                            after = snap.cursor;
                            remote.post(Change::Snapshot(p.id, Ok(snap)));
                            reconnect = false;
                        }
                        Ok(None) => {}
                        Err(e) => {
                            remote.post(Change::Snapshot(p.id, Err(e.to_string())));
                            reconnect = true;
                        }
                    }
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                    r = rx.changed() => {
                        if r.is_err() { break; }
                        reconnect = true;
                    }
                }
            }
        });
        wake
    }

    pub fn writer(&self, project: ProjectId, lease: Arc<Lease>) -> Writer {
        let remote = self.clone();
        let (tx, mut rx) = watch::channel::<Option<Book>>(None);
        let task = tokio::spawn(async move {
            let mut last = Ok(());
            while rx.changed().await.is_ok() {
                let Some(book) = rx.borrow_and_update().clone() else {
                    continue;
                };
                let ready = book.ready();
                let lease = lease.clone();
                last = tokio::task::spawn_blocking(move || lease.save(project, &book)).await?;
                remote.post(Change::Written(
                    project,
                    ready,
                    last.as_ref().err().map(ToString::to_string),
                ));
            }
            last.context("can't save project draft")
        });
        Writer { tx, task }
    }
}

pub(super) struct Writer {
    pub tx: watch::Sender<Option<Book>>,
    pub task: tokio::task::JoinHandle<Result<()>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_root_required_even_if_workspace_id_matches() {
        let s = inbox::fixture();
        let mut b = Binding {
            workspace: "s1".into(),
            folder: "/other".into(),
            name: "shop".into(),
        };
        assert!(Choices::discover(b.clone(), "/other".into(), vec![s.project.clone()]).is_err());
        b.workspace = "s2".into();
        let choices = Choices::discover(b, "/shop".into(), vec![s.project]).unwrap();
        assert_eq!(
            choices.command(false),
            Some(Command::Open {
                project: ProjectId(4),
                workspace: Some("s2".into())
            })
        );
        assert!(matches!(choices.command(true), Some(Command::Create {root, ..}) if root == "/shop"));
    }
}
