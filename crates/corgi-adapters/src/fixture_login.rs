//! Test builds accept a single private fixture directory. Never fall through
//! to a real installation or select an executable through a symlink.
use super::{Provider, Scratch};
use anyhow::{Result, ensure};
use rustix::process::getuid;
use std::env;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) fn executable(provider: Provider) -> Result<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<_> = env::split_paths(&path).collect();
    let [dir] = dirs.as_slice() else {
        anyhow::bail!("fixture PATH must contain only the isolated fixture directory");
    };
    let dir = dir
        .canonicalize()
        .ok()
        .filter(|p| {
            dir.is_absolute()
                && p.metadata()
                    .is_ok_and(|m| m.is_dir() && m.uid() == getuid().as_raw() && m.mode() & 0o077 == 0)
        })
        .ok_or_else(|| anyhow::anyhow!("expected an absolute private fixture directory"))?;
    let path = dir.join(provider.info().0);
    ensure!(
        path.symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.nlink() == 1 && m.uid() == getuid().as_raw() && m.mode() & 0o100 != 0),
        "missing or unsafe provider fixture"
    );
    Ok(path)
}

pub(super) fn command(_: Provider, exe: &Path, scratch: &Scratch) -> Result<Command> {
    Ok(scratch.command(exe))
}
