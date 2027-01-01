"""Offline tests. Run with python3 scripts/test_footprint_runtime.py."""

import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

if __package__:
    from . import footprint_runtime as fp
else:
    import footprint_runtime as fp


class MetricsTests(unittest.TestCase):
    def test_native_cpu_units_match_process_clock(self):
        pid = os.getpid()
        cpu, rss = fp.sample({pid})[pid]
        self.assertGreater(rss, 0)
        self.assertAlmostEqual(cpu, time.process_time(), delta=.03)

    def test_missing_process_is_fatal(self):
        with patch.object(sys, "platform", "darwin"), patch.object(fp, "mac_samples", return_value={}):
            with self.assertRaisesRegex(RuntimeError, "missing process"):
                fp.sample({21, 22})

    def test_linux_stat_uses_user_system_and_resident_pages(self):
        line = "7 (job ) name) S 1 2 3 4 5 6 7 8 9 10 225 25 13 14 15 16 17 18 19 20 80"
        with patch.object(os, "sysconf", side_effect={"SC_CLK_TCK": 100, "SC_PAGE_SIZE": 4096}.get):
            self.assertEqual(fp.linux_stat(line), (2.5, 320))
        with self.assertRaises(IndexError):
            fp.linux_stat("7 (job) S")

    def test_nearest_rank(self):
        self.assertEqual(fp.percentiles(range(20, 0, -1)), dict(samples=20, p50_ms=10, p95_ms=19))
        with self.assertRaises(RuntimeError):
            fp.percentiles([])

    def test_split_pty_queries_and_readiness(self):
        screen = fp.Screen(123)
        chunks = [b"\x1b[?", b"u\x1b[cNORMAL Foot", b"printReady>"]
        with patch.object(fp.select, "select", return_value=([123], [], [])), \
                patch.object(os, "read", side_effect=chunks), patch.object(screen, "send") as send:
            screen.expect(b"NORMAL", b"FootprintReady>")
            self.assertEqual([args[0][0] for args in send.call_args_list], [b"\x1b[?0u", b"\x1b[?62;22c"])
        with self.assertRaisesRegex(RuntimeError, "PTY timeout"):
            screen.read_until(time.monotonic(), b"not seen")

    def test_simultaneous_peak_and_one_core_cpu(self):
        roles = {1: "tui", 2: "runners", 3: "hc"}
        rows = [{1: (8, 100), 2: (4, 40), 3: (2, 10)},
                {1: (9, 70), 2: (5, 90), 3: (2, 15)},
                {1: (10, 40), 2: (5, 50), 3: (3, 20)}]
        result = fp.summarize(roles, rows, 2)
        self.assertEqual(result["corgi"], dict(processes=2, rss_kib=90, peak_rss_kib=160, cpu_pct=150))
        self.assertEqual(result["total"], dict(processes=3, rss_kib=110, peak_rss_kib=175, cpu_pct=200))
        self.assertEqual(result["supervisor"]["processes"], 0)
        with self.assertRaisesRegex(RuntimeError, "counter reset"):
            fp.summarize(roles, rows[::-1], 2)

    def test_running_workers_must_be_distinct_direct_holds(self):
        requests = [dict(route="direct", state="dispatched", tasks=[
            dict(fake="hold", state="running", terminal=f"t{i}", attempt=i)
        ]) for i in range(1, 5)]
        snapshot = dict(project=dict(id=1), requests=requests)
        self.assertEqual(fp.workers(snapshot), {"t1": 1, "t2": 2, "t3": 3, "t4": 4})
        for change in (dict(terminal="t2"), dict(attempt=2), dict(state="starting"), dict(fake="approval")):
            with patch.dict(requests[0]["tasks"][0], change), self.assertRaises(RuntimeError):
                fp.workers(snapshot)
        with patch.dict(requests[0], route="lead"), self.assertRaises(RuntimeError):
            fp.workers(snapshot)
        requests.pop()
        with self.assertRaises(RuntimeError):
            fp.workers(snapshot)


class IsolationTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        with patch.dict(os.environ, dict(HC_SESSION="real", HC_SOCKET="/real", HC_TERMINAL_ID="t1",
                                         CORGI_CONFIG="/real", SECRET="secret")):
            self.test = fp.Session(self.root, Path("/bin/false"), Path("/bin/hc"))

    def test_environment_is_private_and_independent(self):
        env = self.test.env
        self.assertNotEqual(env["HC_SESSION"], "real")
        self.assertEqual({k for k in env if k.startswith("HC_")}, {"HC_SESSION"})
        self.assertFalse({"SECRET", "CORGI_CONFIG"} & env.keys())
        dirs = [Path(v) for k, v in env.items() if k.startswith("XDG_") or k == "HOME"]
        self.assertEqual(len(set(dirs)), 6)
        for directory in dirs:
            self.assertEqual(directory.parent, self.root)
            self.assertEqual(directory.stat().st_mode & 0o777, 0o700)
        with tempfile.TemporaryDirectory(dir="/tmp") as other:
            self.assertNotEqual(fp.environment(Path(other), Path("/bin/hc"))["HC_SESSION"], env["HC_SESSION"])

    def test_cwd_scope_excludes_neighbors_and_harness(self):
        listing = (f"p{os.getpid()}\nfcwd\nn/outside\np81\nfcwd\nn{self.root}\n"
                   f"p82\nfcwd\nn{self.root}/s/corgi\np83\nfcwd\nn{self.root}-other\n")
        with patch.object(sys, "platform", "darwin"), patch.object(subprocess, "check_output") as lsof:
            lsof.return_value = listing.encode()
            self.assertEqual(fp.scratch_pids(self.root), {81, 82})
            lsof.return_value = b""
            with self.assertRaises(RuntimeError):
                fp.scratch_pids(self.root)

    def test_failed_stop_rechecks_ownership_and_propagates_error(self):
        with patch.object(Path, "is_socket", return_value=True), patch.object(
            self.test, "call", side_effect=RuntimeError("stop failed")
        ), patch.object(fp.time, "sleep"), patch.object(
            fp, "scratch_pids", side_effect=[{20, 21}, {21}, set()]
        ), patch.object(os, "kill") as kill:
            with self.assertRaisesRegex(RuntimeError, "stop failed"):
                self.test.cleanup()
            kill.assert_called_once_with(21, signal.SIGTERM)

    def test_missing_socket_never_starts_a_core_for_cleanup(self):
        with patch.object(self.test, "call") as call, patch.object(self.test, "reap") as reap:
            self.test.cleanup()
            call.assert_not_called()
            reap.assert_called_once()

    def test_surviving_process_fails_the_run(self):
        with patch.object(fp.time, "sleep"), patch.object(fp, "scratch_pids", return_value={7}), \
                patch.object(os, "kill") as kill:
            with self.assertRaisesRegex(RuntimeError, "survived"):
                self.test.cleanup()
            kill.assert_called_with(7, signal.SIGKILL)

    def test_command_failure_or_empty_json_is_fatal(self):
        with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 1, b"", b"failure")):
            with self.assertRaisesRegex(RuntimeError, "failure"):
                self.test.task("list")
        with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0, b"", b"")):
            with self.assertRaises(json.JSONDecodeError):
                self.test.task("list")

    def test_missing_executable_has_no_metrics(self):
        result = subprocess.run([sys.executable, fp.__file__, "--binary", self.root / "missing"],
                                capture_output=True, timeout=5)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, b"")
        self.assertIn(b"footprint_runtime:", result.stderr)


if __name__ == "__main__":
    unittest.main()
