#!/usr/bin/env python3
"""Measure managed history with python3 scripts/footprint_db.py --binary PATH [--jobs 72].

JSON v1 samples an empty project, two batches, then supervisor restart and retry.
Each sample gives SQLite table rows, retained and visible reports, and regular
file bytes under XDG_STATE_HOME. SQLite includes tasks.db and its sidecars.
Managed adds any remaining receipts and other state files. Total adds hc state.
Completed fake attempts must leave no private receipt files or directories.
Growth is the byte delta and delta per new completion for each interval.
Allocated bytes use st_blocks, excluding directory metadata. No purge is run.
"""

import argparse
from contextlib import closing, contextmanager
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time


WINDOW = 64
DEFAULT_JOBS = 72


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def environment(root):
    env = {"PATH": "/usr/bin:/bin", "SHELL": "/bin/sh", "GIT_CEILING_DIRECTORIES": str(root),
           "HC_SESSION": "db" + secrets.token_hex(5), "HC_SOCKET": str(root / "r/db.sock")}
    for name, short in (("HOME", "h"), ("XDG_RUNTIME_DIR", "r"), ("XDG_STATE_HOME", "s"),
                        ("XDG_CONFIG_HOME", "c"), ("XDG_CACHE_HOME", "a"), ("XDG_DATA_HOME", "d"),
                        ("TMPDIR", "t"), ("CLAUDE_CONFIG_DIR", "claude"), ("CODEX_HOME", "codex")):
        (root / short).mkdir(mode=0o700)
        env[name] = str(root / short)
    return env


def alive(pid):
    # Signal zero only checks existence. hc owns teardown of its processes.
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    if sys.platform == "linux":
        # Signal zero also succeeds for unreaped zombies. The command in
        # parentheses can contain spaces, closing parentheses and arbitrary bytes.
        try:
            record = Path(f"/proc/{pid}/stat").read_bytes()
        except OSError:
            return True  # Keep the signal result if procfs is unavailable.
        command, _, fields = record.rpartition(b") ")
        if command.startswith(f"{pid} (".encode()) and fields.startswith(b"Z "):
            return False
    return True


class Core:
    def __init__(self, root, binary, hc):
        self.env = environment(root)
        self.root = root
        self.state = root / "s"
        self.socket = Path(self.env["HC_SOCKET"])
        self.session = self.state / "herdr-core" / self.env["HC_SESSION"]
        self.binary = binary
        self.hc_bin = hc
        self.socket_identity = None

    def run(self, *args):
        proc = subprocess.run(args, env=self.env, cwd=self.root, stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=20)
        command = Path(args[0]).name
        if proc.returncode:
            raise RuntimeError(f"{command} failed with exit code {proc.returncode}")
        try:
            result = json.loads(proc.stdout)
        except ValueError as exc:
            raise RuntimeError(f"{command} returned invalid JSON: {exc}") from exc
        require(isinstance(result, dict) and "error" not in result, f"{command} returned an invalid response")
        return result

    def hc(self, *args):
        return self.run(self.hc_bin, *args, "--json")

    def task(self, *args):
        return self.run(self.binary, "--socket", self.socket, "task", *args)

    def verify(self, status):
        require(self.socket.is_socket() and not self.socket.is_symlink(), "missing private core socket")
        local = json.loads((self.session / "core.json").read_text())["id"]
        require(re.fullmatch("[a-f0-9]{32}", local) and local == status["core"]["id"],
                "core does not match scratch session")
        return local

    def start(self):
        status = self.hc("server", "start")
        self.id = self.verify(status)
        self.socket_identity = self.socket.stat()
        require(status["live"] == status["finished"] == 0, "expected a fresh core")
        self.store = self.state / "corgi/tasks" / self.id
        self.db = self.store / "tasks.db"

    def supervisor(self):
        require(self.task("health")["core_id"] == self.id, "wrong supervisor core")
        terms = self.hc("ls")["terminals"]
        require(len(terms) == 1, "expected only the supervisor to be live")
        address = terms[0]["address"]
        require(re.fullmatch("t[0-9a-z]+", address), "expected local terminal")
        term = self.hc("get", address)
        require(term["address"] == address and term["state"] == "live"
                and term["labels"]["corgi.supervisor"] == self.id and term["cwd"] == str(self.store)
                and term["argv"][:2] == [str(self.binary), "task-supervisor"],
                "not the scratch supervisor")
        return address

    def stop(self):
        if self.socket_identity is None and not self.socket.exists():
            return
        require(self.socket.is_socket() and not self.socket.is_symlink(), "lost scratch core socket")
        if self.socket_identity is not None:
            require(os.path.samestat(self.socket_identity, self.socket.stat()), "scratch socket replaced")
        try:
            status = self.hc("server", "status")
            self.verify(status)
            pids = [status["pid"]] + [h["pid"] for h in status["holders"]]
            require(all(isinstance(p, int) and p > 1 for p in pids), "invalid scratch process IDs")
        finally:
            require(self.hc("server", "stop")["stopped"], "scratch core stop failed")
        deadline = time.monotonic() + 5
        while self.socket.exists() or any(map(alive, pids)):
            require(time.monotonic() < deadline, f"scratch core or holder still running: {pids}")
            time.sleep(0.05)


