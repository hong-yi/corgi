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
        .stderr(Stdio::null())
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
    let mut output = Vec::new();
    let mut buf = [0; 16384];
    let start = Instant::now();

    // Bound both directions without blocking on a full pipe or a reader thread
    // waiting for EOF from a grandchild.
    let result = (|| -> Result<bool> {
        fcntl_setfl(stdin.as_ref().unwrap(), OFlags::NONBLOCK)?;
        fcntl_setfl(&stdout, OFlags::NONBLOCK)?;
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
    finish_output(stdout, &mut output, limit)?;
    if !result? {
        return Ok(None);
    }
    ensure!(
        status.success() && input.is_empty(),
        "provider failed, check credentials and settings"
    );
    Ok(Some(output))
}

// A final write can race waitid. A still-open pipe after group teardown
// means ownership is uncertain, even when cancellation was requested.
fn finish_output(stdout: impl Read, output: &mut Vec<u8>, limit: usize) -> Result<()> {
    stdout
        .take((limit + 1 - output.len()) as u64)
        .read_to_end(output)
        .map_err(|_| TerminationUnknown)?;
    ensure!(output.len() <= limit, "provider output too large");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unaccounted_writer_means_termination_unknown() {
        let (reader, _writer) = std::io::pipe().unwrap();
        fcntl_setfl(&reader, OFlags::NONBLOCK).unwrap();
        let error = finish_output(reader, &mut Vec::new(), 1024).unwrap_err();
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
