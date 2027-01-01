# Projects with a lead agent

Work with one agent that hands tasks to others, instead of running several yourself and remembering what each was for.

You talk to the **lead**. It splits what you ask for into tasks, starts other agents (**workers**) on them through herdr-core, checks what they did, and reports to you. The workers have no pane: corgi lists them under the lead, and you can open any of them.

To try queuing requests and keeping a draft while the lead is busy, see [Managed projects](#managed-projects). This separate local preview uses fake jobs only.

## Start one

| How | |
|---|---|
| `C-b m`, then `P` | From the action menu |
| `C-b :` `dialog new-project` | From the command prompt, or bound to a key |
| `C-b N`, then Program | Choose `claude, leading other agents` or `codex, leading other agents` |

The first two open the New Workspace dialog with a lead already chosen. The choice is there for each of `claude` and `codex` on this machine's `PATH`. It works in the New Window dialog too, for a lead in a workspace you have.

Then ask for what you want, as you would any agent. On another machine, the agent and `hc` have to be there as well.

## Example: review several pull requests

Give the lead the links, from one repository or several related ones:

> Review these: acme/api#12, acme/web#48, acme/docs#7. They belong together. Tell me which I can approve.

It starts a worker for each pull request, checks the problems they find, looks at whether the pull requests fit together, and comes back with what you should do about each:

| Pull request | Outcome | You |
|---|---|---|
| acme/web#48 | Sends `user_id`, but api#12 expects `userId` | Ask for changes |
| acme/api#12 | No problems found; changes how sessions expire | Look at `session.rs:80` first |
| acme/docs#7 | No problems found, checks pass | Approve |

Nothing is posted, approved or merged until you say so ("approve docs#7"). Reviewing uses `gh`, signed in, and a checkout of each repository on the machine.

When you've been away, ask "where are we?" for the same table.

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

**Claude Code** loads the plugin for this session only. It looks for Markdown in the project's `.claude/agents/` first, then in `~/.claude/agents/`, then in the plugin.

**Codex** starts a separate session for each visible `hc` worker. The lead tells the worker to read the first file that exists in this order.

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
| Effort | High for the fixer, builder, designer and reviewer, medium for the shipper, low for the scout. Without a persona: low for mechanical work, medium for ordinary changes, high where a mistake is costly. Never above high. |
| Model | Your default for that agent. With `claude`, the scout runs on `sonnet`, and the lead may use it for other low-effort work. It asks before using a stronger model than your default. |

What you say comes first, for one task, a kind of task, or all of them:

> Review api#12 with opus at high effort. From now on, use medium for docs, and always my default model.

It writes your choice in its task file for later tasks. Name models and levels as `claude` or `codex` does. A lead's workers are the same agent as the lead: a `claude` lead starts `claude`.

This is for the workers. Change the lead's own as in any session, with `/model` for example.

## What the lead is told

corgi adds the brief to Claude Code's system prompt or sends it as Codex's first message. The choice of lead determines who does the work, with or without personas.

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

On local Unix, you can try a project inbox without starting a model. Fake jobs simulate waiting, approval and completion. They never run your request as a command, edit files in your project or send text to a pane. Existing lead sessions and Markdown task files stay separate.

Ordinary startup skips managed projects. In the workspace's folder, press **`C-b i`** (`project-compose`) or **`C-b I`** (`project-inbox`). This starts or finds the local supervisor. Press `n` to create a project, or select one for this folder and press `Enter` to bind it. A bound workspace reopens that project on the next use of either shortcut. If the folder changed, return to the original folder first.

| Where | Keys |
|---|---|
| Composer | `Enter` adds a line. `F2` switches between lead and direct. `F3` cycles through complete, hold and approval. `C-s` submits. |
| Composer history | `C-p` and `C-n` browse saved requests. `C-r` retries a pending submission. `C-e` edits a rejection or discards the edits. |
| Inbox | `↑` and `↓` select a request. `n` jumps to the next item needing attention. `PgUp` and `PgDn` scroll the details. |
| Selected attempt | `a` then `y` approves the displayed action. `l` releases a hold. `r` marks a report read for everyone. `x` then `y` requests cancellation. |
| Either view | `Tab` switches views. `Esc` backs out without approving. `C-b d` detaches and leaves work running. |

You can start another draft immediately after submitting. **Saved** means the request and its event are committed. A queued lead request gets its task when the lead is free. Each client can have one submission awaiting a receipt per project. Reopen the composer after detach to recover the draft, cursor and pending submission. For separate, repeatable draft slots in two terminals, launch with `CORGI_DRAFT_CLIENT=left corgi` and `CORGI_DRAFT_CLIENT=right corgi`. Otherwise corgi takes the first free slot.

### Use the CLI

`corgi task --help` lists the commands. Use the same local core as the TUI, with `--session NAME` or `--socket PATH` before `task` if needed. Commands print one JSON reply on stdout and exit 0 on success, 1 on failure or 2 for invalid arguments. Substitute the numeric project ID returned by `create` for `1` below.

```sh
corgi task health
corgi task create --name Shop --root .
corgi task projects
corgi task open --project 1
corgi task submit --project 1 --caller demo --key first --fake hold "Keep the lead busy"
corgi task submit --project 1 --caller demo --key next "Queue another lead request"
printf 'Review\ncheckout' | corgi task submit --project 1 --caller demo --key review --direct --fake approval --stdin
corgi task list --project 1
corgi task events --project 1 --after 0
```

Use a fresh key for each new submission. If a reply is lost, repeat the same project, caller, key, text (including trailing newlines), route and fake behavior. That returns the first receipt. Changing the payload under the same key gives an error. The default is a lead request with `--fake complete`. `--direct` takes a worker slot independently.

Use the numbers in `list`. For example, `corgi task release --attempt 1` lets a held lead finish. For a blocked attempt, check the reason and action before running `corgi task approve --attempt 2`. After completion, `corgi task read --attempt 2` acknowledges the report. To cancel, use the **request** ID, as in `corgi task cancel --request 3`. A running job keeps its slot until termination is confirmed.

### Preview limits

- One managed core per state directory, one lead and four direct workers per project, ten unresolved attempts across projects. Blocked or uncertain attempts retain capacity. Missing evidence shows as **Unknown** and prevents an automatic relaunch.
- Up to 64 pending requests per project and 16 KiB of UTF-8 per request. The inbox and `list` include pending requests and up to 64 finished requests, prioritizing unread reports. `events` returns up to 256 changes per page. Pass its cursor to `--after` for the next page.
- Requests, reports and runner evidence persist under `tasks/<core-id>/` in the [state folder](files-and-paths.md). Drafts and history live under `project-drafts/`. Keep these private and avoid secrets. History has no automatic cleanup. There are no real providers, remote jobs or managed Git worktrees in this preview.

## Related

- [Agent status](agent-status.md)
- [Worktrees](worktrees.md)
- [Workspaces and windows](workspaces-and-windows.md)
