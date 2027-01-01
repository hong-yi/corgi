# corgi-supervisor

Local Unix only. The library has no automatic startup hook. Use the selected
local `hc_proto::Transport` and an absolute `paths::state_dir()` from a bounded background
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

Register the following hidden Clap variants on Unix.

```rust
#[cfg(unix)]
#[command(hide = true)]
TaskSupervisor(corgi_supervisor::SupervisorArgs),
#[cfg(unix)]
#[command(hide = true)]
TaskFakeRunner(corgi_supervisor::FakeRunnerArgs),
#[cfg(unix)]
#[command(hide = true)]
TaskProviderRunner(corgi_supervisor::ProviderRunnerArgs),
```

Dispatch before configuration, logging, a Tokio runtime or the TUI. Supply
`open_store` from the integration crate.

```rust
#[cfg(unix)]
match &cli.command {
    Some(Command::TaskSupervisor(args)) => return args.run(open_store),
    Some(Command::TaskFakeRunner(args)) => return args.run(),
    Some(Command::TaskProviderRunner(args)) => return args.run(),
    _ => {}
}
```

The handlers are synchronous. The supervisor takes
`SupervisorArgs::run<S: corgi_tasks::Store + 'static>(&self, open: impl Fn(&std::path::Path) -> anyhow::Result<S>) -> anyhow::Result<()>`
and both runners expose `run(&self) -> anyhow::Result<()>`. The supervisor opens
`<state-dir>/tasks/<core-id>/tasks.db` under an exclusive lock and serializes
all store operations on its own thread. The factory receives the file path.
The store can be thread-local.

Core starts the current executable directly with these private arguments.

```text
corgi task-supervisor --state-dir <absolute-path> --core-id <32-lowercase-hex>
corgi task-fake-runner --attempt-dir <absolute-path>
corgi task-provider-runner --attempt-dir <absolute-path>
```

The client selects a local `hc connect` transport or Unix socket and checks
the core ID against a versioned Health reply before sending a command. The
supervisor reconnects through the absolute `HC_TERMINAL_SOCKET` supplied by
core and verifies its core ID, `HC_TERMINAL_ID` and PID. Runner launches use
`corgi.project`, `corgi.request`, `corgi.task` and `corgi.attempt` labels with
decimal IDs. New launches also carry a random public `corgi.launch` ID, saved
in the private manifest independently of the runner token. It scopes terminal
lookups when several stores on one core allocate the same attempt number.
Old manifests match only terminals without that label. Fake runners receive
`CORGI_FAKE_TOKEN` and no request text. Neither runner reads terminal input.

Only `Command::Dispatch` requests provider work. The independent runner claims
its private launch with `CORGI_PROVIDER_TOKEN`, probes the selected adapter
and runs one trusted text turn in scratch space. Core also sees
`corgi.provider` and `corgi.role` (planner or worker). Progress is limited
to IDs, role, provider and status. The supervisor validates the receipt
against the reservation and a clean exit before committing any result.
Unconfirmed provider teardown holds the reservation even after cancellation.
See the [adapter limits](../corgi-adapters/README.md) for process group and
credential assumptions.

`providers()` is synchronous, local version discovery for the explicit
`task providers` CLI. It makes no inference request and needs no core.

## Prototype limits

One state root supports one managed core at a time. Unresolved attempts pin
that core across supervisor exits. The store enforces project slots and
fairness. The supervisor caps unresolved reservations at ten across projects,
including blocked, cancelling and unknown attempts. Idle dispatch sleeps
until submission or disconnect. Active dispatch checks one filtered terminal
list per outstanding ID every 500 ms, with a three-second RPC deadline.
Local IPC allows eight simultaneous sessions with a three-second session
deadline and a four-byte big-endian length before each bounded JSON frame.

Reservations stay in preparation until the supervisor commits launch intent
immediately before the core RPC. A crash during preparation fails the attempt
or completes a pending cancellation. Both phases appear as starting in the
inbox. SQLite uses an empty terminal address for preparation and keeps the
legacy NULL for a possible launch with no confirmed address. Missing evidence
after intent leaves the reservation held. Recovery never repeats the RPC.

Private launch, runner, control and outcome records support recovery while
an attempt is unresolved. After committing a matching clean result, the
supervisor confirms the attempt left the active set and removes only its
verified records and empty directory. SQLite retains the history. Conflicting
evidence, unexpected files or a crash after commit can leave private files
behind. Keep finished managed terminal records available across UI attach
and pane cleanup. Recovery checks their exit evidence and the CLI can still
inspect them. There is no startup sweep or idle retry. The trust boundary
is the local Unix user.

`cargo test -p corgi-supervisor` includes a self-hosting test executable with
a scratch core and a file-backed test store. It exercises supervisor and fake
runner recovery without depending on the application or SQLite.
