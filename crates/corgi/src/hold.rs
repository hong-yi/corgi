//! Keeps each pane's terminal at its laid-out size while its window isn't on screen.
//!
//! Core sizes a terminal for the viewer used last, and with no viewer gives it a default size
//! (200×120). Only the visible window's panes are attached, so without this a program would
//! redraw for that default when you leave its window, and again for its real size, on screen,
//! when you come back. A [`Hold`] is a second, idle viewer: attached as `resumed`, it never
//! counts as used, so core goes by its size only when nothing else views the terminal. A pane
//! on screen, or another app, always comes first.
//!
//! Its output is dropped and never credited, so core soon stops sending any.

use hc_proto::{Client, Display, StreamFrame};
use serde_json::json;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// A size must stay this long before programs are told of it: dragging an edge passes through
/// many, and each is a redraw for every hidden program.
const SETTLE: Duration = Duration::from_millis(200);
/// Between tries while a terminal can't be attached (it's getting its new shell).
const RETRY: Duration = Duration::from_secs(2);

type Size = (u16, u16);

struct Hold {
    size: watch::Sender<Size>,
    task: JoinHandle<()>,
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub struct Holds(HashMap<String, Hold>);

impl Holds {
    /// Hold these terminals at these sizes, and no others.
    pub fn set(&mut self, want: HashMap<String, Size>, client: &Client, display: Option<&Display>) {
        self.0
            .retain(|addr, h| want.contains_key(addr) && !h.task.is_finished());
        for (addr, size) in want {
            match self.0.get(&addr) {
                Some(h) => {
                    h.size.send_if_modified(|s| std::mem::replace(s, size) != size);
                }
                None => {
                    let (tx, rx) = watch::channel(size);
                    let task = tokio::spawn(hold(client.clone(), addr.clone(), display.cloned(), rx));
                    self.0.insert(addr, Hold { size: tx, task });
                }
            }
        }
    }

    /// The connection is gone, and every viewer with it.
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// Keep an idle viewer on `addr`. A resize would count as using it, so a new size is a new
/// viewer, which takes over before the old one goes.
async fn hold(client: Client, addr: String, display: Option<Display>, mut size: watch::Receiver<Size>) {
    // The viewer before, let go of only once the next one is there.
    let mut last = None;
    loop {
        let (cols, rows) = *size.borrow_and_update();
        let opts = json!({"history": 0, "display": display, "resumed": true});
        let mut a = match client.attach(&addr, cols, rows, opts).await {
            Ok(a) => a,
            Err(e) => {
                tracing::debug!("hold {addr}: {e}");
                tokio::time::sleep(RETRY).await;
                continue;
            }
        };
        drop(last.take());
        loop {
            tokio::select! {
                changed = size.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    while tokio::time::timeout(SETTLE, size.changed()).await.is_ok_and(|r| r.is_ok()) {}
                    break;
                }
                frame = a.recv_uncredited() => match frame {
                    Some(StreamFrame::Data(_) | StreamFrame::Resize(..)) => {}
                    // Its program ended for good, or the connection did.
                    Some(StreamFrame::Close(Some(r))) if r.is_final() => return,
                    None => return,
                    Some(StreamFrame::Close(_)) => {
                        tokio::time::sleep(RETRY).await;
                        break;
                    }
                },
            }
        }
        last = Some(a);
    }
}
