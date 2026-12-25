# SPDX-License-Identifier: AGPL-3.0-only

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import statistics
import struct
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
FIXTURE = REPO / "tests/reference"
FRAMES = 8192
CHANNELS = 2
RATE = 48000
BLOCK = 128
TOLERANCE = 1e-6


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def read_json(path):
    return json.loads(path.read_text())


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, allow_nan=False) + "\n")


def isolated_env(work):
    env = {
        key: value for key, value in os.environ.items() if not key.startswith("DYLD_")
    }
    env.pop("NOTA_DATA_DIR", None)
    env.update(
        DOTNET_CLI_HOME=str(work / "dotnet"),
        DOTNET_CLI_TELEMETRY_OPTOUT="1",
        DOTNET_GENERATE_ASPNET_CERTIFICATE="false",
        DOTNET_NOLOGO="1",
        NUGET_PACKAGES=str(work / "packages"),
    )
    return env


def prepare(capture, work):
    if not work.is_dir() or any(work.iterdir()):
        raise ValueError("Preparation needs an existing empty work directory.")
    receipt = read_json(capture)
    fixture = read_json(FIXTURE / "reference.json")
    if receipt["original_commit"] != fixture["original_commit"]:
        raise ValueError("Expected a capture from the pinned original Nota commit.")
    library = Path(receipt["library"]["path"])
    if not library.is_absolute() or sha256(library) != receipt["library"]["sha256"]:
        raise ValueError("Captured original library path or SHA-256 differs.")
    shutil.copytree(FIXTURE / "source.nota", work / "source.nota")
    shutil.copyfile(FIXTURE / "offline128.f32le", work / "reference.pcm")
    reference_sha = sha256(work / "reference.pcm")
    if (
        reference_sha != fixture["reference"]["sha256"]
        or reference_sha != receipt["reference"]["sha256"]
    ):
        raise ValueError("Captured and repository reference PCM hashes differ.")

    legacy = work / "legacy"
    legacy.mkdir()
    for name in ("Legacy.csproj", "Legacy.cs"):
        shutil.copyfile(HERE / name, legacy / name)
    managed = library.parent.parent / "probe/bin/Release/net10.0"
    restore = legacy / "NuGet.Config"
    restore.write_text(
        "<configuration><packageSources><clear /></packageSources></configuration>\n"
    )
    env = isolated_env(work)
    subprocess.run(
        ["dotnet", "restore", "Legacy.csproj", "--configfile", restore],
        cwd=legacy,
        env=env,
        check=True,
    )
    subprocess.run(
        [
            "dotnet",
            "build",
            "Legacy.csproj",
            "--no-restore",
            "-c",
            "Release",
            f"-p:NotaManagedDir={managed}",
        ],
        cwd=legacy,
        env=env,
        check=True,
    )
    for module in library.parent.glob("libnota*.dylib"):
        (legacy / "bin/Release/net10.0" / module.name).symlink_to(module)

    mix = work / "mix"
    mix.mkdir()
    (mix / "Cargo.toml").write_text(
        '[package]\nname = "ndms-perf-mix"\nversion = "0.0.0"\nedition = "2024"\n'
        '\n[[bin]]\nname = "ndms-perf-mix"\npath = "mix.rs"\n\n[dependencies]\n'
        f"ndms-engine = {{ path = {json.dumps(str(REPO / 'crates/engine'), ensure_ascii=False)} }}\n"
        f"ndms-project = {{ path = {json.dumps(str(REPO / 'crates/project'), ensure_ascii=False)} }}\n"
        '\n[profile.release]\ndebug = "line-tables-only"\n'
    )
    shutil.copyfile(HERE / "mix.rs", mix / "mix.rs")
    shutil.copyfile(REPO / "Cargo.lock", mix / "Cargo.lock")
    subprocess.run(
        ["cargo", "build", "--offline", "--release", "--target-dir", mix / "target"],
        cwd=mix,
        env=env,
        check=True,
    )
    write_json(
        work / "setup.json",
        {
            "original_commit": receipt["original_commit"],
            "library": receipt["library"],
            "reference_sha256": reference_sha,
            "capture_tools": receipt["tools"],
            "mix_cargo_lock_sha256": sha256(mix / "Cargo.lock"),
            "bundle_sha256": {
                str(path.relative_to(work / "source.nota")): sha256(path)
                for path in sorted((work / "source.nota").rglob("*"))
                if path.is_file()
            },
            "original_managed_sha256": {
                name: sha256(managed / name)
                for name in (
                    "Nota.Application.dll",
                    "Nota.Engine.dll",
                    "Nota.Infrastructure.dll",
                )
            },
        },
    )
    print(f"Prepared offline benchmark: {work}")


