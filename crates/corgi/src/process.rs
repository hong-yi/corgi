//! Running a short program for its output (a usage `command`, the clipboard reader, what draws
//! an image) within a deadline: its output is read while it runs (so a full pipe can't stall it), at most `keep`
//! bytes kept; one deadline covers it ending and its output closing. It runs in a process
//! group of its own, killed whole on the deadline (or once it's done, if something it started
//! still holds the output open), so nothing it left behind keeps corgi waiting.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

/// After the program ends, how long its output may stay open (something it started in the
/// background holding it) before that's killed.
const LINGER: Duration = Duration::from_millis(250);
/// How much of what a program says went wrong is kept.
const ERRORS: usize = 4096;

/// What a program reads.
pub enum Input {
    Nothing,
    /// These bytes, written by a thread of their own, so a program that prints before it has
    /// read everything can't stall.
    Bytes(Arc<Vec<u8>>),
    /// An open file, read by the program itself: its bytes never come through corgi.
    File(std::fs::File),
}

/// Why a program's output didn't come.
#[derive(Debug, PartialEq)]
pub enum Failed {
    Missing,
    Late,
    Cancelled,
    /// It couldn't be started.
    Broken(String),
}

/// Ends a run early, from elsewhere: the program is killed there and then, so it's gone even if
/// corgi exits next.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<Mutex<Running>>);

#[derive(Debug, Default)]
struct Running {
    cancelled: bool,
    /// The process group of the program that's running now.
    group: Option<u32>,
}

impl Cancel {
    pub fn cancel(&self) {
        let mut r = self.lock();
        r.cancelled = true;
        if let Some(pid) = r.group.take() {
            kill_group(pid);
        }
    }

    pub fn cancelled(&self) -> bool {
        self.lock().cancelled
    }

    /// The program that's running now, or none; one started after the cancel is killed at once.
    fn running(&self, group: Option<u32>) {
        let mut r = self.lock();
        r.group = group;
        if r.cancelled
            && let Some(pid) = r.group.take()
        {
            kill_group(pid);
        }
    }

    fn lock(&self) -> MutexGuard<'_, Running> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug, PartialEq)]
pub struct Output {
    pub bytes: Vec<u8>,
    /// It printed more than was kept.
    pub cut: bool,
    pub ok: bool,
    /// The start of what it said went wrong, where that was asked for (`run_with`).
    pub errors: Vec<u8>,
}

/// Run `prog args` and collect what it prints, within `timeout`.
pub fn run(prog: &str, args: &[&str], timeout: Duration, keep: usize) -> Result<Output, String> {
    let mut cmd = command(Path::new(prog), args);
    cmd.stderr(Stdio::null());
    collect(cmd, Input::Nothing, timeout, keep, &Cancel::default()).map_err(|e| match e {
        Failed::Missing => format!("{prog} not found"),
        Failed::Late => format!("{prog} took too long"),
        Failed::Cancelled => format!("{prog} was stopped"),
        Failed::Broken(why) => format!("{prog}: {why}"),
    })
}

/// `run`, with something for the program to read, what it says went wrong, and a way to end it
/// before its time is up.
pub fn run_with(
    prog: &Path,
    args: &[&str],
    input: Input,
    timeout: Duration,
    keep: usize,
    cancel: &Cancel,
) -> Result<Output, Failed> {
    let mut cmd = command(prog, args);
    cmd.stderr(Stdio::piped());
    collect(cmd, input, timeout, keep, cancel)
}

fn command(prog: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(prog);
    cmd.args(args).stdout(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    cmd
}

/// What comes out of a pipe, read as it comes: the first `keep` bytes kept, the rest read and
/// dropped; and whether any were.
fn reader(mut out: impl Read + Send + 'static, keep: usize) -> mpsc::Receiver<(Vec<u8>, bool)> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // All the room at once, which costs nothing until it's used. Grown bit by bit, each
        // image read took megabytes more of macOS's allocator, and never gave them back.
        let (mut buf, mut cut) = (Vec::with_capacity(keep), false);
        let mut chunk = [0u8; 8192];
        loop {
            match out.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = keep.saturating_sub(buf.len());
                    buf.extend_from_slice(&chunk[..n.min(room)]);
                    cut |= n > room;
                }
            }
        }
        let _ = tx.send((buf, cut));
    });
    rx
}