@contextmanager
def scratch(binary):
    hc = shutil.which("hc")
    require(hc, "hc is required on PATH")
    with tempfile.TemporaryDirectory(prefix="db", dir="/tmp") as tmp:
        core = Core(Path(tmp).resolve(), binary, Path(hc).absolute())
        try:
            core.start()
            yield core
        finally:
            core.stop()


def reader(db):
    return closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True, timeout=3))


def submit(core, number):
    return core.task("submit", "--direct", "--fake", "complete", "--project", "1",
                     "--caller", "footprint", "--key", str(number), f"small job {number:06}")


def batch(core, receipts, stop):
    # Drain before reaching the queue limit even for a large custom --jobs.
    while len(receipts) < stop:
        target = min(stop, len(receipts) + WINDOW)
        for number in range(len(receipts) + 1, target + 1):
            receipt = submit(core, number)
            require(receipt["reply"] == "saved", f"missing receipt for job {number}")
            receipts.append(receipt)
        with reader(core.db) as db:
            deadline = time.monotonic() + 60
            while True:
                states = dict(db.execute("SELECT state, count(*) FROM requests GROUP BY state"))
                require(not {"failed", "cancelled"} & states.keys(), f"job failed: {states}")
                if states == {"succeeded": target}:
                    break
                pending = db.execute("SELECT id,terminal,state FROM attempts WHERE finished_ms IS NULL").fetchall()
                if any(row[2] == "unknown" for row in pending) or time.monotonic() >= deadline:
                    raise RuntimeError(f"waiting for {target} completions: {states}, pending: {pending}")
                time.sleep(0.15)


def history(db, receipts):
    n = len(receipts)
    require(db.execute("PRAGMA application_id").fetchone() == (0x434F5247,), "not the Corgi database")
    require(db.execute("PRAGMA user_version").fetchone() == (3,), "expected Corgi schema v3")
    # Count only the history under test. Other tables may change independently.
    expected = dict(projects=1, requests=n, tasks=n, attempts=n, events=5 * n + bool(n))
    rows = {table: db.execute(f"SELECT count(*) FROM {table}").fetchone()[0] for table in expected}
    require(rows == expected, f"unexpected SQLite retention: {rows}, expected {expected}")
    events = {}
    for request, kind in db.execute("SELECT request_id, kind FROM events WHERE project_id=1 ORDER BY sequence"):
        events.setdefault(request, []).append(json.loads(kind))
    reports = {}
    results = db.execute("""
        SELECT r.id, t.id, a.id, r.submission_key, r.body, a.report, a.read_ms IS NULL, r.unread
        FROM requests r JOIN tasks t ON t.request_id=r.id JOIN attempts a ON a.task_id=t.id
        WHERE r.state='succeeded' AND a.state='succeeded' AND r.project_id=1
          AND t.provider='fake' AND t.parent_id IS NULL AND a.session IS NULL
          AND r.worker_provider IS NULL AND r.lead_provider IS NULL
          AND r.source_attempt IS NULL AND r.verification=0
          AND a.finished_ms IS NOT NULL AND a.terminal IS NOT NULL
          AND r.caller='footprint' AND r.route='direct' AND r.fake='complete'
        ORDER BY r.id
    """)
    for i, (request, task, attempt, key, body, report, unread, count) in enumerate(results, 1):
        saved = receipts[i - 1]
        require((request, task, key, body) == (saved["request"], saved["task"], str(i), f"small job {i:06}")
                and report == f"Fake task {task} completed (attempt {attempt})"
                and count == unread == (i != 1), f"job {i} or its read state was lost or changed")
        # Reserve and launch both record starting, followed by the handshake and final report.
        expected_events = ["saved"] + [
            {"task_changed": dict(task=task, attempt=attempt, state=state)}
            for state in ("starting", "starting", "running", "succeeded")]
        if not unread:
            expected_events.append({"read": dict(attempt=attempt)})
        require(events.get(request) == expected_events, f"job {i} lost or changed events")
        reports[request] = (attempt, report, bool(unread))
    require(len(reports) == n, f"retained {len(reports)} of {n} completed reports")
    return rows, reports


def visible(snapshot, reports):
    shown = {}
    for request in snapshot["requests"]:
        task, = request["tasks"]
        require(request["state"] == task["state"] == "succeeded", "incomplete snapshot")
        shown[request["id"]] = (task["attempt"], task["report"], task["unread"])
    recent = sorted(reports, key=lambda i: (reports[i][2], i), reverse=True)[:WINDOW]
    require(len(snapshot["requests"]) == len(recent) and shown == {i: reports[i] for i in recent},
            "snapshot disagrees with retained reports or 64-entry window")
    return shown


