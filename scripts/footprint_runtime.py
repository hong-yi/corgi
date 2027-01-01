#!/usr/bin/env python3
"""Opt-in runtime checkpoint for macOS and Linux with hc on PATH.

python3 scripts/footprint_runtime.py --binary target/release/corgi [--baseline PATH]

Twenty startup pairs time spawn through NORMAL and a live shell prompt on a
100x30 PTY. Cold starts with empty state and no core. Warm reattaches after
detach to the same core and shell. Neither flushes OS caches. Percentiles
use nearest rank. Only the candidate needs managed projects.

Each load runs in its own session. Current is the last sample, peak the
largest simultaneous RSS sum sampled during the interval (shared pages can
count twice). CPU is user + system time gained per wall second, 100% per
core (Mach time on macOS, clock ticks on Linux). Counts and CPU cover
resident processes, excluding transient commands between inventories.
Corgi includes the TUI, supervisor and runners. Total adds the isolated hc
processes and helpers including the pane shell. Requires ps, plus lsof on
macOS or /proc on Linux. The entire check times out after 180 seconds.
"""

import argparse
import contextlib
import ctypes
import fcntl
import json
import math
import os
from pathlib import Path
import secrets
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time

PAIRS = 20
SECONDS = 6
HZ = 4
SYSTEM = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LC_ALL": "C"}
CORGI = ("tui", "supervisor", "runners")
ROLES = CORGI + ("hc", "helpers")
INTERRUPTS = (signal.SIGTERM, signal.SIGHUP, signal.SIGINT, signal.SIGALRM)


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def environment(root, hc):
    env = dict(PATH=f"{hc.parent}:{SYSTEM['PATH']}", TERM="xterm-256color",
               LANG="en_US.UTF-8", HC_SESSION="f" + secrets.token_hex(5),
               GIT_CEILING_DIRECTORIES=str(root.parent))
    for key, folder in (("HOME", "h"), ("XDG_CONFIG_HOME", "c"), ("XDG_STATE_HOME", "s"),
                        ("XDG_RUNTIME_DIR", "r"), ("XDG_CACHE_HOME", "cache"),
                        ("XDG_DATA_HOME", "data"), ("CLAUDE_CONFIG_DIR", "claude"),
                        ("CODEX_HOME", "codex"), ("TMPDIR", "tmp")):
        (root / folder).mkdir(mode=0o700)
        env[key] = str(root / folder)
    # A login shell could source system profiles and change HOME or the prompt.
    shell = root / "shell"
    shell.write_text("#!/bin/sh\nexport PS1='FootprintReady> '\n"
                     'for a; do shift; case "$a" in -l|--login) ;; *) set -- "$@" "$a";; esac; done\n'
                     'exec /bin/sh "$@"\n')
    shell.chmod(0o700)
    env["SHELL"] = str(shell)
    return env


def scratch_pids(root):
    # hc can reparent to launchd. Scope by private cwd even on startup
    # failure, when no terminal list or server status may be available.
    paths = {}
    if sys.platform == "darwin":
        out = subprocess.check_output(
            ["lsof", "-nP", "-a", "-u", str(os.getuid()), "-d", "cwd", "-Fpn"],
            timeout=5, env=SYSTEM)
        for line in out.splitlines():
            if line.startswith(b"p"):
                pid = int(line[1:])
            elif line.startswith(b"n"):
                paths[pid] = os.fsdecode(line[1:])
    else:
        for entry in Path("/proc").glob("[0-9]*"):
            with contextlib.suppress(FileNotFoundError, PermissionError, ProcessLookupError):
                paths[int(entry.name)] = os.readlink(entry / "cwd")
    require(os.getpid() in paths, "cannot enumerate process working directories")
    return {pid for pid, path in paths.items()
            if pid > 1 and (path == str(root) or path.startswith(str(root) + "/"))}


