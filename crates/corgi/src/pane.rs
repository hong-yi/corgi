//! One pane: a core terminal, the emulator that draws it, and the attach
//! stream that feeds it. Each (re)attach gets a fresh emulator and a new
//! generation number; frames from older generations are ignored.

use crate::app::Msg;
use corgi_vt::Vt;
use hc_proto::{AttachTx, Client, CloseReason, Display, StreamFrame, Terminal};
use serde_json::json;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;

/// How long a busy program may take to look at its size again. A size gone sooner may never
/// have been seen, so going back to the one before must not look like no change (`Pane::fit`).
const NOTICE: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Waiting for the attach reply.
    Attaching,
    Live,
    /// The program ended for good.
    Exited(CloseReason),
    /// A kept terminal lost its program; core is starting a new shell.
    Recovering(String),
    /// No connection to core right now.
    Offline,
    /// The terminal corgi runs in: never attached, it would show itself.
    Myself,
}

pub struct Pane {
    pub addr: String,
    pub vt: Vt,
    pub tx: Option<AttachTx>,
    pub state: State,
    /// Last record from core (title, status, foreground).
    pub record: Option<Terminal>,
    pub title: Option<String>,
    /// Size as laid out on screen.
    pub size: (u16, u16),
    epoch: u64,
    task: Option<JoinHandle<()>>,
    focused: bool,
    /// Typed while attaching; sent once the stream is up so no keystroke is lost.
    pending: Vec<u8>,
    /// Output used since the last credit (for this stream).
    owed: u32,
    /// Whether this corgi is the one in use, so its sizes go to core. A RESIZE gives the
    /// terminal this viewer's size, whoever had it: one you aren't using keeps its sizes,
    /// unless the terminal is at its size anyway (`ours`).
    claims: bool,
    /// The terminal is at the size it has here, as far as core has said: no other viewer has it,
    /// so a new size takes it from no one, in use or not.
    ours: bool,
    /// Laid out at a size core wasn't told of, while another viewer had the terminal.
    unsent: bool,
    /// Sizes the program had until a moment ago (`NOTICE`), and when each ended.
    left: Vec<((u16, u16), Instant)>,
    /// Since when core has had the terminal at another viewer's size.
    taken: Option<Instant>,
    /// One row short of `size` until then, so the program draws everything again.
    short_until: Option<Instant>,
    /// Attached just after the terminal changed size: until then, the program may not have
    /// noticed, so it's made to draw everything again once its screen is here (`output`).
    unnoticed: Option<Instant>,
}

impl Pane {
    pub fn new(addr: String, size: (u16, u16)) -> anyhow::Result<Pane> {
        Ok(Pane {
            addr,
            vt: Vt::new(size.0, size.1)?,
            tx: None,
            state: State::Offline,
            record: None,
            title: None,
            size,
            epoch: 0,
            task: None,
            owed: 0,
            focused: true,
            pending: Vec::new(),
            claims: true,
            ours: false,
            unsent: false,
            left: Vec::new(),
            taken: None,
            short_until: None,
            unnoticed: None,
        })
    }

    pub fn is_current(&self, epoch: u64) -> bool {
        epoch == self.epoch
    }

    /// Attach (again). `resumed`: after a dropped line, so we don't grab the size before the person acts.
    pub fn attach(&mut self, client: &Client, display: Option<&Display>, resumed: bool, out: UnboundedSender<Msg>) {
        self.detach();
        self.epoch += 1;
        self.owed = 0;
        let epoch = self.epoch;
        self.state = State::Attaching;
        let (client, addr, (cols, rows)) = (client.clone(), self.addr.clone(), self.size);
        let opts = json!({"history": 2000, "display": display, "resumed": resumed});
        self.task = Some(tokio::spawn(async move {
            let mut a = match client.attach(&addr, cols, rows, opts).await {
                Ok(a) => a,
                Err(e) => {
                    let _ = out.send(Msg::Attached {
                        pane: addr,
                        epoch,
                        result: Err(e),
                    });
                    return;
                }
            };
            let ok = Ok((a.tx(), a.terminal.clone(), (cols, rows)));
            let _ = out.send(Msg::Attached {
                pane: addr.clone(),
                epoch,
                result: ok,
            });
            loop {
                // Credited by the app once the emulator has it (`Pane::used`).
                let f = a.recv_uncredited().await;
                let end = !matches!(f, Some(StreamFrame::Data(_) | StreamFrame::Resize(..)));
                if out
                    .send(Msg::Stream {
                        pane: addr.clone(),
                        epoch,
                        frame: f,
                    })
                    .is_err()
                    || end
                {
                    break;
                }
            }
        }));
    }

