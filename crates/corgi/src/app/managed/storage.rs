//! Private client slots share a core across socket and session aliases. Hold a separate
//! lock file across atomic replacements so a second TUI can never write this slot.

use super::draft::Book;
use anyhow::{Context, Result, ensure};
use corgi_tasks::ProjectId;
#[cfg(unix)]
use rustix::fs::{FlockOperation, flock};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

pub(super) struct Lease {
    dir: PathBuf,
    _lock: File,
    pub name: String,
}

#[cfg(unix)]
impl Drop for Lease {
    fn drop(&mut self) {
        // A child between fork and exec can still hold a copy of the descriptor.
        let _ = flock(&self._lock, FlockOperation::Unlock);
    }
}

fn private_file(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    opts.create(true).write(true).open(path)
}

#[cfg(unix)]
fn available(file: &File) -> std::io::Result<bool> {
    match flock(file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(not(unix))]
fn available(_: &File) -> std::io::Result<bool> {
    Err(std::io::Error::other("managed projects require local Unix"))
}

fn private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir)?;
    ensure!(dir.symlink_metadata()?.is_dir(), "invalid draft directory");
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Lease {
    pub fn acquire(base: &Path, core: &str, client: Option<&str>) -> Result<Self> {
        ensure!(base.is_absolute(), "managed state directory must be absolute");
        ensure!(!core.trim().is_empty(), "missing core identity");
        let mut dir = base.join("project-drafts");
        for chunk in core.as_bytes().chunks(100) {
            dir.push(hex(chunk));
        }
        if let Some(id) = client {
            ensure!(!id.is_empty() && id.len() <= 100, "invalid CORGI_DRAFT_CLIENT");
        }
        private_dir(&dir)?;
        for slot in 1..=64 {
            let name = client.map_or_else(|| slot.to_string(), String::from);
            let path = dir.join(if client.is_some() {
                format!("named-{}", hex(name.as_bytes()))
            } else {
                format!("slot-{slot}")
            });
            private_dir(&path)?;
            let file = private_file(&path.join("lock"))?;
            if available(&file)? {
                return Ok(Self {
                    dir: path,
                    _lock: file,
                    name,
                });
            }
            ensure!(client.is_none(), "CORGI_DRAFT_CLIENT is already in use");
        }
        anyhow::bail!("all draft clients in use")
    }

    fn path(&self, project: ProjectId) -> PathBuf {
        self.dir.join(format!("P{}.json", project.0))
    }

    pub fn load(&self, project: ProjectId) -> Result<Book> {
        match fs::read(self.path(project)) {
            Ok(bytes) => {
                let mut b: Book = serde_json::from_slice(&bytes).context("can't restore draft")?;
                b.validate()?;
                // A crash can precede the first reply (or the write recording its loss).
                // Treat even older real pending entries as uncertain on recovery.
                if let Some(p) = &mut b.pending
                    && p.draft.dispatch.is_some()
                    && p.rejected.is_none()
                {
                    p.uncertain = true;
                }
                Ok(b)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let mut bytes = [0; 16];
                File::open("/dev/urandom")?.read_exact(&mut bytes)?;
                Ok(Book {
                    caller: format!("tui-{}", hex(&bytes)),
                    ..Book::default()
                })
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, project: ProjectId, book: &Book) -> Result<()> {
        let path = self.path(project);
        let tmp = path.with_extension("tmp");
        let mut file = private_file(&tmp)?;
        file.set_len(0)?;
        file.write_all(&serde_json::to_vec(book)?)?;
        file.sync_all()?;
        fs::rename(tmp, path)?;
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use corgi_tasks::{Cursor, Fake};

    #[test]
    fn relative_state_including_missing_home_never_acquires_a_slot() {
        for base in ["", ".local/state/corgi", "relative/corgi"] {
            let Err(e) = Lease::acquire(Path::new(base), "core", None) else {
                panic!("accepted relative draft directory");
            };
            assert!(e.to_string().contains("absolute"));
        }
    }

    #[test]
    fn two_clients_restore_only_their_own_pending_key_draft_and_cursor() {
        let dir = std::env::temp_dir().join(format!(
            "corgi-draft-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        let project = ProjectId(3);
        let lease = Lease::acquire(&dir, "a/b", None).unwrap();
        let mut b = lease.load(project).unwrap();
        b.draft.insert("first").unwrap();
        b.draft.direct = true;
        b.draft.fake = Fake::Approval;
        b.queue().unwrap();
        let sent = b.submit(project, 1).unwrap();
        b.draft.insert("second\n雪").unwrap();
        b.draft.at = 7;
        b.cursor = Cursor(11);
        lease.save(project, &b).unwrap();
        let other = Lease::acquire(&dir, "a/b", None).unwrap();
        assert_ne!(other.name, lease.name);
        assert!(other.load(project).unwrap().pending.is_none());
        assert!(lease.load(ProjectId(4)).unwrap().draft.text.is_empty());
        assert!(
            Lease::acquire(&dir, "a_b", None)
                .unwrap()
                .load(project)
                .unwrap()
                .draft
                .text
                .is_empty()
        );
        let named = Lease::acquire(&dir, "a/b", Some("left")).unwrap();
        assert!(Lease::acquire(&dir, "a/b", Some("left")).is_err());
        drop((named, lease));
        let lease = Lease::acquire(&dir, "a/b", None).unwrap();
        let mut restored = lease.load(project).unwrap();
        assert_eq!(restored.submit(project, 1), Some(sent));
        assert_eq!(restored.cursor, Cursor(11));
        assert!(restored.saved(1));
        assert_eq!((&*restored.draft.text, restored.draft.at), ("second\n雪", 7));
        fs::remove_dir_all(dir).unwrap();
    }
}
