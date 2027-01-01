//! Only built-in Git subcommands, with fixed options and a trusted system Git.
//! No inherited Git redirects, user config, credential helpers or shell lines.

use anyhow::{Context, Result, ensure};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(super) fn hex(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && hex(s)
}

fn command(dir: &Path) -> Command {
    let mut git = Command::new("/usr/bin/git");
    git.current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "apply.ignoreWhitespace=no",
            "-c",
            "submodule.recurse=false",
            "-c",
            "core.protectHFS=true",
            "-c",
            "core.protectNTFS=true",
            "-c",
            "gc.auto=0",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    git
}

fn run(dir: &Path, args: &[&str], input: Option<&[u8]>) -> Result<String> {
    let mut git = command(dir);
    if input.is_some() {
        git.stdin(Stdio::piped());
    }
    let mut child = git.args(args).stdout(Stdio::piped()).spawn()?;
    let mut out = Vec::new();
    let limit = if args[0] == "ls-tree" { 8 << 20 } else { 64 << 10 };
    let io = (|| -> Result<()> {
        if let Some(bytes) = input {
            child.stdin.take().unwrap().write_all(bytes)?;
        }
        child.stdout.take().unwrap().take(limit + 1).read_to_end(&mut out)?;
        ensure!(out.len() as u64 <= limit, "Git output exceeds managed limit");
        Ok(())
    })();
    if io.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    io?;
    ensure!(status.success(), "Git {} failed", args[0]);
    String::from_utf8(out).context("invalid Git output")
}

fn line(dir: &Path, args: &[&str]) -> Result<String> {
    let mut s = run(dir, args, None)?;
    ensure!(
        s.pop() == Some('\n') && !s.contains(char::is_control),
        "invalid Git response"
    );
    Ok(s)
}

pub(super) fn digest(root: &Path, data: &[u8]) -> Result<String> {
    let out = run(root, &["hash-object", "--stdin"], Some(data))?;
    let hash = out.trim_end();
    ensure!(oid(hash), "invalid approval digest");
    Ok(hash.into())
}

