//! Local Unix task intake. Register the hidden Clap variants in corgi
//! and dispatch them before normal application startup (see README.md).
//! Only an explicit client call discovers or launches the supervisor.

#![cfg(unix)]

mod ipc;
mod provider;
mod receipts;
mod reconcile;
mod runner;
mod scheduler;
mod state;

use anyhow::{Context, Result, ensure};
use corgi_tasks::{Command, Reply, Store};
use hc_proto::{Client, Terminal, Transport};
use serde_json::{Value, json};
use state::State;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tokio::time::timeout;

pub use provider::providers;
pub use runner::{FakeRunnerArgs, ProviderRunnerArgs};

const RPC: Duration = Duration::from_secs(3);

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn path_str(path: &Path) -> Result<&str> {
    path.to_str().context("managed paths must be UTF-8")
}

fn executable() -> Result<String> {
    Ok(path_str(&std::env::current_exe()?)?.into())
}

fn independent(cwd: &Path, labels: Value, env: Value) -> Result<Value> {
    Ok(json!({
        "no_parent":true, "no_notify":true, "outlive_parent":true,
        "keep":false, "rm":false, "wait":false, "cwd":path_str(cwd)?,
        "labels":labels, "env":env
    }))
}

/// Send a single local command. A failed exchange may have committed. Retry
/// a submission with its original caller, key and payload.
pub async fn call(transport: &Transport, state_dir: &Path, cmd: Command) -> Result<Reply> {
    state::check_path(state_dir)?;
    if let Transport::Spawn { program, args, .. } = transport {
        ensure!(
            program.file_name().is_some_and(|p| p == "hc") && args.len() == 1 && args[0] == "connect",
            "managed tasks require a local hc connect transport or Unix socket"
        );
    }
    let client = timeout(RPC, Client::connect(transport))
        .await
        .context("local core hello timed out")??;
    let reply = call_connected(&client, state_dir, cmd).await;
    client.close();
    reply
}

/// Reuse the TUI's local core connection for discovery. Each IPC exchange
/// checks the supervisor against this connection's hello before sending work.
pub async fn call_connected(client: &Client, state_dir: &Path, mut cmd: Command) -> Result<Reply> {
    ensure!(client.is_open(), "local core disconnected");
    if let Command::Create { root, .. } = &mut cmd {
        ensure!(!root.is_empty(), "missing project root");
        *root = path_str(&std::path::absolute(&*root)?)?.into();
    }
    let base = state_dir.to_owned();
    let id = client.hello().core.id.clone();
    let state = tokio::task::spawn_blocking(move || State::new(&base, &id)).await??;
    timeout(Duration::from_secs(8), ipc::exchange(client, &state, cmd))
        .await
        .context("managed task supervisor timed out")?
}

#[derive(Debug, clap::Args)]
pub struct SupervisorArgs {
    #[arg(long)]
    state_dir: PathBuf,
    #[arg(long)]
    core_id: String,
}

impl SupervisorArgs {
    /// Synchronous headless entry point. The factory receives the database
    /// file path under the locked, core-specific directory.
    pub fn run<S: Store + 'static>(&self, open: impl Fn(&Path) -> Result<S>) -> Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        tokio::task::LocalSet::new().block_on(&runtime, async {
            let state = State::new(&self.state_dir, &self.core_id)?;
            let _owner = state.owner()?;
            // Core sets this for the terminal it just started. The supervisor
            // may have a different environment from the original client.
            let socket = PathBuf::from(std::env::var_os("HC_TERMINAL_SOCKET").context("missing core terminal socket")?);
            ensure!(socket.is_absolute(), "expected absolute core terminal socket");
            let transport = Transport::Socket(socket);
            let client = connect(&transport, &state.id).await?;
            let store = Rc::new(RefCell::new(open(&state.core.join("tasks.db"))?));
            let submitted = Rc::new(Notify::new());
            tokio::select! {
                result = ipc::serve(&state,store.clone(),submitted.clone()) => result,
                result = scheduler::run(&state,store,transport,client,&submitted) => result,
            }
        })
    }
}

async fn connect(transport: &Transport, id: &str) -> Result<Client> {
    let client = timeout(RPC, Client::connect(transport)).await??;
    ensure!(client.hello().core.id == id, "core identity changed");
    let address = std::env::var("HC_TERMINAL_ID")?;
    let own: Terminal = timeout(RPC, client.get(&address)).await??;
    ensure!(
        own.is_live() && own.pid == Some(std::process::id().into()),
        "supervisor is outside selected core"
    );
    Ok(client)
}