    /// Stop viewing (the terminal keeps running). Dropping the stream sends CLOSE.
    pub fn detach(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
        self.tx = None;
    }

    /// The attach reply arrived: start a fresh screen for the first paint. `changed`: when the
    /// terminal last changed size, shown here or not. While this window was off the screen,
    /// another viewer may have had it for a moment, and its size comes back with this attach.
    pub fn attached(
        &mut self,
        tx: AttachTx,
        record: Terminal,
        asked: (u16, u16),
        changed: Option<Instant>,
    ) -> anyhow::Result<()> {
        self.vt = Vt::new(asked.0, asked.1)?;
        self.short_until = None;
        self.left.clear();
        self.taken = None;
        self.unnoticed = changed.map(|t| t + NOTICE).filter(|t| Instant::now() < *t);
        self.ours = (record.cols, record.rows) == asked;
        self.record = Some(record);
        if self.size != asked {
            // Laid out again while the attach was in flight.
            self.vt.resize(self.size.0, self.size.1)?;
            if self.claims || self.ours {
                tx.resize(self.size.0, self.size.1);
            } else {
                self.unsent = true;
            }
        }
        tx.focus(self.focused);
        tx.input(&std::mem::take(&mut self.pending));
        self.tx = Some(tx);
        self.state = State::Live;
        Ok(())
    }

    /// Output from the program.
    /// Output the emulator has had, owed back to the core as credit (sent in batches).
    pub fn used(&mut self, n: usize) {
        self.owed = self.owed.saturating_add(n as u32);
    }

    /// Give the core the credit owed: it may send that much more.
    pub fn credit(&mut self) {
        if self.owed > 0
            && let Some(tx) = &self.tx
        {
            tx.credit(std::mem::take(&mut self.owed));
        }
    }

    pub fn output(&mut self, bytes: &[u8]) {
        record(&self.addr, self.epoch, bytes);
        self.vt.write(bytes);
        self.flush_replies();
        // Known to be on the alternate screen only once the first paint is in.
        if let Some(until) = self.unnoticed
            && (self.vt.alternate() || Instant::now() >= until)
        {
            self.unnoticed = None;
            if Instant::now() < until
                && self.short_until.is_none()
                && let Err(e) = self.fit(true)
            {
                tracing::warn!("resize {}: {e}", self.addr);
            }
        }
        if let Some(t) = self.vt.take_title() {
            self.title = Some(t);
        }
    }

    pub fn closed(&mut self, reason: Option<CloseReason>) {
        self.tx = None;
        self.pending.clear();
        self.task = None;
        self.state = match reason {
            Some(r) if r.is_final() => State::Exited(r),
            Some(r) => State::Recovering(r.reason.unwrap_or_default()),
            None => State::Offline,
        };
    }

    pub fn resize(&mut self, size: (u16, u16)) -> anyhow::Result<()> {
        if size == self.size {
            return Ok(());
        }
        let now = Instant::now();
        self.left.retain(|(_, at)| now.duration_since(*at) < NOTICE);
        let again = self.left.iter().any(|(s, _)| *s == size);
        self.left.push((self.size, now));
        self.size = size;
        self.fit(again)
    }

    /// Give the emulator and core the size. `again`: the program had this size a moment ago, and
    /// if it was busy since, it finds its size unchanged and draws nothing, though the columns cut
    /// off in between are gone and what it wrote then is garbled. So it gets one row less first,
    /// a size it can't mistake for the one it drew for. Only on the alternate screen: the main
    /// one reflows, and nothing is lost.
    fn fit(&mut self, again: bool) -> anyhow::Result<()> {
        let short = again && (self.claims || self.ours) && self.tx.is_some() && self.size.1 > 1 && self.vt.alternate();
        self.short_until = short.then(|| Instant::now() + NOTICE);
        let (cols, rows) = self.given();
        self.vt.resize(cols, rows)?;
        self.send_size();
        self.flush_replies();
        Ok(())
    }

