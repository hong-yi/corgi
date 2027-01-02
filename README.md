# corgi

A tmux-style terminal UI for [herdr-core](https://github.com/herdrdev/herdr-core) (`hc`).
Core keeps the terminals running; corgi arranges them into workspaces, windows and panes, with tmux keys,
a sidebar of your workspaces grouped by repository, and agent status that agents report themselves. Detach,
close the window or lose your ssh connection: the programs keep running in core, and the next `corgi` shows
them again.

```
┌ Workspaces ────────────┐ ┌───────────────────────────────────┐┌──────────────────────────────────┐
│ ▾ web                  │ │  ~ › web                          ││  … › Fixing a bug             ⠴  │
│ └─▾ main ⌂             │ ├───────────────────────────────────┤├──────────────────────────────────┤
│   ├── 0:bash           │ │ $ cargo test                      ││ > Reading src/main.rs            │
│   └─▾ 1 ◫2             │ │    Compiling web v0.1.0           ││ > Editing src/parse.rs           │
│     ├── bash           │ │     Finished `test` profile       ││                                  │
│     └── ● Fixing a bug │ │      Running unittests            ││                                  │
│ ▾ api ● 1              │ │ test result: ok. 42 passed        ││                                  │
│ └─▾ main ⌂             │ │ $                                 ││                                  │
│   └── ● 0:Run the migra│ │                                   ││                                  │
│                        │ │                                   ││                                  │
└────────────────────────┘ │                                   ││                                  │
┌ Needs you ─────────────┐ │                                   ││                                  │
│ ● Run the migrations? a│ │                                   ││                                  │
└────────────────────────┘ └───────────────────────────────────┘└──────────────────────────────────┘
 NORMAL   0:bash-  1:Fixing a bug* ●  +
```

The default look, drawn by corgi itself. The sidebar's tree lists each repository (`web`, `api`) with its
checkout (`⌂`) and any worktrees under it, then their windows and panes; a split window shows its shape and
pane count (`◫2`), and an agent's row says what it's doing. The **Needs you** box lists only the agents waiting
for you or finished and not yet seen: here `api`'s agent is asking a question, and `C-b a` goes to it. Each
pane has a breadcrumbs row (the spinner says the agent is working), and the tab bar has the mode badge and the
windows, an unnamed one going by what its agent is doing. When Claude Code or Codex have data, usage segments
(their limits left) fill the tab bar's free space.

## See it

**Keys, splits and windows.** `C-b` shows every key you can press next; `%` and `"` split, `z` zooms,
`c` makes a window. A zoomed pane has a strip over it listing every pane in the window, numbered and with
their agents' state; click one to go to it.

![corgi: the key hints, splits, zoom and a new window](docs/assets/demos/keys.gif)

**Agents.** An agent says what it's doing (OSC 7501); corgi shows it in the pane's breadcrumbs, the sidebar
and the tab bar. When it needs you, a toast says so wherever you are, and `C-b a` takes you there.

![corgi: an agent working, waiting for you, and finishing](docs/assets/demos/agents.gif)

**Detach and come back.** `C-b d` leaves; the programs keep running in core. Run `corgi` again and they're
where you left them.

![corgi: detaching and coming back to a loop that kept counting](docs/assets/demos/detach.gif)

**The chooser and copy mode.** `C-b w` lists every workspace, window and pane: type to filter, Enter to go.
`C-b [` is copy mode: search, select (here a block, with `C-v`), copy, and paste with `C-b ]`.

![corgi: choosing a workspace, then copying a column of text](docs/assets/demos/choose-and-copy.gif)

The demos are recorded from corgi itself (`just demos`), each on a scratch core and home folder.

**And more.**

- `C-b W`, worktrees: open, make and remove the repository's git worktrees, each a workspace of its own
  ([Worktrees](docs/user/worktrees.md)).
- `C-b m` `P`, projects: talk to one lead agent that starts others, checks their work and reports back; they're
  listed under it, and open in a popup ([Projects](docs/user/projects.md)). Each works as one of six
  [personas](#agent-personas), which you can change.
- `C-b M`, machines: workspaces on other machines that your core reaches over ssh, beside your local ones
  ([Remote machines](docs/user/remote-machines.md)).
- Popups and custom commands: bind any command to a key, run a program in a popup over everything, or keep a
  floating shell you hide and show with one key (`display-popup -P`); see
  [Custom commands](docs/user/custom-commands.md).
- `C-b u`, usage: Claude Code and Codex limits and tokens, with segments in the tab bar
  ([Usage status](docs/user/usage-status.md)).

## Install

On Apple Silicon macOS or Linux (x86_64, arm64), with Homebrew:

```sh
curl -fsSL https://releases.herdr.dev/core/install.sh | sh   # hc, if you don't have it (0.1.19 or newer)
brew install hong-yi/tap/corgi
corgi doctor                                                # checks that corgi reaches core
```

Or download a build from [the releases](https://github.com/hong-yi/corgi/releases), or build from source
(`./scripts/bootstrap.sh && cargo install --path crates/corgi --locked`). See [Install](docs/user/install.md) for
each, the requirements and updating. Windows isn't supported yet.

To upgrade a Homebrew install, run `brew upgrade corgi`, detach and reopen corgi, then run
`corgi doctor`. If you use managed projects, [back up their state first](docs/user/install.md#managed-project-upgrades).

## Quick start

```sh
corgi
```

corgi connects to core (starting it if needed) and opens your shell in a workspace for the current folder.
Then:

```
C-b       show the keys you can press next (Esc cancels)
C-b c     new window
C-b %     split the pane right   (C-b " splits down)
C-b ←→    move between panes
C-b z     zoom the pane (a strip lists them all)
C-b ?     every key, searchable
C-b d     detach: corgi exits, everything keeps running
```

Run `corgi` again to come back. [Your first session](docs/user/first-session.md) walks through it.

## Ask a standalone agent to lead

[New Project](docs/user/projects.md#start-one) (`C-b m`, then `P`) automatically starts a fully briefed
Codex or Claude Code lead. Just ask for the work once. You can skip `corgi init`.

Use `corgi init` only for agents you start yourself. On Unix, run `corgi init --dry-run` in the project folder
to preview the changes, then `corgi init`
to install the `corgi-lead` skill and a short hint in `AGENTS.md` and `CLAUDE.md`.
In trusted projects, agents load skills at startup. In a corgi pane, use `$corgi-lead` in Codex or
`/corgi-lead` in Claude Code. For example, in Codex:

> `$corgi-lead` Lead this session. Have two workers review the API and the CLI separately, then summarize the risks.

Already in a Codex or Claude Code pane? Ask the agent to read and follow the
[lead brief](docs/user/projects.md#check-or-start-a-lead) without restarting.

In Pi, use `/skill:corgi-lead` and ask Pi to start a separate Codex or Claude Code lead. Pi can't lead the session itself.
Give the new lead your request when you attach. It doesn't inherit the original conversation.
See [standalone agents](docs/user/projects.md#standalone-agents) for the commands and how to remove the skill.

## Queue work while you type

Ordinary startup launches no managed supervisor or provider. Open the [managed composer](docs/user/projects.md#managed-projects)
with `C-b i`, press `n` to register the current folder, type a request and press `Ctrl-S`. Start another
draft immediately. Open `C-b I` for queued work and unread reports. The default is a **local simulation**
on macOS and Linux. Try it from a shell with `corgi task create --name Demo --root .`, then use the returned ID.

```sh
printf '%s\n' 'Try the queue' | corgi task submit --project 1 --caller demo --key first --stdin
corgi task list --project 1
```

**Real managed assistance is macOS only and may cost money.** [Sign in separately](docs/user/projects.md#real-providers-on-macos).
Press `F4` to pick a worker and optional planner, then `Ctrl-S` to review and `Ctrl-Y` to send.
The chosen provider gets your text. A planner can send up to four derived tasks to the worker provider.
Use only text you can share with both. corgi adds no project files or interactive tools.
Run `corgi task providers` to check CLI versions. Linux reports real providers unavailable.
On macOS, `login_checked: false` means login and quota are still unknown.

For a [pinned GitHub PR review](docs/user/reviews.md), use `corgi task review preview` to inspect the
base and head SHAs and the exact text. Only `dispatch --approve-share TOKEN` shares that diff with
the chosen worker. Approve each review separately. Check for changes with `corgi task review check`.

[Applying a worker patch](docs/user/worktrees.md#managed-worker-patches) needs separate approval.
The lease blocks removal through corgi’s local worktree dialog. It cannot prevent edits or external
deletion. Releasing it keeps the branch and files. See [CLI examples and follow-ups](docs/user/projects.md#use-the-cli).

## Agent personas

For interactive project work, install and sign in to `codex` or `claude` on your PATH.
Choose **codex, leading other agents** or **claude, leading other agents** in [New Project](docs/user/projects.md)
(`C-b m` `P`). Codex’s first message
asks it to answer quick questions and status requests directly and delegate every work request, even a tiny edit,
to visible `hc` workers. It asks Codex to run independent parts in parallel (up to four workers) and check results
before starting dependent work. Claude Code can handle quick changes itself. Both use the
agent’s normal permissions. The lead brief guides behavior and provides no sandbox.

If a Codex worker pauses before its first status, press `C-b w`, expand the lead’s window with `→`
and press `Enter` on the [worker’s task](docs/user/agent-status.md#agents-started-by-an-agent).
Check the folder before answering any trust prompt. corgi never approves it for you.

A persona tells a worker how to work, what it must avoid and what to report. corgi comes with six.

| Persona | For | Limits |
|---|---|---|
| `scout` | Looking something up: the code, a branch, whether something was released | Changes nothing |
| `fixer` | A bug, with a test, or a change you can describe | Doesn't push |
| `builder` | A feature or a larger change | Proposes first, builds once you approve; doesn't push |
| `designer` | How an interface looks, reads and is used: web, mobile or terminal | Proposes first; doesn't push |
| `reviewer` | A pull request, branch, document or design | Changes and posts nothing |
| `shipper` | Commit, push, pull request, CI, merge, release, the way your project does it | Only the steps you ask for |

When you start either lead locally, corgi automatically writes both a Claude Code plugin and Codex TOML files
from the [built-in Markdown](https://github.com/hong-yi/corgi/tree/main/.claude/agents) to `personas/` in its
[state folder](docs/user/files-and-paths.md). It installs nothing and leaves your settings alone.

**Reviews have [separate instructions](docs/user/projects.md#trusted-reviews).** The lead selects optional
reviewer guidance from trusted sources before inspecting a change. Review agents stay in the trusted base
checkout. Claude reviewers launch without the plugin or `--agent`. The lookup below describes ordinary work.

**To change a persona**, copy its Markdown file to `.claude/agents/` in your project or `~/.claude/agents/` for
all projects. Claude Code checks those folders in that order before using corgi's plugin.

**For Codex**, you can also write a TOML file. Each visible `hc` worker reads the first match in this order.

1. `.codex/agents/<persona>.toml` in the project
2. `.claude/agents/<persona>.md` in the project
3. `$CODEX_HOME/agents/<persona>.toml` (defaults to `~/.codex/agents/<persona>.toml`)
4. `~/.claude/agents/<persona>.md`
5. `personas/codex/agents/<persona>.toml` in corgi's state folder

The worker follows only `developer_instructions` in TOML or the Markdown body after the `---` front matter.
It runs as a separate Codex session. It doesn't load native subagent settings such as model or tool restrictions.
See [Projects](docs/user/projects.md#the-workers-model-and-effort) for how the lead chooses the model and effort.

Keep the same persona name and commit project files so workers in their own worktrees can read them.
The first match replaces the persona file. Mandatory review instructions still apply.
Delete your override to go back. Starting a local lead overwrites edits in corgi's state folder.

For example, put this in `.claude/agents/reviewer.md` to change the reviewer for one project.

```markdown
---
name: reviewer
description: Reviews a change to the shop and gives a verdict. Changes nothing.
tools: Read, Grep, Glob, Bash
---

You review one change. Don't edit, comment, approve, merge or push.

- Read the whole diff, the code around it, and `docs/security.md`.
- Anything that touches payments needs a person's look.

End with your verdict (approve, request changes, or needs a person's look), each problem with its
`file:line`, and what you couldn't check.
```

## Coming from tmux or herdr

- [Coming from tmux](docs/user/coming-from-tmux.md): the keys are tmux's where corgi has the command, and
  `C-b :` takes tmux-style commands (`split-window -h`, `select-layout tiled`, …).
- [Migrating from herdr](docs/user/migrating-from-herdr.md): `keys.preset = "herdr"` gives the old herdr TUI's
  keys, and `corgi migrate` turns your herdr config into a corgi one.

## Documentation

Getting started:

- [Install](docs/user/install.md)
- [Your first session](docs/user/first-session.md)

Concepts:

- [Concepts](docs/user/concepts.md): core and corgi, workspaces, addresses, where the layout lives
- [Agent status](docs/user/agent-status.md): OSC 7501, done vs seen, rollup

Using corgi:

- [Workspaces and windows](docs/user/workspaces-and-windows.md)
- [Panes and layouts](docs/user/panes-and-layouts.md)
- [Navigation](docs/user/navigation.md)
- [Copy mode](docs/user/copy-mode.md)
- [Mouse](docs/user/mouse.md)
- [Remote machines](docs/user/remote-machines.md)
- [View images](docs/user/images.md)
- [Worktrees](docs/user/worktrees.md)
- [Projects with a lead agent](docs/user/projects.md)
- [Notifications](docs/user/notifications.md)
- [Custom commands](docs/user/custom-commands.md)
- [Usage status](docs/user/usage-status.md)
- [Themes](docs/user/themes.md)

Reference:

- [Key bindings](docs/user/keybindings.md)
- [Commands](docs/user/commands.md)
- [Actions](docs/user/actions.md)
- [Configuration](docs/user/configuration.md)
- [Pane tabs](docs/user/pane-tabs.md)
- [Sidebar tokens](docs/user/sidebar-tokens.md)
- [Usage providers](docs/user/usage-providers.md)
- [Command line](docs/user/cli.md)
- [Files and paths](docs/user/files-and-paths.md)
- [Labels](docs/user/labels.md)

Help:

- [Troubleshooting](docs/user/troubleshooting.md)
- [FAQ](docs/user/faq.md)

For people working on corgi: [the plan](docs/PLAN.md), [the docs outline](docs/OUTLINE.md),
[the handoff notes](docs/dev/HANDOFF.md), [the ADRs](docs/dev/adr/) and the [footprint recipe](docs/dev/footprint.md).

What changed: [the changelog](CHANGELOG.md). corgi is licensed under the [MIT License](LICENSE), except
`crates/corgi-vt/build.rs`, which is derived from herdr-core and stays under the
[Apache License 2.0](crates/corgi-vt/LICENSE-APACHE).

## Build

Needs Rust stable (1.89 or newer), libclang (Xcode / Command Line Tools on macOS, `libclang-dev` on Linux),
git, curl and python3.

```sh
./scripts/bootstrap.sh   # pinned Zig -> .tools/zig, Ghostty -> vendor/ghostty (or: just bootstrap)
cargo run                # corgi against your core; C-b shows keys, C-b d detaches
cargo run -- attach t3   # view one core terminal
cargo run -- doctor      # check the herdr-core connection
cargo test --workspace   # core and end-to-end tests need `hc` on PATH (skipped otherwise)
just check               # what CI runs: fmt check, clippy with warnings denied, tests
```

The bootstrap script touches nothing outside the repository. The pins are in `scripts/pins.env`.
`just run <args>` is `cargo run -p corgi-tui -- <args>`.

Tests never touch your own core: each one starts its own core session in a scratch folder under `target/tmp`.

## Repository layout

- `crates/hc-proto`: the herdr-core client protocol
- `crates/corgi-vt`: the pane terminal emulator, over libghostty-vt
- `crates/corgi`: the app
- `docs/user`: the user guide
- `docs/dev`: notes and decisions for people working on corgi
