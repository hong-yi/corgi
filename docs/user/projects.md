# Projects with a lead agent

Work with one agent that hands tasks to others, instead of running several yourself and remembering what each was for.

You talk to the **lead**. It splits what you ask for into tasks, starts other agents (**workers**) on them through herdr-core, checks what they did, and reports to you. The workers have no pane: corgi lists them under the lead, and you can open any of them.

To try queuing requests and keeping a draft while the lead is busy, see [Managed projects](#managed-projects). Managed jobs start in fake mode and have a separate inbox.

## Start one

| How | |
|---|---|
| `C-b m`, then `P` | From the action menu |
| `C-b :` `dialog new-project` | From the command prompt, or bound to a key |
| `C-b N`, then Program | Choose `claude, leading other agents` or `codex, leading other agents` |

The first two open the New Workspace dialog with a lead already chosen. The choice is there for each of `claude` and `codex` on this machine's `PATH`. It works in the New Window dialog too, for a lead in a workspace you have.

**New Project** automatically starts the lead with its full brief. Ask for the work once. You don't need `corgi init` or a separate request to take the lead. On another machine, the agent and `hc` have to be there as well.

## Standalone agents

On Unix, use `corgi init` only for sessions you start independently of New Project. Run these in the project folder:

```sh
corgi init --dry-run
corgi init
```

The first command previews the changes. The second installs the same skill in two places:

- `.agents/skills/corgi-lead/SKILL.md` for Codex and Pi
- `.claude/skills/corgi-lead/SKILL.md` for Claude Code

`corgi init` refuses to overwrite a custom skill at either path. It adds a short, marked hint to `AGENTS.md` and `CLAUDE.md` so the agent can find the skill when it starts. Your global settings stay untouched. corgi doesn't check for leads automatically at startup.

In trusted projects, agents load skills at startup. This is confirmed for Pi. Start the agent in a corgi pane in that folder. Use `$corgi-lead` in Codex, `/corgi-lead` in Claude Code or `/skill:corgi-lead` in Pi. For example, in Codex:

> `$corgi-lead` Lead here. Ask one worker to check the parser and another to check the docs. Tell me where they disagree.

**Already running Codex or Claude Code in a corgi pane?** You can keep the current session without restarting. Ask the agent to check `corgi lead status` and, if it's standalone and no lead is running, read and follow the full output of `corgi lead brief --agent codex` (or `--agent claude` for Claude Code) to lead in place.

Pi can explain the steps or start a separate Codex or Claude Code lead. Pi can't take the lead itself.

### Check or start a lead

Run `corgi lead status` in the project folder to see the current role, terminal ID and live lead IDs for this project, including your own if you're the lead. Linked Git worktrees share the same lead list. Viewing a worker leaves its role unchanged. The JSON omits prompts and command lines. For example:

```json
{"role":"standalone","terminal":"t7","leads":[]}
```

- **Lead here.** `corgi lead brief --agent codex` prints guidance for the current agent. Reading the brief alone leaves a standalone session's role unchanged. The session appears as a lead while it has workers. A standalone agent or an existing lead can read the brief if there's no other lead in the project.
- **Start a separate lead.** `corgi lead start --agent claude` starts an independent lead through `hc` if the project has none. It prints the terminal ID and how to attach. This also works outside corgi, where status reports `outside` when `HC_TERMINAL_ID` is unset.

Never run `start` just for guidance. Use `brief` instead. Both commands accept `--agent codex` or `--agent claude`. Both stop if the caller is a worker or corgi can't determine the role or find out which leads are running.

To attach, open a **separate shell outside corgi**. Terminal IDs are local to one core.

- **Existing lead.** On the default core, run `corgi attach t9`, replacing `t9` with the lead ID. For another core, keep the same selector before `attach`, as in `corgi --session NAME attach t9` or `corgi --socket PATH attach t9`.
- **New lead.** Run the exact attach command printed by `corgi lead start`. Give the lead your request and context because the new session has no conversation history.

To remove the setup, delete the two installed `SKILL.md` files and only the marked corgi hints in `AGENTS.md` and `CLAUDE.md`. Restart the agent to pick up the change.

## Example: review several pull requests

Give the lead the links, from one repository or several related ones:

> Review these: acme/api#12, acme/web#48, acme/docs#7. They belong together. Tell me which I can approve.

It starts a worker for each pull request, checks the problems they find, looks at whether the pull requests fit together, and comes back with what you should do about each:

| Pull request | Outcome | You |
|---|---|---|
| acme/web#48 | Sends `user_id`, but api#12 expects `userId` | Ask for changes |
| acme/api#12 | No problems found; changes how sessions expire | Look at `session.rs:80` first |
| acme/docs#7 | No problems found, checks pass | Approve |

### Trusted reviews

Start in a trusted base checkout with `gh` signed in. The brief asks both leads to resolve reviewer guidance **before** inspecting a change, including on follow-ups. The lead uses the [usual order](#the-workers-personas) with the trusted base as the project, rejects links escaping the source and gives the worker one canonical file or the brief alone. Codex skips worker lookup. Claude launches plain `claude` without `--agent` or `--plugin-dir`. Only the Markdown body or TOML instructions count. Overrides cannot replace the review rules.

The brief keeps agents in the trusted base, treats PR content as data and asks them to verify base and head with the host, inspect by SHA and report the reviewed commit. Running PR code needs your approval for that commit and a sandbox with a separate detached checkout. Posting, approving or merging needs explicit permission and a fresh head check. The agents must follow these instructions themselves.

## The workers' personas

Each worker takes on a persona, a file that says how it works and what it reports:

| Persona | The lead gives it |
|---|---|
| `scout` | A question that takes more than a quick look |
| `fixer` | A bug, or a change that's well described |
| `builder` | A feature or a larger change. It proposes first; the lead shows you the proposal, and it builds once you approve. |
| `designer` | How something looks, reads or is used. It proposes first too. |
| `reviewer` | A pull request, branch, document or design |
| `shipper` | Commit, push, pull request, CI, merge, release: only the steps you asked for |

They follow your project's own rules (`CLAUDE.md`, `AGENTS.md`, `CONTRIBUTING.md`, its docs) for commits, tests, merging and releasing. If the shipper can't find how your project merges or releases, it stops and asks.

When either lead starts locally, corgi automatically generates both a Claude Code plugin and Codex TOML files from its built-in Markdown under `personas/` in the [state folder](files-and-paths.md). It installs nothing and leaves your project and user settings alone.

For ordinary work, **Claude Code** loads the plugin for this session only. It looks for Markdown in the project's `.claude/agents/` first, then in `~/.claude/agents/`, then in the plugin.

For ordinary work, **Codex** starts a separate session for each visible `hc` worker. The lead tells the worker to read the first file that exists in this order.

| Order | Where | File |
|---|---|---|
| 1 | Project | `.codex/agents/<persona>.toml` |
| 2 | Project | `.claude/agents/<persona>.md` |
| 3 | User | `$CODEX_HOME/agents/<persona>.toml` (use `~/.codex/agents/<persona>.toml` if `CODEX_HOME` is unset or empty) |
| 4 | User | `~/.claude/agents/<persona>.md` |
| 5 | corgi's state folder | `personas/codex/agents/<persona>.toml` |

The TOML uses the native Codex subagent format. An `hc` worker reads only `developer_instructions` from it. For Markdown it skips the front matter between the `---` lines and follows the body. Settings in either file can't select the worker's model, set its effort or restrict its tools. The lead chooses the [model and effort](#the-workers-model-and-effort) when starting the worker. Limits in the text are instructions to the agent.

**To override a persona**, use its name in a project or user file. For example, a project's `.claude/agents/reviewer.md` takes precedence over a user's `~/.codex/agents/reviewer.toml` even for Codex. Commit project files so workers in new worktrees have them. You can also add personas under other names. See [the README](../../README.md#agent-personas) for an example.

On another machine, the lead writes the rules into each task because the generated files stay on this machine. If corgi can't refresh the selected lead's files locally, it tells you and starts the lead the same way. A problem with one format leaves the other usable. Leads already running keep their original brief.

## The workers' model and effort

The lead chooses these for each task, and says what it chose:

| | What it chooses |
|---|---|
| Effort | High for the fixer, builder, designer and reviewer, medium for the shipper, low for the scout. Without a persona: low for mechanical work, medium for ordinary changes, high where a mistake is costly. Above high only on request. |
| Model | Your default for that agent. With `claude`, the scout runs on `sonnet`, and the lead may use it for other low-effort work. It asks before using a stronger model than your default. |

What you say comes first, for one task, a kind of task, or all of them:

> Review api#12 with opus at high effort. From now on, use medium for docs, and always my default model.

It writes your choice in its task file for later tasks. Name models and levels as `claude` or `codex` does. A lead's workers are the same agent as the lead: a `claude` lead starts `claude`.

This is for the workers. Change the lead's own as in any session, with `/model` for example.

## What the lead is told

corgi starts Claude Code with `--append-system-prompt` and, when available, `--plugin-dir`. Ordinary Claude workers use the plugin with `--agent`. Codex receives its brief as the first message. Both the Codex lead and its workers use `--no-daemon`. The choice of lead determines who does the work, with or without personas.

- **Codex** answers quick questions and status requests directly. It delegates every work request, even a tiny edit. For a single task it starts one worker. It runs independent tasks in parallel and checks each result before starting work that depends on it. It uses only `hc` workers visible in corgi. It never uses internal subagents or lets workers start more agents.
- **Claude Code** handles work that takes a few seconds itself. It gives anything longer to a worker or runs it in the background so you can always type to it.

Both leads coordinate the work, ask you for clarification when needed and follow these rules.

- Run at most 4 workers at once. Give each worker a [persona](#the-workers-personas) when available.
- Give each worker that edits code its own git worktree and branch, under `worktrees.directory` ([configuration](configuration.md)). A worktree has only what's committed.
- Check a worker's work (the diff, the tests) before reporting it.
- Report each task as what you asked, what came of it, and what you should do now.
- Keep that in a file too, `tasks-<folder>.md` in `worktrees.directory`, so that it isn't lost when the conversation gets long or the lead ends. A later lead in the same folder reads it.
- Review a pull request without changing, commenting on or approving it.
- Not merge, push or remove a worktree unless you ask.

These are instructions to an agent, not limits corgi enforces. The workers' permissions are those your agents have when you start them yourself.

## While it works

- In the sidebar and in `C-b w`, the lead's row has an `L` badge and its workers are listed under it, each marked `↳` and named after its task (`api#12 review`). Panes and agents without either mark are on their own. Go to a worker to see it in a popup; `C-b x` hides it. See [agent status](agent-status.md#agents-started-by-an-agent).
- A worker that's blocked (a permission, a question) is in "Needs you". `C-b a` goes to it, and you answer it there.
- With Claude Code you can go on talking to the lead: it waits for its workers in the background. Codex stays busy while it waits.

## When the lead ends

Quitting the lead leaves a shell in its pane, and its workers go on. Closing the pane ends them: corgi lists them and asks first. The worktrees and branches stay either way; see [worktrees](worktrees.md).

## Managed projects

Ordinary startup neither starts the managed supervisor nor probes or calls providers. Existing jobs can keep running after detach. Managed projects use a local core, separate from interactive leads, their personas and Markdown notes. Linux supports the ordinary app and fake jobs only. Real managed turns require macOS.

### Compose and read

1. In a local workspace press **`C-b i`** for the composer or **`C-b I`** (capital I) for the inbox. Both tmux and herdr presets use your configured prefix (for example, `C-a i` and `C-a I` with `prefix = "C-a"`). Alternatively use **`C-b m`** then `i` or `I`, or run `project-compose` or `project-inbox` at `C-b :`.
2. This starts or finds the supervisor. Press `n` to create a project or select one for this folder and press `Enter` to bind it. Reopen from the same folder.
3. Type a request. `Enter` adds a line. **Fake** is the default. `F2` toggles lead/direct and `F3` cycles complete, hold and approval. `Ctrl-S` submits the simulation. It never executes your text or sends it to a provider or pane.
4. For real assistance, [check setup and sharing below](#real-providers-on-macos) first. Press **`F4`**, choose a worker (`1` Codex, `2` Claude, `3` Pi, `0` return to fake), then a planner (same numbers, `0` direct). **`Ctrl-S`** opens review. Check the destination and text, then **`Ctrl-Y`** confirms. `Esc` backs out. Check the route again on recalled drafts.

**Saved** means the request and event were committed. Keep typing while work runs. One submission per project per client can await a receipt. `Ctrl-P` and `Ctrl-N` browse the last 20 saved submissions, excluding handoffs. `Ctrl-R` retries a pending submission (confirm real sends again). `Ctrl-E` edits a rejection or discards the edits. `Tab` switches views. Inside these views only detach and project navigation work through a Ctrl or Alt prefix. The composer reserves Ctrl-S/R/E/P/N/Y.

Detach with `C-b d` and reopen to recover the draft, cursor and pending submission. For stable draft slots launch separate clients with `CORGI_DRAFT_CLIENT=left corgi` and `CORGI_DRAFT_CLIENT=right corgi`.

Each client polls up to four managed projects at a time for the Agents view. Opening another project can stop updates for an older one, preferring idle projects with saved drafts. Its jobs continue. Reopen the composer or inbox from the same folder to refresh reports and resume polling. If all four views are busy saving or submitting, wait and retry.

In the inbox use ↑/↓ to select, `n` for attention, `PgUp`/`PgDn` for details and `Enter` for a report. `c` copies the open report. Viewing leaves it unread. **`r` marks it read for everyone.** For fake attempts use `a` then `y` to approve, or `l` to release a hold. **`x` then `y` cancels the whole request**, including sibling tasks. Separate follow-ups keep running.

### Real providers on macOS

Use a trusted installation and sign in with the provider's own CLI outside corgi. Use a user-owned home directly under `/Users`. For Claude its name must match the local username. The first executable on PATH and its resolved path must pass ownership and permission checks. Project wrappers can block discovery. These exact CLI versions apply to managed turns only.

| CLI | Setup |
|---|---|
| Codex 0.180.0 | Run `codex login` with default file storage and check `codex login status`. Requires the regular login file and initialized installation ID under `~/.codex`. |
| Claude Code 2.1.358 | Start native `claude` and sign in. `~/.local/bin/claude` must resolve to `~/.local/share/claude/versions/2.1.358`. |
| Pi 1.12.0 | Use `pi auth login <provider>` with the default store under `~/.pi/agent`. Pi chooses a built-in model from available logins. |

Codex and Pi must be in a trusted system or Homebrew bin directory (`/usr/bin`, `/usr/local/bin` or `/opt/homebrew/bin`). They use macOS `sandbox-exec` with read-only login files. Renew expired credentials outside corgi. Claude manages its own login and refresh with **your OS permissions**. Its tool restrictions rely on Claude's flags. Administrative policy and hooks can still apply. Only use it where you trust those settings. No API key variables or custom endpoints are forwarded.

`corgi task providers` explicitly checks installations and version banners without a core or model request. Availability does not establish login, quota or a successful turn. [Adapter checks](../../crates/corgi-adapters/README.md#validation) cover synthetic pairs and individual Codex and Claude arithmetic calls on a Mac. Pi inference remains unverified.

**What you send and pay for.** A real turn uses the CLI's network connection and account and may incur charges. corgi passes fixed role and JSON response instructions plus the following text on stdin in a fresh scratch directory.

- Direct work sends your full request to the worker, including pasted text and line breaks.
- Planning sends your full request to the lead. It may ask a question with no tasks or generate up to four independent tasks. Each task goes automatically to the selected worker provider in a separate turn, with only its generated description. That description can repeat any of your text. Authorize both destinations up front. There is no second approval, recursive planning or automatic synthesis.
- A [follow-up](#follow-up-or-verify) sends one selected report and your new instruction, with the source task number, purpose and handling instructions.

Keep secrets out. corgi adds no repository files, terminal output, conversation history or other drafts. There is no managed tool approval, shell, file editing, native delegation, model selection, steering or session resume. Provider-side retention depends on the service. Reports and child descriptions are limited to 4 KiB each. Missing or incompatible CLIs, login failures, timeouts (5 seconds per probe, 180 seconds per turn), malformed output or worker delegation can fail a task. Inspect its report, correct the cause and use a new key for a new attempt.

### Use the CLI

For a text-only review across repositories, [list open GitHub PRs and approve a pinned diff](reviews.md) for each worker separately.

Use `corgi task --help`. Put `--session NAME` or `--socket PATH` before `task` to select the same local core as the TUI. Commands print one JSON reply on stdout and exit 0 on success, 1 on failure or 2 for invalid arguments. A receipt confirms intake. A queued lead request gets a task when the lead is free. Check completion separately. Replace the example IDs with yours.

```sh
corgi task health
corgi task create --name Shop --root .
corgi task projects
corgi task open --project 1
printf '%s\n' 'Keep the lead busy' | corgi task submit --project 1 --caller demo --key first --fake hold --stdin
printf '%s\n' 'Try approval' | corgi task submit --project 1 --caller demo --key next --direct --fake approval --stdin
corgi task list --project 1
```

`submit` defaults to a fake lead with `--fake complete`. Use attempt IDs for `corgi task release --attempt 1`, `corgi task approve --attempt 2` and `corgi task read --attempt 2`. Use the request ID for `corgi task cancel --request 3`.

**The following commands authorize real calls immediately.** Omit `--lead` for direct work. Real requests require stdin. Use up to 16 KiB of UTF-8. For a lost reply retry with the identical project, caller, key, options and input including trailing newlines. Reusing a key with changed content fails.

```sh
printf '%s\n' 'Shorten this label: Continue to payment' |
  corgi task dispatch --project 1 --caller demo --key label --worker codex --stdin
printf '%s\n' 'Plan two independent translations of Welcome into French and Spanish' |
  corgi task dispatch --project 1 --caller demo --key languages --lead claude --worker codex --stdin
```

### Follow up or verify

Open a successful report (even a fake one), press `f` for follow-up or `v` for verification, choose a real worker and write the instruction. `Ctrl-S` previews the handoff. Scroll through it, then `Ctrl-Y` sends. `Esc` backs out and another `Esc` discards the handoff. Your ordinary draft stays separate.

For CLI use the **task** ID from the same project. Preview locally first.

```sh
printf '%s\n' 'Which claims lack supporting evidence?' |
  corgi task follow-up --project 1 --caller demo --key check --source 4 --worker claude --verify --stdin --preview
```

Check the destination, report and instruction. Only if you agree to share them, repeat the same command replacing `--preview` with **`--approve-handoff`**. Omit `--verify` from both for an ordinary follow-up. The new request pins the successful source attempt. The JSON-quoted report, framing and instruction must fit 16 KiB together. The report itself may quote your text. No original prompt or earlier chain is added. Verification asks a worker to flag unsupported claims and missing checks using this evidence alone. Run actual tests separately.

### History and recovery

One managed core per state directory supports one lead, four worker slots and 64 pending requests per project. Direct and planned tasks share worker slots. Ten attempts can be outstanding across projects. Cancellation requests termination and cannot recall shared data or charges. Blocked, cancelling and **Unknown** attempts retain capacity until resolved. If launch or exit evidence is uncertain, inspect the attempt and core terminal before doing anything again. Recovery avoids automatic relaunch.

Reconnect to the same core and state directory. `list` and the inbox prioritize unread reports among up to 64 finished requests plus pending work. Recover older reports without acknowledging them.

```sh
corgi task history --project 1
corgi task history --project 1 --before 42
corgi task events --project 1 --after 0
```

History returns newest first, up to 64 requests per page. Pass the last request ID as the exclusive `--before` until the page is empty. Pages can be short. Events use a separate cursor, up to 256 changes at a time. Pass the returned cursor to `--after`.

[Local state](files-and-paths.md) retains request text, task descriptions, reports, provider session IDs, events and read status without automatic expiry. Clean completion can remove temporary runner evidence. Unresolved evidence and finished core terminal records can remain. Keep state, backups, CLI output and copied reports private. See [upgrade and rollback limits](install.md#managed-project-upgrades) and [applying a worker patch](worktrees.md#managed-worker-patches).

## Related

- [Agent status](agent-status.md)
- [Worktrees](worktrees.md)
- [Workspaces and windows](workspaces-and-windows.md)
