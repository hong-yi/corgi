# Sidebar tokens

The row templates of the sidebar and tree chooser, the tokens they take, and how agents are sorted.

## Templates

Set in `[sidebar]` (see [configuration](configuration.md#sidebar)). The tree chooser (`C-b w`, `C-b s`) uses the same templates as the sidebar.

| Key | Row | Default |
|---|---|---|
| `workspace_row` | A workspace in the tree. | `"{state} {workspace} {home} {branch}"` |
| `window_row` | A window in the tree. | `"{state} {role} {window} {panes}"` |
| `pane_row` | A pane in the tree (windows with more than one pane, unfolded). | `"{state} {role} {summary}"` |
| `agent_row` | A row in the agents list. | `"{state} {role} {summary} {workspace}"` |

Machine rows (once you have other machines) have no template: they show the line's state, the machine's name and what's wrong with it. Repository headings have none either: they show the repository's (or folder's) name, and how many of its agents wait for you (`● 2`); folded, the state rolled up from under it.

## Tokens

| Token | Becomes | `workspace_row` | `window_row` | `pane_row` | `agent_row` |
|---|---|---|---|---|---|
| `{state}` | The status glyph in its colour (rolled up: the most urgent below it), per `ui.indicators`. Nothing when there's no agent, and nothing on an unfolded workspace or window, whose rows below show it instead. | yes | yes | yes | yes |
| `{workspace}` | The workspace's name: yours, else the checkout's or folder's name. Drawn muted in `agent_row`. | yes | yes | yes | yes |
| `{branch}` | The git branch of the workspace's folder. Drawn muted. Left out when the row already goes by it (`main`, `brave-river`). | yes | | | |
| `{home}` | `⌂`, muted, for a workspace in its repository's own checkout (not a worktree); nothing otherwise. | yes | | | |
| `{machine}` | The workspace's machine; nothing on this machine. | yes | yes | yes | |
| `{window}` | `index:name` (`0:zsh`). An unnamed window goes by its pane's `{summary}`; an unnamed split window is just its index (`1`), since its panes' rows say what each is doing. | | yes | yes | yes |
| `{panes}` | A split window's shape and pane count, muted: `◫3` (side by side), `⊟2` (stacked), `⊞4` (both), with ` Z` while a pane is zoomed. Nothing for a one-pane window. | | yes | | |
| `{pane_count}` | A split window's pane count (`3`). Nothing for a one-pane window. | | yes | | |
| `{pane}` | The pane's terminal address (`t7`, `vps/t7`). | | | yes | yes |
| `{agent}` | The agent's name (what it reports, else the program); for a pane without an agent, the pane's name. | | | yes | yes |
| `{summary}` | What the pane's tab says: the name you gave the pane, else what its agent says it's doing (Claude Code's session title), else its name; for a pane without an agent, the pane's name. | | | yes | yes |
| `{role}` | A filled `L` badge for an agent that leads others: started as a [lead](projects.md), or with workers of its own. `↳` for a [worker](agent-status.md#agents-started-by-an-agent). Nothing for any other pane, or for a split window (its panes' rows say it). The badge, the `↳` and the lead's name are in the theme's `lead` colour. | | yes | yes | yes |
| `{title}` | The title the terminal set, as core reports it. | | | yes | yes |
| `{label:KEY}` | The value of label `KEY` on the pane's terminal (see [labels](labels.md)). | | | yes | yes |

A token with no value (an empty column above, a workspace not in git, a label that isn't set, a token corgi doesn't know) vanishes, and the doubled space it leaves is closed up. A `{` without a closing `}` is kept as text.

Workspaces are listed under a heading for their repository (its own checkout and its worktrees), or for their folder outside git. `{workspace}` there is the name as listed under it (see [how a workspace is named](workspaces-and-windows.md#how-a-workspace-is-named)); `agent_row`'s is the whole name.

```toml
[sidebar]
workspace_row = "{state} {workspace} {machine} {branch}"
pane_row = "{state} {agent} {title}"
agent_row = "{state} {summary} · {label:role}"
```

## Agent sorting

`sidebar.agent_sort`:

| Value | Order |
|---|---|
| `"grouped"` (default) | The tree's order: repositories, their workspaces, windows, then panes in the order they were made. |
| `"priority"` | Most urgent first: waiting for you, finished unseen, working, idle, unknown; ties in the tree's order. |

`select-agent N` and `next-agent` always use the tree's order, whatever `agent_sort` says.

With `agents = "split"`, the agents' box is only as tall as its agents need, up to `agents_height`, and isn't there while no agent is running. Agents that don't fit become "+N more". The status states are explained in [agent status](agent-status.md).
