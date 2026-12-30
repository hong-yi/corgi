//! Reading folders for the list under a dialog's path field (`crate::folders`), without a slow
//! disk holding up the keys.

use super::*;

/// How long a folder may take before the keys go on without it. Nearly all take far less, so a
/// Tab typed right after a name finds the list there.
const WAIT: Duration = Duration::from_millis(30);

impl App {
    /// Read the folder the open dialog's list is waiting for, if it is: now when that's quick,
    /// else `Msg::Folders` brings it.
    pub(super) fn read_folders(&mut self) {
        let Mode::Dialog(d) = &mut self.mode else { return };
        let Some(dir) = d.form.folders.wants() else { return };
        let (out, asked) = (self.out.clone(), dir.clone());
        let read = move || crate::folders::read(&asked);
        let asked = dir.clone();
        let late = move |names| {
            let _ = out.send(Msg::Folders(asked, names));
        };
        if let Some(names) = soon(WAIT, read, late) {
            d.form.folders.arrived(&dir, names);
        }
    }

    pub(super) fn folders_arrived(&mut self, dir: &str, names: Result<Vec<String>, &'static str>) {
        if let Mode::Dialog(d) = &mut self.mode {
            d.form.folders.arrived(dir, names);
        }
    }
}

/// What `work` gives, if it's done within `wait`; if not, `late` gets it when it is.
fn soon<T: Send + 'static>(
    wait: Duration,
    work: impl FnOnce() -> T + Send + 'static,
    late: impl FnOnce(T) + Send + 'static,
) -> Option<T> {
    // A channel without room: what's sent is either taken here or handed back, never lost.
    let (tx, rx) = std::sync::mpsc::sync_channel(0);
    // A thread of its own: one stuck on a dead network folder keeps nothing else waiting, not
    // even corgi's exit.
    std::thread::spawn(move || {
        if let Err(back) = tx.send(work()) {
            late(back.0);
        }
    });
    rx.recv_timeout(wait).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_work_is_waited_for_and_slow_work_comes_later() {
        let (tx, rx) = std::sync::mpsc::channel();
        let late = |tx: &std::sync::mpsc::Sender<u8>| {
            let tx = tx.clone();
            move |n| tx.send(n).unwrap()
        };
        assert_eq!(soon(Duration::from_secs(10), || 1, late(&tx)), Some(1));
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let slow = move || {
            wait.recv().unwrap();
            2
        };
        assert_eq!(soon(Duration::from_millis(5), slow, late(&tx)), None);
        go.send(()).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(2), "and only the slow one");
    }
}
