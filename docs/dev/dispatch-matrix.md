# Managed dispatch release check

Run from the checkout root on macOS or Linux with Python 3, `hc` on PATH and the [build dependencies](building.md) installed. Use a trusted Corgi build and hc executable. No open project or existing hc server is needed.

## Offline gate

```sh
python3 -B -m unittest discover -s scripts -p 'test_footprint*.py'
cargo build --locked -p corgi-tui --features fixture-providers
python3 -B scripts/dispatch_matrix.py --binary "${CARGO_TARGET_DIR:-target}/debug/corgi"
```

The TUI's `fixture-providers` feature selects the offline adapters and excludes the login launcher. Never ship that build. CI runs these checks on Linux and macOS for pull requests and pushes to `main` and `release-*`. Verify both jobs and cargo-deny on the exact release commit.

Both modes copy the binary into a private directory under `/tmp` so a concurrent rebuild cannot change it between discovery and dispatch. The first `task providers` check uses only synthetic Codex, Claude Code and Pi executables on PATH. Offline, each must leave a fresh probe marker or the run stops before starting hc. This rejects a production build. The fixtures implement the version banners and native response envelopes in [the adapters](../../crates/corgi-adapters). Keep them in sync when supporting another CLI version.

The suite creates an isolated HOME, XDG directories, session, socket and project. It checks the core identity against private state. It uses CLI stdin and reads structured receipts, snapshots and hc terminal metadata. It never sends input to a terminal.

- Ordinary `task submit` stays fake and performs no provider probes.
- Each of the nine ordered lead and worker pairs produces one linked child, the selected providers, matching session IDs, unread reports and labelled hc runners. Fixtures reject prompt text in argv, inherited secrets, model flags and missing tool restrictions.
- A malformed answer and a worker trying to delegate both fail. A private stream marker must stay out of managed state.
- While a planner and worker are held, another request queues and direct work completes. Cancelling selected requests must stop their provider processes while unrelated work continues.
- An independent runner finishes while the verified scratch supervisor is down. Recovery and identical retries must preserve the receipt, attempt and terminal without another provider call.

The offline deadline is two minutes plus cleanup. The harness checks fixture process and home removal, stops its own core and removes the temporary directory. A passing matrix covers the headless dispatch path. TUI draft preservation and authenticated provider compatibility require separate checks.

## Optional local login check

Use a **production build** with the default features and supported local CLI logins. Installed turns currently require macOS. Run this separately, outside CI. It may incur provider charges. The following checks all nine ordered pairs, including Pi.

```sh
cargo build --locked -p corgi-tui
python3 -B scripts/dispatch_matrix.py --live --binary "${CARGO_TARGET_DIR:-target}/debug/corgi"
```

To check only Codex and Claude Code with the same production build, run the following instead.

```sh
python3 -B scripts/dispatch_matrix.py --live --providers codex,claude --binary "${CARGO_TARGET_DIR:-target}/debug/corgi"
```

`--providers` requires `--live` and accepts distinct comma-separated names from `codex,claude,pi`. Each selected provider runs in both roles, including same-provider pairs. The example reports `PASS live 4/4 subset (codex,claude)`. It leaves Pi untested and cannot certify the full matrix. An unavailable selection stops the check without substitution.

`--live` refuses to run when `CI` or `GITHUB_ACTIONS` is set. The production adapter must reject all three private fixtures without leaving any probe markers. Only then does the harness pass the real HOME and append the caller's PATH for [trusted executable lookup](../../crates/corgi-adapters#installed-login). Private entries mask unselected CLIs during discovery. The fixture adapter rejects a multi-directory PATH. XDG directories, the hc session, socket and project stay private. The harness passes no credential variables, reads no login files and accepts no custom prompts or project paths.

Each pair receives the same fixed arithmetic exercise. The lead must plan one task and the worker must return the expected number. A passing run uses two turns per pair, 18 for the full matrix. The harness selects no model. It prints routes and sanitized failures, discarding raw responses. The run stops on failure or after 20 minutes plus cleanup. Check the named provider's installation, login or result compatibility before repeating.