def pcm_samples(path):
    pcm = path.read_bytes()
    if len(pcm) != FRAMES * CHANNELS * 4:
        raise ValueError(f"Expected {FRAMES * CHANNELS * 4} PCM bytes, got {len(pcm)}")
    samples = struct.unpack(f"<{FRAMES * CHANNELS}f", pcm)
    if not all(map(math.isfinite, samples)):
        raise ValueError("Non-finite PCM sample")
    return samples


def validate_pcm(output, expected):
    samples = pcm_samples(output)
    peaks = [
        max(range(FRAMES), key=lambda frame: abs(samples[CHANNELS * frame + channel]))
        for channel in range(CHANNELS)
    ]
    delta = max(abs(actual - target) for actual, target in zip(samples, expected))
    if peaks != [257, 513] or delta > TOLERANCE:
        raise ValueError(f"Unexpected PCM peaks {peaks} or max absolute error {delta}")
    return {
        "sha256": sha256(output),
        "bytes": FRAMES * CHANNELS * 4,
        "peaks": peaks,
        "max_abs_delta": delta,
    }


def sample(mode, side, commands, dest, expected, env, trial):
    stem = f"{mode}-{trial:02}-{side}"
    pcm = dest / f"{stem}.pcm"
    start = time.perf_counter_ns()
    completed = subprocess.run(
        [*commands[side], pcm], env=env[side], capture_output=True, check=False
    )
    elapsed = time.perf_counter_ns() - start
    (dest / f"{stem}.log").write_bytes(completed.stdout + completed.stderr)
    row = {
        "mode": mode,
        "side": side,
        "trial": trial,
        "returncode": completed.returncode,
        "wall_ns": elapsed,
        "status": "fail",
    }
    try:
        completed.check_returncode()
        if mode == "mix":
            row["mix_ns"] = int(completed.stdout)
            if row["mix_ns"] <= 0:
                raise ValueError("Prepared mix returned a nonpositive timing")
        row["pcm"] = validate_pcm(pcm, expected)
        row["status"] = "pass"
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        row["error"] = str(error)
    return row


def summarize(rows):
    summary = {}
    for mode, timing in (("end_to_end", "wall_ns"), ("mix", "mix_ns")):
        summary[mode] = {}
        for side in ("legacy", "rust"):
            group = [row for row in rows if (row["mode"], row["side"]) == (mode, side)]
            times = [
                row[timing] / 1e6
                for row in group
                if row["trial"] > 0 and row["status"] == "pass"
            ]
            cold = group[0]
            summary[mode][side] = {
                "first_ms": cold[timing] / 1e6 if cold["status"] == "pass" else None,
                "passes": len(times),
                "errors": sum(row["status"] == "fail" for row in group),
                "median_ms": statistics.median(times) if times else None,
                "range_ms": [min(times), max(times)] if times else None,
            }
    return summary


