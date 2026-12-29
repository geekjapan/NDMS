#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Compare engine render scenarios with a base revision.

Exit status 0 means every scenario passed both checks, 1 means a scenario failed,
and 2 means that something could not be measured. An unmeasured check never passes.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
SOURCES = HERE / "gate"
CRATES = ("effects", "engine", "instruments", "media", "project")
SIDES = ("base", "head")
INSTRUCTION_LIMIT = 0.01
TIME_LIMIT = 0.15
# Stepping costs about 10,000 times the instruction itself, so it renders fewer blocks.
BLOCKS = {"valgrind": 64, "step": 2}
REPEATS = 5
ROUNDS = 3
SUSPECT_ROUNDS = 12


class NotMeasured(Exception):
    pass


def judge(base, head, limit):
    """`base` and `head` hold every sample. The fastest or smallest one represents a side."""
    if not base or not head:
        return {"status": "not_run"}
    before, after = min(base), min(head)
    return {"status": "fail" if after - before > before * limit else "pass", "base": before, "head": after,
            "change": (after - before) / before, "limit": limit}


def verdict(rows):
    checks = [row[check]["status"] for row in rows for check in ("instructions", "time")]
    if "fail" in checks:
        return "fail"
    return "pass" if checks and set(checks) == {"pass"} else "not_run"


def build(root, work, side, jobs):
    """Build one scenario source against the engine in `root`, with that revision's lock file."""
    crate = work / f"{side}-crate"
    crate.mkdir()
    paths = "".join(f"ndms-{name} = {{ path = {json.dumps(str(root / 'crates' / name))} }}\n" for name in CRATES)
    (crate / "Cargo.toml").write_text(
        '[package]\nname = "ndms-perf-scenarios"\nversion = "0.0.0"\nedition = "2024"\n\n'
        f'[[bin]]\nname = "scenarios"\npath = {json.dumps(str(SOURCES / "scenarios.rs"))}\n\n'
        f'[dependencies]\n{paths}serde_json = "1"\n\n'
        f'[patch.crates-io]\ndispatch = {{ path = {json.dumps(str(root / "crates/dispatch-main"))} }}\n\n'
        '[profile.release]\ndebug = "line-tables-only"\n\n[workspace]\n'
    )
    shutil.copyfile(root / "Cargo.lock", crate / "Cargo.lock")
    log = work / f"{side}-build.log"
    with log.open("wb") as stream:
        built = subprocess.run(["cargo", "build", "--release", "-j", str(jobs)], cwd=crate,
                               env={**os.environ, "CARGO_TARGET_DIR": str(crate / "target")},
                               stdout=stream, stderr=subprocess.STDOUT)
    if built.returncode:
        raise NotMeasured(f"The {side} revision could not build the scenarios. See {log}")
    # Both programs run from paths of equal length, which keeps their stacks aligned alike.
    program = work / side / "scenarios"
    program.parent.mkdir()
    shutil.copy2(crate / "target/release/scenarios", program)
    return program


def output(command, *, env=None):
    with tempfile.TemporaryDirectory(prefix="ndms-perf-") as scratch:
        result = subprocess.run([*map(str, command)], cwd=scratch, capture_output=True, text=True,
                                env={"PATH": os.environ.get("PATH", os.defpath), **(env or {})})
        if result.returncode:
            raise NotMeasured(f"{Path(command[0]).name} {' '.join(map(str, command[1:]))}: {result.stderr.strip()[-300:]}")
        return result.stdout


def count_with_valgrind(tool, program, name, blocks):
    with tempfile.TemporaryDirectory(prefix="ndms-callgrind-") as scratch:
        report = Path(scratch) / "callgrind.out"
        output([tool, "--tool=callgrind", f"--callgrind-out-file={report}", "--collect-atstart=no",
                "--toggle-collect=ndms_perf_region", program, "count", name, blocks])
        for line in report.read_text().splitlines():
            if line.startswith("totals:"):
                return int(line.split()[1])
    raise NotMeasured("Valgrind did not report an instruction count")


def count_with_steps(tool, program, name, blocks):
    return int(output([tool, program, "count", name, blocks], env={"NDMS_PERF_STOP": "1"}))


def find_counter(work, program):
    """Return a method that has just counted one scenario, so a refusal is known before the run."""
    reasons = []
    for method, count in (("valgrind", count_with_valgrind), ("step", count_with_steps)):
        try:
            if method == "valgrind":
                tool = shutil.which("valgrind")
                if tool is None:
                    raise NotMeasured("Valgrind is not installed")
            else:
                tool = work / "step"
                if sys.platform != "linux":
                    raise NotMeasured("single-stepping needs Linux")
                compiled = subprocess.run(["cc", "-O2", str(SOURCES / "step.c"), "-o", str(tool)],
                                          capture_output=True, text=True)
                if compiled.returncode:
                    raise NotMeasured(compiled.stderr.strip()[-300:])
            if count(tool, program, "effect-base", 1) <= 0:
                raise NotMeasured("the count was zero")
            return method, lambda *run: count(tool, *run), None
        except (NotMeasured, OSError) as error:
            reasons.append(f"{method}: {error}")
    return None, None, "; ".join(reasons)