fn collect(mut cmd: Command, input: Input, timeout: Duration, keep: usize, cancel: &Cancel) -> Result<Output, Failed> {
    if cancel.cancelled() {
        return Err(Failed::Cancelled);
    }
    let (stdin, bytes) = match input {
        Input::Nothing => (Stdio::null(), None),
        Input::Bytes(b) => (Stdio::piped(), Some(b)),
        Input::File(f) => (Stdio::from(f), None),
    };
    let mut child = cmd.stdin(stdin).spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Failed::Missing
        } else {
            Failed::Broken(e.to_string())
        }
    })?;
    let pid = child.id();
    cancel.running(Some(pid));
    if let (Some(bytes), Some(mut to)) = (bytes, child.stdin.take()) {
        // A program that stops reading, or is killed, ends this with a broken pipe.
        std::thread::spawn(move || {
            let _ = to.write_all(&bytes);
        });
    }
    let out = child.stdout.take().ok_or(Failed::Broken("no output".into()))?;
    let out = reader(out, keep);
    let errors = child.stderr.take().map(|e| reader(e, ERRORS));
    let (wtx, wrx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = wtx.send(child.wait().map(|s| s.success()).unwrap_or(false));
    });
    let deadline = Instant::now() + timeout;
    let left = || deadline.saturating_duration_since(Instant::now());
    let ended = wrx.recv_timeout(left());
    cancel.running(None);
    if cancel.cancelled() {
        kill_group(pid);
        return Err(Failed::Cancelled);
    }
    let Ok(ok) = ended else {
        kill_group(pid);
        return Err(Failed::Late);
    };
    let (bytes, cut) = match out.recv_timeout(left().min(LINGER)) {
        Ok(r) => r,
        Err(_) => {
            // Something it started still holds its output: that goes, and what came stays.
            kill_group(pid);
            out.recv_timeout(Duration::from_secs(1)).unwrap_or_default()
        }
    };
    let errors = errors.and_then(|e| e.recv_timeout(LINGER).ok()).unwrap_or_default().0;
    Ok(Output { bytes, cut, ok, errors })
}

/// Kill the process group the program led (it and whatever it started).
fn kill_group(pid: u32) {
    #[cfg(unix)]
    // SAFETY: a plain signal to a process group we created; a stale id fails harmlessly.
    unsafe {
        libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(line: &str, secs: u64, keep: usize) -> Result<Output, String> {
        run("sh", &["-c", line], Duration::from_secs(secs), keep)
    }

    #[test]
    fn output_exit_and_limits() {
        let o = sh("echo hi; echo there", 5, 1024).unwrap();
        assert_eq!((o.bytes.as_slice(), o.cut, o.ok), (&b"hi\nthere\n"[..], false, true));
        assert!(!sh("echo no; exit 3", 5, 1024).unwrap().ok, "a failure is said");
        // More than a pipe holds: read while it runs, the rest dropped, and it still ends.
        let t = Instant::now();
        let o = sh("head -c 1000000 /dev/zero", 5, 100).unwrap();
        assert!(o.ok && o.cut && o.bytes.len() == 100);
        assert!(t.elapsed() < Duration::from_secs(3));
        assert!(
            run("no-such-program-here", &[], Duration::from_secs(1), 10)
                .unwrap_err()
                .contains("not found")
        );
    }

    #[test]
    fn the_deadline_holds() {
        // It never ends: killed at the deadline.
        let t = Instant::now();
        assert!(sh("sleep 30", 1, 10).unwrap_err().contains("took too long"));
        assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
        // It ends, but something it started keeps its output open: what it printed comes back
        // at once, and the straggler goes.
        let t = Instant::now();
        let o = sh("sleep 30 & echo done", 5, 100).unwrap();
        assert_eq!(o.bytes, b"done\n");
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    }

    fn with(prog: &str, args: &[&str], input: Input, cancel: &Cancel) -> Result<Output, Failed> {
        run_with(Path::new(prog), args, input, Duration::from_secs(25), 1 << 20, cancel)
    }

    #[test]
    fn a_program_reads_its_input() {
        let cat = |input| with("cat", &[], input, &Cancel::default()).unwrap().bytes;
        // More than a pipe holds, coming back while it's still being written.
        let big = Arc::new((0..500_000u32).map(|i| i as u8).collect::<Vec<_>>());
        assert!(cat(Input::Bytes(big.clone())) == *big);
        let path = std::env::temp_dir().join(format!("corgi-process-{}", std::process::id()));
        std::fs::write(&path, &*big).unwrap();
        assert!(cat(Input::File(std::fs::File::open(&path).unwrap())) == *big);
        std::fs::remove_file(&path).unwrap();
        // One that never reads it: its exit is what counts, and what it says is kept.
        let o = with(
            "sh",
            &["-c", "echo why >&2; exit 2"],
            Input::Bytes(big),
            &Cancel::default(),
        )
        .unwrap();
        assert_eq!((o.ok, o.errors.as_slice()), (false, &b"why\n"[..]));
        assert_eq!(
            with("no-such-program-here", &[], Input::Nothing, &Cancel::default()),
            Err(Failed::Missing)
        );
    }

    #[test]
    fn a_run_can_be_cancelled() {
        let cancel = Cancel::default();
        let from = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            from.cancel();
        });
        let t = Instant::now();
        assert_eq!(with("sleep", &["30"], Input::Nothing, &cancel), Err(Failed::Cancelled));
        assert_eq!(
            with("sleep", &["30"], Input::Nothing, &cancel),
            Err(Failed::Cancelled),
            "and nothing more is started"
        );
        // Well before the deadline, which would have ended it too.
        assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
    }
}
