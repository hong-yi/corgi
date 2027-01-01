# Git worktrees

Make, open and remove git worktrees as workspaces, so each branch gets its own folder, panes and agents.

A git worktree is a second checkout of the same repository, on another branch, in its own folder. corgi makes them with `git worktree add` and opens each one as a workspace. corgi runs git through herdr-core, so all of this works the same for a workspace on another machine: git runs there.

## Make a worktree workspace

Use the New Workspace dialog with its Worktree switch on. Open it in one of these ways:

| How | What it starts with |
|---|---|
| `C-b W`, then `n` | Worktree on, Folder set to the current workspace's folder |
| `C-b :` `dialog new-worktree` | The same |
| `C-b N`, then switch Worktree on | Folder set to the focused pane's folder |

With Worktree on, two more fields appear:

| Field | What it does | Empty means |
|---|---|---|
| Folder | Any folder inside the repository | — |
| Branch | The branch to check out. An existing branch is checked out; a new name is created from the repository's current `HEAD`. | A new branch named like `worktree/brave-river-1a2b` |
| Path | Where the worktree goes | `<worktrees.directory>/<repository>/<branch>` |

The other fields (Name, Machine, Program) work as they do for any workspace. See [workspaces-and-windows.md](workspaces-and-windows.md).

Press Enter. The dialog says `making a worktree on <branch>…` while git runs. When git is done, the workspace opens in the new folder. If git fails, its last error line shows in the dialog and you can fix the fields and try again. Press Esc to close the dialog while you wait: the workspace still opens when git finishes.

### Where worktrees go

```toml
[worktrees]
# <directory>/<repository>/<branch>. ~ is home on the workspace's machine.
directory = "~/.corgi/worktrees"
```

The `<repository>` part is the name of the checkout's top-level folder. The `<branch>` part is the branch as a folder name: lowercase letters and digits, with every other run of characters turned into one `-`. For example, the branch `feat/Login` in `~/src/app` goes to `~/.corgi/worktrees/app/feat-login`.

## The Worktrees dialog

`C-b W` (`choose-worktree`, alias `worktrees`) lists the worktrees of the current workspace's repository. It runs `git worktree list` on the workspace's machine.

Each row shows:

