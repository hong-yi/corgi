# Managed text turns

Call `probe(provider)` only on explicit opt-in. It runs `--version` without credentials and checks the whole banner. Run synchronous `run(provider, planner, text, cwd, cancelled)` in the attempt runner, away from project input. It repeats the check. The caller owns the terminal, identity, route, cancellation intent and durable receipt. Keep fake as the default.

Only trusted, one-shot text is supported. The runner must authorize this scope before calling. No repository access, edits, tool approvals, native delegation, resume, steering, Pi RPC or model selection. The supplied project path is unused. Each invocation gets a fresh private scratch cwd and temporary directory. Probes and fixtures also get a private home without login access. Prompts travel over stdin. Output and diagnostics stay private except for validated answers, session IDs and fixed error categories. Limits are 16 KiB input, 1 MiB stdout, 64 KiB stderr, 5 seconds for probes and 180 seconds for turns.

## Installed login

The first executable on PATH must come from a trusted system or Homebrew bin directory or the native Claude launcher in `~/.local/bin` targeting the pinned version. A project shim stops the attempt. The version probe and turn use the same canonical executable. Trust assumes an uncompromised local account, installation, package manager, and system policy.

On macOS the adapter clears the environment, uses a fixed system PATH and runs the CLI under `/usr/bin/sandbox-exec`. The default home must be an owned directory under `/Users`. Corgi checks file metadata only. It never opens the login files, links them into scratch, exports keys, or runs login, refresh or credential-printing commands. Custom config roots, API-key variables and endpoint overrides are ignored. Provider network access is necessary for inference. CLI sandbox settings for model tools are independent of this connection.

| Provider | Native login and limits |
| --- | --- |
| Codex | Private HOME and the default `CODEX_HOME` at `~/.codex`. Only the regular `auth.json` login file and existing `installation_id` are exposed there. The app server requires a read/write open of the latter UUID even on ephemeral turns. It cannot create or replace it. SQLite is directed to scratch. |
| Claude | Default HOME and Keychain service with USER and LOGNAME verified by `/usr/bin/id -un`. The CLI can run the system Keychain helper. Its only readable user data file is `~/.claude/.credentials.json`. Storage writes and refresh locks are denied. `--bare` would disable native authentication. |
| Pi | Private HOME and `PI_CODING_AGENT_DIR=~/.pi/agent`. Only `auth.json` and its sibling lock are exposed there. Pi creates the lock directory even for reads. Custom models, settings, system prompts, extensions and shell credential helpers are unavailable. Pi selects a built-in model from its available logins. |

Login files remain read-only. A stale login may require renewal in the standalone CLI. Do that outside Corgi before retrying. The CLI may attempt its own OAuth refresh, but the adapter cannot persist a replacement token. Linux and other Unix systems fail closed for turns because this implementation lacks equivalent login write protection and helper isolation there. Forwarding raw environment credentials is unsupported. Version probes and isolated fixtures remain available.