    /// The size the program is given now: as laid out, or a row short for a moment (`fit`).
    fn given(&self) -> (u16, u16) {
        let short = u16::from(self.short_until.is_some());
        (self.size.0, self.size.1 - short)
    }

    /// When the pane is due its last row back.
    pub fn short_deadline(&self) -> Option<Instant> {
        self.short_until
    }

    /// Give the last row back, once it's time. Whether it did.
    pub fn settle(&mut self, now: Instant) -> anyhow::Result<bool> {
        if self.short_until.is_none_or(|t| now < t) {
            return Ok(false);
        }
        self.fit(false)?;
        Ok(true)
    }

    /// Tell core the size, or hold it back while another viewer has the terminal and this corgi
    /// isn't the one in use.
    fn send_size(&mut self) {
        let (cols, rows) = self.given();
        let Some(tx) = &self.tx else { return };
        if self.claims || self.ours {
            tx.resize(cols, rows);
            self.ours = true;
            self.unsent = false;
        } else {
            self.unsent = true;
        }
    }

    /// Whether this corgi is in use (see `claims`). Coming into use sends a size held back.
    pub fn set_claims(&mut self, claims: bool) {
        self.claims = claims;
        if claims && self.unsent {
            self.send_size();
        }
    }

    /// Core reports the terminal's size: ours, or one another viewer gave it.
    pub fn sized(&mut self, core: (u16, u16)) {
        if core == self.given() {
            self.taken = None;
            self.ours = true;
        } else {
            // One this pane had a moment ago is core catching up with sizes sent since.
            let late = |((c, r), at): &((u16, u16), Instant)| {
                at.elapsed() < NOTICE && core.0 == *c && (core.1 == *r || core.1 + 1 == *r)
            };
            self.ours = self.ours && self.left.iter().any(late);
            self.taken.get_or_insert_with(Instant::now);
        }
    }

    /// You're using this corgi: if core has the terminal at another viewer's size (`core`),
    /// take it back for this pane, so its program draws for what's shown here.
    pub fn claim(&mut self, core: (u16, u16)) {
        if !self.claims || self.state != State::Live || core == self.given() {
            return;
        }
        // Taken only a moment ago: the program may not have noticed.
        let again = self.short_until.is_none() && self.taken.take().is_some_and(|t| t.elapsed() < NOTICE);
        if !again {
            self.send_size();
        } else if let Err(e) = self.fit(true) {
            tracing::warn!("resize {}: {e}", self.addr);
        }
    }

    /// Only a change goes to the program (and a FOCUS in also takes the terminal's size).
    pub fn focus(&mut self, focused: bool) {
        if focused == self.focused {
            return;
        }
        self.focused = focused;
        if let Some(tx) = &self.tx {
            tx.focus(focused);
        }
    }

    /// Typed keys or a paste.
    pub fn input(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.vt.scroll_bottom();
        match (&self.tx, &self.state) {
            (Some(tx), _) => tx.input(bytes),
            (None, State::Attaching) => self.pending.extend_from_slice(bytes),
            _ => {}
        }
    }

    /// Emulator-generated answers go back as automatic input, never as typing.
    fn flush_replies(&mut self) {
        let r = self.vt.take_replies();
        if let Some(tx) = &self.tx {
            tx.automatic_input(&r);
        }
    }

    /// What to call this pane in the tab bar.
    pub fn name(&self) -> String {
        let fg = self
            .record
            .as_ref()
            .and_then(|r| r.foreground.as_ref())
            .map(|f| f.name.clone());
        let argv0 = self.record.as_ref().and_then(|r| r.argv.first().cloned());
        self.title
            .as_deref()
            .map(crate::pane_title::without_user_host)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .or(fg)
            .or(argv0)
            .unwrap_or_else(|| self.addr.clone())
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.detach();
    }
}

/// Debugging aid: with `CORGI_RECORD=<dir>`, every byte a pane receives is appended to
/// `<dir>/<addr>-<attach>.bin`, for replaying through `corgi-vt`'s `dump` example.
fn record(addr: &str, epoch: u64, bytes: &[u8]) {
    use std::io::Write;
    let Some(dir) = std::env::var_os("CORGI_RECORD") else {
        return;
    };
    let path = std::path::Path::new(&dir).join(format!("{}-{epoch}.bin", addr.replace('/', "_")));
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path);
    if let Ok(mut f) = file {
        let _ = f.write_all(bytes);
    }
}
