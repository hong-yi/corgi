"""Offline checks for the combined footprint command."""

import contextlib
import io
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import call, patch

if __package__:
    from . import footprint as fp
else:
    import footprint as fp


def measurements():
    def load(n):
        return dict(total=dict(processes=n, peak_rss_kib=20480, cpu_pct=.4))

    def ordinary():
        return dict(binary_bytes=8 << 20, ordinary_idle=load(6),
                    startup={kind: dict(p50_ms=50, p95_ms=100) for kind in ("cold", "warm")})

    candidate = dict(ordinary(), managed_idle=load(7),
                     managed_active=dict(load(11), runners=dict(processes=4)))
    growth = dict(bytes_per_completed=dict(sqlite=1024, managed=2048, total=4096),
                  allocated_bytes_per_completed=dict(sqlite=2048, managed=16384, total=32768))
    db = dict(supervisor_restarted=True, retry_idempotent=True, jobs=72, snapshot_limit=64,
              samples=dict(after_retry=dict(completed=72, outside_snapshot=8)),
              growth=dict(overall=growth), retention="Unbounded history.")
    return dict(candidate=candidate, baseline=ordinary()), db


class FootprintTests(unittest.TestCase):
    def setUp(self):
        self.runtime, self.db = measurements()

    def test_locked_build_uses_cargo_artifact_and_no_baseline(self):
        del self.runtime["baseline"]
        binary = Path(__file__).resolve()
        artifact = dict(reason="compiler-artifact", target=dict(name="corgi"), executable=str(binary))
        output = json.dumps(artifact) + '\n{"reason":"build-finished"}'
        with patch.object(subprocess, "check_output", return_value=output) as build, \
                patch.object(fp, "probe", side_effect=[self.runtime, self.db]) as probe, \
                contextlib.redirect_stderr(io.StringIO()), \
                contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(fp.main(["--strict"]), 0)
        self.assertIn("--locked", build.call_args.args[0])
        self.assertIn("--release", build.call_args.args[0])
        self.assertEqual(probe.call_args_list, [call("runtime", binary), call("db", binary)])
        self.assertIn("4 simulated workers", out.getvalue())
        self.assertIn("Unbounded history", out.getvalue())

    def test_baseline_warns_and_strict_fails_with_same_json(self):
        self.runtime["candidate"]["binary_bytes"] += 2 << 20
        binary = Path(__file__).resolve()
        base = binary.parent / "footprint.py"
        args = ["--binary", str(binary), "--baseline", str(base), "--json"]
        for flags, status in (([], 0), (["--strict"], 1)):
            with patch.object(fp, "build", side_effect=AssertionError), \
                    patch.object(fp, "probe", side_effect=[self.runtime, self.db]) as probe, \
                    contextlib.redirect_stderr(io.StringIO()), \
                    contextlib.redirect_stdout(io.StringIO()) as out:
                self.assertEqual(fp.main(args + flags), status)
            self.assertEqual(probe.call_args_list, [call("runtime", binary, "--baseline", base), call("db", binary)])
            report = json.loads(out.getvalue())
            self.assertEqual(report["warnings"], 1)
            warning, = [m for m in report["metrics"] if m["review"]]
            self.assertEqual((warning["metric"], warning["delta"], warning["limit"]), ("Binary MiB", 2, 9))
            self.assertEqual(report["database"], self.db)

    def test_allocated_growth_and_absolute_limit_without_baseline(self):
        del self.runtime["baseline"]
        self.runtime["candidate"]["managed_idle"]["total"]["cpu_pct"] = 20
        self.db["growth"]["overall"]["allocated_bytes_per_completed"]["managed"] = 1000000
        rows = fp.review(self.runtime, self.db)
        self.assertEqual([r["metric"] for r in rows if r["review"]],
                         ["Inbox idle CPU %", "managed allocated KiB/job"])

    def test_baseline_allowances_for_startup_and_process_count(self):
        self.runtime["baseline"]["ordinary_idle"]["total"]["processes"] = 5
        self.runtime["candidate"]["startup"]["cold"] = dict(p50_ms=75, p95_ms=126)
        warnings = [r["metric"] for r in fp.review(self.runtime, self.db) if r["review"]]
        self.assertEqual(warnings, ["cold p95 ms", "Shell idle processes"])

    def test_invalid_binary_is_fatal_without_strict(self):
        result = subprocess.run([sys.executable, fp.__file__, "--binary", fp.ROOT, "--json"], capture_output=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn(b"runtime probe failed", result.stderr)
        self.assertEqual(result.stdout, b"")

    def test_functional_failures_never_become_warnings(self):
        for key in ("supervisor_restarted", "retry_idempotent"):
            with self.assertRaises(ValueError):
                fp.review(self.runtime, dict(self.db, **{key: False}))
        self.runtime["candidate"]["managed_active"]["runners"]["processes"] = 3
        with self.assertRaises(ValueError):
            fp.review(self.runtime, self.db)


if __name__ == "__main__":
    unittest.main()
