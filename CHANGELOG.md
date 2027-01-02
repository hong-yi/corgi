# Changelog

All notable changes to corgi. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
see [docs/dev/release.md](docs/dev/release.md) for how entries are written.

## [Unreleased]

## [1.1.3] - 2027-01-02

### Fixed

- The mouse now works in [popups](docs/user/mouse.md#popups), including the one a worker opens in: clicks, drags and the wheel go to its program if it uses the mouse, and otherwise the wheel scrolls the popup's history.
- A right-click on a popup no longer opens the menu of what's behind it. When you close a menu opened beside a popup, the popup has the keys again, not the pane behind it.

## [1.1.2] - 2027-01-02

### Added

- `view-image shot.png` [shows an image](docs/user/images.md) over the window; with no file, the clipboard's image. In a pane on another machine it shows the file there. The pane menu has it too (`C-b m`, then `v`), and `Esc` closes it. It needs chafa or viu installed (`brew install chafa` on macOS), and previews are made of coloured blocks, in every terminal.

### Fixed

- Panes no longer tell programs that they can show images, which made some print images that never appeared. In Ghostty, plain `chafa` still does; use `chafa -f symbols`.

## [1.1.1] - 2027-01-02

### Fixed

- Codex workers now appear under their lead before their first status report, so you can open them to answer a folder trust prompt.

## [1.1.0] - 2027-01-02

### Added

- On Unix, `corgi init` installs the project’s `corgi-lead` skill for [agents you start yourself](docs/user/projects.md#standalone-agents). **New Project** already starts a fully briefed lead. Skip setup and ask for the work once.
- Use `corgi lead status` to check your role and find existing leads, `corgi lead brief` to get instructions for the current Codex or Claude Code session, or `corgi lead start` to launch a separate lead, including from Pi.

## [1.0.0] - 2027-01-02

### Added

- [Pinned GitHub PR reviews](docs/user/reviews.md) let you preview the exact diff and both commit SHAs with `corgi task review preview`, approve sharing with one worker using `dispatch --approve-share TOKEN` and check for stale reviews with `corgi task review check`.
- Starting a local Claude Code or Codex lead generates both the Claude Code plugin and Codex TOML personas from the same built-in Markdown in corgi's state folder. Codex workers look for [project and user overrides](docs/user/projects.md#the-workers-personas) first, preferring TOML at each level.
- [Managed projects](docs/user/projects.md#managed-projects) let you queue requests with `C-b i`, keep drafting and recover unread reports with `C-b I` or `corgi task history`. Fake jobs are the default on macOS and Linux.
- On macOS, choose a real worker and optional planner with `F4`, review with `Ctrl-S` and confirm with `Ctrl-Y`, or use `corgi task dispatch --stdin` with a project, caller, key and worker. [Text turns](docs/user/projects.md#real-providers-on-macos) may incur charges. Sharing a report for follow-up or verification and [applying a worker patch](docs/user/worktrees.md#managed-worker-patches) require separate approvals.
- Dialogs: a folder field (New Workspace, New Window, New Project) lists the folders that match as you type, whatever the case. `↓` and `↑` choose one, `Tab` fills it in and lists what's inside it, and a click fills one in too. `Enter` still takes the folder that's in the field. See [folder fields](docs/user/workspaces-and-windows.md#folder-fields).

### Changed

- Building corgi from source now requires Rust 1.89 or newer.
- `corgi task providers` reports real providers unavailable outside macOS. A matching CLI version reports `login_checked: false`. Login and quota remain unverified.
- A [worker patch lease](docs/user/worktrees.md#managed-worker-patches) blocks removal in corgi's local worktree dialog, even after a manual Git unlock. It does not prevent edits or external deletion. `corgi task worktree --release` retains the files and branch.
- New Claude Code and Codex leads are instructed to resolve [review guidance](docs/user/projects.md#trusted-reviews) from trusted sources and keep agents outside PR checkouts.
- [Back up managed state before upgrading](docs/user/install.md#managed-project-upgrades). The supervisor migrates existing task databases to schema 3 with no automatic downgrade.
- New Codex leads are asked to delegate every work request to visible `hc` workers, run up to four independent tasks in parallel, check results before starting dependent tasks, and answer quick questions and status requests directly. Claude Code still handles quick changes itself. Existing leads keep their original brief.
- Dialogs: while folders are listed, `Tab` fills in the chosen one instead of what the matches start with, the arrows move in the list and not between fields, and `Esc` closes the list before it cancels the dialog. `C-n` and `C-p` still go to the next and previous field.

### Fixed

- The task store now bundles SQLite 3.54.1 to fix [RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html).
- Dialogs: New Window for a workspace on another machine, and a new worktree's Path there, no longer complete to this machine's folders.
- Dialogs: a paste goes into the field you're in, not to the pane behind the dialog, where a shell could run it. The chooser, the key list, menus and the worktrees and machines dialogs ignore a paste instead of passing it to the pane.

## [0.2.14] - 2026-12-30

### Added

- Projects: a lead agent's workers take on personas that come with corgi: scout, fixer, builder, designer, reviewer and shipper. Each has its own rules and limits, and follows your project's rules for commits, tests, merging and releasing. The builder and the designer propose first, and change nothing until you approve. Change one with a file of the same name in the project's `.claude/agents/`, or in `~/.claude/agents/` for all your projects. Leads on another machine work without them. See [agent personas](README.md#agent-personas).

### Changed

- Projects: a lead gives anything that takes more than a few seconds to a worker, or runs it in the background, so that you can always type to it. Leads already running keep their old instructions.

## [0.2.13] - 2026-12-30

### Added

- Pane titles: a lead agent's title starts with a `LEADER` badge. See [pane tabs](docs/user/pane-tabs.md#a-lead-agent).
- Sidebar: a lead agent has a filled `L` badge, and the agents it started are marked `↳`, in a colour of their own (`lead` in `[theme.custom]`), so they're told apart from terminals and agents on their own, in the chooser too. An agent counts as a lead when it was started as one or has started others. If you've set your own `window_row`, `pane_row` or `agent_row`, add `{role}` to see it. See [sidebar tokens](docs/user/sidebar-tokens.md).
- Projects: give a lead agent several pull requests, in one repository or more, and it has each reviewed and tells you which to approve, which need changes and which need your own look. It posts and approves nothing until you say so. See [projects](docs/user/projects.md).
- Projects: a lead chooses the effort for each worker by how hard its task is, and may use a lighter model for simple ones. Tell it which model or effort to use, for one task or from now on, and it uses that. See [projects](docs/user/projects.md#the-workers-model-and-effort).

### Changed

- Projects: a lead reports each task as what you asked, what came of it and what to do now, and keeps that in a file so it isn't lost when the conversation gets long. Its workers are named after their tasks in the sidebar. Leads already running keep their old instructions.

### Fixed

- Panes: an agent's screen no longer gets garbled (each line's end wrapped onto the next) when corgi's window changes size while another program has the focus, for example when a window manager makes room for a new window. The agent wasn't told of the new size until you came back to corgi.

## [0.2.12] - 2026-12-29

### Fixed

- Panes: an agent's screen no longer stays garbled (text wrapped at a narrower width than the pane's) after you leave its window and come straight back while another corgi or the desktop app, on this machine or another, has the pane open at another size. Leaving the window gave the agent that other size for a moment, and a busy agent never noticed, so it didn't draw its screen again.

## [0.2.11] - 2026-12-29

### Added

- Projects: New Workspace can start Claude Code or Codex as a lead, told to split your requests among other agents, check their work and report back, so you talk to one agent (`C-b m` `P`, or `dialog new-project`). See [projects](docs/user/projects.md).
- Agents: an agent that another one started without a pane (`hc run --bg claude "…"` from its pane) is listed in the sidebar and the chooser under the pane that started it. When it's blocked, it's in "Needs you", shows a toast, and `C-b a` goes to it. Going to one opens it in a popup, to watch or answer; `C-b x` hides the popup and leaves it running. Closing a pane says which agents end with it. See [agent status](docs/user/agent-status.md#agents-started-by-an-agent).

## [0.2.10] - 2026-12-29

### Fixed

- Mouse: the wheel and clicks reach the program in a pane after `C-b` with an arrow (select a pane), `C-b C-←` and the other resize keys, or `C-b q`. corgi kept the mouse to itself until you pressed another key, so a panel in Claude Code, for example, couldn't be scrolled or closed with the mouse.
- Keys: the first key typed after `C-b q`'s pane numbers have gone by themselves goes to the pane. It was dropped.

## [0.2.9] - 2026-12-29

### Fixed

- Panes: they fill the window again after it changes size while input is coming in, as when the computer wakes or you come back to a window of another size. corgi could miss the new size, and its panes, with the agent's input box, stayed at the old one.

## [0.2.8] - 2026-12-28

### Added

- Desktop app: `desktop.adopt = true` shows the herdr desktop app's terminals in corgi, including those opened from another machine's app connected to this one: a workspace per space, a window per tab. Off by default, since closing one in corgi ends its program. See [the herdr desktop app](docs/user/agent-status.md#in-the-herdr-desktop-app).

## [0.2.7] - 2026-12-26

### Fixed

- Panes: an agent's screen no longer stays garbled (words split between the two sides of the pane, the input box gone) after its pane was another width for a moment, as when the sidebar is opened and closed again or another corgi or the desktop app shows the pane. A busy agent found its size unchanged and never drew again what had been cut off. Now it's given one row less for a moment on the way back, so it draws its whole screen again.

## [0.2.6] - 2026-12-21

### Fixed

- Panes: an agent in a pane you aren't typing in no longer stops showing its latest output until you select the pane. With two corgis open on the same panes (or the desktop app), the one you weren't using took a terminal's size whenever it laid its panes out again, so the agent drew for that other screen. Now only the corgi in use (its terminal window has focus) gives terminals their size, and using it (a key, a click, coming back to its window) takes back the size of every pane it shows.

## [0.2.5] - 2026-12-20

### Fixed

- Windows: selecting a window no longer shows its panes at the wrong width for a moment before they redraw. A pane's program went to core's default size (200×120) whenever its window wasn't on screen; now it keeps its own size, and so isn't redrawn at all. Windows you haven't opened since starting corgi, and hidden ones after a resize, have their size ready too.

## [0.2.4] - 2026-12-20

### Added

- Desktop app: `desktop.share = true` shows corgi's panes, and so their agents, in the herdr desktop app: a space per workspace, a tab per window. Off by default, since closing one there ends its program.

## [0.2.3] - 2026-12-18

### Added

- Agents: `corgi codex-hook`, a Codex hook that shows Codex's questions in "Needs you". Codex queues a question (`request_user_input_async`), keeps working and keeps reporting `working`, so nothing said it needed you. With the hook it shows as blocked, with the question as its message, until every question is answered. See [Agent status](docs/user/agent-status.md#codex-questions).

## [0.2.2] - 2026-12-18

### Fixed

- Panes: an emoji with a presentation selector (`☁️`, `⚠️`, `⏱️`) no longer leaves stray characters behind. corgi skipped the column after it, so text drifted and old characters stayed on screen until a full redraw, building up over a long agent session. Such emoji now show in their one-column text style, the column the pane gives them.

## [0.2.1] - 2026-12-13

### Added

- Panes: a zoomed pane (`C-b z`) has a strip over it listing every pane in its window, numbered, named and with its agent's state, the one on screen lit. Click one to end the zoom and go to it.

### Fixed

- Panes: `C-b q` numbers a zoomed pane by its place in the window, as the digit that picks it does; it always said `0`.

## [0.2.0] - 2026-12-11

### Removed

- Exposé (`C-b E`, `expose`), added in 0.1.10. `C-b E` is unbound again, and `expose` is an unknown command: a `[[keys.bind]]` entry that runs it is now an error. The tree chooser (`C-b w`) still lists every workspace, window and pane.

### Fixed

- Dependencies: serde 1.0.230, off the yanked 1.0.229.

## [0.1.12] - 2026-12-08

### Changed

- Exposé: the tiles fill the screen. corgi picks the number of columns that shows the most of each pane, one pane gets the whole screen, and a workspace's last row stretches across; before, tiles were pane-shaped and at most half the width, leaving the rest of the screen empty.

## [0.1.11] - 2026-12-08

### Added

- Popups: `display-popup -P` makes a popup you hide and show with the key it's bound to, its program still running while it's hidden, as with a tmux "floating" session. Bind `display-popup -P -E -w 70% -h 70%` to a key for a floating shell.

## [0.1.10] - 2026-12-07

### Added

- Exposé (`C-b E`, `expose`): every pane of every window, in tiles grouped under their workspaces, each showing its screen live. Arrows move between tiles, `Tab` and `1`–`9` jump between workspaces, Enter (or a click) goes to the pane. Panes out of sight are attached only while their tile is on screen, at their own size.

### Fixed

- Dependencies: serde_json 1.0.157, for RUSTSEC-2026-0649 and RUSTSEC-2026-0650.

## [0.1.9] - 2026-12-06

### Changed

- Sidebar: the agents' box lists only the agents that need you, waiting for you or finished and not yet seen, under "Needs you"; one you've looked at leaves it, and working agents show in the tree only. `sidebar.agents_show = "all"` brings back the full list, under "Agents".
- Sidebar: a pane or one-pane window that's only a shell at its prompt is drawn muted. `sidebar.dim_idle_shells = false` turns that off.
- Sidebar: a workspace's branch shows on the current workspace's row only; the chooser (`C-b w`) still shows every branch.
- Sidebar: each box's name is in its top border by default (`sidebar.header = "border"`), two rows fewer per box. `header = "row"` puts it back on a row of its own.
- Keys: `C-b a` goes to the next agent that needs you, waiting or finished unseen, in the order "Needs you" lists them (`next-agent -n`, new); before, it skipped finished ones. `C-b A` still goes through finished ones only, and `next-agent -b` is still the waiting ones alone.
- Tab bar: the agents segment (`1 waiting · 1 working`) is left out while the sidebar is shown in full, which already says how each agent is doing. It's back with the sidebar collapsed or hidden.

## [0.1.8] - 2026-12-06

### Changed

- Sidebar: an agent's state shows once on the way down the tree, on the deepest row that's shown. An unfolded workspace or window no longer repeats its panes' dots; a folded one still rolls them up.
- Sidebar: with `agents = "split"`, the agents' box is only as tall as its agents need (up to `agents_height`), and isn't there while no agent runs, so the tree gets the rest instead of half the sidebar.
- Sidebar: an agent's row says what it's doing, then its workspace, muted. The default `agent_row` is now `"{state} {summary} {workspace}"`; set it to `"{state} {agent} {workspace}:{window}"` for the old rows.
- Tab bar: an unnamed window's tab goes by what its agent says it's doing, as the tree does, instead of the program's name; long names are cut at 24 columns.

### Fixed

- Sidebar: an agent in an unnamed split window is listed with the window's number, not the name of whichever pane in it has focus (`web:1`, not `web:1:bash`). The same goes for the `{window}` token on pane rows.

## [0.1.7] - 2026-12-05

### Fixed

- A connection to core that sends a runaway event line (over 16 MiB, or with no end) is dropped and made again, instead of corgi holding the line in memory and slowing down with every frame of it. The hello reply is capped the same way (1 MiB), and only the last 64 KiB of `hc connect`'s error output is kept for its message.

## [0.1.6] - 2026-12-02

### Fixed

- Pasting an image: its path is quoted whenever it holds anything but plainly safe characters, so a filename with `;`, `|`, `&`, `{}`, `*` and the like stays one argument instead of running as shell syntax once you submit the line.
- Two clients saving the same view file (or a layout backup) at once no longer clash: each save writes its own temporary file, so the file is never left half-written and a save no longer fails on a missing temporary file.

## [0.1.5] - 2026-11-29

### Changed

- Sidebar and tree chooser: a pane row shows what its agent says it's doing (Claude Code's session title) instead of only `claude-code`, and an unnamed window goes by that too, without the agent's spinner. New row token `{summary}`, which the default `pane_row` uses.
- Sidebar and tree chooser: a split window's row no longer repeats its focused pane's title; unless you named it, it shows its number and pane count (`1 ◫3`), and each pane's row below says what that pane is doing.

## [0.1.4] - 2026-11-29

### Added

- Sidebar: workspaces are listed under a heading for their repository, its own checkout (marked `⌂`) and its worktrees side by side, or for their folder outside git. A heading folds, shows how many of its agents wait for you (`● 2`), goes to its workspace on `Enter`, and has a menu (`m`) to make another workspace or a worktree there.
- Sidebar: a split window's row shows its shape and pane count (`◫3` side by side, `⊟2` stacked, `⊞4` both, ` Z` while zoomed). New row tokens `{home}`, `{panes}` and `{pane_count}`; the default `workspace_row` and `window_row` use the first two.
- `rename-branch`: rename a worktree's git branch. Once a worktree's agent says what it's doing, a toast offers once to rename its generated branch after it (`worktree/brave-river-1a2b` → `wt/fix-login-redirect`); `[worktrees] offer_branch_rename = false` turns that off. A pushed branch is never renamed.
- The tree chooser (`C-b w`), 70 columns wide or more, shows each workspace's branch, whether it's a worktree, its agent and state, and how long since that changed.

### Changed

- A worktree workspace is named after what its agent is doing (`corgi-fix-login-redirect`), else its branch, instead of `corgi/<folder>`. Under its repository's heading it shows without the repository's part.
- A window that goes into another git repository than its workspace's moves out into a workspace of its own there. Leaving for a folder outside git doesn't move it.
- In the sidebar and the tree chooser, `←` on a closed or leaf row folds the row it's under and goes to it.
- A shell's title shows without its `user@machine:` part (`me@mac: ~/src/corgi` → `~/src/corgi`) in the tab bar and the tree.
- Splitting a pane opens its window's row in the tree, so the new pane shows.

## [0.1.3] - 2026-11-20

### Changed

- A workspace in a linked git worktree is named after its repository too, as `corgi/feat-login` instead of `feat-login`, in the status line, menus and window title. Under its repository's row in the sidebar and the tree chooser it still shows as `feat-login`. A name you give it still wins.

## [0.1.2] - 2026-11-20

### Added

- The sidebar tree and the tree chooser (`C-b w`) draw guide lines (`├─`, `└─`, `│`) showing which windows and panes belong to which workspace.

### Fixed

- The sidebar highlights the focused pane, not its workspace. When the pane's window or workspace is folded, the highlight goes on that row instead, and the rows above it stay bold.
- A workspace made just after corgi starts could get the same id as the first one, so the two shared a name in the layout and segments that follow the workspace (`on = "workspace"`) kept reading the first one's machine.

## [0.1.1] - 2026-11-18

### Added

- The sidebar's cursor reaches the agents list: `↓` past the tree's last row (or `a`) moves into it, `Enter` goes to the agent, `m` opens its menu.
- `new-workspace -w`: a workspace in a new git worktree of the focused pane's folder, on a branch named with random words, with no dialog. Bind it to `N` to skip the New Workspace dialog.

### Fixed

- Under the herdr preset, windows are numbered from 1, so `prefix 1`–`9` pick the window labelled with that number (tab bar, tree, menus, status, `#I`). `select-window -t` stays 0-based, so existing configs keep working.

## [0.1.0] - 2026-11-17

The first release: everything so far. corgi needs herdr-core 0.1.19 or newer. Builds for Apple Silicon macOS
and Linux (x86_64, arm64) are attached to the release.

### Core connection

- Talks to herdr-core through `hc connect` (which starts core when needed), or a socket with `--socket`; `--session`
  / `HC_SESSION` picks the core session.
- Refuses a core that speaks another protocol generation, is older than 0.1.19, or lacks a method corgi needs,
  and says why. A missing `hc` gives the install command.
- Survives core restarts and updates: corgi reconnects every second, resubscribes, re-reads the layout and
  reattaches its panes. A silent line (45 s without events or heartbeats) is treated as dropped.
- Output is credited back to core only once a pane's emulator has used it, so a flooding program can't grow
  corgi's memory or hold up the other panes.
- `corgi doctor` prints the core's version, features, terminal count and the layout document's state, and finds
  corgi running inside its own panes.

### Panes and terminals

- Each pane is a core terminal drawn by libghostty-vt, the same parser core uses: true colour, wide characters,
  synchronized output, backgrounds painted to the pane's border.
- Keys are encoded for the program's modes (application cursor keys, kitty keyboard protocol, Alt as ESC prefix);
  pastes are bracketed when the program asks.
- Terminals keep running when corgi quits or detaches (`C-b d`); reattaching restores their screens. A pane closes
  when its program exits; after the last one corgi prints `[exited]`.
- `corgi attach <addr>` shows any core terminal (`t7`, `vps/t7`).
- corgi refuses to start inside its own pane (`CORGI_NESTED=1` forces it) and warns on panes running corgi.

### Layout

- Workspaces › windows › panes, stored as the core document `corgi`, shared by every corgi on that core, with
  local backups of the last 20 versions. Labels on each terminal put the layout back after a lost write or a
  conflict.
- tmux keys for windows (`c n p 0-9 , &`), panes (`% " o ; z x { } ! Space`, arrows and `h j k l`), resizing with
  repeat keys, and the presets even-horizontal, even-vertical, main-horizontal, main-vertical and tiled
  (`M-1..5`, `select-layout`).
- New terminals start at their final size.
- A narrow layout for screens of 64 columns or fewer (`ui.narrow_width`): a two-row header and one pane at a time.

### Keys and commands

- A tmux-style command language for bindings, `[[keys.bind]]` and the `:` prompt (history, Tab completion,
  "did you mean"), with tmux aliases.
- Key tables `prefix`, `root`, `resize` and your own (`switch-client -T`); presets `tmux` (default), `herdr` and
  `none`; `keys.unbind`.
- A key-hints panel after the prefix, generated from your bindings (`keys.hints`, `hint_delay`,
  `hints_position`); `C-b ?` lists every binding and runs the one you pick; `C-b q` shows pane numbers.
- Agent navigation: `C-b a` / `C-b A`, `next-agent`, `previous-agent`, `select-agent N`.

### Screen and chrome

- A sidebar with the workspace tree (foldable, shared with the `C-b w` / `C-b s` chooser) and every agent below it;
  focusable with `C-b ←`, resizable by keys or by dragging its edge; `show`, `collapsed` or `hidden`.
- A tab bar (top or bottom, plain or boxed) with a mode badge, window tabs with status dots, and a `+` button.
- Pane boxes, shared dividers or gaps; pane titles as tabs, lines with an activity circle, or breadcrumbs on their
  own row; a configurable inset.
- Seven built-in themes, `auto` light/dark from your terminal's background, and `[theme.custom]` overrides. Themes
  colour corgi's chrome, never your panes.
- A TOML config with a default for every key (`corgi --default-config`), warnings for unknown keys, and live
  reload with `C-b R`.

### Dialogs and menus

- New Workspace (`C-b N`) and New Window (`C-b C`) dialogs: folder completion, machine, first program (shell,
  template or agent), initial layout, and an optional new git worktree.
- Rename dialogs for workspaces, windows and panes; close confirmations that list agents that would end
  (`ui.confirm_close`).
- Action menus from the keyboard (`C-b m`, `m` in the sidebar) or a right-click.

### Agents and notifications

- Agent status from OSC 7501 only: working, waiting, done (unseen, shared through `herdr.seen`), idle, unknown;
  rolled up to windows and workspaces.
- Toasts for agents that need you or finished, and for programs' OSC 9 / OSC 777 notices; passed on to your
  terminal while its window isn't focused (`notifications.host`).

### Usage in the tab bar

- Segments `agents`, `claude`, `codex`, `command`, `clock`, `host` and `system`, placed by priority in the space the
  tabs leave, in full, short or icon form; stale values dimmed.
- Claude Code's own rate limits through `corgi claude-statusline -- <command>`; Codex's from its logs; percent left
  by default (`show`).
- `command`, `host` and `system` can read on the active workspace's machine (`on = "workspace"`).
- `C-b u` shows every segment's details.

### Copy, paste and the mouse

- Copy mode (`C-b [`) with vi motions, search, character, line and block selection; copies go to the paste buffer
  (`C-b ]`) and your clipboard over OSC 52.
- Mouse selection, double and triple click; programs that ask for the mouse get it (Shift keeps it corgi's).
- Images pasted into panes on other machines (`terminal.put`), or on purpose with `C-b C-v`.
- `C-b e` opens a pane's scrollback in `$EDITOR`.

### Popups and custom commands

- `display-popup` terminals over everything, `run-shell` in the background, and commands in new panes or windows,
  all bindable with `[[keys.bind]]`.

### Worktrees and remote machines

- `C-b W` lists the repository's worktrees to open, make or remove; worktree workspaces group under their
  repository, and workspace names follow their first pane's checkout.
- Other core machines: their state in the sidebar and chooser, `C-b M` to connect, add, rename, log in, update or
  forget one, dimmed panes while a line is down, and git facts read on each machine.

### Migration

- `corgi migrate` writes a corgi config from the herdr TUI's: keys on the herdr preset, theme, sidebar, tab bar,
  panes, toasts and more; what has no counterpart is listed.

### Performance

- No wakeups while idle; redraws only for what changed; bounded program runs; incremental log reading; files
  written off the UI thread.

### Fixed

- `C-b a` (`next-agent -b`) goes forwards again: `-b` is the agents waiting for you; only `-p` goes back.
- The herdr preset bound `W` twice; it renames the workspace, as in herdr.
- "Machine down / back" toasts obey `notifications.toasts = false`.
- `source-file <path>` reads that file (and keeps using it); it used to ignore the path.
- `send-keys -l` types its words as text; it used to be ignored.
- `ui.mouse` applies on reload, not only at the next start.
- A worktree made from inside another worktree is filed under the repository's name.
- A popup whose program exits at once says so; a pane whose program exits before it's placed closes.
- Core heartbeats no longer redraw the screen.

### Development

- Cargo workspace (`hc-proto`, `corgi-vt`, `corgi`), pinned Zig 0.16.0 and Ghostty `1e5cdb8`
  (`scripts/pins.env`, `scripts/bootstrap.sh`), `just` recipes, cargo-deny, and CI on Linux and macOS.
- Release builds on a `v*` tag (Apple Silicon macOS, Linux x86_64 and arm64) attached to a GitHub release, and a
  Homebrew formula for hong-yi/homebrew-tap written from them (pushed once the repository is public).
- Integration tests against a real, isolated core, and end-to-end tests driving corgi on a PTY, including core
  restarts, a killed shell, a core stop and start, and a machine whose line drops.

### Licence

- corgi is MIT-licensed; `crates/corgi-vt/build.rs`, derived from herdr-core, stays Apache-2.0.

[Unreleased]: https://github.com/hong-yi/corgi/compare/v1.0.0...HEAD
[1.0.0]: https://github.com/hong-yi/corgi/compare/v0.2.14...v1.0.0
[0.1.3]: https://github.com/hong-yi/corgi/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/hong-yi/corgi/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/hong-yi/corgi/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/hong-yi/corgi/releases/tag/v0.1.0