pub(super) fn repository(root: &Path) -> Result<PathBuf> {
    let dot = root.join(".git").symlink_metadata()?;
    ensure!(dot.is_dir() || dot.is_file(), "expected a Git checkout");
    // Reject indirect configuration and external checkout filters, including
    // conditional includes which might apply only in the new checkout.
    let keys = run(
        root,
        &["config", "--local", "--no-includes", "--name-only", "--list", "-z"],
        None,
    )?;
    for key in keys.split_terminator('\0') {
        let key = key.to_ascii_lowercase();
        ensure!(
            !key.starts_with("include")
                && !key.starts_with("hook.")
                && !key.starts_with("filter.")
                && !key.ends_with(".promisor")
                && !key.starts_with("submodule.")
                && (!key.starts_with("extensions.") || key == "extensions.objectformat")
                && !matches!(
                    key.as_str(),
                    "core.worktree" | "core.sparsecheckout" | "core.alternaterefscommand"
                ),
            "unsupported repository configuration for isolated checkout"
        );
    }
    ensure!(
        Path::new(&line(root, &["rev-parse", "--show-toplevel"])?) == root
            && run(root, &["rev-parse", "--show-superproject-working-tree"], None)?.is_empty(),
        "expected a top-level repository outside submodules"
    );
    let common = PathBuf::from(line(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?);
    let meta = common.symlink_metadata()?;
    ensure!(
        common.file_name().is_some_and(|s| s == ".git")
            && common.canonicalize()? == common
            && meta.is_dir()
            && meta.uid() == rustix::process::geteuid().as_raw()
            && meta.mode() & 0o022 == 0,
        "expected a user-owned canonical Git directory"
    );
    if dot.is_dir() {
        ensure!(root.join(".git") == common, "unexpected Git directory");
    } else {
        linked(root, &common)?;
    }
    Ok(common)
}

fn linked(root: &Path, common: &Path) -> Result<PathBuf> {
    let dir = PathBuf::from(line(root, &["rev-parse", "--absolute-git-dir"])?);
    ensure!(
        dir.canonicalize()? == dir
            && dir.parent() == Some(common.join("worktrees").as_path())
            && fs::read_to_string(dir.join("gitdir"))?.trim_end()
                == root.join(".git").to_str().context("invalid path")?,
        "expected a linked checkout of this repository"
    );
    Ok(dir)
}

pub(super) fn pinned(root: &Path, base: &str) -> Result<()> {
    ensure!(
        line(root, &["rev-parse", "--verify", "HEAD^{commit}"])? == base,
        "expected HEAD changed"
    );
    Ok(())
}

pub(super) fn check_tree(root: &Path, base: &str, target: &str) -> Result<()> {
    let tree = run(root, &["ls-tree", "-rlz", base], None)?;
    let mut total = 0u64;
    let mut found = false;
    for entry in tree.split_terminator('\0') {
        let (meta, name) = entry.split_once('\t').context("invalid tree entry")?;
        ensure!(
            (meta.starts_with("100644 blob ") || meta.starts_with("100755 blob "))
                && name.split('/').all(|c| !matches!(c, "" | "." | "..")
                    && !c.eq_ignore_ascii_case(".git")
                    && !c.eq_ignore_ascii_case(".gitmodules")),
            "unsafe paths, symlinks, submodules and special files are unsupported"
        );
        let size = meta
            .split_whitespace()
            .last()
            .context("missing blob size")?
            .parse::<u64>()?;
        total = total.saturating_add(size);
        ensure!(total <= 256 << 20, "checkout exceeds 256 MiB");
        if name == target {
            ensure!(size <= 1 << 20, "target exceeds 1 MiB");
            found = true;
        }
    }
    ensure!(found, "expected a tracked file at the pinned commit");
    Ok(())
}

pub(super) fn checkout(root: &Path, path: &Path, branch: &str, base: &str, token: &str) -> Result<()> {
    run(
        root,
        &[
            "worktree",
            "add",
            "--lock",
            "--reason",
            &format!("corgi-{token}"),
            "--no-track",
            "-b",
            branch,
            path.to_str().context("invalid worktree path")?,
            base,
        ],
        None,
    )?;
    Ok(())
}

fn owned(path: &Path, common: &Path, branch: &str) -> Result<PathBuf> {
    ensure!(
        path.canonicalize()? == path
            && repository(path)? == common
            && line(path, &["symbolic-ref", "HEAD"])? == format!("refs/heads/{branch}"),
        "managed worktree changed"
    );
    Ok(linked(path, common)?.join("locked"))
}

pub(super) fn verify(path: &Path, common: &Path, branch: &str, base: &str, token: &str) -> Result<()> {
    ensure!(locked(path, common, branch, token)?, "managed lock missing");
    pinned(path, base)
}

fn locked(path: &Path, common: &Path, branch: &str, token: &str) -> Result<bool> {
    let lock = owned(path, common, branch)?;
    match fs::read_to_string(lock) {
        Ok(reason) => {
            ensure!(reason.trim_end() == format!("corgi-{token}"), "managed lock changed");
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn unlock(root: &Path, common: &Path, path: &Path, branch: &str, token: &str) -> Result<()> {
    if !locked(path, common, branch, token)? {
        return Ok(());
    }
    run(
        root,
        &["worktree", "unlock", path.to_str().context("invalid path")?],
        None,
    )?;
    Ok(())
}

pub(super) fn apply(path: &Path, target: &str, report: &str) -> Result<()> {
    let file = path.join(target);
    ensure!(
        file.canonicalize()? == file && file.is_file(),
        "unsafe patch destination"
    );
    let before = fs::read_to_string(&file).context("expected a text file")?;
    ensure!(!before.contains('\0'), "binary target");
    // A provider can omit the final line delimiter from its JSON string.
    let terminated = format!("{}\n", report.strip_suffix('\n').unwrap_or(report));
    let patch = Some(terminated.as_bytes());
    run(path, &["apply", "-p1", "--whitespace=error-all", "--check", "-"], patch)?;
    run(path, &["apply", "-p1", "--whitespace=error-all", "-"], patch)?;
    ensure!(fs::read_to_string(&file)? != before, "patch made no change");
    File::open(&file)?.sync_all()?;
    File::open(file.parent().unwrap())?.sync_all()?;
    Ok(())
}
