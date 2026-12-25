#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Compare pinned Nota and NDMS release libraries through the same native ABI."""

import argparse
import json
import math
import os
import platform
import statistics
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent), str(HERE.parents[1] / "perf")]
import bench  # noqa: E402
import contract  # noqa: E402
import smoke  # noqa: E402

SCENARIOS = ("effect-base", "effect-04", "mix-1", "silent-32")
MODES = {
    "mode": "offline_serial",
    "threads": 0,
    "channels": 2,
    "rate": 48000,
    "block": 128,
    "frames": 8192,
    "query_count": 10000,
}
METRICS = {
    f"{subject}_{phase}_ns": limit
    for subject, limit in (
        ("query", 100),
        ("render", 500),
    )
    for phase in ("cold", "warm")
}
RELATIVE_LIMIT = 15.0
SIDES = ("native", "rust")


def pinned_file(source, name):
    return contract.run("git", "-C", source, "show", f"{contract.PIN}:{name}")


def checked_upstream(text):
    """Check work originally timed without checking several return codes."""
    marker = "namespace {\n"
    text = text.replace(
        marker,
        marker
        + """
void requirePerf(bool valid, const char* expression) {
    if (!valid) {
        std::fprintf(stderr, "P29: %s failed\\n", expression);
        std::exit(3);
    }
}
#define verified(condition) requirePerf((condition), #condition)
""",
        1,
    )
    for old, new in (
        (
            "    nota_transport_set_bpm(e, 120);",
            "    verified(nota_transport_set_bpm(e, 120) == NOTA_OK);",
        ),
        (
            "    nota_clip_set_notes(e, track, clip, notes.data(), (int)notes.size());",
            "    verified(clip >= 0 && nota_clip_set_notes(e, track, clip, notes.data(), (int)notes.size()) == NOTA_OK);",
        ),
        (
            '        if (id != "effect-base")',
            '        verified(t >= 0);\n        if (id != "effect-base")',
        ),
        (
            "            const int t = instrumentTrack(e, 6);",
            "            const int t = instrumentTrack(e, 6);\n            verified(t >= 0);",
        ),
        *(
            (
                f"            nota_track_add_builtin_device(e, t, {kind});",
                f"            verified(nota_track_add_builtin_device(e, t, {kind}) >= 0);",
            )
            for kind in (0, 1, 3, 7)
        ),
        (
            "    if (!build(e, id)) {",
            "    verified(e && nota_engine_is_running(e) == 0);\n"
            "    verified(nota_engine_set_render_threads(e, 0) == NOTA_OK && nota_engine_render_threads(e) == 0);\n"
            "    verified(nota_engine_set_offline_render(e, 1, kSampleRate) == NOTA_OK);\n"
            "    if (!build(e, id)) {",
        ),
        (
            "    nota_transport_set_loop(e, 1, 0.0, 16.0);",
            "    verified(nota_transport_set_loop(e, 1, 0.0, 16.0) == NOTA_OK);",
        ),
        (
            "    nota_transport_seek(e, 0.0);",
            "    verified(nota_transport_seek(e, 0.0) == NOTA_OK);",
        ),
        (
            "    nota_transport_play(e);",
            "    verified(nota_transport_is_playing(e) == 0 && nota_transport_play(e) == NOTA_OK);",
        ),
        (
            "        nota_engine_render_offline_at(e, buf.data(), kBlock, kSampleRate);",
            "        verified(nota_engine_render_offline_at(e, buf.data(), kBlock, kSampleRate) == NOTA_OK);",
        ),
        (
            '    if (id == "audio-tails-8") { // stop while',
            "    verified(nota_transport_is_playing(e) == 1 && nota_transport_loop_enabled(e) == 1);\n"
            '    if (id == "audio-tails-8") { // stop while',
        ),
        (
            "        for (float v : buf) peak = std::max(peak, std::fabs(v));",
            "        for (float v : buf) {\n"
            "            verified(std::isfinite(v));\n"
            "            peak = std::max(peak, std::fabs(v));\n"
            "        }",
        ),
    ):
        if old not in text:
            raise ValueError(
                "pinned perf scenario source does not match status instrumentation"
            )
        text = text.replace(old, new)
    return text