def run(work, ndms, pairs):
    setup = read_json(work / "setup.json")
    legacy = work / "legacy/bin/Release/net10.0/Legacy.dll"
    mix = work / "mix/target/release/ndms-perf-mix"
    bundle = work / "source.nota"
    reference = work / "reference.pcm"
    if sha256(Path(setup["library"]["path"])) != setup["library"]["sha256"]:
        raise ValueError("Original library changed after preparation.")
    if sha256(reference) != setup["reference_sha256"]:
        raise ValueError("Reference PCM changed after preparation.")
    for name, digest in setup["original_managed_sha256"].items():
        if sha256(legacy.parent / name) != digest:
            raise ValueError("Original managed assembly changed after preparation.")
    for relative, digest in setup["bundle_sha256"].items():
        if sha256(bundle / relative) != digest:
            raise ValueError("Synthetic bundle changed after preparation.")
    expected = pcm_samples(reference)
    for binary in (ndms, mix):
        dependencies = subprocess.check_output(
            ["otool", "-L", binary], text=True
        ).splitlines()[1:]
        if any(
            Path(line.split()[0]).name.startswith("libnota") for line in dependencies
        ):
            raise ValueError("Rust benchmark binary links an original Nota library.")
    ndms_sha = sha256(ndms)
    dest = Path(tempfile.mkdtemp(prefix="run-", dir=work))
    env = {"rust": isolated_env(work), "legacy": isolated_env(work)}
    env["legacy"]["NOTA_DATA_DIR"] = str(dest / "legacy-data")
    Path(env["legacy"]["NOTA_DATA_DIR"]).mkdir()
    render_args = [
        "--frames",
        str(FRAMES),
        "--rate",
        str(RATE),
        "--block-size",
        str(BLOCK),
        "--format",
        "f32le",
    ]
    commands = {
        "end_to_end": {
            "legacy": ["dotnet", legacy, "render", bundle],
            "rust": [ndms, "render", *render_args, bundle],
        },
        "mix": {
            "legacy": ["dotnet", legacy, "mix", bundle],
            "rust": [mix, bundle],
        },
    }
    load_before = os.getloadavg()
    rows = []
    for mode, by_side in commands.items():
        for trial in range(pairs + 1):
            order = ("legacy", "rust") if trial % 2 == 0 else ("rust", "legacy")
            for side in order:
                rows.append(sample(mode, side, by_side, dest, expected, env, trial))
    summary = summarize(rows)
    report = {
        **setup,
        "executables": {"legacy": str(legacy), "rust": str(ndms), "rust_mix": str(mix)},
        "ndms_sha256": ndms_sha,
        "rust_mix_sha256": sha256(mix),
        "ndms_unchanged": sha256(ndms) == ndms_sha,
        "platform": os.uname().sysname,
        "architecture": os.uname().machine,
        "cores": os.cpu_count(),
        "load_before": load_before,
        "load_after": os.getloadavg(),
        "frames": FRAMES,
        "block_frames": BLOCK,
        "sample_rate_hz": RATE,
        "channels": CHANNELS,
        "pairs": pairs,
        "pcm_tolerance": TOLERANCE,
        "boundaries": {
            "end_to_end": "launch through exit including runtime setup, bundle load, PCM render and file close",
            "mix": "64 calls into each prepared renderer after one warmup and seek; preallocated PCM",
            "first": "first process per side, no filesystem cache purge",
        },
        "summary": summary,
        "samples": rows,
    }
    write_json(dest / "report.json", report)
    print(json.dumps(summary, indent=2))
    print(f"Raw timings and PCM: {dest}")
    return int(
        not report["ndms_unchanged"] or any(row["status"] == "fail" for row in rows)
    )


def main():
    parser = argparse.ArgumentParser(
        description="Measure the two P04 one-track render paths offline."
    )
    commands = parser.add_subparsers(dest="action", required=True)
    setup = commands.add_parser("prepare")
    setup.add_argument("capture", type=Path)
    setup.add_argument("work", type=Path)
    benchmark = commands.add_parser("run")
    benchmark.add_argument("work", type=Path)
    benchmark.add_argument("ndms", type=Path)
    benchmark.add_argument("--pairs", type=int, default=20)
    args = parser.parse_args()
    if args.action == "prepare":
        prepare(args.capture.resolve(strict=True), args.work.resolve(strict=True))
        return 0
    if args.pairs < 1:
        parser.error("--pairs must be positive")
    return run(
        args.work.resolve(strict=True), args.ndms.resolve(strict=True), args.pairs
    )


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
