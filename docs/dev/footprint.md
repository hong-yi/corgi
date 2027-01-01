# User footprint checkpoint

Run on a quiet macOS or Linux host with Python 3, `hc` on PATH, `ps` and either `lsof` (macOS)
or readable `/proc` (Linux). The full baseline comparison is a manual release check outside
`just check`. CI runs the offline footprint tests and a 72-job database probe with fixture providers
to check managed history and receipt cleanup.

```sh
just footprint
just footprint --baseline /path/to/previous/corgi
just footprint --binary /path/to/candidate/corgi --baseline /path/to/previous/corgi --json > footprint.json
just footprint --strict
```

The default builds `corgi-tui` with `cargo build --release --locked` and uses the executable Cargo reports.
See [building](building.md) and the [worktree setup](testing.md#in-a-git-worktree). Passing `--binary`
skips the build. Use release binaries for the same platform. Only the candidate needs managed projects.
Both probes use private temporary homes, state, sockets and local cores. They remove their scratch data
on exit and never purge user history or run real providers.

## Reading the report

- Size is the executable length. Startup measures spawn through NORMAL and a live shell prompt on a
  100×30 PTY. Each binary gets 20 pairs. Cold starts with empty state and no core. Warm reattaches to
  the same core and shell after detach. The probe leaves OS caches alone. Percentiles use nearest rank.
- Each load runs in a fresh session. Both binaries idle with one shell. The candidate also idles in an
  empty project inbox and navigates the inbox at 4 Hz with four **simulated** workers (direct fake holds).
  This exercises redraws and coordination. Real agent compute and memory costs are excluded.
- The table covers the whole session including hc, helpers and shell. Peak RSS is the largest simultaneous
  sum sampled over six seconds at 4 Hz. Shared pages can count twice. CPU is user plus system time over
  wall time, 100% per core. The inventory covers resident processes and can miss transient commands.
- The database probe completes 72 small direct fake jobs in two batches. Growth per job is the change
  from empty to 72 divided by 72. SQLite includes sidecars. Managed adds attempt evidence and other
  corgi state. Total adds hc state. Allocated bytes use `st_blocks × 512`, excluding directory metadata.
- **SQLite history remains unbounded.** The 64-entry inbox window limits visibility only. The probe marks
  one report read, restarts the supervisor and retries the first submission. It checks the original receipt,
  requests, tasks, attempts, ordered events, reports and read flags in schema v2, including jobs outside
  the window. Both batches and the retry must leave zero attempt files and directories.

`--json` writes a single report to stdout. Schema v1 includes binary paths, metrics, limits, deltas,
warnings and the raw `runtime` and `database` results, including per-role usage, final RSS, file groups
and both batches. Progress goes to stderr. Missing baseline values appear as `-` or JSON `null`.

## Private attempt receipts

The supervisor keeps the launch, runner, outcome and optional control files for recovery until it
has a matching clean exit and a committed result. It rechecks the active set, then removes only the
verified private files and their empty directory. This runs once for newly finished attempts, bounded
by the ten outstanding reservations. It never searches old history or retries cleanup while idle.

A crash before commit leaves the receipts available for reconciliation. A crash after commit or an
I/O failure during cleanup can leave redundant files. The supervisor also skips removal on ambiguous
exits, a result superseded by cancellation, unexpected entries, links or changed files. Older receipts
remain in place. Cleanup never changes SQLite, project files or hc terminal history.

Run just the database check against an existing build with
`python3 scripts/footprint_db.py --binary /path/to/corgi --jobs 72`.

## Provisional budgets v1

A value above the limit earns a warning for review. With a baseline, use the lower of the ceiling and
baseline plus the allowance. CPU deltas are percentage points. `--strict` exits 1 on any warning after
printing the report. By default warnings exit 0. Build, measurement and functional failures always exit
nonzero, including a lost job or failed restart. Rerun noisy measurements before drawing conclusions.

| Metric | Ceiling | Allowed increase over baseline |
|---|---:|---:|
| Release executable | 12 MiB | 1 MiB |
| Cold / warm startup, each p50 and p95 | 500 / 150 ms | larger of 25 ms or 25% |
| Ordinary idle, peak RSS / CPU / processes | 64 MiB / 2% / 6 | 8 MiB / 1 point / 0 |
| Inbox idle | 96 MiB / 3% / 7 | — |
| Four simulated workers | 128 MiB / 10% / 11 | — |
| SQLite growth, logical / allocated | 4 / 8 KiB per job | — |
| Managed growth, logical / allocated | 8 / 32 KiB per job | — |
| Total growth, logical / allocated | 16 / 64 KiB per job | — |

These are review thresholds based on one host. They allow for scheduling noise, an extra helper across
platforms and block rounding on small files. Keep ordinary idle free of new resident processes. Revisit
the limits with repeated runs on release platforms and bump `BUDGET_VERSION` in `scripts/footprint.py`
when changing them.

## Debug database check after cleanup, 2027-01-02

The isolated 72-job probe ran on macOS 27.2.1 arm64 with hc 0.1.19, Python 3.15.3 and the
debug build from `18cb3b0` plus this cleanup change. SQLite used schema v2.

| State | Empty → 72 jobs, bytes | Logical / allocated growth, KiB per job |
|---|---:|---:|
| SQLite | 110,592 → 151,552 | 0.56 / 0.89 |
| Managed | 110,592 → 151,552 | 0.56 / 0.89 |
| Including hc | 111,646 → 333,029 | 3.00 / 5.83 |

No receipt files or attempt directories remained at 36 jobs, 72 jobs or after restart and retry.
All 72 reports (1 read, 71 unread), 361 events and the original submission receipt survived. Eight
reports were outside the inbox window. Managed bytes stayed unchanged across restart and retry.

## Historical release comparison before cleanup, 2027-01-02 (`0b74219` plus `6787542`)

The tables show the first `just footprint --binary … --baseline … --json` run on an Apple M4 Pro
with macOS 27.2.1 arm64, hc 0.1.19 and Python 3.15.3. Both release binaries came from the main
checkout. The hashes in parentheses are SHA-256 prefixes.

- Baseline `target/fp-base/release/corgi` from main `65560f6` (`af99248f11eb7db3`).
- Candidate `target/fix/release/corgi` from `0b74219` plus the supervisor terminal address fix on
  `footprint-ids` (`d8435022f2247994`). The fix is tracked separately as `6787542`.
  Without it the history run stalls at 18 jobs.

| Measurement | Baseline | Candidate |
|---|---:|---:|
| Executable, bytes | 7,365,472 | 10,246,384 |
| Cold p50 / p95, ms | 171.248 / 210.798 | 185.803 / 204.473 |
| Warm p50 / p95, ms | 20.315 / 21.085 | 19.924 / 21.031 |
| Ordinary idle, peak MiB / CPU / processes | 35.62 / 0.155% / 5 | 36.20 / 0.128% / 5 |
| Inbox idle | — | 43.77 / 0.281% / 6 |
| Four simulated workers | — | 58.98 / 1.056% / 10 |

**Size exceeded the budget in all three runs.** The executable grew 2.75 MiB (39.1%), above the 1 MiB
allowance. Only the second run also flagged cold p95 (179.927 → 232.847 ms) and `--strict` exited 1.
Cold p95 fell again in the third comparison (198.029 → 176.215 ms). The timing regression did not repeat.

The active session had a TUI, supervisor, four runners, three hc processes and one shell. The six corgi
processes accounted for 30.05 MiB peak RSS and 0.691% CPU.

| State | Empty → 72 jobs, bytes | Logical / allocated growth, KiB per job |
|---|---:|---:|
| SQLite | 106,496 → 151,552 | 0.61 / 0.89 |
| Managed | 106,496 → 189,804 | 1.13 / 12.89 |
| Including hc | 107,549 → 371,536 | 3.58 / 17.83 |

The 216 evidence files alone allocated 12 KiB per job. Restart and retry preserved all 72 reports
(1 read, 71 unread), 361 events and the managed byte count. The inbox showed 64, leaving 8 outside it.
