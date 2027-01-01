#!/usr/bin/env python3
"""Exercise managed dispatch against a private hc core. Offline unless --live is explicit."""

import argparse
from contextlib import suppress
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time

import dispatch_fixture as fixture
from footprint_db import Core, alive


PROVIDERS = tuple(fixture.BANNERS)
LIVE_REQUEST = ("Make exactly one task. Ask the worker to add six and seven and give only "
                "the decimal digits in its report. No tools, files, or outside context.")


class Failure(Exception):
    """Only static diagnostics and harness-selected names may reach the console."""


def check(ok, message):
    if not ok:
        raise Failure(message)


def reason(detail):
    # Never interpolate a report, a provider error or unexpected application output.
    for word, message in (
        ("not found", "CLI unavailable"),
        ("untrusted", "untrusted CLI installation"),
        ("native claude installation", "check native Claude installation on macOS"),
        ("invalid", "invalid or incomplete result"),
        ("unsupported", "unsupported CLI version"),
        ("requires macos", "local login requires macOS"),
        ("login", "check local CLI login and sandbox"),
        ("credential", "check local CLI login"),
        ("timed out", "turn timed out"),
        ("delegation", "worker attempted delegation"),
    ):
        if word in (detail or "").lower():
            return message
    return "provider failed"


class Matrix(Core):
    def __init__(self, root, binary, hc, live, providers=PROVIDERS):
        super().__init__(root, binary, hc)
        self.live = live
        self.providers = providers
        self.bin = root / "bin"
        self.bin.mkdir(mode=0o700)
        for name in PROVIDERS:
            path = self.bin / name
            shutil.copyfile(fixture.__file__, path)
            path.chmod(0o700)
        self.env["PATH"] = str(self.bin)

    def run(self, *args, body=""):
        # Core.run normally includes the command's raw diagnostic on error.
        command = f"task {args[4]}" if args[0] == self.binary else f"hc {args[1]}"
        proc = subprocess.run(args, env=self.env, cwd=self.root, input=body.encode(),
                              capture_output=True, timeout=20)
        check(proc.returncode == 0, f"{command} failed")
        try:
            reply = json.loads(proc.stdout)
        except ValueError:
            raise Failure(f"{command} returned invalid JSON") from None
        check(isinstance(reply, dict) and "error" not in reply and reply.get("reply") != "error",
              f"{command} rejected")
        return reply

    def discover(self):
        return {e["provider"]: e for e in self.task("providers")["providers"]}

    def probes(self):
        # Identify the copied build before exposing even the live search path.
        entries = self.discover()
        for name in PROVIDERS:
            marker = self.bin / (name + ".probe")
            if self.live:
                check(not marker.exists() and entries[name]["available"] is False,
                      "--live requires a production build without fixture-providers")
            else:
                check(marker.is_file(), f"{name} fixture probe missing, refusing dispatch")
                marker.unlink()

        if self.live:
            # Production rejects the first match under /tmp without executing it.
            # Mask skipped CLIs even for discovery. A fixture build also rejects
            # a multi-directory PATH, even if a fixture failed to write its marker.
            for name in self.providers:
                (self.bin / name).unlink()
            self.env["PATH"] = os.pathsep.join((str(self.bin), os.environ["PATH"]))
            self.env["HOME"] = str(Path.home())
            entries = self.discover()
            check(not any(self.bin.glob("*.probe")), "unexpected fixture probe in live mode")

        failures = []
        for name in self.providers:
            if entries[name]["available"] is not True:
                failures.append(f"{name} {reason(entries[name].get('error'))}")
        check(not failures, ", ".join(failures))

    def submit(self, key, worker=None, lead=None, body=fixture.REQUEST):
        args = ["--project", "1", "--caller", "matrix", "--key", key, "--stdin"]
        if worker:
            args.extend(["--worker", worker])
        if lead:
            args.extend(["--lead", lead])
        action = "dispatch" if worker else "submit"
        receipt = self.run(self.binary, "--socket", self.socket, "task", action, *args, body=body)
        check(receipt["reply"] == "saved" and bool(receipt["task"]) == bool(worker and not lead),
              "incorrect durable receipt")
        return receipt

    def wait(self, receipt, state="succeeded", running=None):
        deadline = time.monotonic() + (400 if self.live else 20)
        while True:
            rows = self.task("list", "--project", "1")["requests"]
            matches = [r for r in rows if r["id"] == receipt["request"]]
            check(len(matches) == 1, "missing or duplicated request")
            row = matches[0]
            tasks = row["tasks"]
            if row["state"] == state:
                if running is None or (tasks[0]["state"] == "running" and self.calls()[-1][:2] == running):
                    return tasks
            if row["state"] == "failed":
                failed = next(t for t in tasks if t["state"] == "failed")
                provider = failed.get("provider")
                name = provider if provider in PROVIDERS else "runner"
                raise Failure(f"{name} {reason(failed['report'])}")
            check(row["state"] not in ("succeeded", "cancelled"), f"unexpected outcome waiting for {state}")
            check(not any(isinstance(t["state"], dict) for t in tasks), "blocked or unconfirmed attempt")
            check(time.monotonic() < deadline, f"timeout waiting for {state}")
            time.sleep(0.5 if self.live else 0.1)

    def calls(self):
        return [line.split() for line in (self.bin / "calls").read_text().splitlines()]

    def drain(self):
        # On interruption let the runner stop its provider group before stopping hc.
        check(self.verify(self.hc("server", "status")) == self.id, "lost private core")
        active = [r["id"] for r in self.task("list", "--project", "1")["requests"]
                  if r["state"] in ("queued", "planning", "dispatched")]
        for request in active:
            self.task("cancel", "--request", str(request))
        for request in active:
            self.wait({"request": request}, "cancelled")

    def terminal(self, task, request, role, live=False):
        check(re.fullmatch("t[1-9][0-9a-z]*", task["terminal"]), "expected local runner address")
        term = self.hc("get", task["terminal"])
        labels = {"corgi.project": "1", "corgi.request": str(request), "corgi.task": str(task["id"]),
                  "corgi.attempt": str(task["attempt"]), "corgi.provider": task["provider"], "corgi.role": role}
        check(labels.items() <= term["labels"].items() and term["address"] == task["terminal"]
              and term["state"] == ("live" if live else "finished"), "incorrect hc worker identity or state")
        check(term["argv"] == [str(self.binary), "task-provider-runner", "--attempt-dir",
                               str(self.store / f"attempt-{task['attempt']}")]
              and fixture.CANARY not in json.dumps(term["labels"]), "unsafe runner argv or labels")

    def success(self, receipt, worker, lead=None):
        tasks = self.wait(receipt)
        expected = [(lead, "planner"), (worker, "worker")] if lead else [(worker, "worker")]
        check(len(tasks) == len(expected), "expected exactly one worker")
        check(tasks[0].get("parent") is None, "unexpected parent")
        if lead:
            check(tasks[1].get("parent") == tasks[0]["id"], "wrong task ancestry")
        else:
            check(tasks[0]["id"] == receipt["task"], "wrong direct task")
        for task, (name, role) in zip(tasks, expected):
            check(task["provider"] == name and task["state"] == "succeeded" and task.get("session")
                  and task["report"] and task["unread"], f"{name} missing {role} evidence")
            self.terminal(task, receipt["request"], role)
            if not self.live:
                check(task["report"] == f"{name} {role} done"
                      and sum(call[:3] == [name, role, task["session"]] for call in self.calls()) == 1,
                      f"{name} wrong {role} report or session")
        if self.live:
            check(tasks[-1]["report"].strip() == "13", f"{worker} incorrect synthetic answer")
        return tasks

    def pairs(self):
        for lead in self.providers:
            for worker in self.providers:
                print(f"{lead} -> {worker}", flush=True)
                receipt = self.submit(f"{lead}-{worker}", worker, lead,
                                      LIVE_REQUEST if self.live else fixture.REQUEST)
                self.success(receipt, worker, lead)

    def offline(self, supervisor):
        # Legacy submit stays fake. Neither this nor normal discovery should start a CLI turn.
        fake, = self.wait(self.submit("default"))
        check(not fake.get("provider") and not (self.bin / "calls").exists()
              and not any(self.bin.glob("*.probe")), "submit escaped fake mode")
        self.pairs()
        check(len(self.calls()) == 2 * len(PROVIDERS) ** 2, "duplicated turn")

        for name in PROVIDERS:
            for case, diagnostic in (("malformed", "invalid"), ("delegate", "delegation")):
                print(f"{name} reject {case}", flush=True)
                before = len(self.calls())
                receipt = self.submit(f"{name}-{case}", name, body=fixture.CANARY + " " + case)
                failed, = self.wait(receipt, "failed")
                check([call[:2] for call in self.calls()[before:]] == [[name, "worker"]],
                      "missing or repeated rejected turn")
                check(failed["id"] == receipt["task"] and failed["provider"] == name
                      and failed["state"] == "failed" and diagnostic in (failed["report"] or "").lower()
                      and not failed.get("session") and fixture.RAW not in failed["report"]
                      and fixture.CANARY not in failed["report"], "bad failure evidence")
                self.terminal(failed, receipt["request"], "worker")

        self.recovery(supervisor)
        check(not any(self.store.glob("attempt-*")), "settled attempts left private receipts")
        check(all(not alive(int(pid)) and not Path(home).exists() for _, _, _, pid, home in self.calls()),
              "fixture process or provider home survived")
        check(all(fixture.RAW.encode() not in path.read_bytes()
                  for path in self.state.rglob("*") if not path.is_symlink() and path.is_file()),
              "raw stream in scratch state")

    def recovery(self, supervisor):
        print("busy lead, direct dispatch and cancellation", flush=True)
        before = len(self.calls())
        held = self.submit("cancel", "pi", "claude", fixture.CANARY + " hold")
        planner, = self.wait(held, "planning", ["claude", "planner"])
        self.terminal(planner, held["request"], "planner", live=True)
        planner_pid = int(self.calls()[-1][3])
        queued = self.submit("queued")
        check(self.wait(queued, "queued") == [], "lead slot not occupied")
        other = self.submit("other", "claude", body=fixture.CANARY + " hold")
        blocked, = self.wait(other, "dispatched", ["claude", "worker"])
        self.terminal(blocked, other["request"], "worker", live=True)
        other_pid = int(self.calls()[-1][3])
        self.success(self.submit("direct", "pi"), "pi")

        def recover():
            return self.submit("recover", "codex", body=fixture.CANARY + " recover")

        receipt = recover()
        worker, = self.wait(receipt, "dispatched", ["codex", "worker"])
        self.terminal(worker, receipt["request"], "worker", live=True)
        check(recover() == receipt, "retry changed running receipt")
        for target, pid in ((other, other_pid), (held, planner_pid)):
            check(alive(pid), "unrelated provider stopped")
            check(self.task("cancel", "--request", str(target["request"]))["reply"] == "ok", "cancel rejected")
            cancelled, = self.wait(target, "cancelled")
            check(cancelled["state"] == "cancelled" and not alive(pid), "provider survived cancellation")
        self.wait(queued)
        self.terminal(worker, receipt["request"], "worker", live=True)

        print("supervisor restart, recovery and retry", flush=True)
        calls = self.calls()
        check([call[:2] for call in calls[before:]] == [
            ["claude", "planner"], ["claude", "worker"], ["pi", "worker"], ["codex", "worker"],
        ], "unexpected fixture turns")
        term = self.hc("get", supervisor)
        check(term["state"] == "live" and term["labels"].get("corgi.supervisor") == self.id
              and term["argv"][:2] == [str(self.binary), "task-supervisor"]
              and term["cwd"] == str(self.store), "lost scratch supervisor")
        check(self.hc("kill", supervisor)["state"] == "finished", "supervisor did not stop")
        # Let the runner finish while no writer exists. A task query would restart it.
        (self.bin / "release").touch()
        deadline = time.monotonic() + 10
        while self.hc("get", worker["terminal"])["state"] != "finished":
            check(time.monotonic() < deadline, "runner did not finish independently")
            time.sleep(0.1)
        check((self.store / f"attempt-{worker['attempt']}" / "outcome").is_file(),
              "runner lost the result before supervisor recovery")
        check(self.supervisor() != supervisor, "supervisor did not restart")
        check(recover() == receipt, "retry changed recovered receipt")
        done, = self.success(receipt, "codex")
        check(done["attempt"] == worker["attempt"] and done["terminal"] == worker["terminal"]
              and self.calls() == calls, "recovery repeated work")


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--live", action="store_true",
                        help="use installed CLI logins for synthetic turns (may cost money)")
    parser.add_argument("--providers", metavar="LIST",
                        help="only with --live, select both roles by comma-separated name (default codex,claude,pi)")
    args = parser.parse_args()
    check(not (args.live and ("CI" in os.environ or "GITHUB_ACTIONS" in os.environ)), "live mode disabled in CI")
    providers = PROVIDERS
    if args.providers is not None:
        check(args.live, "--providers requires --live")
        providers = args.providers.split(",")
        check(all(name in PROVIDERS for name in providers) and len(set(providers)) == len(providers),
              "expected distinct comma-separated names from codex,claude,pi")
    binary = args.binary.resolve()
    check(binary.is_file() and os.access(binary, os.X_OK), "expected executable --binary")
    hc = shutil.which("hc")
    check(hc, "hc is required on PATH")
    with tempfile.TemporaryDirectory(prefix="mx", dir="/tmp") as tmp:
        root = Path(tmp).resolve()
        # A concurrent cargo build must not swap in a different binary after probes.
        binary = shutil.copy(binary, root / "corgi")
        core = Matrix(root, Path(binary), Path(hc).absolute(), args.live, providers)
        try:
            signal.alarm(1200 if args.live else 120)
            core.probes()
            core.start()
            supervisor = core.supervisor()
            project = core.task("create", "--name", "matrix")
            check(project["id"] == 1 and project["root"] == str(core.root), "unexpected project")
            try:
                if args.live:
                    core.pairs()
                else:
                    core.offline(supervisor)
            except Exception:
                signal.alarm(12)
                with suppress(Exception):
                    core.drain()
                raise
        finally:
            signal.alarm(0)
            core.stop()
    count = len(providers) ** 2
    scope = f"subset ({','.join(providers)})" if len(providers) < len(PROVIDERS) else "pairs"
    print("PASS", "live" if args.live else "offline", f"{count}/{count} {scope}")


def interrupted(signum, frame):
    raise Failure("deadline exceeded" if signum == signal.SIGALRM else "interrupted")


if __name__ == "__main__":
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGALRM):
        signal.signal(sig, interrupted)
    try:
        main()
    except Failure as exc:
        sys.exit(f"dispatch matrix: {exc}")
    except subprocess.TimeoutExpired:
        sys.exit("dispatch matrix: local command timed out")
    except Exception as exc:
        sys.exit(f"dispatch matrix: local setup, protocol or cleanup failed ({type(exc).__name__})")
