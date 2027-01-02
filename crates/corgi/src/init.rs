//! Explicit, project-local installation of the lead skill and discovery hints.

use anyhow::{Context, Result, ensure};
use rustix::fs::{AtFlags, Mode, OFlags, linkat, mkdirat, openat, renameat, unlinkat};
use rustix::io::Errno;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const LIMIT: u64 = 4 * 1024 * 1024;
const SKILL: &str = include_str!("corgi-lead/SKILL.md");
const START: &str = "<!-- corgi-lead:start -->";
const END: &str = "<!-- corgi-lead:end -->";
const HINT: &str = "Use the corgi-lead skill only when explicitly asked to lead, delegate, or split work among agents. \
     Never launch agents for questions. Workers must never start nested leads.";
const TARGETS: [&str; 4] = [
    ".agents/skills/corgi-lead/SKILL.md",
    ".claude/skills/corgi-lead/SKILL.md",
    "AGENTS.md",
    "CLAUDE.md",
];

#[derive(clap::Args, Debug)]
pub struct Args {
    /// Show the planned changes without writing files.
    #[arg(long)]
    dry_run: bool,
}

pub fn run(args: Args) -> Result<()> {
    let cwd = std::env::current_dir()?;
    ensure!(cwd.parent().is_some(), "run corgi init in a project directory");
    let home = std::env::home_dir().context("cannot determine home directory")?;
    ensure!(
        cwd != home.canonicalize()?,
        "refusing to install globally in your home directory"
    );
    install(Path::new("."), args.dry_run)
}

fn hint(old: &str) -> Result<String> {
    let nl = if old.contains("\r\n") { "\r\n" } else { "\n" };
    let block = format!("{START}{nl}{HINT}{nl}{END}");
    let mut text = old.to_owned();
    let mut markers = old.match_indices("<!-- corgi-lead");
    if let Some((start, _)) = markers.next() {
        let (end, _) = markers.next().context("incomplete corgi-lead block")?;
        ensure!(
            markers.next().is_none()
                && old[start..].lines().next() == Some(START)
                && old[end..].lines().next() == Some(END)
                && (start == 0 || old[..start].ends_with('\n'))
                && old[..end].ends_with('\n'),
            "malformed or duplicate corgi-lead block"
        );
        text.replace_range(start..end + END.len(), &block);
    } else {
        if !old.is_empty() && !old.ends_with('\n') {
            text.push_str(nl);
        }
        text.push_str(&block);
        text.push_str(nl);
    }
    Ok(text)
}

// Only fixed, relative TARGETS are passed here. Pin each directory as we descend.
fn parent(root: &File, path: &str, create: bool) -> Result<Option<File>> {
    let mut dir = root.try_clone()?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let Some((parents, _)) = path.rsplit_once('/') else {
        return Ok(Some(dir));
    };
    for part in parents.split('/') {
        let open = || openat(&dir, part, flags, Mode::empty());
        dir = File::from(match open() {
            Err(Errno::NOENT) if !create => return Ok(None),
            Err(Errno::NOENT) => {
                match mkdirat(&dir, part, Mode::RWXU) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(e) => return Err(e.into()),
                }
                open()?
            }
            result => result?,
        });
    }
    Ok(Some(dir))
}

#[derive(PartialEq)]
struct Existing {
    text: String,
    mode: Mode,
}

fn read(dir: &File, name: &str) -> Result<Option<Existing>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match openat(dir, name, flags, Mode::empty()) {
        Err(Errno::NOENT) => return Ok(None),
        result => File::from(result?),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1,
        "expected a regular file with no other hard links"
    );
    let mut text = String::new();
    file.take(LIMIT + 1).read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= LIMIT, "file exceeds 4 MiB");
    Ok(Some(Existing {
        text,
        mode: Mode::from_raw_mode((meta.mode() & 0o777) as _),
    }))
}

struct Change {
    path: &'static str,
    name: &'static str,
    before: Option<Existing>,
    after: String,
}

impl Change {
    fn plan(root: &File, path: &'static str) -> Result<Self> {
        let name = path.rsplit('/').next().unwrap();
        let before = match parent(root, path, false)? {
            Some(dir) => read(&dir, name)?,
            None => None,
        };
        let old = before.as_ref().map(|f| f.text.as_str());
        let after = if name == "SKILL.md" {
            ensure!(
                old.is_none_or(|s| s == SKILL),
                "existing skill differs, refusing to overwrite"
            );
            SKILL.to_owned()
        } else {
            hint(old.unwrap_or_default())?
        };
        ensure!(after.len() as u64 <= LIMIT, "updated file would exceed 4 MiB");
        Ok(Self {
            path,
            name,
            before,
            after,
        })
    }