def prepare(source, capture, rust, abi_report, work):
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise ValueError("this benchmark requires macOS arm64")
    if not work.is_dir() or any(work.iterdir()):
        raise ValueError("prepare requires an empty scratch directory")
    capture = bench.read_json(capture)
    original = Path(capture["library"]["path"]).resolve()
    native_sha = contract.sha256(original)
    rust_sha = contract.sha256(rust)
    receipt = bench.read_json(abi_report)
    triple = contract.run("clang", "-dumpmachine").strip()
    if (
        capture["original_commit"] != contract.PIN
        or capture["library"]["sha256"] != native_sha
    ):
        raise ValueError(
            "native capture does not bind this library to the pinned original"
        )
    if (
        receipt["library_sha256"] != rust_sha
        or receipt["target"] != triple
        or receipt.get("original_commit", receipt.get("pinned_revision"))
        != contract.PIN
        or not receipt.get(
            "clients", receipt.get("evidence_bound_to_library_and_target")
        )
    ):
        raise ValueError("the Rust library requires matching ABI evidence")
    cache = (original.parent / "CMakeCache.txt").read_text(encoding="utf-8")
    if "CMAKE_BUILD_TYPE:STRING=Release" not in cache:
        raise ValueError("the native capture was not produced by a Release build")
    fixture = bench.read_json(bench.FIXTURE / "reference.json")
    if fixture["original_commit"] != contract.PIN or any(
        contract.sha256(bench.FIXTURE / fixture[key]["path"]) != fixture[key]["sha256"]
        or fixture[key]["sha256"] != capture[key]["sha256"]
        for key in ("impulse", "reference")
    ):
        raise ValueError("capture and checked-in PCM fixture differ")
    if original.samefile(rust) or native_sha == rust_sha:
        raise ValueError("the two engines must be distinct dynamic libraries")

    includes = work / "include/nota"
    (includes / "math").mkdir(parents=True)
    (includes / "nota_engine.h").write_text(
        contract.pinned_header(source), encoding="utf-8"
    )
    (includes / "math/Constants.h").write_text(
        pinned_file(
            source, "src/native/nota.engine/modules/math/include/nota/math/Constants.h"
        ),
        encoding="utf-8",
    )
    upstream = work / "nota_perf.cpp"
    upstream.write_text(
        checked_upstream(pinned_file(source, "tests/perf/nota_perf.cpp")),
        encoding="utf-8",
    )
    (work / "perf-gate.py").write_text(
        pinned_file(source, "scripts/perf-gate.py"), encoding="utf-8"
    )
    libs = {"native": original, "rust": rust}
    binaries = {}
    for side, library in libs.items():
        for name, command, input_path in (
            (
                "abi",
                ["clang", "-std=c11", "-Wall", "-Wextra", "-Werror"],
                HERE / "probe.c",
            ),
            ("upstream", ["clang++", "-std=c++20"], upstream),
        ):
            executable = work / f"{side}-{name}"
            smoke.checked_process(
                [
                    *command,
                    "-O3",
                    "-UNDEBUG",
                    "-I",
                    work / "include",
                    input_path,
                    library,
                    f"-Wl,-rpath,{library.parent}",
                    "-o",
                    executable,
                ],
                executable.with_suffix(".build.log"),
                bench.isolated_env(work),
            )
            binaries[executable.name] = contract.sha256(executable)
    library_digests = {"native": native_sha, "rust": rust_sha}
    if any(contract.sha256(lib) != library_digests[side] for side, lib in libs.items()):
        raise ValueError("a library changed during preparation")
    bench.write_json(
        work / "setup.json",
        {
            "original_commit": contract.PIN,
            "target": triple,
            "libraries": {
                side: {"path": str(library), "sha256": library_digests[side]}
                for side, library in libs.items()
            },
            "binaries": binaries,
            "fixture": fixture,
            "compiler": contract.run("clang", "--version").splitlines()[0],
            "pinned_scenario_source_sha256": contract.sha256(upstream),
            "pinned_comparator_sha256": contract.sha256(work / "perf-gate.py"),
            "profile": {
                "native": "CMake Release",
                "rust": "Cargo release provided by caller",
            },
        },
    )


