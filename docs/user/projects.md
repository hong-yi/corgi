# Projects with a lead agent

Work with one agent that hands tasks to others, instead of running several yourself.

You talk to the **lead**. It splits what you ask for into tasks, starts other agents (**workers**) on them through herdr-core, checks what they did, and reports to you. The workers have no pane: corgi lists them under the lead, and you can open any of them.

## Start one

| How | |
|---|---|
| `C-b m`, then `P` | From the action menu |
| `C-b :` `dialog new-project` | From the command prompt, or bound to a key |
| `C-b N`, then Program | Choose `claude, leading other agents` or `codex, leading other agents` |

The first two open the New Workspace dialog with a lead already chosen. The choice is there for each of `claude` and `codex` on this machine's `PATH`. It works in the New Window dialog too, for a lead in a workspace you have.

Then ask for what you want, as you would any agent. On another machine, the agent and `hc` have to be there as well.

## What the lead is told

corgi starts the agent with a brief: as an addition to Claude Code's system prompt, or as Codex's first message. In short:

- Do small things itself. Use workers for work that splits into independent parts, at most 4 at once.
- Give each worker that edits code its own git worktree and branch, under `worktrees.directory` ([configuration](configuration.md)). A worktree has only what's committed.
- Check a worker's work (the diff, the tests) before reporting it.
- Not merge, push or remove a worktree unless you ask.

These are instructions to an agent, not limits corgi enforces. The workers' permissions are those your agents have when you start them yourself.

## While it works

- In the sidebar and in `C-b w`, the lead's row has an `L` badge and its workers are listed under it, each marked `↳`. Panes and agents without either mark are on their own. Go to a worker to see it in a popup; `C-b x` hides it. See [agent status](agent-status.md#agents-started-by-an-agent).
- A worker that's blocked (a permission, a question) is in "Needs you". `C-b a` goes to it, and you answer it there.
- With Claude Code you can go on talking to the lead: it waits for its workers in the background. Codex stays busy while it waits.

## When the lead ends

Quitting the lead leaves a shell in its pane, and its workers go on. Closing the pane ends them: corgi lists them and asks first. The worktrees and branches stay either way; see [worktrees](worktrees.md).

## Related

- [Agent status](agent-status.md)
- [Worktrees](worktrees.md)
- [Workspaces and windows](workspaces-and-windows.md)
