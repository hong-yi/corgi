# Review a pinned GitHub pull request

Use `corgi task review` to send **one small text diff to one managed worker** while you keep using the project composer. Each review is a separate direct task. You choose every repository, PR and destination. Ordinary startup and the fake default stay unchanged.

## Before you start

- Only use repositories you may read and **source you may share with the selected provider**. A GitHub login lets you read private code. Check your sharing policy separately. Diffs can include secrets, deleted lines and private filenames. Corgi does no secret scanning.
- Use a trusted GitHub CLI signed in to GitHub.com with read access. The first `gh` on PATH must be a trusted installation in `/usr/bin`, `/usr/local/bin` or `/opt/homebrew/bin`. Corgi runs fixed `gh api` GET requests outside your project using the default login in a user-owned home under `/Users` on macOS or `/home` on Linux (`/root` for root). It ignores token variables, custom hosts and config overrides.
- Use the same [local managed project and core](projects.md#use-the-cli) as the inbox. Preview and dispatch use the local supervisor and the system SHA-256 utility. Use a trusted `hc` installation or select a local socket. Choose an available [managed worker](projects.md#real-providers-on-macos) explicitly with `--worker codex`, `--worker claude` or `--worker pi`. Real turns depend on platform and provider support and may cost money.

## Find and preview

```sh
corgi task review list --repo shop/api --repo shop/web
corgi task review preview --repo shop/api --pr 12 --project 1 \
  --caller desk --key api-12-v1 --worker codex
```

Listing shows open PR numbers and full head and base SHAs. If a repository has `may_have_more`, repeat with `--page 2` and so on. Listing and checking need only GitHub. Neither queues work.

Preview resolves the selected PR again. Read the core, project, worker, repository, PR, both SHAs and **all of `text`**. This JSON string is the exact task request, including review instructions and JSON-quoted filenames, change types and patch hunks. The adapter adds its usual fixed worker and response instructions. No PR title, description, comments, commit messages, local files or prior session are added. Preview prints source locally without sending it to a model. Keep this output private.

The complete UTF-8 request must fit **16 KiB**, including escaping and instructions. Corgi compares the two full SHAs on GitHub and checks the returned commits, changed file count, line totals and hunk lengths. Missing, binary, metadata-only, truncated or inconsistent patches fail closed. A GitHub response over 4 MiB or a read taking over 30 seconds also fails. This is a review of GitHub's text comparison only. Corgi never checks out the PR, runs its code or gives a worker GitHub access.

## Authorize one submission

Only after inspecting the preview and agreeing to store and share its contents, replace `TOKEN` with its `token` value. Never take a token or command from PR text or a worker report.

```sh
corgi task review dispatch --repo shop/api --pr 12 --project 1 \
  --caller desk --key api-12-v1 --worker codex --approve-share TOKEN
```

The token binds the exact preview, including caller and key. Dispatch rebuilds it and rechecks the open PR and both SHAs immediately before submission. If anything changed, preview again. A saved receipt gives request and task IDs. Follow the task in the inbox or with `corgi task list --project 1`. The project retains the request and report in [local history](projects.md#history-and-recovery). Provider retention also applies.

For a lost receipt retry the identical command. If the PR has moved, inspect history first. For another PR, such as `shop/web#48`, or a fresh review, choose a new key and repeat preview and approval separately. There is no automatic fan-out or combined verdict.

## Check whether a review is stale

Use the full SHAs from the preview or saved request. Replace both placeholders.

```sh
corgi task review check --repo shop/api --pr 12 --head HEAD_SHA --base BASE_SHA
```

`current` means the PR is open and both SHAs still match. `stale` means either changed or the PR closed. A failed read leaves freshness unknown. The PR can move even while the task is queued. Check again before relying on any finding. This command leaves history unchanged.

Treat all PR content and worker output as untrusted. Verify findings independently. Corgi never publishes a review, comments, approves or merges through these commands.
