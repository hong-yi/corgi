//! A connection carries a version and identity check followed by at most
//! one request. Partial frames never hold the writer or trigger a replay.

use crate::state::{State, lock};
use crate::{RPC, executable, independent, now, path_str};
use anyhow::{Context, Result, bail, ensure};
use corgi_tasks::{Command, MAX_FRAME_BYTES, MAX_REPORT_BYTES, PROTOCOL_VERSION, Reply, Store};
use hc_proto::Client;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;
use std::cell::RefCell;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

struct Frame(Vec<u8>);

impl Write for Frame {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len() + bytes.len() > MAX_FRAME_BYTES {
            return Err(io::Error::other("managed task frame too large"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut frame = Frame(Vec::new());
    serde_json::to_writer(&mut frame, value)?;
    Ok(frame.0)
}

async fn send(stream: &mut UnixStream, bytes: &[u8]) -> Result<()> {
    stream.write_u32(bytes.len() as u32).await?;
    stream.write_all(bytes).await?;
    Ok(())
}

async fn receive<T: DeserializeOwned>(stream: &mut UnixStream) -> Result<T> {
    let len = stream.read_u32().await? as usize;
    ensure!(
        (1..=MAX_FRAME_BYTES).contains(&len),
        "invalid managed task frame length"
    );
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn health(id: &str) -> Reply {
    Reply::Health {
        version: PROTOCOL_VERSION,
        core_id: id.into(),
    }
}

async fn discover(client: &Client, state: &State) -> Result<UnixStream> {
    // The launch lock avoids a thundering herd on first use. Only the
    // supervisor takes the writer lock for the lifetime of the store.
    let mut launch = None;
    loop {
        match UnixStream::connect(&state.socket).await {
            Ok(stream) => return Ok(stream),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => (),
            Err(e) => return Err(e.into()),
        }
        if launch.is_none()
            && let Some(guard) = lock(&state.tasks.join("start.lock"))?
            && let Some(owner) = lock(&state.tasks.join("owner.lock"))?
        {
            state.check_pin()?;
            launch = Some(guard);
            drop(owner);
            let exe = executable()?;
            let dir = state.tasks.parent().context("missing state root")?;
            let params = independent(&state.core, json!({"corgi.supervisor": state.id}), json!({}))?;
            client
                .run(
                    &[
                        &exe,
                        "task-supervisor",
                        "--state-dir",
                        path_str(dir)?,
                        "--core-id",
                        &state.id,
                    ],
                    params,
                )
                .await?;
        }
        sleep(Duration::from_millis(50)).await;
    }
}

pub(crate) async fn exchange(client: &Client, state: &State, cmd: Command) -> Result<Reply> {
    let stream = timeout(Duration::from_secs(4), discover(client, state))
        .await
        .context("could not start local task supervisor")??;
    request(stream, &state.id, cmd).await
}

async fn request(mut stream: UnixStream, id: &str, cmd: Command) -> Result<Reply> {
    send(&mut stream, &encode(&Command::Health)?).await?;
    let reply: Reply = receive(&mut stream).await?;
    ensure!(reply == health(id), "managed supervisor version or core ID mismatch");
    if cmd == Command::Health {
        return Ok(reply);
    }
    send(&mut stream, &encode(&cmd)?).await?;
    receive(&mut stream).await
}

fn error(e: anyhow::Error) -> Reply {
    let mut message = e.to_string();
    let mut end = message.len().min(MAX_REPORT_BYTES);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    message.truncate(end);
    Reply::Error { message }
}

fn command(store: &mut impl Store, mut cmd: Command) -> Result<Reply> {
    if let Command::Create { root, .. } = &mut cmd {
        ensure!(
            Path::new(root).is_absolute(),
            "expected an absolute local project directory"
        );
        let path = fs::canonicalize(&root).context("cannot resolve project directory")?;
        ensure!(path.is_dir(), "project root must be a directory");
        *root = path_str(&path)?.into();
    }
    store.command(cmd, now())
}

async fn session(
    mut stream: UnixStream,
    id: String,
    store: Rc<RefCell<impl Store>>,
    submitted: Rc<Notify>,
) -> Result<()> {
    if receive::<Command>(&mut stream).await? != Command::Health {
        bail!("health handshake required")
    }
    send(&mut stream, &encode(&health(&id))?).await?;
    let cmd = receive(&mut stream).await?;
    ensure!(cmd != Command::Health, "expected a task command");
    let reply = command(&mut *store.borrow_mut(), cmd).unwrap_or_else(error);
    if matches!(reply, Reply::Saved { .. }) {
        submitted.notify_one();
    }
    let bytes = encode(&reply).or_else(|e| encode(&error(e)))?;
    send(&mut stream, &bytes).await
}

pub(crate) async fn serve(
    state: &State,
    store: Rc<RefCell<impl Store + 'static>>,
    submitted: Rc<Notify>,
) -> Result<()> {
    if let Err(e) = fs::remove_file(&state.socket)
        && e.kind() != ErrorKind::NotFound
    {
        return Err(e.into());
    }
    let listener = UnixListener::bind(&state.socket)?;
    fs::set_permissions(&state.socket, fs::Permissions::from_mode(0o600))?;
    let mut peers = JoinSet::new();
    loop {
        tokio::select! {
            Some(done) = peers.join_next(), if !peers.is_empty() => {done?;},
            accepted = listener.accept(), if peers.len() < 8 => {
                let (stream,_) = accepted?;
                let task = session(stream,state.id.clone(),store.clone(),submitted.clone());
                peers.spawn_local(async move {let _ = timeout(RPC,task).await;});
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mismatched_health_never_receives_the_command() {
        for reply in [
            health("another"),
            Reply::Health {
                version: 0,
                core_id: "selected".into(),
            },
        ] {
            let (client, mut peer) = UnixStream::pair().unwrap();
            let (result, ()) = tokio::join!(request(client, "selected", Command::Projects), async {
                assert_eq!(receive::<Command>(&mut peer).await.unwrap(), Command::Health);
                send(&mut peer, &encode(&reply).unwrap()).await.unwrap();
                assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
            });
            assert!(result.is_err());
        }
    }

    #[tokio::test]
    async fn limits_are_checked_before_reading_the_body() {
        let (mut tx, mut rx) = UnixStream::pair().unwrap();
        tx.write_u32(MAX_FRAME_BYTES as u32 + 1).await.unwrap();
        assert!(receive::<Command>(&mut rx).await.is_err());
        assert!(encode(&"x".repeat(MAX_FRAME_BYTES)).is_err());
        let Reply::Error { message } = error(anyhow::anyhow!("雪".repeat(MAX_REPORT_BYTES))) else {
            panic!()
        };
        assert!(message.len() <= MAX_REPORT_BYTES);
    }
}
