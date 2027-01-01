//! A local, post-completion operation. No runner receives Git access.
//! The supervisor owns history. A reservation in the shared Git directory
//! excludes other cores even when they use unrelated state directories.

use anyhow::{Context, Result, bail, ensure};
use corgi_tasks::{Command, MAX_REPORT_BYTES, ProjectId, Reply, Route, TaskId, TaskState, TaskView};
use rustix::fs::{FlockOperation, flock};
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[path = "git.rs"]
mod git;
#[cfg(test)]
#[path = "git_tests.rs"]
mod tests;

#[derive(Debug, clap::Args)]
#[command(group(clap::ArgGroup::new("operation").required(true).args(["preview", "approve_report", "release"])))]
#[command(
    after_help = "Use a successful worker report containing only an ASCII unified diff (--- a/file, +++ b/file) for one tracked text file, up to 4 KiB. No submodules, symlinks or checkout filters. Review --preview, then repeat with --approve-report TOKEN. Changes stay uncommitted. --release TOKEN unlocks and retains the checkout. Inspect incomplete reservations manually."
)]
pub struct Args {
    #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
    project: i64,
    #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
    task: i64,
    /// Explicitly trust this canonical local Git root and its administration.
    #[arg(long)]
    trust_root: PathBuf,
    /// Full lowercase commit ID at the registered checkout.
    #[arg(long)]
    expected_head: String,
    /// Show the exact report, destination and approval token without writing.
    #[arg(long)]
    preview: bool,
    /// Authorize only the exact preview. Never commits or pushes.
    #[arg(long, value_name = "TOKEN")]
    approve_report: Option<String>,
    /// End this lease without deleting files or the branch.
    #[arg(long, value_name = "TOKEN")]
    release: Option<String>,
}

impl Args {
    fn worker(&self, query: &mut impl FnMut(Command) -> Result<Reply>) -> Result<TaskView> {
        let project = ProjectId(self.project);
        let mut before = None;
        for _ in 0..64 {
            let Reply::Snapshot(page) = query(Command::History { project, before })? else {
                bail!("cannot read project history");
            };
            ensure!(
                page.project.id == project && self.trust_root.as_os_str() == Path::new(&page.project.root).as_os_str(),
                "trusted root must match this registered project"
            );
            let last = page.requests.last().context("task outside project history")?.id;
            ensure!(last.0 > 0 && before.is_none_or(|id| last < id), "invalid history");
            before = Some(last);
            for request in page.requests {
                if let Some(task) = request.tasks.into_iter().find(|t| t.id == TaskId(self.task)) {
                    ensure!(
                        (request.route == Route::Direct || task.parent.is_some())
                            && task.provider.is_some()
                            && task.state == TaskState::Succeeded
                            && task.attempt.is_some_and(|a| a.0 > 0),
                        "expected a successful worker attempt"
                    );
                    return Ok(task);
                }
            }
        }
        bail!("task outside bounded history")
    }

