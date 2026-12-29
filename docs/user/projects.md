# Projects with a lead agent

Work with one agent that hands tasks to others, instead of running several yourself and remembering what each was for.

You talk to the **lead**. It splits what you ask for into tasks, starts other agents (**workers**) on them through herdr-core, checks what they did, and reports to you. The workers have no pane: corgi lists them under the lead, and you can open any of them.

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

## The workers' model and effort

The lead chooses these for each task, and says what it chose:

| | What it chooses |
|---|---|
| Effort | Low for mechanical work, medium for ordinary changes, high for reviews, hard bugs and anything where a mistake is costly. Never above high. |
| Model | Your default for that agent. A `claude` lead may use `sonnet` for low-effort work. It asks before using a stronger model than your default. |

What you say comes first, for one task, a kind of task, or all of them:

> Review api#12 with opus at high effort. From now on, use medium for docs, and always my default model.

It writes your choice in its task file for later tasks. Name models and levels as `claude` or `codex` does. A lead's workers are the same agent as the lead: a `claude` lead starts `claude`.

This is for the workers. Change the lead's own as in any session, with `/model` for example.

## What the lead is told

corgi starts the agent with a brief: as an addition to Claude Code's system prompt, or as Codex's first message. In short:

- Do small things itself. Use workers for work that splits into independent parts, at most 4 at once.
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

## Related

- [Agent status](agent-status.md)
- [Worktrees](worktrees.md)
- [Workspaces and windows](workspaces-and-windows.md)