def files(path):
    for child in path.iterdir():
        info = child.lstat()
        if stat.S_ISDIR(info.st_mode):
            yield from files(child)
        elif stat.S_ISREG(info.st_mode):
            yield child, info
        else:
            require(stat.S_ISSOCK(info.st_mode), f"unexpected file: {child}")


def footprint(core, reports):
    directories = {core.store / f"attempt-{attempt}" for attempt, _, _ in reports.values()}
    remaining = {child for child in core.store.iterdir() if child in directories}
    evidence = 0
    groups = ("db", "wal", "shm", "journal", "evidence", "other", "hc")
    sizes = {kind: dict.fromkeys(groups, 0) for kind in ("bytes", "allocated_bytes")}
    sidecars = {"tasks.db": "db", "tasks.db-wal": "wal", "tasks.db-shm": "shm", "tasks.db-journal": "journal"}
    for path, info in files(core.state):
        if core.session in path.parents:
            group = "hc"
        elif path.parent in remaining and path.name in ("launch", "runner", "outcome", "control"):
            evidence += 1
            group = "evidence"
        elif core.store in path.parents:
            require(path.parent == core.store and path.name in sidecars, f"unexpected history file: {path}")
            group = sidecars[path.name]
        else:
            group = "other"
        sizes["bytes"][group] += info.st_size
        sizes["allocated_bytes"][group] += info.st_blocks * 512
    require(sizes["bytes"]["db"] and sizes["bytes"]["hc"], "missing database or core state")
    for values in sizes.values():
        values["sqlite"] = sum(values[k] for k in sidecars.values())
        values["managed"] = values["sqlite"] + values["evidence"] + values["other"]
        values["total"] = values["managed"] + values["hc"]
    require(not remaining, f"completed attempts left {len(remaining)} directories and {evidence} evidence files "
            f"({sizes['allocated_bytes']['evidence']} allocated bytes)")
    return dict(evidence_files=evidence, evidence_directories=len(remaining), **sizes)


def counts(reports):
    unread = sum(entry[2] for entry in reports.values())
    return dict(read=len(reports) - unread, unread=unread)


def sample(core, receipts, previous=None):
    snapshot = core.task("list", "--project", "1")
    with reader(core.db) as db:
        rows, reports = history(db, receipts)
    if previous is not None:
        require(previous.items() <= reports.items(), "a retained attempt, report or read flag changed")
    shown = visible(snapshot, reports)
    metrics = dict(completed=len(reports), rows=rows, retained=counts(reports), snapshot=counts(shown),
                   outside_snapshot=len(reports) - len(shown), **footprint(core, reports))
    return metrics, reports


def growth(start, end):
    jobs = end["completed"] - start["completed"]
    result = {"completed": jobs}
    for kind in ("bytes", "allocated_bytes"):
        delta = {k: v - start[kind][k] for k, v in end[kind].items()}
        result[kind] = delta
        result[kind + "_per_completed"] = {k: round(v / jobs, 2) for k, v in delta.items()}
    return result


def measure(core, jobs):
    original = core.supervisor()
    project = core.task("create", "--name", "footprint")
    require(project["id"] == 1 and project["root"] == str(core.root), "unexpected project")
    receipts = []
    empty, _ = sample(core, receipts)
    batch(core, receipts, (jobs + 1) // 2)
    with reader(core.db) as db:
        attempt, = db.execute("SELECT id FROM attempts WHERE task_id=?", (receipts[0]["task"],)).fetchone()
    require(core.task("read", "--attempt", str(attempt))["reply"] == "ok", "read failed")
    mid, first = sample(core, receipts)
    batch(core, receipts, jobs)
    end, reports = sample(core, receipts, first)

    require(core.supervisor() == original, "supervisor changed during measurement")
    require(core.hc("kill", original)["state"] == "finished", "supervisor did not exit")
    require(core.supervisor() != original, "supervisor did not restart")
    require(submit(core, 1) == receipts[0], "retry changed the original receipt")
    retry, _ = sample(core, receipts, reports)
    require(end["bytes"]["managed"] == retry["bytes"]["managed"], "retry changed managed size")
    return dict(schema_version=1, binary=str(core.binary), jobs=jobs, snapshot_limit=WINDOW,
                retention="SQLite history is unbounded. Completed fake attempts left no private receipts.",
                supervisor_restarted=True, retry_idempotent=True,
                samples=dict(empty=empty, mid=mid, end=end, after_retry=retry),
                growth=dict(first=growth(empty, mid), second=growth(mid, end), overall=growth(empty, end)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--jobs", type=int, default=DEFAULT_JOBS, help="at least two, default 72")
    args = parser.parse_args()
    if args.jobs < 2:
        parser.error("--jobs must be at least 2")
    binary = args.binary.resolve(strict=True)
    require(binary.is_file() and os.access(binary, os.X_OK), "expected executable --binary")
    with scratch(binary) as core:
        result = measure(core, args.jobs)
    print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    def interrupted(signum, frame):
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, interrupted)
    try:
        main()
    except KeyboardInterrupt:
        sys.exit("footprint_db: interrupted")
    except Exception as exc:
        sys.exit(f"footprint_db: {exc}")