    pub(super) fn run(&self, state: &Path, mut query: impl FnMut(Command) -> Result<Reply>) -> Result<Value> {
        let root = &self.trust_root;
        ensure!(
            root.is_absolute() && root.canonicalize()?.as_os_str() == root.as_os_str() && git::oid(&self.expected_head),
            "expected canonical repository root and full lowercase HEAD"
        );
        let Reply::Health { core_id, .. } = query(Command::Health)? else {
            bail!("missing local core identity");
        };
        ensure!(core_id.len() == 32 && git::hex(&core_id), "invalid core identity");
        let task = self.worker(&mut query)?;
        ensure!(
            matches!(query(Command::Health)?, Reply::Health { core_id: id, .. } if id == core_id),
            "core changed"
        );
        let report = task.report.context("missing worker report")?;
        let target = patch_path(&report)?;
        let common = git::repository(root)?;
        let base = &self.expected_head;
        if self.release.is_none() {
            git::pinned(root, base)?;
        }
        let tasks = state.canonicalize()?.join("tasks");
        ensure!(
            tasks.to_str().is_some_and(|s| !s.contains(char::is_control)),
            "invalid state path"
        );
        private(&tasks)?;
        for dir in tasks.ancestors() {
            ensure!(
                !dir.join(".git").try_exists()? && dir != common,
                "state directory inside a checkout"
            );
        }
        let mut record = json!({
            "core":core_id, "project":self.project, "task":self.task, "attempt":task.attempt,
            "provider":task.provider, "root":root, "common_dir":common, "base":base, "file":target,
        });
        // Hash a framed identity and the exact stored bytes. Neither the report
        // nor request text goes in argv, Git objects or the reservation.
        let token = git::digest(root, &serde_json::to_vec(&(&record, &tasks, &report))?)?;
        let branch = format!("corgi/task-{}-{token}", self.task);
        let path = tasks.join(format!("corgi-worktree-{token}"));
        record["token"] = json!(token);
        record["branch"] = json!(branch);
        record["path"] = json!(path);
        if self.preview {
            git::check_tree(root, base, target)?;
            git::pinned(root, base)?;
            record["reply"] = json!("preview");
            record["report"] = json!(report);
            return Ok(record);
        }
        let release = self.release.is_some();
        ensure!(
            self.approve_report.as_ref().or(self.release.as_ref()) == Some(&token),
            "explicit approval must match the exact preview"
        );
        let lease = common.join("corgi-worktrees-v1");
        mkdir(&lease)?;
        let _guard = lock(&lease.join(format!("{}.lock", self.task)))?;
        let active = lease.join(format!("{}.json", self.task));
        let released = lease.join(format!("{}-{core_id}.released", self.task));
        let done = lease.join(format!("{}-{core_id}.applied", self.task));
        let marker = path.with_extension("released");
        let bytes = serde_json::to_vec(&record)?;
        if matches_file(&released, &bytes)? {
            ensure!(release, "already released. No write will be repeated");
            record["reply"] = json!("released");
        } else if matches_file(&active, &bytes)? {
            let applied = matches_file(&done, token.as_bytes())?;
            if release {
                git::unlock(root, &common, &path, &branch, &token)?;
                fs::rename(&active, released)?;
                File::open(&lease)?.sync_all()?;
                record["reply"] = json!("released");
            } else {
                ensure!(applied, "incomplete reservation. Inspect before explicit release");
                git::verify(&path, &common, &branch, base, &token)?;
                record["reply"] = json!("already_applied");
            }
        } else {
            ensure!(!release, "no matching lease");
            ensure!(
                !done.try_exists()? && !path.try_exists()? && !marker.try_exists()?,
                "ambiguous prior operation"
            );
            git::check_tree(root, base, target)?;
            git::pinned(root, base)?;
            save(&active, &bytes)?;
            // Never roll back or retry an uncertain checkout, including after a crash.
            let apply = || -> Result<()> {
                fs::DirBuilder::new().mode(0o700).create(&path)?;
                git::checkout(root, &path, &branch, base, &token)?;
                git::verify(&path, &common, &branch, base, &token)?;
                git::pinned(root, base)?;
                git::apply(&path, target, &report)?;
                git::verify(&path, &common, &branch, base, &token)?;
                git::pinned(root, base)?;
                save(&done, token.as_bytes())
            };
            if let Err(e) = apply() {
                bail!("{e}. Lease retained. Inspect {}", path.display());
            }
            record["reply"] = json!("applied");
        }
        // Publish the UI marker last. Repeating a completed release can
        // repair a crash between the durable receipt and this marker.
        if release && !matches_file(&marker, token.as_bytes())? {
            save(&marker, token.as_bytes())?;
        }
        Ok(record)
    }
}

