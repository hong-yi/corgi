//! Read fixed GitHub.com REST resources only. Never expand a URL, ref, command,
//! config override or pagination link supplied by a repository or API response.
use super::{Pull, sha};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::timeout;

pub(super) struct Gh {
    pub(super) exe: PathBuf,
    pub(super) home: PathBuf,
}

fn trusted(path: &Path) -> bool {
    path.is_absolute()
        && path.ancestors().all(|p| {
            p.symlink_metadata().is_ok_and(|m| {
                !m.is_symlink()
                    && (m.uid() == 0 || m.uid() == rustix::process::geteuid().as_raw())
                    && m.mode() & 0o002 == 0
                    && (m.mode() & 0o020 == 0 || (cfg!(target_os = "macos") && m.gid() == 80))
            })
        })
}

pub(super) fn installed(name: &str) -> Result<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    resolve(name, std::env::split_paths(&path))
}

fn resolve(name: &str, mut dirs: impl Iterator<Item = PathBuf>) -> Result<PathBuf> {
    let dir = dirs
        .find(|p| {
            p.join(name)
                .metadata()
                .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
        })
        .with_context(|| format!("{name} not found"))?;
    let bin = dir.join(name);
    let exe = bin.canonicalize()?;
    let local = crate::paths::home().join(".local");
    let system = ["/opt/homebrew", "/usr/local", "/usr"]
        .map(Path::new)
        .iter()
        .any(|prefix| dir == prefix.join("bin") && (exe == bin || exe.starts_with(prefix.join("Cellar").join(name))));
    let core =
        name == "hc" && dir == local.join("bin") && (exe == bin || exe.starts_with(local.join("share/herdr-core")));
    ensure!(
        (system || core) && trusted(&dir) && trusted(&exe),
        "untrusted {name} installation"
    );
    // hc can use its symlink name to choose its mode.
    Ok(if name == "hc" { bin } else { exe })
}

#[derive(PartialEq, Eq)]
pub(super) struct Pin {
    pub(super) repo: String,
    pub(super) pr: u32,
    pub(super) base: String,
    pub(super) head: String,
    pub(super) open: bool,
    files: u64,
    additions: u64,
    deletions: u64,
}

const INVALID: &str = "invalid GitHub pull request identity or counts";
const INCOMPLETE: &str = "incomplete or unverifiable GitHub comparison";

fn identity<'a>(data: &'a Value, repo: &str) -> Result<(u32, &'a str, &'a str, bool)> {
    let pr = u32::try_from(data["number"].as_u64().context(INVALID)?)?;
    let head = data["head"]["sha"].as_str().context(INVALID)?;
    let base = data["base"]["sha"].as_str().context(INVALID)?;
    let state = data["state"].as_str().context(INVALID)?;
    ensure!(
        pr > 0
            && matches!(state, "open" | "closed")
            && data["base"]["repo"]["full_name"]
                .as_str()
                .is_some_and(|s| repo.eq_ignore_ascii_case(s))
            && sha(head).is_ok()
            && sha(base).is_ok(),
        INVALID
    );
    Ok((pr, head, base, state == "open"))
}

impl Gh {
    pub(super) fn installed() -> Result<Self> {
        let home = crate::paths::home();
        let parent = if cfg!(target_os = "macos") { "/Users" } else { "/home" };
        ensure!(
            (home.parent() == Some(Path::new(parent)) || home == Path::new("/root"))
                && trusted(&home)
                && home.metadata()?.uid() == rustix::process::geteuid().as_raw(),
            "expected a trusted home for gh login"
        );
        Ok(Self {
            exe: installed("gh")?,
            home,
        })
    }

    async fn get(&self, endpoint: &str) -> Result<Value> {
        const LIMIT: u64 = 4 << 20;
        let mut child = Command::new(&self.exe)
            .current_dir("/")
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1")
            .env("GH_PAGER", "cat")
            .args(["api", "--hostname", "github.com", "--method", "GET", endpoint])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("cannot launch gh")?;
        timeout(Duration::from_secs(30), async {
            let mut bytes = Vec::new();
            child
                .stdout
                .take()
                .unwrap()
                .take(LIMIT + 1)
                .read_to_end(&mut bytes)
                .await?;
            ensure!(bytes.len() as u64 <= LIMIT, "GitHub response exceeds 4 MiB");
            ensure!(
                child.wait().await?.success(),
                "GitHub read failed, check gh login and repository access"
            );
            let data: Value = serde_json::from_slice(&bytes).context("invalid GitHub response")?;
            ensure!(data.get("truncated").is_none_or(|v| v == false), INCOMPLETE);
            Ok(data)
        })
        .await
        .context("GitHub read timed out")?
    }

    pub(super) async fn list(&self, repos: &[String], page: u32) -> Result<Value> {
        let mut results = Vec::new();
        for repo in repos {
            let data = self
                .get(&format!("repos/{repo}/pulls?state=open&per_page=30&page={page}"))
                .await?;
            let mut pulls = Vec::new();
            for entry in data.as_array().context(INVALID)? {
                let (pr, head, base, open) = identity(entry, repo)?;
                ensure!(open && pulls.len() < 30, INVALID);
                pulls.push(json!({"pr":pr, "head":head, "base":base}));
            }
            results.push(json!({"repo":repo, "pulls":pulls, "may_have_more":pulls.len()==30}));
        }
        Ok(json!({"reply":"open", "page":page, "repositories":results}))
    }