def timings(programs, names, rounds, samples):
    # Alternate the sides so that slow drifts in machine load reach both.
    for turn in range(rounds):
        for name in names:
            for side in SIDES if turn % 2 == 0 else reversed(SIDES):
                samples[name][side].extend(map(int, output([programs[side], "time", name, REPEATS]).split()))


def measure(programs, names, counter, blocks, jobs):
    def counted(run):
        name, side = run
        return counter(programs[side], name, blocks)

    runs = [(name, side) for name in names for side in SIDES]
    counts = {name: {side: [] for side in SIDES} for name in names}
    if counter:
        # The count does not depend on machine load, unlike the timings that follow.
        with ThreadPoolExecutor(jobs) as pool:
            for (name, side), count in zip(runs, pool.map(counted, runs)):
                counts[name][side].append(count)
    samples = {name: {side: [] for side in SIDES} for name in names}
    timings(programs, names, ROUNDS, samples)
    suspects = [name for name in names
                if judge(samples[name]["base"], samples[name]["head"], TIME_LIMIT)["status"] == "fail"]
    timings(programs, suspects, SUSPECT_ROUNDS, samples)
    return [{
        "scenario": name,
        "instructions": judge(counts[name]["base"], counts[name]["head"], INSTRUCTION_LIMIT),
        "time": {**judge(samples[name]["base"], samples[name]["head"], TIME_LIMIT),
                 "samples": len(samples[name]["head"])},
    } for name in names]


def table(report):
    def cell(check):
        return check["status"] if "change" not in check else f"{check['status']} {check['change']:+.2%}"

    lines = [f"Engine performance against {report['base']}: {report['status']}", "",
             "| Scenario | Instructions (limit +1%) | Time (limit +15%) |", "| --- | --- | --- |"]
    lines += [f"| {row['scenario']} | {cell(row['instructions'])} | {cell(row['time'])} |" for row in report["scenarios"]]
    lines += [f"\n{note}" for note in report["notes"]]
    return "\n".join(lines) + "\n"


def run(base, work, pattern, jobs):
    revision = subprocess.check_output(["git", "rev-parse", "--verify", f"{base}^{{commit}}"], cwd=REPO, text=True).strip()
    checkout = work / "source"
    checkout.mkdir()
    with subprocess.Popen(["git", "archive", revision], cwd=REPO, stdout=subprocess.PIPE) as archive:
        subprocess.run(["tar", "-x", "-C", checkout], stdin=archive.stdout, check=True)
    if archive.returncode:
        raise NotMeasured("Could not export the base revision")
    with ThreadPoolExecutor(2) as pool:
        built = [pool.submit(build, root, work, side, max(1, jobs // 2)) for side, root in zip(SIDES, (checkout, REPO))]
        programs = dict(zip(SIDES, (job.result() for job in built)))
    listed = {side: output([programs[side], "list"]).split() for side in SIDES}
    names = [name for name in listed["head"] if name in listed["base"] and pattern in name]
    notes = []
    added = [name for name in listed["head"] if name not in listed["base"]]
    removed = [name for name in listed["base"] if name not in listed["head"]]
    if added:
        notes.append(f"New scenarios without a base: {', '.join(added)}")
    if removed:
        raise NotMeasured(f"The head no longer has these scenarios: {', '.join(removed)}")
    method, counter, reason = find_counter(work, programs["head"])
    if reason:
        notes.append(f"Instructions were not counted. {reason}")
    rows = measure(programs, names, counter, BLOCKS.get(method, 1), jobs)
    return {"base": revision, "status": verdict(rows), "counter": method, "scenarios": rows, "notes": notes}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base", required=True, help="revision to compare the working tree with")
    parser.add_argument("--report", type=Path, help="write report.json and report.md to this existing folder")
    parser.add_argument("--only", default="", help="measure scenarios whose name contains this text")
    parser.add_argument("--jobs", type=int, default=int(os.environ.get("CARGO_BUILD_JOBS", os.cpu_count() or 1)))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="ndms-gate-") as scratch:
        try:
            report = run(args.base, Path(scratch), args.only, args.jobs)
        except (NotMeasured, subprocess.CalledProcessError, OSError) as error:
            report = {"base": args.base, "status": "not_run", "counter": None, "scenarios": [], "notes": [str(error)]}
            for log in sorted(Path(scratch).glob("*-build.log")):
                print(log.read_text(errors="replace")[-3000:], file=sys.stderr)
    if args.report:
        (args.report / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        (args.report / "report.md").write_text(table(report))
    print(table(report))
    return {"pass": 0, "fail": 1}.get(report["status"], 2)


if __name__ == "__main__":
    raise SystemExit(main())