/// Only consulted on local deletion, including the final confirmation.
/// Clearing Git's lock by hand does not release the Corgi reservation.
pub(crate) fn leased(path: &str) -> bool {
    let path = Path::new(path);
    let Some(token) = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|s| s.strip_prefix("corgi-worktree-"))
    else {
        return false;
    };
    git::oid(token)
        && path.parent().is_some_and(|dir| dir.ends_with("tasks"))
        && !matches_file(&path.with_extension("released"), token.as_bytes()).unwrap_or(false)
}

fn patch_path(report: &str) -> Result<&str> {
    let invalid = "expected one small unified diff for a tracked file";
    ensure!(
        report.len() <= MAX_REPORT_BYTES
            && report
                .bytes()
                .all(|b| b.is_ascii_graphic() || matches!(b, b' ' | b'\n' | b'\t')),
        invalid
    );
    let mut lines = report.lines().peekable();
    let diff = lines.next_if(|line| line.starts_with("diff --git "));
    if diff.is_some()
        && let Some(index) = lines.next_if(|line| line.starts_with("index "))
    {
        let (ids, mode) = index[6..].split_once(' ').unwrap_or((&index[6..], "100644"));
        let (old, new) = ids.split_once("..").context(invalid)?;
        ensure!(
            matches!(mode, "100644" | "100755") && [old, new].iter().all(|s| !s.is_empty() && git::hex(s)),
            invalid
        );
    }
    let file = lines.next().and_then(|s| s.strip_prefix("--- a/")).context(invalid)?;
    ensure!(
        file.split('/').all(|c| !c.is_empty()
            && !c.starts_with('.')
            && !c.starts_with('-')
            && c.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
            && diff.is_none_or(|s| s == format!("diff --git a/{file} b/{file}"))
            && lines.next() == Some(format!("+++ b/{file}").as_str())
            && lines.peek().is_some_and(|s| s.starts_with("@@ -")),
        invalid
    );
    // Git can silently ignore extra text after a complete hunk. Require
    // every line to belong to a declared range before acquiring a lease.
    while let Some(header) = lines.next() {
        let ranges = header
            .strip_prefix("@@ -")
            .and_then(|s| s.split_once(" @@"))
            .context(invalid)?
            .0;
        let (old, new) = ranges.split_once(" +").context(invalid)?;
        let count = |range: &str| -> Result<usize> {
            let (start, size) = range.split_once(',').unwrap_or((range, "1"));
            start.parse::<u32>().context(invalid)?;
            size.parse::<usize>().context(invalid)
        };
        let (mut removed, mut added) = (0, 0);
        while let Some(line) = lines.next_if(|s| !s.starts_with("@@ -")) {
            ensure!(
                line.starts_with([' ', '+', '-']) && !line.starts_with("--- ") && !line.starts_with("+++ "),
                invalid
            );
            removed += usize::from(!line.starts_with('+'));
            added += usize::from(!line.starts_with('-'));
        }
        ensure!((removed, added) == (count(old)?, count(new)?), invalid);
    }
    Ok(file)
}

fn private(path: &Path) -> Result<()> {
    let m = path.symlink_metadata()?;
    ensure!(
        m.is_dir() && m.uid() == rustix::process::geteuid().as_raw() && m.mode() & 0o077 == 0,
        "expected a private managed directory"
    );
    Ok(())
}

fn mkdir(path: &Path) -> Result<()> {
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(path)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    private(path)?;
    File::open(path.parent().unwrap())?.sync_all()?;
    Ok(())
}

fn lock(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    ensure!(file.metadata()?.is_file(), "invalid worktree lock");
    flock(&file, FlockOperation::NonBlockingLockExclusive).context("worktree operation in progress")?;
    Ok(file)
}

fn matches_file(path: &Path, expected: &[u8]) -> Result<bool> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    ensure!(file.metadata()?.is_file(), "invalid reservation");
    file.take(expected.len() as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes == expected, "conflicting or incomplete worktree reservation");
    Ok(true)
}

fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    File::open(path.parent().unwrap())?.sync_all()?;
    Ok(())
}
