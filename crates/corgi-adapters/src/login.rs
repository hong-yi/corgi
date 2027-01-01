//! Launch only known installations. A version banner alone cannot establish
//! trust in a program selected by a project's PATH.
use super::{Provider, Scratch};
#[cfg(target_os = "macos")]
use anyhow::Context;
use anyhow::Result;
use rustix::process::getuid;
#[cfg(target_os = "macos")]
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn trusted(path: &Path) -> bool {
    path.ancestors().all(|p| {
        p.symlink_metadata().is_ok_and(|m| {
            !m.is_symlink()
                && (m.uid() == 0 || m.uid() == getuid().as_raw())
                && m.mode() & 0o002 == 0
                // Homebrew uses the administrator group on macOS.
                && (m.mode() & 0o020 == 0 || (cfg!(target_os = "macos") && m.gid() == 80))
        })
    })
}

pub(super) fn executable(provider: Provider) -> Result<PathBuf> {
    let (name, _, _) = provider.info();
    // Resolve the first executable only. A fixture or project shim earlier
    // on PATH must never cause a silent fallback to a logged-in provider.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let bin = std::env::split_paths(&path)
        .find(|dir| {
            dir.join(name)
                .metadata()
                .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
        })
        .ok_or_else(|| anyhow::anyhow!("{name} not found on PATH"))?;
    anyhow::ensure!(
        bin.is_absolute() && trusted(&bin),
        "untrusted {name} installation directory"
    );
    let exe = bin.join(name).canonicalize()?;
    anyhow::ensure!(trusted(&exe), "untrusted {name} executable");
    if provider == Provider::Claude {
        // Never fall through to a system package, npm launcher or wrapper,
        // even for the version probe. Execute the pinned native file itself.
        #[cfg(target_os = "macos")]
        if native_claude(&bin, &exe, &user_home()?) {
            return Ok(exe);
        }
        anyhow::bail!("expected the supported native Claude installation on macOS");
    }
    for prefix in ["/opt/homebrew", "/usr/local", "/usr"].map(Path::new) {
        if bin == prefix.join("bin")
            && ["bin", "Cellar", "Caskroom", "lib"]
                .iter()
                .any(|dir| exe.starts_with(prefix.join(dir)))
        {
            return Ok(exe);
        }
    }
    anyhow::bail!("trusted {name} installation not found")
}

#[cfg(target_os = "macos")]
fn native_claude(bin: &Path, exe: &Path, home: &Path) -> bool {
    let versions = home.join(".local/share/claude/versions");
    bin == home.join(".local/bin") && exe == versions.join(Provider::Claude.info().1)
}

#[cfg(target_os = "macos")]
fn store(provider: Provider, home: &Path) -> Result<PathBuf> {
    let dir = match provider {
        Provider::Codex => home.join(".codex"),
        Provider::Pi => home.join(".pi/agent"),
        Provider::Claude => unreachable!("Claude manages its own login"),
    };
    let auth = dir.join("auth.json");
    anyhow::ensure!(
        trusted(&dir)
            && fs::symlink_metadata(auth)
                .is_ok_and(|m| m.is_file() && m.uid() == getuid().as_raw() && m.nlink() == 1 && m.mode() & 0o022 == 0),
        "missing or unsafe local login, {}",
        provider.login_hint()
    );
    if provider == Provider::Codex {
        anyhow::ensure!(
            dir.join("installation_id")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.uid() == getuid().as_raw() && m.nlink() == 1 && m.len() == 36),
            "expected an initialized local Codex installation"
        );
    }
    Ok(dir)
}

#[cfg(target_os = "macos")]
pub(super) fn command(provider: Provider, exe: &Path, scratch: &Scratch) -> Result<Command> {
    let home = user_home()?;
    if provider == Provider::Claude {
        // Claude uses both names for native login discovery. Never trust
        // identity variables inherited from a project shell.
        let mut id = scratch.command(Path::new("/usr/bin/id"));
        id.arg("-un");
        let user = super::process::capture(&mut id, b"", 256, std::time::Duration::from_secs(3), &mut || false)?
            .context("could not verify local user")?;
        return claude_command(exe, scratch, &home, user.trim_ascii());
    }
    let dir = store(provider, &home)?;
    Ok(guarded(provider, exe, scratch, &home, &dir))
}

