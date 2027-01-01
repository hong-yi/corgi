# Managed text turns

Call `probe(provider)` only on explicit opt-in. Native discovery outside macOS reports all three providers unavailable before searching PATH. On macOS and in Unix fixture builds, discovery runs only `--version` with a temporary home and checks the whole banner. A successful `task providers` entry includes `available: true`, the version and `login_checked: false`. Login and quota remain unknown.

Run synchronous `run(provider, planner, text, cwd, cancelled)` in the attempt runner, away from project input. It checks the banner once per attempt. The caller owns the terminal, identity, route, cancellation intent and durable receipt. Keep fake as the default.

Only trusted, one-shot text is supported. The runner must authorize this scope before calling. The text-only contract excludes repository access, edits, tool approvals, native delegation, resume, steering, Pi RPC and model selection. The supplied project path is unused. Each invocation gets a fresh private scratch cwd and temporary directory. Probes and fixtures also use scratch for HOME and provider configuration roots. Prompts travel over stdin. Output and diagnostics stay private except for validated answers, session IDs and fixed error categories. Limits are 16 KiB input, 1 MiB stdout, 64 KiB stderr, 5 seconds for probes and 180 seconds for turns.

## Installed login

Installed turns require macOS. Linux and other Unix systems fail closed. The adapter checks ownership and permissions on the first executable's directory and the resolved path. A project shim stops the attempt. The probe and turn use the same canonical path. Trust assumes an uncompromised local account, installation, package manager and system policy. These checks do not authenticate binary contents or prevent replacement by a trusted owner.

The home directory must be owned by the caller under `/Users`. Corgi clears the child environment, uses a fixed system PATH and forwards no API keys, custom config roots or endpoint overrides. Provider network access is necessary for inference.

### Native Claude Code

Only the macOS native installation is supported, including for probes. The first `claude` on PATH must be in `~/.local/bin` and resolve to `~/.local/share/claude/versions/2.1.358`. After verifying the exact banner in scratch, Corgi runs that file directly without `sandbox-exec`. The CLI alone handles its existing login and any refresh. Corgi never inspects Claude login storage, links or copies credentials, or runs authentication commands.

For the turn, Corgi sets only the verified `HOME`, `USER` and `LOGNAME` (the home basename must match `/usr/bin/id -un`), `PATH=/usr/bin:/bin`, `LANG=en_US.UTF-8`, a private `TMPDIR` and the four controls below. The working directory is fresh, empty and outside the project.

| Capability | What the [Claude CLI flags](https://code.claude.com/docs/en/cli-reference) and environment enforce |
| --- | --- |
| Built-in tools and delegation | `--restricted` limits command execution and settings. `--tools ''` removes all built-in tools, including file, shell, agent, web search and fetch tools. `--no-chrome` disables browser integration. |
| Customizations and hooks | `--safe-mode` and empty `--setting-sources` exclude user, project and local customizations, including instructions, plugins and custom agents. `--disable-slash-commands` disables commands and skills. Inline settings set `disableAllHooks` to true. |
| MCP | `--strict-mcp-config` with no servers supplied skips configured servers. `ENABLE_CLAUDEAI_MCP_SERVERS=false` disables Claude.ai connectors. `--disallowedTools 'mcp__*'` denies all MCP tools, including any from built-in servers. |
| Permissions and sessions | `dontAsk` and `--permission-prompts none` deny requests requiring approval. Print mode starts a fresh JSON turn. `--no-session-persistence` disables resumable transcripts. Corgi never resumes a session. |
| Context and traffic | `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` disables auto memory. `CLAUDE_CODE_DISABLE_FILE_MENTIONS=1` prevents expansion of file mentions. `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1` suppresses nonessential traffic. |

These are provider-enforced model restrictions. **Claude runs with the user's OS permissions.** Corgi provides no filesystem, network or subprocess sandbox for Claude and cannot guarantee read-only login storage or zero local writes. [Managed policy and forced plugins](https://code.claude.com/docs/en/debug-your-config) can still apply, including managed hooks. Use this adapter only where the pinned CLI and the administrative configuration are trusted to honor the text-only contract.

### Codex and Pi

Codex and Pi require a trusted system or Homebrew bin directory. Corgi checks login file metadata and runs these CLIs under `/usr/bin/sandbox-exec`.

| Provider | Native login and limits |
| --- | --- |
| Codex | Private HOME and the default `CODEX_HOME` at `~/.codex`. Only the regular `auth.json` login file and existing `installation_id` are exposed there. The app server requires a read/write open of the latter UUID even on ephemeral turns. It cannot create or replace it. SQLite is directed to scratch. |
| Pi | Private HOME and `PI_CODING_AGENT_DIR=~/.pi/agent`. Only `auth.json` and its sibling lock are exposed there. Pi creates the lock directory even for reads. Custom models, settings, system prompts, extensions and shell credential helpers are unavailable. Pi selects a built-in model from its available logins. |

Codex and Pi login files remain read-only. A stale login may require renewal in the standalone CLI. Do that outside Corgi before retrying. The CLI may attempt its own OAuth refresh, but the adapter cannot persist a replacement token.

See the [Codex auth documentation](https://developers.openai.com/codex/auth/). The pinned Pi installation includes `docs/providers.md` and `docs/json.md`.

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

All helpers must remain in the launch process group. The adapter cannot contain deliberately detached daemons. Codex reports `unified_exec` enabled even with its disable flag. Shell tools are disabled separately, the permissions profile grants only scratch reads, and the macOS profile denies forking for Codex and Pi.

## Validation

`cargo test -p corgi-adapters` uses synthetic data. To build or test a separate integration harness with the public API and fake providers, enable the non-default feature.

```sh
cargo build -p corgi-adapters --features fixture-providers
cargo test -p corgi-adapters --features fixture-providers
```

In this build the real login launcher and live tests are excluded. Set the harness process PATH to **one absolute private directory** owned by the caller (mode 0700) with regular, executable, single-link fixtures named `codex`, `claude`, or `pi`. No installed fallback. Use only trusted synthetic scripts. Keep this feature out of production builds, including builds that unify dependency features.

The ignored release checks use local accounts and may incur inference charges. Run one provider at a time. For the Claude arithmetic check, run the following command.

```sh
CORGI_LIVE_LOGIN=1 cargo test -p corgi-adapters --test live -- claude --ignored
```

On the validation Mac, the direct Claude Code 2.1.358 arithmetic check passed with JSON output. This checks the login and response path. It does not exercise prohibited capabilities. The earlier Codex check passed and Pi inference remains unverified after an expired login. All nine lead/worker pairs are tested with synthetic fixtures.
