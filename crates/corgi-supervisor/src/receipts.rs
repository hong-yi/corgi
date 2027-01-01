//! Keep the exact records used for reconciliation open through the commit.
//! Only the current attempt is eligible. No deferred queue or history walk.
use crate::runner::{Evidence, Manifest};
use crate::state::{open_record, read_record};
use anyhow::{Context, Result, ensure};
use corgi_tasks::AttemptId;
use rustix::fs::{AtFlags, Dir, Mode, OFlags, fstat, openat, statat, unlinkat};
use serde::{Serialize, de::DeserializeOwned};
use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const DIRECTORY: OFlags = OFlags::RDONLY.union(OFlags::CLOEXEC).union(OFlags::DIRECTORY);

fn private(dir: &File) -> Result<()> {
    let meta = dir.metadata()?;
    ensure!(
        meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o077 == 0,
        "unsafe receipt directory"
    );
    Ok(())
}

// State::new supplies a canonical absolute path. Reject symlinks even in ancestors.
pub(crate) fn open_core(path: &Path) -> Result<File> {
    #[cfg(target_os = "macos")]
    let dir = rustix::fs::open(path, DIRECTORY | OFlags::NOFOLLOW_ANY, Mode::empty())?.into();
    #[cfg(not(target_os = "macos"))]
    let dir = {
        let mut dir = File::open("/")?;
        // Ancestors can grant search permission without allowing listings.
        #[cfg(target_os = "linux")]
        let flags = DIRECTORY | OFlags::NOFOLLOW | OFlags::PATH;
        #[cfg(not(target_os = "linux"))]
        let flags = DIRECTORY | OFlags::NOFOLLOW;
        for part in path.strip_prefix("/")? {
            dir = openat(&dir, part, flags, Mode::empty())?.into();
        }
        dir
    };
    private(&dir)?;
    Ok(dir)
}

struct Record {
    name: &'static str,
    file: File,
    changed: (i64, i64),
}

pub(crate) struct Receipts {
    name: String,
    dir: File,
    records: Vec<Record>,
    canonical: bool,
}

fn same_entry(parent: &File, name: &str, file: &File) -> Result<()> {
    let current = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    let original = fstat(file)?;
    ensure!(
        current.st_dev == original.st_dev && current.st_ino == original.st_ino,
        "receipt replaced"
    );
    Ok(())
}

impl Receipts {
    pub fn open(core: &File, id: AttemptId) -> Result<(Manifest, Self)> {
        let name = format!("attempt-{}", id.0);
        let dir = openat(core, &name, DIRECTORY | OFlags::NOFOLLOW, Mode::empty())?.into();
        private(&dir)?;
        let mut files = Self {
            name,
            dir,
            records: Vec::with_capacity(4),
            canonical: true,
        };
        let manifest: Manifest = files.load("launch")?.context("missing launch record")?;
        ensure!(manifest.launch.attempt == id, "wrong launch record");
        Ok((manifest, files))
    }

    // Read mutable evidence after the terminal snapshot. A runner may finish
    // during the RPC. Keep the original manifest descriptor through cleanup.
    pub fn evidence(mut self, manifest: Manifest) -> Result<(Evidence, Self)> {
        let evidence = Evidence {
            manifest,
            runner: self.load("runner")?,
            outcome: self.load("outcome")?,
            control: self.load("control")?,
        };
        self.canonical &= evidence.runner.is_some() && evidence.outcome.is_some();
        Ok((evidence, self))
    }

    #[cfg(test)]
    pub fn read(core: &File, id: AttemptId) -> Result<(Evidence, Self)> {
        let (manifest, files) = Self::open(core, id)?;
        files.evidence(manifest)
    }

    fn load<T: DeserializeOwned + Serialize>(&mut self, name: &'static str) -> Result<Option<T>> {
        let Some(file) = open_record(&self.dir, Path::new(name))? else {
            return Ok(None);
        };
        let (meta, data) = read_record(&file)?;
        let record = serde_json::from_slice(&data)?;
        // Older or extended JSON may still reconcile. Never delete unknown data.
        self.canonical &= meta.nlink() == 1 && meta.mode() & 0o7777 == 0o600 && serde_json::to_vec(&record)? == data;
        self.records.push(Record {
            name,
            file,
            changed: (meta.ctime(), meta.ctime_nsec()),
        });
        Ok(Some(record))
    }