// The pinned CLI enforces the text-only flags in configure() and handles
// native login itself. Corgi neither inspects its storage nor wraps the CLI.
#[cfg(target_os = "macos")]
fn claude_command(exe: &Path, scratch: &Scratch, home: &Path, user: &[u8]) -> Result<Command> {
    let user = std::str::from_utf8(user)
        .ok()
        .filter(|s| !s.is_empty() && home.file_name() == Some(std::ffi::OsStr::new(s)))
        .context("cannot verify local Claude login owner")?;
    let mut cmd = scratch.base_command(exe);
    cmd.env("HOME", home)
        .env("USER", user)
        .env("LOGNAME", user)
        .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
        .env("CLAUDE_CODE_DISABLE_FILE_MENTIONS", "1")
        .env("ENABLE_CLAUDEAI_MCP_SERVERS", "false");
    Ok(cmd)
}

#[cfg(target_os = "macos")]
fn user_home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| {
            p.is_absolute()
                && p.parent() == Some(Path::new("/Users"))
                && trusted(p)
                && p.metadata().is_ok_and(|m| m.uid() == getuid().as_raw() && m.is_dir())
        })
        .context("expected a trusted macOS home for local CLI login")
}

// Codex and Pi still require OS-enforced read-only login storage.
// Pass all paths as parameters, never as profile source.
#[cfg(target_os = "macos")]
fn guarded(provider: Provider, exe: &Path, scratch: &Scratch, home: &Path, dir: &Path) -> Command {
    let mut cmd = scratch.command(Path::new("/usr/bin/sandbox-exec"));
    let profile = match provider {
        // The app server opens this existing non-secret UUID read/write even
        // for ephemeral turns. No creation, removal or auth writes.
        Provider::Codex => {
            cmd.env("CODEX_HOME", dir).env("CODEX_SQLITE_HOME", scratch.home.path());
            r#"(deny process-fork)
            (allow file-read* file-write-data (literal (string-append (param "STORE") "/installation_id")))"#
        }
        Provider::Pi => {
            cmd.env("PI_CODING_AGENT_DIR", dir);
            // proper-lockfile creates a sibling directory even for a read.
            "(deny process-fork)
             (allow file-read-metadata (literal (string-append (param \"USERHOME\") \"/.pi\")))
             (allow file-read* file-write* (literal (string-append (param \"STORE\") \"/auth.json.lock\")))"
        }
        Provider::Claude => unreachable!("Claude runs directly"),
    };
    let base = r#"(version 1)
        (allow default)
        (deny file-write*)
        (allow file-write* (subpath (param "SCRATCH")) (literal "/dev/null"))
        (deny file-read* (subpath (param "USERHOME")) (with errno 2))
        (allow file-read-metadata (literal (param "USERHOME")) (literal (param "STORE")))
        (allow file-read* (literal (param "LOGIN")))"#;
    let login = dir.join("auth.json");
    for (name, path) in [
        ("LOGIN", login.as_path()),
        ("EXE", exe),
        ("SCRATCH", scratch.work.parent().unwrap()),
        ("USERHOME", home),
        ("STORE", dir),
    ] {
        let mut value = std::ffi::OsString::from(format!("{name}="));
        value.push(path);
        cmd.arg("-D").arg(value);
    }
    cmd.arg("-p").arg(format!("{base}\n{profile}")).arg(exe);
    cmd
}

#[cfg(not(target_os = "macos"))]
pub(super) fn command(_: Provider, _: &Path, _: &Scratch) -> Result<Command> {
    anyhow::bail!("read-only local CLI login requires macOS sandbox-exec")
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn claude_requires_native_version_and_launcher() {
    let home = Path::new("/Users/synthetic");
    let bin = home.join(".local/bin");
    let exe = home.join(".local/share/claude/versions/2.1.358");
    assert!(native_claude(&bin, &exe, home));
    assert!(!native_claude(&bin, &exe.with_file_name("2.1.359"), home));
    assert!(!native_claude(&bin, &bin.join("claude"), home));
    assert!(!native_claude(Path::new("/opt/homebrew/bin"), &exe, home));
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn claude_runs_directly_with_only_native_identity_and_text_settings() {
    let scratch = Scratch::new().unwrap();
    let home = Path::new("/Users/synthetic");
    let exe = home.join(".local/share/claude/versions/2.1.358");
    assert!(claude_command(&exe, &scratch, home, b"other").is_err());
    let cmd = claude_command(&exe, &scratch, home, b"synthetic").unwrap();
    assert_eq!(cmd.get_program(), exe);
    assert_eq!(cmd.get_current_dir(), Some(scratch.work.as_path()));
    assert_eq!(cmd.get_args().count(), 0);
    let tmp = scratch.home.path().join("tmp");
    let expected = [
        ("HOME", "/Users/synthetic"),
        ("USER", "synthetic"),
        ("LOGNAME", "synthetic"),
        ("TMPDIR", tmp.to_str().unwrap()),
        ("PATH", "/usr/bin:/bin"),
        ("LANG", "en_US.UTF-8"),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
        ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
        ("CLAUDE_CODE_DISABLE_FILE_MENTIONS", "1"),
        ("ENABLE_CLAUDEAI_MCP_SERVERS", "false"),
    ];
    assert_eq!(cmd.get_envs().count(), expected.len());
    for (key, value) in expected {
        assert!(
            cmd.get_envs().any(|(k, v)| k == key && v == Some(value.as_ref())),
            "{key}"
        );
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn read_only_login_boundary() {
    for provider in [Provider::Codex, Provider::Pi] {
        let scratch = Scratch::new().unwrap();
        let fake = Scratch::new().unwrap();
        let dir = &fake.work;
        fs::write(dir.join("auth.json"), "synthetic\n").unwrap();
        fs::write(dir.join("settings.json"), "untrusted\n").unwrap();
        let mut cmd = guarded(provider, Path::new("/bin/bash"), &scratch, dir.parent().unwrap(), dir);
        cmd.arg("-c")
            .arg(
                r#"
            set -eu
            read -r marker < "$1/$3"
            test "$marker" = synthetic
            case "$2" in
                Codex) test "$CODEX_HOME" = "$1" && test "$HOME" != "${1%/*}" ;;
                Pi) test "$PI_CODING_AGENT_DIR" = "$1" && test "$HOME" != "${1%/*}" ;;
            esac
            if echo test > "$1/$3"; then exit 1; fi
            if read -r data < "$1/settings.json"; then exit 2; fi
            exit 0
        "#,
            )
            .arg("test")
            .arg(dir)
            .arg(format!("{provider:?}"))
            .arg("auth.json");
        let mut fork = guarded(provider, Path::new("/bin/bash"), &scratch, dir.parent().unwrap(), dir);
        assert!(
            !fork
                .args(["-c", "/bin/true && echo allowed"])
                .output()
                .unwrap()
                .status
                .success()
        );
        let result = cmd.output().unwrap();
        assert!(
            result.status.success(),
            "{provider:?} sandbox test failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read_to_string(dir.join("auth.json")).unwrap(), "synthetic\n");
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn absent_login_has_safe_recovery_instructions() {
    let fake = Scratch::new().unwrap();
    for provider in [Provider::Codex, Provider::Pi] {
        let error = store(provider, &fake.work).unwrap_err().to_string();
        assert!(error.contains(provider.login_hint()));
        assert!(!error.contains(fake.work.to_str().unwrap()));
    }
    assert!(fs::read_dir(&fake.work).unwrap().next().is_none());
}
