# Managed text turns

Call `probe(provider)` only on explicit opt-in. It runs `--version` without credentials and checks the whole banner. Run synchronous `run(provider, planner, text, cwd, cancelled)` in the attempt runner, away from project input. It repeats the check. The caller owns the terminal, identity, route, cancellation intent and durable receipt. Keep fake as the default.

Only trusted, one-shot text is supported. The runner must authorize this scope before calling. No repository access, edits, tool approvals, native delegation, resume, steering, Pi RPC or model selection. The supplied project path is unused. Each process gets a fresh private home and scratch cwd. Prompts travel over stdin. Stderr is discarded. Limits are 16 KiB input, 1 MiB stdout, 5 seconds for probes and 180 seconds for turns.

## Launch contract

The following shows argv with shell quoting for readability. `$work` denotes the absolute scratch cwd. Codex reads a static answer schema from `result.json`. Claude and Pi return JSON text inside their native envelopes. No shell interprets these arguments.

```sh
codex --ask-for-approval never exec --json --ephemeral --ignore-user-config --ignore-rules --strict-config \
  --skip-git-repo-check --no-read-memories --no-subagents --web-search disabled --output-schema result.json \
  -c 'default_permissions="text"' -c "permissions.text.filesystem={\"$work\"=\"read\"}" \
  -c permissions.text.network.enabled=false -c 'shell_environment_policy.inherit="none"' \
  -c 'history.persistence="none"' -c project_doc_max_bytes=0 -c 'mcp_servers={}' \
  -c cloud.skills.enabled=false -c skills.include_instructions=false \
  -c tools.update_plan.enabled=false -c tools.experimental_request_user_input.enabled=false \
  --disable shell_tool --disable unified_exec --disable shell_snapshot --disable view_image \
  --disable image_generation --disable code_mode --disable code_mode_host --disable multi_agent \
  --disable multi_agent_v2 --disable apps --disable plugins --disable hooks --disable memories \
  --disable computer_use --disable browser_use --disable tool_suggest --disable request_permissions_tool \
  --disable sleep_tool --disable daemon_auto_start --disable auth_elicitation -

claude --print --bare --safe-mode --setting-sources '' --settings '{"disableAllHooks":true}' --tools '' \
  --disable-slash-commands --strict-mcp-config --no-chrome --permission-mode dontAsk \
  --permission-prompts none --no-session-persistence --output-format json

pi --print --mode json --no-session --no-approve --no-tools --no-extensions --no-mcp \
  --no-skills --no-prompt-templates --no-themes --no-context-files --offline
```

| Local CLI | Credential passed on turns | Successful exit must also include |
| --- | --- | --- |
| Codex 0.180.0 | `CODEX_API_KEY`, falling back to `OPENAI_API_KEY` as `CODEX_API_KEY` | `thread.started.thread_id`, turn start, completed final agent message and `turn.completed` |
| Claude Code 2.1.358 | `ANTHROPIC_API_KEY` | One successful `result` with `session_id`, no permission denials and JSON in `result` |
| Pi 1.12.0 | One of `OPENAI_API_KEY` or `ANTHROPIC_API_KEY`. Both set is ambiguous and rejected | `session.id` and matching cwd, matching assistant message, turn and agent ends, no retry, then non-aborted `agent_settled` |

## Accepted answers

```json
{"report":"Two independent summaries.","tasks":["Summarize the supplied introduction.","Summarize the supplied conclusion."]}
```

A clarification or worker answer uses `{"report":"Which language should I use?","tasks":[]}`. Workers cannot propose tasks. Each nonblank string is at most 4096 UTF-8 bytes. At most four tasks. Extra answer fields are rejected. The session comes from the CLI envelope and is ephemeral. [Executable fixtures](tests/fixtures.rs) show all three envelopes.

Only `Outcome::Cancelled` confirms cancellation. Keep the reservation on `error.is::<corgi_adapters::TerminationUnknown>()`. A false callback means continue. The adapter checks leader reaping, process group disappearance and pipe closure.

These checks assume trusted local binaries and system policy, with all helpers staying in the launch group. There is no OS jail for the CLI or containment of deliberately detached daemons. Claude administrative policy and managed plugins can still apply. Codex reports `unified_exec` enabled even with its disable flag, so shell tools are disabled separately and the permissions profile grants only scratch reads. Local help, configuration parsing and synthetic fixtures have been checked. Authenticated provider behavior and cross-provider dispatch still need opt-in validation.