    pub fn remove(self, core: &File) -> Result<()> {
        ensure!(self.canonical, "unexpected receipt");
        private(core)?;
        private(&self.dir)?;
        same_entry(core, &self.name, &self.dir)?;
        // Stop at the first unexpected name, including interrupted publications.
        // Allow the expected records, dot, dot-dot and one extra entry.
        for entry in Dir::read_from(&self.dir)?.take(self.records.len() + 3) {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            ensure!(
                matches!(name, b"." | b"..") || self.records.iter().any(|r| r.name.as_bytes() == name),
                "unexpected entry"
            );
        }
        for record in &self.records {
            same_entry(&self.dir, record.name, &record.file)?;
            let meta = record.file.metadata()?;
            ensure!(
                meta.nlink() == 1 && record.changed == (meta.ctime(), meta.ctime_nsec()),
                "changed receipt"
            );
        }
        // Remove the launch token before releasing the handshake claim.
        for record in self.records {
            same_entry(&self.dir, record.name, &record.file)?;
            unlinkat(&self.dir, record.name, AtFlags::empty())?;
        }
        same_entry(core, &self.name, &self.dir)?;
        unlinkat(core, &self.name, AtFlags::REMOVEDIR)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{Handshake, Message, Outcome, prepare};
    use crate::state::publish;
    use corgi_tasks::{Fake, Job, Launch, Observation, ProjectId, Provider, RequestId, Route, TaskId};
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt, symlink};

    const ID: AttemptId = AttemptId(3);

    // Prepare a provider receipt entirely in-process. No runner or provider is invoked.
    fn fixture() -> (tempfile::TempDir, File) {
        let tmp = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let core = open_core(&tmp.path().canonicalize().unwrap()).unwrap();
        let dir = tmp.path().join("attempt-3");
        let launch = Launch {
            project: ProjectId(1),
            request: RequestId(1),
            task: TaskId(2),
            attempt: ID,
            root: "/project".into(),
            fake: Fake::Complete,
            route: Route::Direct,
            job: Some(Job {
                provider: Provider::Pi,
                text: "synthetic".into(),
            }),
        };
        prepare(&dir, &launch).unwrap();
        let (evidence, _) = Receipts::read(&core, ID).unwrap();
        let runner = Handshake {
            token: evidence.manifest.token,
            terminal: "t2".into(),
            pid: 42,
        };
        publish(&dir, "runner", &serde_json::to_vec(&runner).unwrap(), false).unwrap();
        let value = Outcome::Provider(Observation::Failed {
            report: "fixture failure".into(),
        });
        publish(
            &dir,
            "outcome",
            &serde_json::to_vec(&Message { runner, value }).unwrap(),
            false,
        )
        .unwrap();
        (tmp, core)
    }

    #[test]
    fn removes_only_the_selected_private_records() {
        let (tmp, core) = fixture();
        let other = tmp.path().join("attempt-30");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("launch"), "unrelated").unwrap();
        let (_, files) = Receipts::read(&core, ID).unwrap();
        files.remove(&core).unwrap();
        assert!(!tmp.path().join("attempt-3").exists());
        assert_eq!(fs::read(other.join("launch")).unwrap(), b"unrelated");
    }

    #[test]
    fn unexpected_files_and_replacements_spare_the_whole_attempt() {
        let (tmp, core) = fixture();
        let dir = tmp.path().join("attempt-3");
        let outcome = dir.join("outcome");
        let original = fs::read(&outcome).unwrap();
        let (_, files) = Receipts::read(&core, ID).unwrap();
        fs::write(dir.join("notes"), "user").unwrap();
        assert!(files.remove(&core).is_err());
        assert_eq!(fs::read(dir.join("notes")).unwrap(), b"user");
        fs::rename(dir.join("notes"), tmp.path().join("notes")).unwrap();

        let (_, files) = Receipts::read(&core, ID).unwrap();
        fs::rename(&outcome, tmp.path().join("old")).unwrap();
        fs::write(&outcome, "user").unwrap();
        assert!(files.remove(&core).is_err());
        assert_eq!(fs::read(&outcome).unwrap(), b"user");
        assert_eq!(fs::read(tmp.path().join("old")).unwrap(), original);
        assert!(dir.join("launch").exists() && dir.join("runner").exists());
    }

    #[test]
    fn links_cannot_redirect_removal() {
        let (tmp, core) = fixture();
        let dir = tmp.path().join("attempt-3");
        let alias = tmp.path().join("alias");
        let result = dir.join("outcome");
        symlink(tmp.path(), &alias).unwrap();
        assert!(open_core(&tmp.path().canonicalize().unwrap().join("alias/attempt-3")).is_err());
        fs::remove_file(&alias).unwrap();
        fs::hard_link(&result, &alias).unwrap();
        let (_, files) = Receipts::read(&core, ID).unwrap();
        assert!(files.remove(&core).is_err());
        fs::remove_file(&alias).unwrap();

        let (_, files) = Receipts::read(&core, ID).unwrap();
        fs::rename(&result, &alias).unwrap();
        symlink(&alias, &result).unwrap();
        assert!(Receipts::read(&core, ID).is_err());
        assert!(files.remove(&core).is_err());
        assert!(result.is_symlink() && alias.is_file());
        fs::remove_file(&result).unwrap();
        fs::rename(&alias, &result).unwrap();

        let (_, files) = Receipts::read(&core, ID).unwrap();
        fs::rename(&dir, &alias).unwrap();
        symlink(&alias, &dir).unwrap();
        assert!(Receipts::read(&core, ID).is_err());
        assert!(files.remove(&core).is_err());
        assert!(dir.is_symlink() && alias.join("launch").is_file() && alias.join("outcome").is_file());
    }
}
