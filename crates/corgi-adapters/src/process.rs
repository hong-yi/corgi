//! One private process group per invocation, including probes. Keep the leader
//! waitable until after signalling so its group ID cannot have been recycled.
use anyhow::{Result, bail, ensure};
use rustix::fs::{OFlags, fcntl_setfl};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, test_kill_process_group, waitid};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(10);

/// Keep the attempt reserved for inspection if an error downcasts to this type.
#[derive(Debug)]
pub struct TerminationUnknown;

impl std::fmt::Display for TerminationUnknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("provider termination unconfirmed, inspect the attempt")
    }
}

impl std::error::Error for TerminationUnknown {}

#[derive(Debug)]
pub(super) struct Failed(&'static str);

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Failed {}

struct Group {
    child: Child,
    pid: Pid,
    reaped: bool,
}

impl Group {
    fn stop(&mut self) -> Result<ExitStatus> {
        // Also clean up helpers after normal exit, even those holding pipes open.
        let _ = kill_process_group(self.pid, Signal::KILL);
        let until = Instant::now() + Duration::from_secs(2);
        let mut status = None;
        while Instant::now() < until {
            if !self.reaped {
                status = self.child.try_wait().map_err(|_| TerminationUnknown)?;
                self.reaped = status.is_some();
            }
            if let Some(exit) = status
                && test_kill_process_group(self.pid) == Err(Errno::SRCH)
            {
                return Ok(exit);
            }
            sleep(TICK);
        }
        Err(TerminationUnknown.into())
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.stop();
        }
    }
}

pub(super) fn capture(
    cmd: &mut Command,
    mut input: &[u8],
    limit: usize,
    timeout: Duration,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<Option<Vec<u8>>> {
    if cancelled() {
        return Ok(None);
    }
    let child = cmd
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| anyhow::anyhow!("cannot launch local provider"))?;
    let pid = Pid::from_child(&child);
    let mut group = Group {
        child,
        pid,
        reaped: false,
    };
    let mut stdin = group.child.stdin.take();
    let mut stdout = group.child.stdout.take().unwrap();
    let mut stderr = group.child.stderr.take().unwrap();
    let mut diagnostics = Vec::new();
    const DIAGNOSTIC_LIMIT: usize = 65536;
    let mut output = Vec::new();
    let mut buf = [0; 16384];
    let start = Instant::now();

    // Bound both directions without blocking on a full pipe or a reader thread
    // waiting for EOF from a grandchild.
    if fcntl_setfl(stdin.as_ref().unwrap(), OFlags::NONBLOCK).is_err()
        || fcntl_setfl(&stdout, OFlags::NONBLOCK).is_err()
        || fcntl_setfl(&stderr, OFlags::NONBLOCK).is_err()
    {
        group.stop()?;
        return Err(TerminationUnknown.into());
    }
    let result = (|| -> Result<bool> {
        loop {
            if cancelled() {
                return Ok(false);
            }
            ensure!(start.elapsed() < timeout, "provider timed out");
            if !input.is_empty() {
                match stdin.as_mut().unwrap().write(input) {
                    Ok(0) => bail!("provider closed input"),
                    Ok(n) => input = &input[n..],
                    Err(e) if e.kind() == ErrorKind::WouldBlock => (),
                    Err(_) => bail!("provider input failed"),
                }
            }
            if input.is_empty() {
                stdin.take();
            }
            match stderr.read(&mut buf) {
                Ok(n) => {
                    ensure!(
                        diagnostics.len() + n <= DIAGNOSTIC_LIMIT,
                        "provider diagnostics too large"
                    );
                    diagnostics.extend_from_slice(&buf[..n]);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => (),
                Err(_) => bail!("provider diagnostics failed"),
            }
            match stdout.read(&mut buf) {
                Ok(n) if n != 0 => {
                    ensure!(output.len() + n <= limit, "provider output too large");
                    output.extend_from_slice(&buf[..n]);
                    continue;
                }
                Ok(_) => (),
                Err(e) if e.kind() == ErrorKind::WouldBlock => (),
                Err(_) => bail!("provider output failed"),
            }
            let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
            if waitid(WaitId::Pid(pid), options)?.is_some() {
                return Ok(true);
            }
            sleep(TICK);
        }
    })();
    drop(stdin);
    let status = group.stop()?;
    // Always confirm *both* writers are gone, even for oversized output.
    finish_output(stderr, &mut diagnostics, DIAGNOSTIC_LIMIT)?;
    finish_output(stdout, &mut output, limit)?;
    ensure!(diagnostics.len() <= DIAGNOSTIC_LIMIT, "provider diagnostics too large");
    ensure!(output.len() <= limit, "provider output too large");
    if !result? {
        return Ok(None);
    }
    if !status.success() || !input.is_empty() {
        bail!(Failed(failure(&diagnostics, &output)))
    }
    Ok(Some(output))
}

// Classify privately. Even a single line from a CLI can contain a token, a
// prompt, an account identifier or details of the host.
pub(super) fn login_failure(error: &str) -> bool {
    [
        "not logged in",
        "not signed in",
        "login required",
        "authentication failed",
        "unauthorized",
        "401",
        "invalid api key",
        "expired token",
        "token expired",
        "token refresh",
        "refresh token",
        "oauth",
        "credentials",
    ]
    .iter()
    .any(|k| error.contains(k))
}

fn failure(stderr: &[u8], stdout: &[u8]) -> &'static str {
    let errors = [stderr, stdout].map(|s| String::from_utf8_lossy(s).to_ascii_lowercase());
    let has = |keys: &[&str]| errors.iter().any(|s| keys.iter().any(|k| s.contains(k)));
    if errors.iter().any(|e| login_failure(e)) {
        "login unavailable or expired"
    } else if has(&["no models", "no api key", "no available models"]) {
        "no authenticated built-in model available"
    } else if has(&[
        "unexpected argument",
        "unknown option",
        "cannot be used with",
        "unrecognized option",
    ]) {
        "incompatible CLI options"
    } else if has(&["operation not permitted", "permission denied", "sandbox_apply"]) {
        "access denied under the required isolation policy"
    } else {
        "provider exited unsuccessfully"
    }
}

// A final write can race waitid. A still-open pipe after group teardown
// means ownership is uncertain, even when cancellation was requested.
fn finish_output(mut pipe: impl Read, output: &mut Vec<u8>, limit: usize) -> Result<()> {
    // Bound the final drain too. An escaped writer may never close its end.
    let mut buf = [0; 16384];
    for _ in 0..128 {
        let n = pipe.read(&mut buf).map_err(|_| TerminationUnknown)?;
        if n == 0 {
            return Ok(());
        }
        output.extend_from_slice(&buf[..n.min(limit + 1 - output.len())]);
    }
    Err(TerminationUnknown.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unaccounted_writer_means_termination_unknown() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"oversized data").unwrap();
        fcntl_setfl(&reader, OFlags::NONBLOCK).unwrap();
        let error = finish_output(reader, &mut Vec::new(), 1).unwrap_err();
        assert!(error.is::<TerminationUnknown>());
    }

    #[test]
    fn timeout_with_a_full_input_pipe() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("/bin/sh");
        cmd.current_dir(dir.path())
            .env_clear()
            .args(["-c", "exec /bin/sleep 10"]);
        let error = capture(
            &mut cmd,
            &vec![0; 1024 * 1024],
            1024,
            Duration::from_millis(100),
            &mut || false,
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "provider timed out");
    }
}
