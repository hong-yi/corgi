#!/usr/bin/env python3
"""Measure the release footprint in scratch sessions. See docs/dev/footprint.md."""

import argparse
import json
import math
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
BUDGET_VERSION = 1


def build():
    output = subprocess.check_output([
        "cargo", "build", "--release", "--locked", "-p", "corgi-tui", "--bin", "corgi",
        "--message-format=json-render-diagnostics",
    ], cwd=ROOT)
    # Cargo knows the actual target directory, including config and cross-target paths.
    binary, = (m["executable"] for m in map(json.loads, output.splitlines())
               if m["reason"] == "compiler-artifact" and m["target"]["name"] == "corgi" and m["executable"])
    return Path(binary)


def probe(name, binary, *args):
    script = ROOT / "scripts" / f"footprint_{name}.py"
    command = [sys.executable, script, "--binary", binary, *args]
    # Let the probe finish scratch teardown on Ctrl-C. run() can kill it mid-cleanup.
    with subprocess.Popen(command, stdout=subprocess.PIPE) as child:
        try:
            output, _ = child.communicate()
        except KeyboardInterrupt:
            child.communicate()
            raise
        if child.returncode:
            raise RuntimeError(f"{name} probe failed with exit code {child.returncode}")
    return json.loads(output)


def review(runtime, db):
    candidate = runtime["candidate"]
    baseline = runtime.get("baseline")
    active = candidate["managed_active"]
    if active["runners"]["processes"] != 4:
        raise ValueError("expected four simulated workers")
    retry = db["samples"]["after_retry"]
    if (db["supervisor_restarted"] is not True or db["retry_idempotent"] is not True
            or retry["completed"] != db["jobs"] or db["jobs"] <= db["snapshot_limit"]
            or retry["outside_snapshot"] != db["jobs"] - db["snapshot_limit"]):
        raise ValueError("incomplete history, restart or retry check")

    rows = []

    def metric(name, value, ceiling, base=None, allowance=None):
        if not math.isfinite(value) or (base is not None and not math.isfinite(base)):
            raise ValueError(f"invalid measurement for {name}")
        limit = ceiling
        delta = None
        if base is not None:
            delta = value - base
            limit = min(ceiling, base + allowance)
        rows.append(dict(metric=name, candidate=value, baseline=base, delta=delta, limit=limit,
                         review=value > limit))

    metric("Binary MiB", candidate["binary_bytes"] / 2**20, 12,
           baseline["binary_bytes"] / 2**20 if baseline else None, 1)
    for kind, ceiling in (("cold", 500), ("warm", 150)):
        for rank in ("p50", "p95"):
            key = rank + "_ms"
            base = baseline["startup"][kind][key] if baseline else None
            metric(f"{kind} {rank} ms", candidate["startup"][kind][key], ceiling,
                   base, max(25, base * .25) if baseline else None)

    for load, label, rss, cpu, count in (
        ("ordinary_idle", "Shell idle", 64, 2, 6),
        ("managed_idle", "Inbox idle", 96, 3, 7),
        ("managed_active", "4 simulated workers", 128, 10, 11),
    ):
        current = candidate[load]["total"]
        base = baseline[load]["total"] if baseline and load == "ordinary_idle" else None
        metric(f"{label} peak RSS MiB", current["peak_rss_kib"] / 1024, rss,
               base["peak_rss_kib"] / 1024 if base else None, 8)
        metric(f"{label} CPU %", current["cpu_pct"], cpu, base["cpu_pct"] if base else None, 1)
        metric(f"{label} processes", current["processes"], count, base["processes"] if base else None, 0)

    growth = db["growth"]["overall"]
    for group, ceiling, allocated in (("sqlite", 4, 8), ("managed", 8, 32), ("total", 16, 64)):
        metric(f"{group} KiB/job", growth["bytes_per_completed"][group] / 1024, ceiling)
        metric(f"{group} allocated KiB/job", growth["allocated_bytes_per_completed"][group] / 1024, allocated)
    return rows


def render(report):
    def number(value, sign=""):
        if value is None:
            return "-"
        return format(value, sign + (".3f" if isinstance(value, float) else "d"))

    print(f"Footprint · provisional budgets v{report['budget_version']} · totals include hc and helpers")
    print(f"{'':32} {'baseline':>9} {'candidate':>10} {'delta':>9} {'limit':>9}")
    for row in report["metrics"]:
        print(f"{row['metric']:32} {number(row['baseline']):>9} {number(row['candidate']):>10} "
              f"{number(row['delta'], '+'):>9} {number(row['limit']):>9}"
              + ("  WARN" if row["review"] else ""))
    db = report["database"]
    retry = db["samples"]["after_retry"]
    print(f"After restart and idempotent retry, {retry['completed']} reports retained, "
          f"{retry['outside_snapshot']} outside the {db['snapshot_limit']}-entry snapshot.")
    print(db["retention"])
    print(f"Metrics over budget for review — {report['warnings']}")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", "--candidate", type=Path, help="use this candidate instead of building")
    parser.add_argument("--baseline", type=Path, help="compare size, startup and ordinary idle against this binary")
    parser.add_argument("--json", action="store_true", help="include raw measurements and budget results as JSON")
    parser.add_argument("--strict", action="store_true", help="fail on budget warnings")
    args = parser.parse_args(argv)

    binary = (args.binary or build()).resolve(strict=True)
    baseline = args.baseline.resolve(strict=True) if args.baseline else None
    extra = ["--baseline", baseline] if baseline else []
    runtime = probe("runtime", binary, *extra)
    if baseline and not runtime.get("baseline"):
        raise ValueError("missing baseline measurements")
    print(f"{binary}: history growth, restart and retry", file=sys.stderr)
    db = probe("db", binary)
    metrics = review(runtime, db)
    warnings = sum(row["review"] for row in metrics)
    report = dict(schema_version=1, budget_version=BUDGET_VERSION, candidate=str(binary),
                  baseline=str(baseline) if baseline else None, runtime=runtime, database=db,
                  metrics=metrics, warnings=warnings)
    if args.json:
        print(json.dumps(report, indent=2, allow_nan=False))
    else:
        render(report)
    return 1 if args.strict and warnings else 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (Exception, KeyboardInterrupt) as exc:
        print(f"footprint: {exc}", file=sys.stderr)
        sys.exit(2)
