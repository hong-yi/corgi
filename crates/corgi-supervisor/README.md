# corgi-supervisor

Local Unix only. The library has no automatic startup hook. Use the selected
local `hc_proto::Transport` and `paths::state_dir()` from a bounded background
client or the headless CLI. Keep the UI event loop free of waits. The async
entry point runs on Tokio with IO and time enabled.

```rust
pub async fn call(
    transport: &hc_proto::Transport,
    state_dir: &std::path::Path,
    cmd: corgi_tasks::Command,
) -> anyhow::Result<corgi_tasks::Reply>
```

Handle both `Reply::Error` and transport errors. A lost reply can follow a
commit. Keep the submission's original caller, key and entire payload for
retry. The client never resends a command automatically.

## Binary integration

Add these two variants to corgi's Clap subcommand enum on Unix.

```rust
#[cfg(unix)]
#[command(hide = true)]
TaskSupervisor(corgi_supervisor::SupervisorArgs),
#[cfg(unix)]
#[command(hide = true)]
TaskFakeRunner(corgi_supervisor::FakeRunnerArgs),
```

Dispatch before configuration, logging, a Tokio runtime or the TUI. Supply
`open_store` from the integration crate.

```rust
#[cfg(unix)]
match &cli.command {
    Some(Command::TaskSupervisor(args)) => return args.run(open_store),
    Some(Command::TaskFakeRunner(args)) => return args.run(),
    _ => {}
}
```

Both handlers are synchronous. Their signatures are
`SupervisorArgs::run<S: corgi_tasks::Store + 'static>(&self, open: impl Fn(&std::path::Path) -> anyhow::Result<S>) -> anyhow::Result<()>`
and `FakeRunnerArgs::run(&self) -> anyhow::Result<()>`. The supervisor opens
`<state-dir>/tasks/<core-id>/tasks.db` under an exclusive lock and serializes
all store operations on its own thread. The factory receives the file path.
The store can be thread-local.

Core starts the current executable directly with these private arguments.

```text
corgi task-supervisor --state-dir <absolute-path> --core-id <32-lowercase-hex>
corgi task-fake-runner --attempt-dir <absolute-path>
```

The client selects a local `hc connect` transport or Unix socket and checks
the core ID against a versioned Health reply before sending a command. The
supervisor reconnects through the absolute `HC_TERMINAL_SOCKET` supplied by
core and verifies its core ID, `HC_TERMINAL_ID` and PID. Runner launches use
`corgi.project`, `corgi.request`, `corgi.task` and `corgi.attempt` labels with
decimal IDs. The environment carries a fresh `CORGI_FAKE_TOKEN`. The runner
reads no request text or terminal input.

## Prototype limits

One state root supports one managed core at a time. Unresolved attempts pin
that core across supervisor exits. The store enforces project slots and
fairness. The supervisor caps unresolved reservations at ten across projects,
including blocked, cancelling and unknown attempts. Idle dispatch sleeps
until submission or disconnect. Active dispatch checks one filtered terminal
list per outstanding ID every 500 ms, with a three-second RPC deadline.
Local IPC allows eight simultaneous sessions with a three-second session
deadline and a four-byte big-endian length before each bounded JSON frame.

Keep the private attempt directories alongside the database. Their launch,
runner, control and outcome records allow recovery after either side of
launch and while the supervisor is down. A missing or conflicting identity
stays unresolved until matching evidence appears. No replay or automatic
cleanup of history is provided. The trust boundary is the local Unix user.

`cargo test -p corgi-supervisor` includes a self-hosting test executable with
a scratch core and a file-backed test store. It exercises both hidden entry
points without depending on the application or SQLite.
