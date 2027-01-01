# Managed dispatch release check

Run from the checkout root on macOS or Linux with Python 3, `hc` on PATH and the [build dependencies](building.md) installed. Use a trusted Corgi build and hc executable. No open project or existing hc server is needed.

## Offline gate

```sh
python3 -B -m unittest discover -s scripts -p 'test_footprint*.py'
cargo build --locked -p corgi-tui --features corgi-adapters/fixture-providers -p corgi-adapters
python3 -B scripts/dispatch_matrix.py --binary "${CARGO_TARGET_DIR:-target}/debug/corgi"
```

Cargo needs both packages selected because the TUI depends on the adapters through the supervisor. The fixture feature is for tests only. Never ship that build. CI runs these checks on Linux and macOS for pull requests and pushes to `main` and `release-*`. Verify both jobs and cargo-deny on the exact release commit.

The harness copies the binary into a private, short directory under `/tmp` so a concurrent rebuild cannot change it between discovery and dispatch. Its PATH contains only synthetic Codex, Claude Code and Pi executables. Each must leave a fresh marker during `task providers` or the run stops before starting hc. The fixtures implement the version banners and native response envelopes in [the adapters](../../crates/corgi-adapters). Keep them in sync when supporting another CLI version.

The suite creates an isolated HOME, XDG directories, session, socket and project. It checks the core identity against private state. It uses CLI stdin and reads structured receipts, snapshots and hc terminal metadata. It never sends input to a terminal.

- Ordinary `task submit` stays fake and performs no provider probes.
- Each of the nine ordered lead and worker pairs produces one linked child, the selected providers, matching session IDs, unread reports and labelled hc runners. Fixtures reject prompt text in argv, inherited secrets, model flags and missing tool restrictions.
- A malformed answer and a worker trying to delegate both fail. A private stream marker must stay out of managed state.
- While a planner and worker are held, another request queues and direct work completes. Cancelling selected requests must stop their provider processes while unrelated work continues.
- An independent runner finishes while the verified scratch supervisor is down. Recovery and identical retries must preserve the receipt, attempt and terminal without another provider call.

The offline deadline is two minutes plus cleanup. The harness checks fixture process and home removal, stops its own core and removes the temporary directory. A passing matrix covers the headless dispatch path. TUI draft preservation and authenticated provider compatibility require separate checks.

## Optional local login check

Use a **production build** with the default features and supported local CLI logins. Run this separately, outside CI. It may incur provider charges.

```sh
cargo build --locked -p corgi-tui
python3 -B scripts/dispatch_matrix.py --live --binary "${CARGO_TARGET_DIR:-target}/debug/corgi"
```

Only `--live` passes the real HOME for the adapters to locate local logins. XDG directories, the session, socket and working directory remain private. The harness passes no credential variables, reads no login files and accepts no custom prompts or project paths. Platform and installation restrictions in the adapters still apply.

Each pair receives the same fixed arithmetic exercise. The lead must plan one task and the worker must return the expected number. A passing run uses 18 turns. No model is selected by the harness. It prints routes and sanitized failures, discarding raw responses. The run stops on failure or after 20 minutes plus cleanup. Check the named provider's installation, login or result compatibility before repeating. CI rejects live mode.
