use super::*;
use clap::Parser;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command as Process;

const PATCH: &str = "--- a/file\n+++ b/file\n@@ -1 +1 @@\n-old\n+new\n";

struct Repo {
    dir: PathBuf,
    args: Args,
    page: Value,
    core: String,
}

fn git(path: &Path, args: &[&str]) -> String {
    let result = Process::new("/usr/bin/git")
        .current_dir(path)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["-c", "user.name=Fixture", "-c", "user.email=test@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

impl Repo {
    fn new() -> Self {
        let mut nonce = [0; 16];
        File::open("/dev/urandom").unwrap().read_exact(&mut nonce).unwrap();
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("corgi-{:x}", u128::from_ne_bytes(nonce)));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        mkdir(&dir.join("tasks")).unwrap();
        let root = dir.join("repo with spaces");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "--template="]);
        fs::set_permissions(root.join(".git"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.join("file"), "old\n").unwrap();
        git(&root, &["add", "file"]);
        git(&root, &["commit", "-m", "base"]);
        let page = json!({
            "reply":"snapshot","project":{"id":1,"name":"project","root":root,"workspaces":[]},"cursor":1,
            "requests":[{"id":2,"text":"private prompt","route":"direct","state":"succeeded","tasks":[{
                "id":3,"fake":"complete","provider":"pi","session":"private session","state":"succeeded",
                "attempt":4,"report":PATCH,"unread":true
            }]}]
        });
        let args = Args {
            project: 1,
            task: 3,
            expected_head: git(&root, &["rev-parse", "HEAD"]),
            trust_root: root,
            preview: true,
            approve_report: None,
            release: None,
        };
        Self {
            dir,
            args,
            page,
            core: "a".repeat(32),
        }
    }

    fn run(&self) -> Result<Value> {
        self.args.run(&self.dir, |cmd| match cmd {
            Command::Health => Ok(Reply::Health {
                version: 1,
                core_id: self.core.clone(),
            }),
            Command::History {
                project: ProjectId(1),
                before: None,
            } => Ok(serde_json::from_value(self.page.clone())?),
            _ => panic!("unexpected API command"),
        })
    }

    fn approve(&mut self) -> PathBuf {
        self.args.preview = true;
        let preview = self.run().unwrap();
        assert!(!preview.to_string().contains("private "));
        self.args.preview = false;
        self.args.approve_report = Some(preview["token"].as_str().unwrap().into());
        preview["path"].as_str().unwrap().into()
    }

    fn task(&mut self) -> &mut Value {
        &mut self.page["requests"][0]["tasks"][0]
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.dir).unwrap();
    }
}

#[test]
fn cli_requires_one_explicit_operation_and_full_identity() {
    let base = [
        "corgi",
        "task",
        "worktree",
        "--project",
        "1",
        "--task",
        "2",
        "--expected-head",
        "sha",
        "--trust-root",
        "/repo",
    ];
    let parse = |tail: &[&str]| crate::Cli::try_parse_from([&base[..], tail].concat());
    assert!(parse(&[]).is_err());
    assert!(parse(&["--approve-report"]).is_err());
    assert!(parse(&["--preview", "--approve-report", "x"]).is_err());
    assert!(parse(&["--approve-report", "x", "--release", "x"]).is_err());
    assert!(parse(&["--preview"]).is_ok());
    assert!(parse(&["--release", "x"]).is_ok());
}

#[test]
fn requires_registered_root_real_worker_and_approval_of_exact_report_and_attempt() {
    let mut repo = Repo::new();
    let original = repo.page.clone();
    repo.page["project"]["root"] = json!("/");
    assert!(repo.run().is_err());
    repo.page = original.clone();
    repo.page["requests"][0]["route"] = json!("lead");
    assert!(repo.run().is_err());
    repo.page = original.clone();
    for (key, value) in [
        ("provider", Value::Null),
        ("state", json!("failed")),
        ("attempt", Value::Null),
    ] {
        repo.task()[key] = value;
        assert!(repo.run().is_err());
        repo.page = original.clone();
    }
    let path = repo.approve();
    repo.task()["report"] = json!(PATCH.replace("+new", "+other"));
    assert!(repo.run().is_err());
    repo.page = original;
    repo.task()["attempt"] = json!(9);
    assert!(repo.run().is_err());
    assert!(!path.exists());
    assert!(!repo.args.trust_root.join(".git/corgi-worktrees-v1").exists());
}