def mac_samples(pids):
    # ps rounds away small CPU deltas. Read sys/proc_info.h's proc_taskinfo
    # directly and convert Mach ticks using this machine's timebase.
    lib = ctypes.CDLL(None)
    ratio = (ctypes.c_uint32 * 2)()
    require(lib.mach_timebase_info(ratio) == 0, "missing Mach timebase")
    seconds = ratio[0] / ratio[1] / 1e9
    PROC_PIDTASKINFO = 4
    layout = struct.Struct("6Q12i")
    buf = ctypes.create_string_buffer(layout.size)
    rows = {}
    for pid in pids:
        size = lib.proc_pidinfo(pid, PROC_PIDTASKINFO, ctypes.c_uint64(0), buf, layout.size)
        require(size == layout.size, f"missing task info for {pid}")
        _, resident, user, system = layout.unpack(buf)[:4]
        rows[pid] = ((user + system) * seconds, resident // 1024)
    return rows


def linux_stat(line):
    # The comm field can contain spaces and closing parentheses.
    fields = line.rsplit(")", 1)[1].split()
    ticks = int(fields[11]) + int(fields[12])
    return ticks / os.sysconf("SC_CLK_TCK"), int(fields[21]) * os.sysconf("SC_PAGE_SIZE") // 1024


def sample(pids):
    if sys.platform == "darwin":
        rows = mac_samples(pids)
    else:
        rows = {}
        for pid in pids:
            rows[pid] = linux_stat(Path(f"/proc/{pid}/stat").read_bytes().decode(errors="replace"))
    require(rows.keys() == set(pids) and all(rss > 0 for _, rss in rows.values()),
            f"missing process or RSS for {sorted(pids)}")
    return rows


def summarize(roles, samples, elapsed):
    require(elapsed > 0 and len(samples) >= 2, "missing measurement interval")
    first, last = samples[0], samples[-1]
    result = dict(seconds=round(elapsed, 3), samples=len(samples))
    for name in (*ROLES, "corgi", "total"):
        group = CORGI if name == "corgi" else ROLES if name == "total" else (name,)
        pids = [pid for pid, role in roles.items() if role in group]
        rss = [sum(row[p][1] for p in pids) for row in samples]
        deltas = [last[p][0] - first[p][0] for p in pids]
        require(all(d >= 0 for d in deltas), "CPU counter reset")
        result[name] = dict(processes=len(pids), rss_kib=rss[-1], peak_rss_kib=max(rss),
                            cpu_pct=round(100 * sum(deltas) / elapsed, 3))
    return result


def terminal_setup():
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


class Screen:
    def __init__(self, master):
        self.fd = master
        self.tail = b""

    def send(self, data):
        require(os.write(self.fd, data) == len(data), "short PTY write")

    def read_until(self, deadline, *markers):
        data = b""
        while True:
            left = deadline - time.monotonic()
            if left <= 0 or not select.select([self.fd], [], [], left)[0]:
                require(not markers, f"PTY timeout waiting for {markers!r}: {data[-300:]!r}")
                return data
            chunk = os.read(self.fd, 65536)
            require(chunk, f"TUI exited early: {data[-300:]!r}")
            # Answer the same host queries as the end-to-end test terminal.
            buf = self.tail + chunk
            for query, answer in (
                (b"\x1b]10;", b"\x1b]10;rgb:cdcd/d6d6/f4f4\x1b\\\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\\x1b[6;18;9t"),
                (b"\x1b[?u", b"\x1b[?0u"), (b"\x1b[c", b"\x1b[?62;22c")
            ):
                if query in buf[max(0, len(self.tail) + 1 - len(query)):]:
                    self.send(answer)
            self.tail = buf[-4:]
            data = (data + chunk)[-65536:]
            if markers and all(marker in data for marker in markers):
                return data

    def expect(self, *markers):
        self.read_until(time.monotonic() + 10, *markers)

    def detach(self, child):
        self.send(b"\x02d")
        # Keep draining output so a final paint cannot block shutdown.
        deadline = time.monotonic() + 5
        while child.poll() is None and time.monotonic() < deadline:
            if select.select([self.fd], [], [], .05)[0]:
                try:
                    if not os.read(self.fd, 65536):
                        break
                except OSError:  # Linux signals a closed PTY with EIO.
                    break
        require(child.wait(timeout=1) == 0, "TUI did not detach cleanly")


class Session:
    def __init__(self, root, binary, hc):
        self.root = root
        self.binary = binary
        self.env = environment(root, hc)
        self.socket = root / "r/herdr-core" / (self.env["HC_SESSION"] + ".sock")

    def call(self, *args):
        proc = subprocess.run(args, cwd=self.root, env=self.env, stdin=subprocess.DEVNULL,
                              capture_output=True, timeout=10)
        require(proc.returncode == 0, f"{args} failed: {(proc.stderr or proc.stdout)[-500:]!r}")
        return json.loads(proc.stdout)

    def task(self, *args):
        return self.call(self.binary, "task", *args)

    @contextlib.contextmanager
    def tui(self):
        master, slave = os.openpty()
        ui = Screen(master)
        child = None
        try:
            with os.fdopen(slave, "rb") as tty:
                fcntl.ioctl(tty, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
                start = time.monotonic()
                child = subprocess.Popen([self.binary], cwd=self.root, env=self.env, stdin=tty,
                                         stdout=tty, stderr=tty, preexec_fn=terminal_setup)
            ui.expect(b"NORMAL", b"FootprintReady>")
            ui.ms = round((time.monotonic() - start) * 1000, 3)
            ui.pid = child.pid
            require(self.socket.is_socket(), f"missing private hc socket {self.socket}")
            yield ui
            ui.detach(child)
        finally:
            os.close(master)
            if child and child.poll() is None:
                child.kill()
                child.wait(timeout=3)

    def cleanup(self):
        previous = signal.pthread_sigmask(signal.SIG_BLOCK, INTERRUPTS)
        try:
            if self.socket.is_socket():
                require(self.call("hc", "server", "stop")["stopped"], "hc failed to stop")
        finally:
            try:
                self.reap()
            finally:
                signal.pthread_sigmask(signal.SIG_SETMASK, previous)

    def reap(self):
        # Never signal a remembered PID from a status reply. Check current
        # ownership again after each grace period, including after stop fails.
        for sig in (None, signal.SIGTERM, signal.SIGKILL):
            time.sleep(.15)
            remaining = scratch_pids(self.root)
            if not remaining:
                return
            if sig:
                for pid in remaining:
                    with contextlib.suppress(ProcessLookupError):
                        os.kill(pid, sig)
        time.sleep(.3)
        require(not scratch_pids(self.root), f"scratch processes survived in {self.root}")


@contextlib.contextmanager
def session(binary, hc):
    with tempfile.TemporaryDirectory(prefix="fr", dir="/tmp") as tmp:
        test = Session(Path(tmp).resolve(), binary, hc)
        try:
            yield test
        finally:
            test.cleanup()


def workers(snapshot):
    """Match each running direct hold to its distinct attempt and terminal."""
    requests = snapshot["requests"]
    require(snapshot["project"]["id"] == 1 and len(requests) == 4, "expected four requests")
    by_terminal = {}
    for request in requests:
        task, = request["tasks"]
        require(request["route"] == "direct" and request["state"] == "dispatched"
                and task["fake"] == "hold" and task["state"] == "running"
                and task["terminal"] and task["attempt"] > 0, "expected running direct hold")
        by_terminal[task["terminal"]] = task["attempt"]
    require(len(by_terminal) == len(set(by_terminal.values())) == 4, "duplicate workers")
    return by_terminal


def inventory(test, ui, managed, active):
    status = test.call("hc", "server", "status")
    core = status["core"]["id"]
    expected = workers(test.task("list", "--project", "1")) if active else {}
    roles = {ui.pid: "tui", status["pid"]: "hc"}
    require(status["holders"], "no hc holder")
    for holder in status["holders"]:
        roles[holder["pid"]] = "hc"

    terminals = test.call("hc", "ls")["terminals"]
    require(len(terminals) == status["live"] == 1 + managed + len(expected), "unexpected terminals")
    for terminal in terminals:
        addr = terminal["address"]
        info = test.call("hc", "get", addr, "--json")
        pid = info["pid"]
        require(pid not in roles and info["state"] == "live", "invalid terminal PID")
        if addr in expected:
            attempt = expected.pop(addr)
            require(info["labels"]["corgi.attempt"] == str(attempt)
                    and info["argv"][1] == "task-fake-runner", "wrong runner identity")
            roles[pid] = "runners"
        elif info["labels"].get("corgi.supervisor") == core:
            require(info["argv"][1] == "task-supervisor", "wrong supervisor")
            roles[pid] = "supervisor"
        else:
            require(info["cwd"] == str(test.root) and info["argv"][0] == test.env["SHELL"],
                    "unexpected pane or shell outside scratch directory")
            roles[pid] = "helpers"
    require(not expected and list(roles.values()).count("supervisor") == int(managed),
            "unexpected managed processes")
    pids = scratch_pids(test.root)
    require(roles.keys() <= pids, f"unverified scratch processes {roles.keys() - pids}")
    extra = pids - roles.keys()
    require(extra, "missing hc connect")
    out = subprocess.check_output(
        ["ps", "-ww", "-p", ",".join(map(str, extra)), "-o", "pid=,ppid=,args="],
        env=SYSTEM, timeout=3)
    connected = False
    for line in out.decode().splitlines():
        pid, parent, args = line.split(None, 2)
        connect = int(parent) == ui.pid and args == "hc connect"
        connected |= connect
        roles[int(pid)] = "hc" if connect else "helpers"
    require(connected and roles.keys() == pids, "incomplete helper inventory")
    return roles


def setup_inbox(test, ui, active):
    ui.send(b"\x02I")
    ui.expect(b"n create local fake project")
    ui.send(b"n")
    ui.expect(b"requests", b"draft")
    if active:
        for i in range(1, 5):
            receipt = test.task("submit", "--project", "1", "--caller", "footprint",
                                "--key", str(i), "--direct", "--fake", "hold", f"Job{i}")
            require(receipt["reply"] == "saved" and receipt["request"] == i, "submission failed")
        ui.expect(b"Job4", b"l release")


def measure(test, ui, managed, active):
    if managed:
        setup_inbox(test, ui, active)
    ui.read_until(time.monotonic() + 1.5)
    roles = inventory(test, ui, managed, active)
    # Keep discovery, status RPCs and submission processes outside the window.
    ui.read_until(time.monotonic() + .5)
    samples = [sample(roles)]
    start = time.monotonic()
    for i in range(SECONDS * HZ):
        if active:
            ui.send(b"j" if i % 6 < 3 else b"k")
        deadline = start + (i + 1) / HZ
        output = ui.read_until(deadline)
        if active:
            row = (2, 3, 4, 3, 2, 1)[i % 6]
            require(f"Job{row}".encode() in output and b"Running" in output,
                    f"missing active inbox redraw for Job{row}")
        samples.append(sample(roles))
        require(time.monotonic() - deadline < 1 / HZ, "missed sampling deadline")
    elapsed = time.monotonic() - start
    require(inventory(test, ui, managed, active) == roles, "process inventory changed")
    result = summarize(roles, samples, elapsed)
    result["load"] = ("four direct fake holds, inbox navigation at 4 Hz" if active else
                      "empty project inbox" if managed else "one shell, ordinary TUI")
    return result


def percentiles(samples):
    values = sorted(samples)
    require(values and values[0] > 0, "missing startup timings")
    return dict(samples=len(values), p50_ms=values[math.ceil(len(values) * .50) - 1],
                p95_ms=values[math.ceil(len(values) * .95) - 1])


def startup(binary, hc):
    cold, warm = [], []
    for _ in range(PAIRS):
        with session(binary, hc) as test:
            with test.tui() as ui:
                cold.append(ui.ms)
                identity = core_and_shell(test)
            with test.tui() as ui:
                warm.append(ui.ms)
                require(core_and_shell(test) == identity, "core or shell changed on reattach")
    return dict(cold=percentiles(cold), warm=percentiles(warm))


def core_and_shell(test):
    status = test.call("hc", "server", "status")
    pane, = test.call("hc", "ls")["terminals"]
    shell = test.call("hc", "get", pane["address"], "--json")
    require(shell["state"] == "live" and shell["argv"][0] == test.env["SHELL"]
            and {status["pid"], shell["pid"]} <= scratch_pids(test.root), "expected private core and shell")
    return status["core"]["id"], status["pid"], shell["pid"]


def benchmark(binary, hc, candidate):
    print(f"{binary}: {PAIRS} cold/warm pairs", file=sys.stderr)
    result = dict(binary_bytes=binary.stat().st_size, startup=startup(binary, hc))
    loads = ["ordinary_idle"]
    if candidate:
        loads.extend(["managed_idle", "managed_active"])
    for load in loads:
        print(f"{binary}: {load}", file=sys.stderr)
        with session(binary, hc) as test, test.tui() as ui:
            result[load] = measure(test, ui, load != "ordinary_idle", load == "managed_active")
    return result


def interrupted(signum, frame):
    raise RuntimeError(f"interrupted by signal {signum}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--baseline", type=Path)
    args = parser.parse_args()
    for sig in INTERRUPTS:
        signal.signal(sig, interrupted)
    signal.alarm(180)
    require(sys.platform in ("darwin", "linux"), "requires macOS or Linux")
    hc = shutil.which("hc")
    require(hc, "hc is required on PATH")
    hc = Path(hc).absolute()
    for path in (args.binary, args.baseline):
        if path:
            require(path.is_file() and os.access(path, os.X_OK), f"not an executable: {path}")
    with tempfile.TemporaryDirectory(prefix="fr", dir="/tmp") as tmp:
        require(not scratch_pids(Path(tmp).resolve()), "cannot verify isolation")
    result = {}
    if args.baseline:
        result["baseline"] = benchmark(args.baseline.resolve(), hc, False)
    result["candidate"] = benchmark(args.binary.resolve(), hc, True)
    print(json.dumps(result, indent=2, allow_nan=False))


if __name__ == "__main__":
    try:
        main()
    except (Exception, KeyboardInterrupt) as exc:
        sys.exit(f"footprint_runtime: {type(exc).__name__}: {exc}")
