"""Run with python3 scripts/test_footprint_db.py. No hc or release binary required."""

import json
import os
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import call, patch

if __package__:
    from . import footprint_db as probe
else:
    import footprint_db as probe


class ScratchTests(unittest.TestCase):
    @patch.object(probe.sys, "platform", "linux")
    @patch.object(probe.os, "kill")
    def test_linux_zombie_and_live_process(self, kill):
        with patch.object(Path, "read_bytes", autospec=True) as read:
            read.return_value = b"42 (hc ) S \xff) Z 1 2 3"
            self.assertFalse(probe.alive(42))
            kill.assert_called_once_with(42, 0)
            read.assert_called_once_with(Path("/proc/42/stat"))
            read.return_value = b"42 (hc ) Z worker) S 1 2 3"
            self.assertTrue(probe.alive(42))

    @patch.object(probe.sys, "platform", "linux")
    @patch.object(probe.os, "kill")
    def test_unknown_proc_state_keeps_signal_result(self, kill):
        for result in (PermissionError(), FileNotFoundError(), b"", b"42 (hc)", b"43 (hc) Z 1"):
            with self.subTest(result=result), patch.object(Path, "read_bytes", side_effect=[result]):
                self.assertTrue(probe.alive(42))

    @patch.object(probe.sys, "platform", "darwin")
    @patch.object(probe.os, "kill", side_effect=[None, ProcessLookupError()])
    def test_signal_only_without_linux_procfs(self, kill):
        with patch.object(Path, "read_bytes") as read:
            self.assertTrue(probe.alive(42))
            self.assertFalse(probe.alive(42))
            read.assert_not_called()

    def test_private_environment_and_failure_cleanup(self):
        inherited = dict(HC_SESSION="other", HC_SOCKET="/other", HC_TERMINAL_SOCKET="/other",
                         HC_BIN="/other", HOME="/other", SECRET="private")
        with patch.dict(os.environ, inherited), patch.object(probe.shutil, "which", return_value="/hc"), \
                patch.object(probe.Core, "start"), patch.object(probe.Core, "stop") as stop:
            with self.assertRaisesRegex(RuntimeError, "test failure"):
                with probe.scratch(Path("/corgi")) as first, probe.scratch(Path("/corgi")) as second:
                    self.assertNotEqual(first.env["HC_SESSION"], second.env["HC_SESSION"])
                    self.assertNotEqual(first.root, second.root)
                    for core in (first, second):
                        env = core.env
                        self.assertEqual({k for k in env if k.startswith("HC_")}, {"HC_SESSION", "HC_SOCKET"})
                        self.assertNotIn("SECRET", env)
                        self.assertIn(core.root, core.socket.parents)
                        dirs = [Path(env[k]) for k in env if k.startswith("XDG_") or k == "HOME"]
                        self.assertEqual(len(set(dirs)), len(dirs))
                        for path in dirs:
                            self.assertEqual(path.parent, core.root)
                            self.assertEqual(path.stat().st_mode & 0o777, 0o700)
                    raise RuntimeError("test failure")
            self.assertEqual(stop.call_count, 2)
            self.assertFalse(first.root.exists() or second.root.exists())

    def test_only_local_labelled_supervisor(self):
        with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
            core = probe.Core(Path(tmp), Path("/corgi"), "/hc")
            core.id = "a" * 32
            core.store = core.state / core.id
            term = dict(address="t1b", state="live", labels={"corgi.supervisor": core.id},
                        cwd=str(core.store), argv=["/corgi", "task-supervisor"])
            with patch.object(core, "task", return_value=dict(core_id=core.id)), \
                    patch.object(core, "hc", side_effect=lambda *a: {"terminals": [term]} if a[0] == "ls" else term):
                self.assertEqual(core.supervisor(), "t1b")
                term["labels"]["corgi.supervisor"] = "other"
                with self.assertRaisesRegex(RuntimeError, "scratch supervisor"):
                    core.supervisor()
                term["address"] = "remote/t1"
                with self.assertRaisesRegex(RuntimeError, "local terminal"):
                    core.supervisor()

    def test_shutdown_still_runs_if_status_fails(self):
        with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
            core = probe.Core(Path(tmp), Path("/corgi"), "/hc")
            core.socket.touch()
            core.socket_identity = core.socket.stat()
            with patch.object(Path, "is_socket", return_value=True), \
                    patch.object(core, "hc", side_effect=[TimeoutError(), {"stopped": True}]) as hc:
                with self.assertRaises(TimeoutError):
                    core.stop()
                self.assertEqual(hc.call_args_list, [call("server", "status"), call("server", "stop")])
                core.socket.rename(core.root / "old")
                core.socket.touch()
                with self.assertRaisesRegex(RuntimeError, "replaced"):
                    core.stop()
                self.assertEqual(hc.call_count, 2)