#[test]
fn rejects_paths_multifile_mode_and_control_injection() {
    for bad in [
        "../file",
        "dir//file",
        "./file",
        "/tmp/file",
        "dir/.Git/config",
        ".gitmodules",
        "-p",
        "$(touch x)",
        "dir\\bad",
    ] {
        assert!(patch_path(&PATCH.replace("file", bad)).is_err());
    }
    for bad in [
        format!("diff --git a/other b/other\n{PATCH}"),
        format!("new file mode 120000\n{PATCH}"),
        format!("{PATCH}{PATCH}"),
        PATCH.replace("b/file", "b/other"),
        PATCH.replace("+new", "+\x1b[2J"),
        format!("{PATCH}run shell\n"),
        format!("{PATCH}+ignored\n"),
        format!("diff --git a/file b/file\nindex abc..def 120000\n{PATCH}"),
    ] {
        assert!(patch_path(&bad).is_err());
    }
}

#[test]
fn apply_once_preserves_dirty_checkout_and_release_never_removes() {
    let mut repo = Repo::new();
    let root = repo.args.trust_root.clone();
    let marker = repo.dir.join("executed");
    fs::create_dir(root.join(".git/hooks")).unwrap();
    for name in ["post-checkout", "reference-transaction"] {
        let hook = root.join(".git/hooks").join(name);
        fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        fs::set_permissions(hook, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(root.join("file"), "dirty\n").unwrap();
    fs::write(root.join("untracked"), "keep").unwrap();
    let text = format!("$(touch '{}')", marker.display());
    repo.task()["report"] = json!(format!(
        "diff --git a/file b/file\n{}",
        PATCH.replace("+new", &format!("+{text}"))
    ));
    let path = repo.approve();
    assert!(!path.exists());
    let applied = repo.run().unwrap();
    assert_eq!(applied["reply"], "applied");
    assert!(!applied.to_string().contains("touch"));
    assert_eq!(fs::read_to_string(path.join("file")).unwrap(), format!("{text}\n"));
    assert!(!marker.exists());
    assert_eq!(fs::read_to_string(root.join("file")).unwrap(), "dirty\n");
    assert_eq!(fs::read_to_string(root.join("untracked")).unwrap(), "keep");
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), repo.args.expected_head);
    assert!(git(&root, &["worktree", "list", "--porcelain"]).contains("locked corgi-"));
    assert!(leased(path.to_str().unwrap()));
    fs::write(path.join("file"), "keep user changes").unwrap();
    assert_eq!(repo.run().unwrap()["reply"], "already_applied");
    repo.args.release = repo.args.approve_report.take();
    assert_eq!(repo.run().unwrap()["reply"], "released");
    assert!(!leased(path.to_str().unwrap()));
    assert_eq!(repo.run().unwrap()["reply"], "released");
    assert!(!git(&root, &["worktree", "list", "--porcelain"]).contains("locked"));
    repo.args.approve_report = repo.args.release.take();
    assert!(repo.run().is_err());
    assert_eq!(fs::read_to_string(path.join("file")).unwrap(), "keep user changes");
}

#[test]
fn manual_unlock_does_not_bypass_ui_protection_or_authorize_reapplication() {
    let mut repo = Repo::new();
    repo.task()["report"] = json!(PATCH.trim_end());
    let path = repo.approve();
    repo.run().unwrap();
    let path = path.to_str().unwrap();
    git(&repo.args.trust_root, &["worktree", "unlock", path]);
    assert!(leased(path));
    assert!(repo.run().is_err());
    repo.args.release = repo.args.approve_report.take();
    assert_eq!(repo.run().unwrap()["reply"], "released");
    assert!(!leased(path));
}

#[test]
fn never_reuses_an_existing_destination_or_follows_a_redirect() {
    let mut repo = Repo::new();
    let path = repo.approve();
    symlink(&repo.args.trust_root, &path).unwrap();
    assert!(repo.run().unwrap_err().to_string().contains("ambiguous"));
    assert_eq!(fs::read_to_string(path.join("file")).unwrap(), "old\n");
    assert!(!repo.args.trust_root.join(".git/corgi-worktrees-v1/3.json").exists());
}