def sample(work, destination, setup, side, trial, scenario, expected):
    library = Path(setup["libraries"][side]["path"])
    sample_dir = destination / f"{scenario or 'abi'}-{trial:02d}-{side}"
    sample_dir.mkdir()
    pcm = {phase: sample_dir / f"{phase}.f32le" for phase in ("cold", "warm")}
    env = bench.isolated_env(work)
    env.update(
        DYLD_PRINT_LIBRARIES="1", NOTA_DATA_DIR=str(sample_dir), TMPDIR=str(sample_dir)
    )
    arguments = (
        ["run", scenario, "1"]
        if scenario
        else [
            bench.FIXTURE / "impulse.wav",
            sample_dir,
            *pcm.values(),
        ]
    )
    binary = work / f"{side}-{'upstream' if scenario else 'abi'}"
    row = {
        "side": side,
        "trial": trial,
        "scenario": scenario or "abi",
        "status": "fail",
    }
    try:
        start = time.perf_counter_ns()
        with (
            (sample_dir / "stderr.log").open("wb") as err,
            (sample_dir / "stdout.log").open("wb") as out,
        ):
            result = subprocess.run(
                [binary, *arguments],
                cwd=sample_dir,
                env=env,
                stdout=out,
                stderr=err,
                check=False,
                timeout=30,
            )
        row["process_wall_ms"] = (time.perf_counter_ns() - start) / 1e6
        row["returncode"] = result.returncode
        result.check_returncode()
        row["loaded"] = smoke.verify_loader(sample_dir / "stderr.log", library)
        stdout = (sample_dir / "stdout.log").read_text(encoding="utf-8")
        if scenario:
            scenario_id, label, wall_ms, peak = stdout.strip().split("\t")
            wall_ms, peak = float(wall_ms), float(peak)
            if (
                scenario_id != scenario
                or not math.isfinite(wall_ms)
                or not math.isfinite(peak)
                or wall_ms <= 0
            ):
                raise ValueError("invalid pinned perf scenario output")
            if (peak <= 1e-6) != (scenario == "silent-32"):
                raise ValueError("scenario unexpectedly silent or audible")
            row.update(
                label=label,
                wall_ms_per_second=wall_ms,
                peak=peak,
                mode="offline_serial",
                rate=48000,
                block=512,
                threads=0,
            )
        else:
            values = json.loads(stdout)
            if (
                values.keys() != MODES.keys() | METRICS.keys()
                or any(values[key] != value for key, value in MODES.items())
                or any(
                    type(values[key]) is not int or values[key] <= 0 for key in METRICS
                )
            ):
                raise ValueError(
                    "invalid ABI state, processing mode, count or duration"
                )
            row.update(values)
            row["pcm"] = {
                phase: bench.validate_pcm(path, expected) for phase, path in pcm.items()
            }
            if any(
                record["sha256"] != setup["fixture"]["reference"]["sha256"]
                for record in row["pcm"].values()
            ):
                raise ValueError("canonical PCM differs byte for byte")
        row["status"] = "pass"
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        row["error"] = str(error)
    return row


def summarize(rows, metric, scale):
    stats = {}
    for side in SIDES:
        points = sorted(
            row[metric] / scale
            for row in rows
            if row["side"] == side and row["status"] == "pass"
        )
        if points:
            stats[side] = {
                "median": statistics.median(points),
                "range": [points[0], points[-1]],
                "samples": len(points),
            }
    return stats


def relative_percent(stats):
    if len(stats) != 2:
        return None
    return (stats["rust"]["median"] / stats["native"]["median"] - 1) * 100


def validate_build(work, setup):
    for lib in setup["libraries"].values():
        if contract.sha256(Path(lib["path"])) != lib["sha256"]:
            raise ValueError("a library changed after preparation")
    for name, digest in setup["binaries"].items():
        if contract.sha256(work / name) != digest:
            raise ValueError("a benchmark executable changed after preparation")
    for key in ("impulse", "reference"):
        fixture = setup["fixture"][key]
        if contract.sha256(bench.FIXTURE / fixture["path"]) != fixture["sha256"]:
            raise ValueError("a reference fixture changed after preparation")