class Measurements(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(tmp.cleanup)
        self.core = probe.Core(Path(tmp.name), Path("/corgi"), "/hc")
        self.core.store = self.core.state / "corgi/tasks/test"
        self.core.store.mkdir(parents=True)
        self.core.db = self.core.store / "tasks.db"
        self.core.session.mkdir(parents=True)
        (self.core.session / "state").write_bytes(b"core")

    def test_sidecars_and_evidence_are_separate_from_core(self):
        store = self.core.store
        self.core.db.write_bytes(b"database")
        empty = dict(completed=0, **probe.footprint(self.core, {}))
        self.assertEqual(empty["bytes"]["sqlite"], 8)
        for suffix in ("-wal", "-shm", "-journal"):
            (store / ("tasks.db" + suffix)).write_bytes(b"12")
        reports = {i: (i, "report", True) for i in (1, 2)}
        end = dict(completed=2, **probe.footprint(self.core, reports))
        self.assertEqual(end["bytes"]["sqlite"], 14)
        self.assertEqual(end["bytes"]["managed"], 14)
        self.assertEqual(end["bytes"]["total"], 18)
        self.assertEqual(end["evidence_files"], 0)
        self.assertEqual(end["evidence_directories"], 0)
        growth = probe.growth(empty, end)
        self.assertEqual(growth["bytes_per_completed"]["managed"], 3)
        self.assertEqual(growth["allocated_bytes_per_completed"]["evidence"], 0)

    def test_probe_rejects_leftovers_without_removing_them(self):
        self.core.db.write_bytes(b"database")
        reports = {1: (7, "report", True)}
        folder = self.core.store / "attempt-7"
        folder.mkdir()
        with self.assertRaisesRegex(RuntimeError, "1 directories and 0 evidence files"):
            probe.footprint(self.core, reports)
        for name in ("launch", "runner", "outcome", "control"):
            (folder / name).write_bytes(b"abc")
        with self.assertRaisesRegex(RuntimeError, "4 evidence files"):
            probe.footprint(self.core, reports)
        self.assertEqual((folder / "control").read_bytes(), b"abc")
        (folder / "alias").symlink_to(self.core.db)
        with self.assertRaisesRegex(RuntimeError, "unexpected file"):
            probe.footprint(self.core, reports)

    def test_retention_is_independent_of_snapshot(self):
        n = probe.DEFAULT_JOBS
        self.assertGreaterEqual(n, 70)
        reports = {i: (i, "done", i != 1) for i in range(1, n + 1)}
        requests = [dict(id=i, state="succeeded", tasks=[dict(attempt=i, state="succeeded",
                         report="done", unread=True)]) for i in range(n - 63, n + 1)]
        shown = probe.visible(dict(requests=requests), reports)
        self.assertEqual(probe.counts(shown), dict(read=0, unread=64))
        self.assertEqual(probe.counts(reports), dict(read=1, unread=n - 1))
        with self.assertRaisesRegex(RuntimeError, "snapshot"):
            probe.visible(dict(requests=requests[1:]), reports)

    def test_read_only_history_rejects_loss_and_duplicate_events(self):
        with self.assertRaises(sqlite3.OperationalError):
            probe.reader(self.core.db)
        self.assertFalse(self.core.db.exists())
        writer = sqlite3.connect(self.core.db)
        self.addCleanup(writer.close)
        store = Path(__file__).resolve().parents[1] / "crates/corgi-store/src"
        writer.executescript((store / "schema.sql").read_text())
        writer.executescript((store / "v2.sql").read_text())
        writer.executescript((store / "v3.sql").read_text())
        writer.executescript("""
            PRAGMA application_id=0x434F5247;
            PRAGMA user_version=3;
            CREATE TABLE unrelated (id INTEGER);
            INSERT INTO unrelated VALUES (1);
            INSERT INTO projects VALUES (1, 'test', '/', 0);
            INSERT INTO requests (id,project_id,caller,submission_key,body,route,fake,state,saved_ms)
            VALUES (1,1,'footprint','1','small job 000001','direct','complete','succeeded',0);
            INSERT INTO tasks (id,request_id,provider) VALUES (1,1,'fake');
            INSERT INTO attempts (id,task_id,state,terminal,report,read_ms,reserved_ms,finished_ms)
            VALUES (1,1,'succeeded','t2','Fake task 1 completed (attempt 1)',1,0,1);
        """)
        event = "INSERT INTO events(project_id, request_id, kind, recorded_ms) VALUES (1,1,?,0)"
        kinds = ["saved", *[{"task_changed": dict(task=1, attempt=1, state=state)}
                            for state in ("starting", "starting", "running", "succeeded")],
                 {"read": {"attempt": 1}}]
        receipts = [dict(request=1, task=1)]
        with writer:
            writer.executemany(event, [(json.dumps(kind),) for kind in kinds])
        with probe.reader(self.core.db) as db:
            self.assertEqual(probe.history(db, receipts)[1], {1: (1, "Fake task 1 completed (attempt 1)", False)})
            with self.assertRaises(sqlite3.OperationalError):
                db.execute("UPDATE attempts SET read_ms=NULL")
        for source, verify in ((1, 0), (None, 1)):
            with writer:
                writer.execute("UPDATE requests SET source_attempt=?, verification=?", (source, verify))
            with probe.reader(self.core.db) as db:
                with self.assertRaisesRegex(RuntimeError, "retained 0 of 1"):
                    probe.history(db, receipts)
        with writer:
            writer.execute("UPDATE requests SET source_attempt=NULL, verification=0")
            writer.execute("UPDATE attempts SET read_ms=NULL")
        with probe.reader(self.core.db) as db:
            with self.assertRaisesRegex(RuntimeError, "read state"):
                probe.history(db, receipts)
        with writer:
            writer.execute("UPDATE attempts SET read_ms=1")
            writer.execute("UPDATE events SET kind=? WHERE sequence=3", (json.dumps("saved"),))
        with probe.reader(self.core.db) as db:
            with self.assertRaisesRegex(RuntimeError, "changed events"):
                probe.history(db, receipts)
        with writer:
            writer.execute(event, (json.dumps("saved"),))
        with probe.reader(self.core.db) as db:
            with self.assertRaisesRegex(RuntimeError, "unexpected SQLite retention"):
                probe.history(db, receipts)


if __name__ == "__main__":
    unittest.main()