#[test]
fn a_moved_managed_head_cannot_be_reported_as_an_unchanged_duplicate() {
    let mut repo = Repo::new();
    let path = repo.approve();
    repo.run().unwrap();
    git(&path, &["commit", "--allow-empty", "-m", "move managed head"]);
    assert!(repo.run().unwrap_err().to_string().contains("HEAD changed"));
    assert!(leased(path.to_str().unwrap()));
    assert_eq!(fs::read_to_string(path.join("file")).unwrap(), "new\n");
}

#[test]
fn shared_common_directory_excludes_other_cores_and_concurrent_writers() {
    let mut repo = Repo::new();
    let root = repo.args.trust_root.clone();
    let linked = repo.dir.join("linked");
    git(
        &root,
        &["worktree", "add", "--detach", linked.to_str().unwrap(), "HEAD"],
    );
    repo.approve();
    repo.run().unwrap();
    let guard = lock(&root.join(".git/corgi-worktrees-v1/3.lock")).unwrap();
    assert!(repo.run().unwrap_err().to_string().contains("in progress"));
    drop(guard);
    repo.core = "b".repeat(32);
    repo.page["project"]["root"] = json!(linked);
    repo.args.trust_root = linked;
    let path = repo.approve();
    assert!(repo.run().unwrap_err().to_string().contains("conflicting"));
    assert!(!path.exists());
}

#[test]
fn rejects_changed_or_symbolic_heads_and_unsafe_configuration() {
    let mut repo = Repo::new();
    let root = repo.args.trust_root.clone();
    let sha = repo.args.expected_head.clone();
    for head in ["HEAD", "--help", &sha[..12]] {
        repo.args.expected_head = head.to_string();
        assert!(repo.run().is_err());
    }
    repo.args.expected_head = sha;
    let path = repo.approve();
    git(&root, &["commit", "--allow-empty", "-m", "move head"]);
    assert!(repo.run().unwrap_err().to_string().contains("HEAD changed"));
    repo.args.expected_head = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["config", "filter.bad.smudge", "false"]);
    repo.args.preview = true;
    assert!(repo.run().unwrap_err().to_string().contains("configuration"));
    assert!(!path.exists());
}

#[test]
fn refuses_submodules_symlinks_and_redirected_reservations() {
    let mut repo = Repo::new();
    let root = repo.args.trust_root.clone();
    let path = repo.approve();
    symlink(&repo.dir, root.join(".git/corgi-worktrees-v1")).unwrap();
    assert!(repo.run().is_err());
    assert!(!path.exists());
    let sha = &repo.args.expected_head;
    git(&root, &["update-index", "--add", "--cacheinfo", "160000", sha, "child"]);
    git(&root, &["commit", "-m", "gitlink"]);
    assert!(git::check_tree(&root, &git(&root, &["rev-parse", "HEAD"]), "file").is_err());
    git(&root, &["update-index", "--force-remove", "child"]);
    symlink("file", root.join("link")).unwrap();
    git(&root, &["add", "link"]);
    git(&root, &["commit", "-m", "link"]);
    assert!(git::check_tree(&root, &git(&root, &["rev-parse", "HEAD"]), "file").is_err());
}

#[test]
fn failed_apply_retains_evidence_and_never_retries() {
    let mut repo = Repo::new();
    repo.task()["report"] = json!(PATCH.replace("-old", "-missing"));
    let path = repo.approve();
    let err = repo.run().unwrap_err().to_string();
    assert!(err.contains("Lease retained") && !err.contains("-missing"), "{err}");
    let lease = fs::read_to_string(repo.args.trust_root.join(".git/corgi-worktrees-v1/3.json")).unwrap();
    assert!(!lease.contains("-missing"));
    assert_eq!(serde_json::from_str::<Value>(&lease).unwrap()["attempt"], 4);
    fs::write(path.join("file"), "missing\n").unwrap();
    assert!(repo.run().unwrap_err().to_string().contains("incomplete"));
    assert_eq!(fs::read_to_string(path.join("file")).unwrap(), "missing\n");
    repo.args.release = repo.args.approve_report.take();
    assert_eq!(repo.run().unwrap()["reply"], "released");
}
