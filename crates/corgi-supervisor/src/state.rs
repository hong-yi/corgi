//! A single writer owns the private tasks directory. A durable pin outlives
//! that lock while a crashed writer might still have independent runners.

use anyhow::{Context, Result, ensure};
use rustix::fd::AsFd;
use rustix::fs::{CWD, FlockOperation, Mode, OFlags, flock, openat};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(crate) fn private(dir: &Path) -> Result<()> {
    let meta = dir.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o077 == 0,
        "expected a private user-owned directory at {}",
        dir.display()
    );
    Ok(())
}

pub(crate) fn mkdir(dir: &Path) -> Result<()> {
    if let Err(e) = DirBuilder::new().mode(0o700).create(dir)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    private(dir)
}

pub(crate) fn lock(path: &Path) -> Result<Option<File>> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;
    match flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(file)),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn token() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("random attempt identifier: {e}"))?;
    Ok(format!("{:032x}", u128::from_ne_bytes(bytes)))
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(crate) fn check_path(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && path.file_name().is_some() && path.to_str().is_some(),
        "expected an absolute UTF-8 managed state path"
    );
    Ok(())
}

/// Publish only complete, synced records. A runner may claim a handshake
/// exactly once, even when two copies of its argv are started concurrently.
pub(crate) fn publish(dir: &Path, name: &str, bytes: &[u8], replace: bool) -> Result<()> {
    ensure!(bytes.len() <= MAX_RECORD_BYTES, "oversized private record");
    let tmp = dir.join(format!(".{}", token()?));
    let path = dir.join(name);
    let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(&tmp)?;
    let result = (|| -> Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        if replace {
            fs::rename(&tmp, path)?;
        } else {
            fs::hard_link(&tmp, path)?;
        }
        Ok(())
    })();
    let _ = fs::remove_file(tmp);
    result?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

// A launch can include both a MAX_TEXT_BYTES root and a MAX_TEXT_BYTES
// prompt. JSON can encode one byte as six. Leave room for paths and IDs.
const MAX_RECORD_BYTES: usize = 2 * 6 * corgi_tasks::MAX_TEXT_BYTES + 65536;

pub(crate) fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    open_record(CWD, path)?
        .map(|file| read_record(&file).map(|(_, data)| data))
        .transpose()
}

pub(crate) fn open_record(parent: impl AsFd, path: &Path) -> Result<Option<File>> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = match openat(parent, path, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    Ok(Some(file))
}

pub(crate) fn read_record(file: &File) -> Result<(fs::Metadata, Vec<u8>)> {
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o077 == 0,
        "expected a private user-owned record"
    );
    let mut data = Vec::new();
    file.take(MAX_RECORD_BYTES as u64 + 1).read_to_end(&mut data)?;
    ensure!(data.len() <= MAX_RECORD_BYTES, "oversized private record");
    Ok((meta, data))
}

pub(crate) struct State {
    pub tasks: PathBuf,
    pub core: PathBuf,
    pub socket: PathBuf,
    pub id: String,
}

impl State {
    pub fn new(state_dir: &Path, id: &str) -> Result<Self> {
        check_path(state_dir)?;
        ensure!(valid_id(id), "invalid local core ID");
        DirBuilder::new().recursive(true).mode(0o700).create(state_dir)?;
        let tasks = state_dir.canonicalize()?.join("tasks");
        mkdir(&tasks)?;
        let core = tasks.join(id);
        mkdir(&core)?;
        let mut socket = tasks.join("s");
        if socket.as_os_str().len() >= 104 {
            // The directory's device and inode are shared by every alias.
            let meta = tasks.metadata()?;
            let short = PathBuf::from(format!("/tmp/corgi-{}-{}-{}", meta.uid(), meta.dev(), meta.ino()));
            mkdir(&short)?;
            socket = short.join("s");
        }
        Ok(Self {
            tasks,
            core,
            socket,
            id: id.into(),
        })
    }

    pub fn check_pin(&self) -> Result<bool> {
        let Some(data) = read(&self.tasks.join("active-core"))? else {
            return Ok(false);
        };
        ensure!(
            data == self.id.as_bytes(),
            "another core has unresolved managed attempts in this state directory"
        );
        Ok(true)
    }

    pub fn pin(&self) -> Result<()> {
        if !self.check_pin()? {
            publish(&self.tasks, "active-core", self.id.as_bytes(), false)?;
        }
        Ok(())
    }

    pub fn unpin(&self) -> Result<()> {
        if self.check_pin()? {
            fs::remove_file(self.tasks.join("active-core"))?;
            File::open(&self.tasks)?.sync_all()?;
        }
        Ok(())
    }

    pub fn owner(&self) -> Result<File> {
        let guard = lock(&self.tasks.join("owner.lock"))?.context("another supervisor owns this state directory")?;
        self.check_pin()?;
        Ok(guard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::fs::symlink;

    #[test]
    fn relative_state_is_rejected_before_creation() {
        let base = PathBuf::from(format!("relative-{}", token().unwrap()));
        for path in [
            base.join("corgi"),
            base.join(".local/state/corgi"),
            PathBuf::new(),
            "/".into(),
        ] {
            assert!(State::new(&path, &"a".repeat(32)).is_err());
        }
        assert!(!base.exists());
    }

    #[test]
    fn private_records_reject_links_shared_permissions_and_oversized_data() {
        let dir = tempfile::tempdir().unwrap();
        publish(dir.path(), "record", b"ok", false).unwrap();
        let record = dir.path().join("record");
        let alias = dir.path().join("alias");
        symlink(&record, &alias).unwrap();
        assert!(read(&alias).is_err());
        assert!(read(dir.path()).is_err());
        fs::write(&record, vec![0; MAX_RECORD_BYTES + 1]).unwrap();
        assert!(read(&record).is_err());
        fs::write(&record, b"ok").unwrap();
        fs::set_permissions(&record, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read(&record).is_err());
    }

    #[test]
    fn a_second_core_cannot_take_over_pending_attempts_after_a_crash() {
        let base = std::env::temp_dir().join(format!("corgi-test-{}", token().unwrap()));
        let dir = base.join("long".repeat(30));
        for invalid in ["", "abc", "../../", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"] {
            assert!(State::new(&dir, invalid).is_err());
        }
        assert!(!dir.exists());
        let a = State::new(&dir, &"a".repeat(32)).unwrap();
        let b = State::new(&dir, &"b".repeat(32)).unwrap();
        assert_eq!(a.socket, b.socket);
        assert!(a.socket.as_os_str().len() < 104);
        let lock = a.owner().unwrap();
        assert!(a.owner().is_err());
        assert!(b.owner().is_err());
        a.pin().unwrap();
        drop(lock);
        assert!(b.owner().is_err());
        let lock = a.owner().unwrap();
        a.unpin().unwrap();
        drop(lock);
        drop(b.owner().unwrap());
        symlink(&a.tasks, base.join("tasks")).unwrap();
        assert!(State::new(&base, &a.id).is_err());
        fs::remove_dir(a.socket.parent().unwrap()).unwrap();
        fs::remove_dir_all(base).unwrap();
    }
}