- `●` if the worktree is open as a workspace
- its branch, or `(detached)`
- its path, with your home shown as `~`
- tags: `main` (the repository's own checkout), `changes` (uncommitted changes), `locked`

| Key | What it does |
|---|---|
| `j` `k`, `↑` `↓`, `C-n` `C-p` | Move |
| Enter | Go to its workspace, or open it as a new workspace |
| `n` | Make a new worktree (the dialog above) |
| `d` or Delete | Remove it, after asking |
| Esc, `q`, `C-c`, `C-g` | Close |

If the workspace has no folder, or its folder isn't in a git repository, corgi says so in the status line instead.

## Remove a worktree

Select it in `C-b W` and press `d`. corgi asks first, and warns you when:

- it has uncommitted changes: they will be lost
- it's locked
- it's open as a workspace: that workspace closes too, and the programs in its panes end

When you confirm, corgi closes the workspace (if open), then runs `git worktree remove`. With changes or a lock, it forces the removal. The status line says `removed the worktree at <path>`, or git's reason if it failed.

You can't remove the repository's own checkout (the row tagged `main`).

Removing a worktree doesn't delete its branch.

## How worktree workspaces group

In the sidebar and the tree chooser (`C-b w`), every workspace of a repository is listed under one heading: those in its own checkout (marked `⌂`) and those in its worktrees, as equals.

```
▾ app ● 1
├─▸ ● main ⌂
├─▸ ○ main #2 ⌂
├─▸ ● fix-login-redirect feat/login
└─▸ ○ brave-river
▾ notes
└─▸ ○ notes
```

- A heading folds like any row. It shows how many of its agents wait for you; folded, the state rolled up from everything under it. `Enter` on it goes to its workspace you're in, else its first. Its menu (`m`) makes another workspace there or a worktree of it.
- Workspaces on different machines are never grouped together, even at the same path.
- A folder outside git gets a heading of its own too.
- A window that goes into another repository (it's opened there, or its first pane `cd`s there) moves out into a workspace of its own, under that repository's heading; the status line says so. The workspace's first window stays: the workspace goes by its folder. A window that leaves for a folder outside git stays where it is.

Under the heading, a workspace goes by its short name: in the repository's own checkout, its branch (`main`; a second one at the same place is `main #2`); in a worktree, what its agent is doing, else its branch, as [How a workspace is named](workspaces-and-windows.md#how-a-workspace-is-named) explains. Its whole name (`app-fix-login-redirect`) is in the status line, menus and window title, and a filter matches it. corgi reads the git facts every 10 seconds, and at once when a workspace's folder changes. For workspaces on another machine, it reads them there, while that machine's line is up.

When the chooser is 70 columns wide or more, each workspace's row has columns: its branch, `wt` for a worktree, its agent and state, and how long since its agents last changed state (`now`, `2m`, `1h`; blank until corgi has seen a change). A heading shows its folder.

## Renaming the branch

The New Workspace dialog makes a worktree's branch with random words, `worktree/brave-river-1a2b`. Once its agent says what it's doing (its title has held still for 5 seconds), corgi offers once, in a toast, to rename the branch after it: `wt/fix-login-redirect`. Click the toast to see the name and change it if you like, then rename. The workspace's menu has **rename branch to match its task…** while there's something to rename, and `rename-branch` (see [commands](commands.md#rename-branch)) does it any time.

- It runs `git branch -m` where the worktree is, on its machine. The status line says `renamed the branch to …`, or why not.
- It's refused for a branch that has been pushed (one with an upstream), or when the new name is taken.
- The worktree's folder stays where it is: moving it would pull the folder out from under the programs in its panes.
- The offer comes once per workspace while corgi runs. `[worktrees] offer_branch_rename = false` turns it off.

## Managed worker patches

`corgi task worktree` is a separate, local CLI step after [real assistance](projects.md#real-providers-on-macos). The provider gets no Git access. Supply any necessary file excerpts yourself only if safe to share. Ask a worker to return just an ASCII unified diff with `--- a/file`, `+++ b/file` and complete hunks, without fences or commentary.

Use a successful direct or child worker task within the first 64 history pages. Only one tracked UTF-8 text file up to 1 MiB can change. The report must fit 4 KiB. Use simple filenames without spaces, hidden components or leading dashes. The pinned tree must contain only regular files totaling at most 256 MiB. Symlinks, submodules, sparse checkouts, checkout filters and some Git configurations are unsupported.

From the registered, trusted top-level checkout, check the repository and its Git administration first. Use the canonical root and full lowercase commit you reviewed. Keep corgi state outside any checkout. Replace the example IDs.

```sh
root=$(pwd -P)
base=$(git rev-parse HEAD)
corgi task worktree --project 1 --task 4 --trust-root "$root" --expected-head "$base" --preview
```

Read the exact report, base, branch and destination. Preview creates no checkout and does not guarantee the patch will apply. **Only to authorize that patch**, repeat the command replacing `--preview` with `--approve-report TOKEN` using the returned token. Keep the original root and base. corgi rechecks HEAD, reserves the task in the shared Git directory and applies the patch in a new locked worktree under the state folder's `tasks/`. Uncommitted changes from your original checkout stay there.

Inspect the new diff and test it yourself before integrating. There is no automatic commit, merge, push or rollback. To end the lease repeat with `--release TOKEN` in place of approval. This unlocks and retains the branch and files. Manage cleanup separately with Git. A failed or interrupted operation can leave a reservation or partial checkout. Inspect both before release. Unlocking in Git alone leaves corgi's reservation in place.

## Related

- [workspaces-and-windows.md](workspaces-and-windows.md): the New Workspace dialog
- [remote-machines.md](remote-machines.md): worktrees on another machine
- [navigation.md](navigation.md): the sidebar and tree chooser
- [configuration.md](configuration.md): `[worktrees]`