See the [Codex auth documentation](https://developers.openai.com/codex/auth/), [Claude credential storage](https://code.claude.com/docs/en/authentication) and [Claude CLI flags](https://code.claude.com/docs/en/cli-reference). The pinned Pi installation includes `docs/providers.md` and `docs/json.md`.

## Launch contract

The following shows argv with shell quoting for readability. `$work` denotes the absolute scratch cwd. Codex reads a static answer schema from `result.json`. Claude and Pi return JSON text inside their native envelopes. No shell interprets these arguments.

```sh
codex --ask-for-approval never exec --json --ephemeral --ignore-user-config --ignore-rules --strict-config \
  --skip-git-repo-check --no-read-memories --no-subagents --web-search disabled --output-schema result.json \
  -c 'default_permissions="text"' -c "permissions.text.filesystem={\"$work\"=\"read\"}" \
  -c permissions.text.network.enabled=false -c 'shell_environment_policy.inherit="none"' \
  -c 'cli_auth_credentials_store="file"' -c 'history.persistence="none"' -c project_doc_max_bytes=0 -c 'mcp_servers={}' \
  -c cloud.skills.enabled=false -c skills.include_instructions=false \
  -c tools.update_plan.enabled=false -c tools.experimental_request_user_input.enabled=false \
  --disable shell_tool --disable unified_exec --disable shell_snapshot --disable view_image \
  --disable image_generation --disable code_mode --disable code_mode_host --disable multi_agent \
  --disable multi_agent_v2 --disable apps --disable plugins --disable hooks --disable memories \
  --disable computer_use --disable browser_use --disable tool_suggest --disable request_permissions_tool \
  --disable sleep_tool --disable daemon_auto_start --disable auth_elicitation -

claude --print --restricted --safe-mode --setting-sources '' --settings '{"disableAllHooks":true}' --tools '' --disallowedTools 'mcp__*' \
  --disable-slash-commands --strict-mcp-config --no-chrome --permission-mode dontAsk \
  --permission-prompts none --no-session-persistence --output-format json

pi --print --mode json --no-session --no-approve --no-tools --no-extensions --no-mcp \
  --no-skills --no-prompt-templates --no-themes --no-context-files --offline
```

| Local CLI | Successful exit must also include |
| --- | --- |
| Codex 0.180.0 | Thread ID, turn start, completed final agent message and turn completion. The CLI can emit one specific disabled Code Mode host notice as an error item before turn start. Other error items fail. |
| Claude Code 2.1.358 | One successful result with a session ID, no permission denials and the answer in `result`. |
| Pi 1.12.0 | Session ID and matching cwd, matching assistant message, turn and agent ends, no retry, then non-aborted settlement. OAuth failure can appear in an assistant message even when exit status is zero. |

## Accepted answers

```json
{"report":"Two independent summaries.","tasks":["Summarize the supplied introduction.","Summarize the supplied conclusion."]}
```

A clarification or worker answer uses `{"report":"Which language should I use?","tasks":[]}`. Workers cannot propose tasks. Each nonblank string is at most 4096 UTF-8 bytes. At most four tasks. Extra answer fields are rejected. The session comes from the CLI envelope and is ephemeral. [Executable fixtures](src/fixtures.rs) show all three envelopes.

Only `Outcome::Cancelled` confirms cancellation. Keep the reservation on `error.is::<corgi_adapters::TerminationUnknown>()`. A false callback means continue. The adapter checks leader reaping, process group disappearance and pipe closure.

All helpers must remain in the launch process group. The adapter cannot contain deliberately detached daemons. Claude administrative policy and managed plugins can still apply. Codex reports `unified_exec` enabled even with its disable flag. Shell tools are disabled separately, the permissions profile grants only scratch reads, and the macOS profile denies forking for Codex and Pi.

## Validation

`cargo test -p corgi-adapters` uses synthetic data. To build or test a separate integration harness with the public API and fake providers, enable the non-default feature.

```sh
cargo build -p corgi-adapters --features fixture-providers
cargo test -p corgi-adapters --features fixture-providers
```

In this build the real login launcher and live tests are excluded. Set the harness process PATH to **one absolute private directory** owned by the caller (mode 0700) with regular, executable, single-link fixtures named `codex`, `claude`, or `pi`. No installed fallback. Use only trusted synthetic scripts. Keep this feature out of production builds, including builds that unify dependency features.

The ignored release checks use local accounts and may incur inference charges. Run one provider at a time, replacing `codex` with `claude` or `pi` as needed.

```sh
CORGI_LIVE_LOGIN=1 cargo test -p corgi-adapters --test live -- --ignored --exact codex
```

On the validation Mac the Codex arithmetic check passed. Claude reported no login with the restricted native helper and read-only fallback file, even with the default HOME and verified account name. Allowing the CLI to read `~/.claude.json` in a status check did not resolve it. Pi reported an expired login and failed refresh. Successful Claude and Pi inference remains unverified under these restrictions. All nine lead/worker pairs are tested with synthetic fixtures.