    pub(super) async fn pin(&self, pull: &Pull) -> Result<Pin> {
        let data = self.get(&format!("repos/{}/pulls/{}", pull.repo, pull.pr)).await?;
        let (pr, head, base, open) = identity(&data, &pull.repo)?;
        ensure!(pr == pull.pr, INVALID);
        Ok(Pin {
            repo: pull.repo.clone(),
            pr,
            head: head.into(),
            base: base.into(),
            open,
            files: data["changed_files"].as_u64().context(INVALID)?,
            additions: data["additions"].as_u64().context(INVALID)?,
            deletions: data["deletions"].as_u64().context(INVALID)?,
        })
    }

    pub(super) async fn check(&self, pull: &Pull, head: &str, base: &str) -> Result<Value> {
        let now = self.pin(pull).await?;
        let current = now.open && now.head == head && now.base == base;
        Ok(
            json!({"reply":if current {"current"} else {"stale"}, "repo":now.repo, "pr":now.pr,
            "head":head, "base":base, "current_head":now.head, "current_base":now.base, "open":now.open}),
        )
    }

    pub(super) async fn files(&self, pin: &Pin) -> Result<Vec<File>> {
        let data = self
            .get(&format!("repos/{}/compare/{}...{}", pin.repo, pin.base, pin.head))
            .await?;
        let commits = data["commits"].as_array().context(INCOMPLETE)?;
        let files = data["files"].as_array().context(INCOMPLETE)?;
        ensure!(
            pin.base != pin.head
                && data["base_commit"]["sha"] == pin.base
                && data["total_commits"] == commits.len()
                && commits.last().is_some_and(|c| c["sha"] == pin.head)
                && !files.is_empty()
                && files.len() as u64 == pin.files,
            INCOMPLETE
        );
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        let (mut added, mut deleted) = (0u64, 0u64);
        for file in files {
            ensure!(file.get("truncated").is_none_or(|v| v == false), INCOMPLETE);
            let f = File::deserialize(file).context(INCOMPLETE)?;
            ensure!(seen.insert(f.filename.clone()), INCOMPLETE);
            let (a, d) = f.validate()?;
            ensure!(
                file["additions"] == a && file["deletions"] == d && file["changes"] == a + d,
                INCOMPLETE
            );
            added += a;
            deleted += d;
            result.push(f);
        }
        ensure!((added, deleted) == (pin.additions, pin.deletions), INCOMPLETE);
        Ok(result)
    }
}

// Serialize only review data. Exclude API URLs, PR bodies, commit messages and authors.
#[derive(Deserialize, Serialize)]
pub(super) struct File {
    filename: String,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_filename: Option<String>,
    patch: String,
}

fn review_text(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| {
        matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{fffd}')
            || c.is_control() && !matches!(c, '\n' | '\t' | '\r')
    })
}

impl File {
    fn validate(&self) -> Result<(u64, u64)> {
        ensure!(
            review_text(&self.filename)
                && review_text(&self.patch)
                && matches!(self.status.as_str(), "added" | "removed" | "modified" | "renamed")
                && (self.status == "renamed") == self.previous_filename.is_some()
                && self.previous_filename.as_deref().is_none_or(review_text),
            INCOMPLETE
        );
        // Check each hunk's old and new lengths as well as GitHub's totals.
        // Counting only +/- would miss a truncated tail of context lines.
        let (mut old, mut new) = (0, 0);
        let (mut added, mut deleted) = (0, 0);
        for line in self.patch.lines() {
            if let Some(header) = line.strip_prefix("@@ -") {
                ensure!(old == 0 && new == 0, INCOMPLETE);
                let (ranges, _) = header.split_once(" @@").context(INCOMPLETE)?;
                let (left, right) = ranges.split_once(" +").context(INCOMPLETE)?;
                old = count(left)?;
                new = count(right)?;
                ensure!(old != 0 || new != 0, INCOMPLETE);
            } else {
                match line.as_bytes().first() {
                    Some(b'+') if new > 0 => {
                        new -= 1;
                        added += 1;
                    }
                    Some(b'-') if old > 0 => {
                        old -= 1;
                        deleted += 1;
                    }
                    Some(b' ') if old > 0 && new > 0 => {
                        old -= 1;
                        new -= 1;
                    }
                    _ if line == "\\ No newline at end of file" => (),
                    _ => anyhow::bail!(INCOMPLETE),
                }
            }
        }
        ensure!(old == 0 && new == 0 && added + deleted > 0, INCOMPLETE);
        Ok((added, deleted))
    }
}

fn count(range: &str) -> Result<u32> {
    let (start, length) = range.split_once(',').unwrap_or((range, "1"));
    start.parse::<u32>().context(INCOMPLETE)?;
    length.parse().context(INCOMPLETE)
}

#[test]
fn refuses_a_project_shim_even_if_first_on_path() {
    let dir = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("/bin/sh", dir.path().join("gh")).unwrap();
    let err = resolve("gh", std::iter::once(dir.path().to_owned())).unwrap_err();
    assert_eq!(err.to_string(), "untrusted gh installation");
}
