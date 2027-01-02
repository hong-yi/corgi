# Agent status

Where an agent's status comes from, what each state means, and how corgi shows it from pane up to workspace.

## Agents report their own status

A coding agent tells herdr-core what it is doing by printing an OSC 7501 escape sequence to its terminal. Core reads it, stores it on the terminal, and passes it on to every client. corgi shows what core has. It never guesses.

The sequence is a list of `key=value` fields separated by `:`, between `ESC ] 7501 ;` and `ESC \`:

```sh
printf '\033]7501;state=working:app=my-agent\033\\'
```

The fields corgi uses:

| Field | What it is |
|---|---|
| `state` | What the agent is doing: `working`, `blocked`, `error`, `done`, `idle`. |
| `app` | The agent's name, for example `claude-code`. corgi shows it in the Agents list. Without it, corgi uses the name of the program in front. |
| `title` | What it is doing, in a few words, base64-encoded. It appears in the pane's breadcrumbs or tab. |
| `msg` | A longer message, base64-encoded. corgi uses it when there is no `title`, and as a toast's text. |

`state=clear` removes the status.

Whether an agent reports at all depends on the agent and its herdr-core integration. corgi shows any program that sends the sequence, whatever it is.

## The states

| corgi shows | From `state` | Meaning |
|---|---|---|
| **blocked** | `blocked` or `error` | It is waiting for you: a permission, a question, a login, or an error. |
| **working** | `working` | It is busy with a turn. |
| **done** | `done` or `idle`, with a turn you haven't seen | It finished a turn while you were looking elsewhere. |
| **idle** | `done` or `idle`, already seen | It finished, and you have seen the result. |
| **unknown** | unrecognized state or no first report | It reported a state corgi doesn't know, or a labeled Codex worker hasn't reported yet. |

A pane that never reported has no status. It is not listed as an agent, and it gets no dot. Its breadcrumbs row still shows a muted spinner while a command runs in it.

An agent stops counting as soon as the pane's own shell is back in front, even if it never cleared its status (for example, because it was killed). A terminal started as the agent itself (`hc run claude`) keeps its status while the agent runs.

## Done and seen

"Done" means: a turn ended that you haven't looked at.

Core counts each agent's turns. corgi remembers the last turn you saw in the terminal's `herdr.seen` label. When the turn count is higher than `herdr.seen`, the agent is **done**. When you look at it, corgi sets `herdr.seen` to the current turn and the agent becomes **idle**.

You are "looking at" a pane when it's the focused pane of the window on your screen and your terminal window has focus. Looking at a pane also dismisses its toasts.

The label lives on the terminal in core, so every client agrees on it: other corgi clients, and the herdr desktop app, which uses the same `herdr.seen` label. Seeing a result in one marks it seen everywhere.

## In the herdr desktop app

The desktop app shows only terminals that have a place in it, so by default it doesn't list agents you run in corgi, even though core has their status. To show them there, set this in corgi's [config](configuration.md#desktop) and reload it (`C-b R`):

```toml
[desktop]
share = true
```

Each workspace becomes a space and each window a tab, with its panes in it, shells included.

- **Closing a pane, tab or space in the desktop app ends the programs in it.** They close in corgi too.
- The layouts are separate. Moving or renaming something in one app doesn't change the other.
- A terminal has one size. While both apps show a pane, it takes the size of the one you used last. Using corgi (a key, a click, coming back to its window) gives every pane it shows corgi's size again.
- corgi shares each pane once. If you take one off the desktop app's screen without ending it, corgi doesn't put it back.
- Turning `share` off stops sharing new panes. The desktop app keeps those it has.

The other way round, corgi leaves the app's terminals alone by default. To show them in corgi, including those opened from the app on another computer that's connected to this one, set:

```toml
[desktop]
adopt = true
```

Each space becomes a workspace and each tab a window. A new tab in a space that's already in corgi goes to that workspace.

- **Closing one in corgi ends its program**, so it closes in the app too.
- Once in corgi, it's a pane like any other: it stays if you take it off the app's screen, and corgi won't start inside it.
- Terminals running corgi, and those on corgi's other machines, aren't added.
- Turning `adopt` off stops adding new ones. Those already in corgi stay.

To share a single pane with the app instead, leave `share` off and label its terminal: `hc label t7 herdr.space=work`. To add a single terminal to corgi, leave `adopt` off and run `corgi attach t7`.

## Where status shows

- **Breadcrumbs.** At the end of each pane's breadcrumbs row: a spinner while the agent works, a `●` in the state's colour for the others (blocked is red and done green in the default themes). A plain shell at its prompt shows nothing.
- **Tab bar.** Each window's tab has a dot for its most urgent pane.
- **Sidebar, Workspaces.** Each workspace row has a dot for its most urgent window. In the tree, windows and panes get dots too.
- **Sidebar, Needs you.** The agents waiting for you or finished and not yet seen, with what each says it's doing and its workspace; once you've looked at a finished one, it leaves the list. `sidebar.agents_show = "all"` lists every agent instead, under "Agents". `sidebar.agent_sort = "priority"` puts blocked first, then done, working and idle. The default, `"grouped"`, keeps workspace order.
- **Usage segment.** The `agents` segment in the tab bar counts them: `1 waiting · 2 working · 1 done`.
- **Toasts.** When an agent becomes blocked or done in a pane you aren't looking at, a toast appears. Click it to go there. While your terminal window isn't focused, corgi also passes the notice on to your terminal. See [Notifications](notifications.md).

With `ui.indicators = "dots"` (the default), blocked, done and working are all `●` in their own colour, idle is `○` and unknown is `·`. With `"symbols"`, they are `×` blocked, `✓` done, `◐` working, `○` idle and `·` unknown. The colours are the theme's `blocked`, `done`, `working`, `idle` and `unknown`. See [Themes](themes.md).

## Rollup

A window takes the most urgent state of its panes, and a workspace the most urgent of its windows. From most to least urgent:

```
blocked  >  done  >  working  >  idle  >  unknown
```

So a workspace with one agent working and another waiting for you shows as blocked. Done ranks above working: a finished result you haven't seen needs you more than an agent that's still busy.

## Agents started by an agent

An agent can start others through core, for example with `hc run --bg claude "…"`. Those **workers** have no pane, but core records who started them, so corgi lists each one under the pane it came from, in the sidebar's tree, the chooser (`C-b w`) and the agents list. The window opens in the tree when its first worker appears. A worker of a worker is listed under the same pane. Workers are marked `↳`, and an agent that has any has an `L` badge; a shell that started some isn't.

A worker's status differs in one way: it is never **done**. A finished turn is for the agent that started it to look at, so it shows as idle and makes no toast. When a worker is **blocked** it needs you like any other: it is in "Needs you", shows a toast, counts in its window's and workspace's state, and `C-b a` goes to it.

Going to a worker (a click, `Enter`, `C-b a`, its toast) opens it in a popup over the panes. What you type goes to it, and so does [the mouse](mouse.md#popups) if its program uses it. `C-b x` hides the popup and leaves the worker running. To give it a window instead, run `corgi attach <address>`.

**Before the first status**, a Codex worker with a task label appears as **unknown** (`·`). It may be waiting for folder trust even when “Needs you” is empty. Press `C-b w`, expand the lead's window with `→`, select the worker by its task label and press `Enter`. Review the folder and answer the prompt yourself. corgi never approves trust automatically.

Other programs that report no status, such as a build an agent runs in the background, aren't listed.

Core ends an agent's workers when its terminal ends, unless they were started with `--outlive-parent`. Before you close a pane, corgi lists the agents started from it.

## Jump to an agent

| Key (tmux preset) | Command | Goes to |
|---|---|---|
| `C-b a` | `next-agent -n` | an agent that needs you (waiting, or finished unseen), as "Needs you" lists them; press again for the next |
| `C-b A` | `next-agent -d` | an agent that finished unseen |

Both work across workspaces. Other forms you can run at the `C-b :` prompt or bind to keys:

```
next-agent -a        any agent
previous-agent       the previous one waiting for you (-d: finished, -a: any)
select-agent 3       the third agent in the sidebar's order
```

The herdr preset has no agent keys by default. See [Key bindings](keybindings.md).

## Why corgi doesn't read the screen

corgi never works out status from what a pane shows. herdr-core has the same rule. Reading the screen means matching an agent's text and spinners, which change with every release, theme and language, and a wrong match marks an agent as waiting when it isn't. A status the agent reports itself is exact, and it reaches every client the same way.

## Agents that never report

An agent that doesn't send OSC 7501 has no status in corgi. You still see that something runs in its pane: the breadcrumbs row shows a muted spinner while a program is in front.

What you can do:

- Check whether the agent, or herdr-core, has an integration that reports status for it.
- Have the agent's hooks print the sequence. For example, a hook that runs when the agent needs permission writes `\033]7501;state=blocked:app=my-agent\033\\` to the terminal the agent runs in, and one that runs when a turn ends prints `state=done`.
- If the agent sends desktop notifications with OSC 9 or OSC 777, corgi shows those as toasts, but only for panes in the window on your screen: panes in other windows aren't attached, so their notifications don't reach corgi. They don't give the agent a status.

## Codex questions

Codex reports its own status, including `blocked` when it asks permission. When it asks you a question, though, it queues it ("? 2 questions · ⇧← to answer") and keeps working, still reporting `working`, so the pane shows a spinner and "Needs you" stays empty.

`corgi codex-hook` fills that gap. Add it to `~/.codex/hooks.json` for three events:

```json
{
  "hooks": {
    "PreToolUse":       [{ "hooks": [{ "type": "command", "command": "corgi codex-hook", "timeout": 5 }] }],
    "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "corgi codex-hook", "timeout": 5 }] }],
    "Stop":             [{ "hooks": [{ "type": "command", "command": "corgi codex-hook", "timeout": 5 }] }]
  }
}
```

If the file has hooks already, add a group to each event's list. The next time Codex starts it asks you to review the new hooks; trust them, or they don't run.

When Codex asks, the hook reports `blocked` (`kind=question`) with the question as its message, so the pane is red in "Needs you" and a toast shows the question. Each answer you give takes its question off; when none is left, the hook reports `working` again. A new prompt of yours or the turn's end forgets any left, and Codex reports the turn's end itself. A question you skip (`⌃]`) sends Codex nothing the hook sees, so the pane stays blocked until the turn ends.

The hook writes to the terminal Codex runs in, as Codex's own reports do. Outside herdr-core it does nothing, and it never prints or fails, so it can't get in Codex's way.

## Related

- [First session: run an agent](first-session.md#run-an-agent-and-watch-its-status)
- [Pane tabs](pane-tabs.md): where an agent's summary comes from
- [Labels](labels.md)
- [Notifications](notifications.md)