def run(work, output, mode, pairs):
    if not output.is_dir() or any(output.iterdir()):
        raise ValueError("run requires a different empty scratch directory")
    if pairs < 5:
        raise ValueError("at least five interleaved pairs are required")
    setup = bench.read_json(work / "setup.json")
    validate_build(work, setup)
    load_before = os.getloadavg()
    expected = bench.pcm_samples(bench.FIXTURE / "offline128.f32le")
    scenarios = SCENARIOS if mode == "upstream" else (None,)
    rows = []
    for scenario in scenarios:
        for trial in range(pairs + int(mode == "canonical")):
            for side in SIDES if trial % 2 == 0 else reversed(SIDES):
                rows.append(
                    sample(work, output, setup, side, trial, scenario, expected)
                )
    validate_build(work, setup)
    summaries = {}
    if mode == "canonical":
        for metric, limit in METRICS.items():
            stats = summarize([row for row in rows if row["trial"] > 0], metric, 1e6)
            delta = relative_percent(stats)
            all_rust_ms = [
                row[metric] / 1e6
                for row in rows
                if row["side"] == "rust" and row["status"] == "pass"
            ]
            summaries[metric] = {
                "milliseconds": stats,
                "first_process_ms": {
                    row["side"]: row[metric] / 1e6
                    for row in rows
                    if row["trial"] == 0 and row["status"] == "pass"
                },
                "relative_percent": delta,
                "relative_pass": len(stats) == 2
                and all(stat["samples"] == pairs for stat in stats.values())
                and delta <= RELATIVE_LIMIT,
                "absolute_limit_ms": limit,
                "absolute_pass": len(all_rust_ms) == pairs + 1
                and max(all_rust_ms) <= limit,
            }
    else:
        timing = {}
        for side in SIDES:
            timing[side] = output / f"{side}.tsv"
            timing[side].write_text(
                "".join(
                    f"{row['scenario']}\t{row['wall_ms_per_second']}\n"
                    for row in rows
                    if row["side"] == side and row["status"] == "pass"
                ),
                encoding="utf-8",
            )
        empty_work = output / "callgrind-not-run.tsv"
        empty_work.touch()
        comparator = work / "perf-gate.py"
        if contract.sha256(comparator) != setup["pinned_comparator_sha256"]:
            raise ValueError("the pinned timing comparator changed after preparation")
        suspects = set(
            contract.run(
                sys.executable,
                comparator,
                empty_work,
                empty_work,
                "--timing",
                timing["native"],
                timing["rust"],
                "--time-suspects",
            ).splitlines()
        )
        for scenario in scenarios:
            group = [row for row in rows if row["scenario"] == scenario]
            stats = summarize(group, "wall_ms_per_second", 1)
            summaries[scenario] = {
                "milliseconds_per_second": stats,
                "relative_percent": relative_percent(stats),
                "pinned_timing_verdict": (
                    "not_comparable"
                    if any(row["status"] != "pass" for row in group)
                    else ("suspect" if scenario in suspects else "within_limit")
                ),
            }
    valid = all(row["status"] == "pass" for row in rows)
    pass_limits = (
        all(row["relative_pass"] and row["absolute_pass"] for row in summaries.values())
        if mode == "canonical"
        else all(
            row["pinned_timing_verdict"] == "within_limit" for row in summaries.values()
        )
    )
    bench.write_json(
        output / "report.json",
        {
            **setup,
            "mode": mode,
            "pairs": pairs,
            "host_cores": os.cpu_count(),
            "load_before": load_before,
            "load_after": os.getloadavg(),
            "summary": summaries,
            "runtime_pass": valid,
            "limits_pass": pass_limits,
            "samples": rows,
            "repeatability": "interleaved fresh processes, no OS cache purge",
            "instruction_gate": "not_run",
        },
    )
    print(output / "report.json")
    return int(not (valid and pass_limits))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    prep = commands.add_parser("prepare")
    for name in ("source", "capture", "rust", "abi-report", "work"):
        prep.add_argument(f"--{name}", type=Path, required=True)
    go = commands.add_parser("run")
    go.add_argument("work", type=Path)
    go.add_argument("output", type=Path)
    go.add_argument("--mode", choices=("canonical", "upstream"), default="canonical")
    go.add_argument("--pairs", type=int, default=20)
    a = parser.parse_args()
    try:
        if a.command == "prepare":
            prepare(
                *(
                    getattr(a, name).resolve()
                    for name in (
                        "source",
                        "capture",
                        "rust",
                        "abi_report",
                        "work",
                    )
                )
            )
            return 0
        return run(a.work.resolve(), a.output.resolve(), a.mode, a.pairs)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        print(f"ABI performance: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