    fn apply(&self, root: &File) -> Result<()> {
        let dir = parent(root, self.path, true)?.unwrap();
        let tmp = format!(".{}.{}.tmp", self.name, std::process::id());
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let mut file = File::from(openat(&dir, &tmp, flags, Mode::RUSR | Mode::WUSR)?);
        let result = (|| -> Result<()> {
            file.write_all(self.after.as_bytes())?;
            if let Some(old) = &self.before {
                rustix::fs::fchmod(&file, old.mode)?;
            }
            file.sync_all()?;
            ensure!(read(&dir, self.name)? == self.before, "file changed during init");
            if self.before.is_some() {
                renameat(&dir, &tmp, &dir, self.name)?;
            } else {
                // Publish new files without clobbering a concurrent creation.
                linkat(&dir, &tmp, &dir, self.name, AtFlags::empty())?;
            }
            Ok(())
        })();
        if result.is_err() || self.before.is_none() {
            let _ = unlinkat(&dir, &tmp, AtFlags::empty());
        }
        result
    }
}

fn install(path: &Path, dry_run: bool) -> Result<()> {
    let root = File::open(path)?;
    let changes = TARGETS
        .into_iter()
        .map(|path| Change::plan(&root, path).context(path))
        .collect::<Result<Vec<_>>>()?;
    for change in changes {
        let action = match &change.before {
            Some(file) if file.text == change.after => "unchanged",
            _ => {
                if !dry_run {
                    change.apply(&root).context(change.path)?;
                }
                if change.before.is_some() { "update" } else { "create" }
            }
        };
        let prefix = if dry_run { "[dry-run] " } else { "" };
        println!("{prefix}{action} {}", change.path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use tempfile::tempdir;

    #[test]
    fn dry_run_creates_nothing_and_install_is_idempotent() -> Result<()> {
        let project = tempdir()?;
        let root = project.path();
        install(root, true)?;
        assert_eq!(fs::read_dir(root)?.count(), 0);
        install(root, false)?;
        for path in &TARGETS[..2] {
            assert_eq!(fs::read_to_string(root.join(path))?, SKILL);
        }
        for path in &TARGETS[2..] {
            assert_eq!(fs::read_to_string(root.join(path))?, hint("")?);
        }
        let inodes = || TARGETS.map(|p| fs::metadata(root.join(p)).unwrap().ino());
        let before = inodes();
        install(root, false)?;
        assert_eq!(before, inodes());
        Ok(())
    }

    #[test]
    fn preserves_instructions_and_permissions() -> Result<()> {
        let project = tempdir()?;
        let agents = project.path().join("AGENTS.md");
        let claude = project.path().join("CLAUDE.md");
        fs::write(&agents, "user text  ")?;
        fs::set_permissions(&agents, fs::Permissions::from_mode(0o640))?;
        let old = format!("before\r\n{START}\r\nold\r\n{END}\r\nafter");
        fs::write(&claude, &old)?;
        install(project.path(), true)?;
        assert_eq!(fs::read_to_string(&claude)?, old);
        install(project.path(), false)?;
        assert_eq!(
            fs::read_to_string(&agents)?,
            format!("user text  \n{START}\n{HINT}\n{END}\n")
        );
        assert_eq!(fs::metadata(&agents)?.mode() & 0o777, 0o640);
        assert_eq!(fs::read_to_string(&claude)?, old.replace("old", HINT));
        Ok(())
    }

    #[test]
    fn conflicts_stop_before_first_write() -> Result<()> {
        let project = tempdir()?;
        let root = project.path();
        for text in [
            START.to_owned(),
            END.to_owned(),
            format!("{END}\n{START}"),
            hint("")?.repeat(2),
        ] {
            fs::write(root.join("CLAUDE.md"), &text)?;
            assert!(install(root, false).is_err());
            assert_eq!(fs::read_to_string(root.join("CLAUDE.md"))?, text);
            assert_eq!(fs::read_dir(root)?.count(), 1);
        }
        fs::write(root.join("CLAUDE.md"), "")?;
        let skill = root.join(TARGETS[1]);
        fs::create_dir_all(skill.parent().unwrap())?;
        fs::write(&skill, "custom")?;
        for dry_run in [true, false] {
            assert!(install(root, dry_run).is_err());
            assert_eq!(fs::read_to_string(&skill)?, "custom");
            assert!(!root.join(".agents").exists());
        }
        Ok(())
    }

    #[test]
    fn refuses_directory_and_file_links() -> Result<()> {
        let outside = tempdir()?;
        for path in [".claude/skills", TARGETS[1], "CLAUDE.md"] {
            let project = tempdir()?;
            let link = project.path().join(path);
            fs::create_dir_all(link.parent().unwrap())?;
            symlink(
                outside.path().join(if path.ends_with(".md") { "missing" } else { "." }),
                link,
            )?;
            assert!(install(project.path(), false).is_err());
            assert!(!project.path().join(".agents").exists());
            assert_eq!(fs::read_dir(outside.path())?.count(), 0);
        }
        Ok(())
    }

    #[test]
    fn refuses_intervening_edits_and_cleans_up() -> Result<()> {
        let project = tempdir()?;
        let root = File::open(project.path())?;
        let path = project.path().join("AGENTS.md");
        fs::write(&path, "before")?;
        let change = Change::plan(&root, "AGENTS.md")?;
        fs::write(&path, "after")?;
        assert!(change.apply(&root).is_err());
        assert_eq!(fs::read_to_string(path)?, "after");
        assert_eq!(fs::read_dir(project.path())?.count(), 1);
        Ok(())
    }
}
