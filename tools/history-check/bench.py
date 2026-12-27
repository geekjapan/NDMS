# SPDX-License-Identifier: AGPL-3.0-only

import argparse
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import select
import shutil
import statistics
import struct
import subprocess
import tarfile
import time

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
PIN = "ea4778c2d0b1048340542d955fdaec28642636e7"
ASSET_BYTES = 10 * 1024 * 1024
DLLS = ("Nota.Application.dll", "Nota.Engine.dll", "Nota.Infrastructure.dll")
RUST_CRATES = ("history", "project", "session", "storage")
LIMITS_MS = {
    "P05": {"commit_ns": 20, "commit_and_undo_state_ns": 100},
    "P06": {"save_ns": 1000, "save_to_original_open_wall_ns": 3000},
    "P07": {"list_ns": 500, "restore_ns": 3000},
}


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def command(args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs).strip()


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def tree_digest(path):
    return {
        str(file.relative_to(path)): (
            "symlink:" + hashlib.sha256(os.fsencode(os.readlink(file))).hexdigest()
            if file.is_symlink() else digest(file)
        )
        for file in sorted(path.rglob("*"))
        if file.is_symlink() or file.is_file()
    }


def json_file(path, value):
    path.write_text(json.dumps(value, indent=2, allow_nan=False) + "\n")


def build(args):
    work = args.work
    require(work.is_dir() and not any(work.iterdir()), "Use an existing empty work directory")
    receipt = json.loads(args.capture.read_text())
    library = Path(receipt["library"]["path"])
    require(receipt["original_commit"] == PIN, "Wrong fixed Nota revision")
    require(library.is_absolute() and digest(library) == receipt["library"]["sha256"],
            "Original native library failed its receipt SHA-256 check")
    managed = library.parent.parent / "probe/bin/Release/net10.0"
    managed_hashes = {name: digest(managed / name) for name in DLLS}

    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("DYLD_", "DOTNET_", "COMPlus_"))}
    env.update(
        DOTNET_CLI_HOME=str(work / "dotnet"),
        DOTNET_CLI_TELEMETRY_OPTOUT="1",
        DOTNET_GENERATE_ASPNET_CERTIFICATE="false",
        DOTNET_NOLOGO="1",
        DOTNET_TieredCompilation="0",
        NUGET_PACKAGES=str(work / "nuget-packages"),
    )

    legacy = work / "legacy"
    legacy.mkdir()
    shutil.copyfile(HERE / "Legacy.cs", legacy / "Legacy.cs")
    shutil.copyfile(REPO / "tools/perf/Legacy.csproj", legacy / "Legacy.csproj")
    nuget = legacy / "NuGet.Config"
    nuget.write_text("<configuration><packageSources><clear /></packageSources></configuration>\n")
    subprocess.run(["dotnet", "restore", "Legacy.csproj", "--configfile", nuget],
                   cwd=legacy, env=env, check=True)
    subprocess.run(["dotnet", "build", "Legacy.csproj", "-c", "Release", "--no-restore",
                    f"-p:NotaManagedDir={managed}"], cwd=legacy, env=env, check=True)
    output = legacy / "bin/Release/net10.0"
    native_hashes = {}
    for module in library.parent.glob("libnota*.dylib"):
        (output / module.name).symlink_to(module)
        native_hashes[module.name] = digest(module)

    snapshot = work / "ndms"
    snapshot.mkdir()
    revision = command(["git", "rev-parse", f"{args.revision}^{{commit}}"], cwd=REPO)
    if args.working_tree:
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copyfile(REPO / name, snapshot / name)
        for name in ("apps", "crates", "tests", "tools"):
            shutil.copytree(REPO / name, snapshot / name,
                            ignore=shutil.ignore_patterns("target", "__pycache__"), symlinks=True)
        frozen = {
            "working_tree": True,
            "base_head": command(["git", "rev-parse", "HEAD"], cwd=REPO),
            "files": tree_digest(snapshot),
        }
    else:
        archive = subprocess.check_output(["git", "archive", revision], cwd=REPO)
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(snapshot, filter="data")
        frozen = {"working_tree": False, "commit": revision}
    frozen["cargo_lock_sha256"] = digest(snapshot / "Cargo.lock")

    rust = work / "rust"
    rust.mkdir()
    dependencies = "".join(
        f"ndms-{name} = {{ path = {json.dumps(str(snapshot / 'crates' / name))} }}\n"
        for name in RUST_CRATES
    )
    (rust / "Cargo.toml").write_text(
        '[package]\nname = "ndms-history-check"\nversion = "0.0.0"\nedition = "2024"\n'
        '[[bin]]\nname = "ndms-history-check"\npath = "history.rs"\n'
        '[features]\nraw-note-view = []\n'
        '[dependencies]\nserde_json = "1"\n' + dependencies
    )
    shutil.copyfile(snapshot / "Cargo.lock", rust / "Cargo.lock")
    shutil.copyfile(HERE / "history.rs", rust / "history.rs")
    features = ["--features", "raw-note-view"] if args.raw_note_view else []
    subprocess.run(["cargo", "build", "--release", "--offline", *features, "--target-dir", rust / "target"],
                   cwd=rust, env=env, check=True)
    rust_binary = rust / "target/release/ndms-history-check"
    linked = command(["otool", "-L", rust_binary])
    require("libnota" not in linked.lower(), "Rust verification binary links original Nota")
    original_dll = output / "Legacy.dll"
    metadata = {
        "original_commit": PIN,
        "original_library": receipt["library"],
        "original_managed_sha256": managed_hashes,
        "original_native_sha256": native_hashes,
        "original_probe_sha256": digest(original_dll),
        "rust": frozen,
        "rust_probe_sha256": digest(rust_binary),
        "rust_move_command": "MoveNote" if args.raw_note_view else "MoveNotes",
        "rust_note_preparation": "manifest" if args.raw_note_view else "arrangement_midi_note_values",
        "rust_note_readback": "manifest" if args.raw_note_view or args.raw_after_edit else "arrangement_midi_note_values",
        "rust_probe_cargo_lock_sha256": digest(rust / "Cargo.lock"),
        "host": {"platform": platform.platform(), "architecture": platform.machine(),
                 "cores": os.cpu_count(), "load_average": os.getloadavg()},
        "versions": {"dotnet": command(["dotnet", "--version"], env=env),
                     "rustc": command(["rustc", "--version"])},
    }
    json_file(work / "setup.json", metadata)
    return {"original": ["dotnet", str(original_dll)], "rust": [str(rust_binary)]}, env


class Worker:
    def __init__(self, argv, env, label, work):
        self.log = (work / f"{label}.stderr.log").open("wb")
        data = work / f"{label}.data"
        data.mkdir()
        self.proc = subprocess.Popen(argv, cwd=work, env={**env, "NOTA_DATA_DIR": str(data)},
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log)
        self.pending = b""
        self.label = label

    def rpc(self, op, **fields):
        request = json.dumps({"op": op, **fields}, default=os.fspath)
        start = time.perf_counter_ns()
        self.proc.stdin.write(request.encode() + b"\n")
        self.proc.stdin.flush()
        deadline = time.monotonic() + 60
        while b"\n" not in self.pending:
            ready, _, _ = select.select([self.proc.stdout], [], [], max(0, deadline - time.monotonic()))
            require(ready, f"{self.label} timed out at {op}")
            chunk = os.read(self.proc.stdout.fileno(), 65536)
            require(chunk, f"{self.label} exited at {op}. Read its stderr log.")
            self.pending += chunk
        line, self.pending = self.pending.split(b"\n", 1)
        elapsed = time.perf_counter_ns() - start
        return {**json.loads(line), "rpc_ns": elapsed}

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.proc.stdin.close()
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()
        self.proc.stdout.close()
        self.log.close()


def generate_wave(path):
    frames = ASSET_BYTES // 8
    pcm = bytearray(ASSET_BYTES)
    struct.pack_into("<ff", pcm, 257 * 8, 0.5, -0.25)
    struct.pack_into("<ff", pcm, (frames - 16) * 8, -0.25, 0.125)
    chunks = struct.pack("<4sIHHIIHH", b"fmt ", 16, 3, 2, 48000, 48000 * 8, 8, 32)
    chunks += struct.pack("<4sI", b"data", ASSET_BYTES)
    with path.open("wb") as file:
        file.write(struct.pack("<4sI4s", b"RIFF", len(chunks) + ASSET_BYTES + 4, b"WAVE"))
        file.write(chunks)
        file.write(pcm)
    return hashlib.sha256(pcm).hexdigest()


def verify_wave(path, expected):
    with path.open("rb") as file:
        riff, _, wave = struct.unpack("<4sI4s", file.read(12))
        require((riff, wave) == (b"RIFF", b"WAVE"), f"Invalid WAV {path}")
        format_seen = False
        while header := file.read(8):
            kind, length = struct.unpack("<4sI", header)
            if kind == b"fmt ":
                fmt = file.read(length)
                code, channels, rate, _, frame_size, bits = struct.unpack_from("<HHIIHH", fmt)
                require(code in (3, 65534) and (channels, rate, frame_size, bits) == (2, 48000, 8, 32),
                        f"Unexpected storage format in {path}")
                if code == 65534:
                    require(struct.unpack_from("<H", fmt, 24)[0] == 3, "Expected float32 extensible WAV")
                format_seen = True
            elif kind == b"data":
                require(format_seen and length == ASSET_BYTES, f"Unexpected saved audio size at {path}")
                require(hashlib.sha256(file.read(length)).hexdigest() == expected, f"PCM mismatch at {path}")
                return
            else:
                file.seek(length, 1)
            if length % 2:
                file.seek(1, 1)
        raise ValueError(f"Missing WAV data in {path}")


def verify_bundle(path, uid, pcm, history=None):
    doc = json.loads((path / "project.json").read_text())
    require(doc["uid"] == uid and doc["formatVersion"] == 39 and len(doc["tracks"]) == 2,
            "Saved version, UID, or track count differs")
    require(len(doc["tracks"][0]["midiClips"][0]["notes"]) == 1000, "Saved MIDI notes missing")
    clips = doc["tracks"][1]["audioClips"]
    require(len(clips) == 1, "Expected one saved audio clip")
    sample = Path(clips[0]["sample"])
    require(len(sample.parts) == 2 and sample.parts[0] == "samples", "Audio was not saved into the bundle")
    verify_wave(path / sample, pcm)
    if history is not None:
        graph = json.loads((path / ".history/versions.json").read_text())
        require(len(graph["versions"]) == 100 and graph["head"] == history, "Wrong restored HEAD or graph size")
        require(doc["transport"]["bpm"] == 157, "Wrong restored transport")
        require((path / "history-probe.json").read_text() == "37", "Historical sidecar did not restore")
    return str(sample)


def measure(case, worker, reopener, fixture, out):
    if case == "P05":
        setup = worker.rpc("prepare_edit", base=fixture["base"])
        edit = worker.rpc("edit", raw_after_edit=fixture["raw_after_edit"])
        total = sum(edit[key] for key in ("prepare_ns", "commit_ns", "moved_state_ns", "undo_state_ns"))
        return {**edit, "setup_rpc_ns": setup["rpc_ns"],
                "prepare_to_commit_ns": edit["prepare_ns"] + edit["commit_ns"],
                "commit_and_undo_state_ns": edit["commit_ns"] + edit["undo_state_ns"],
                "prepare_through_undo_ns": total,
                "rpc_residual_ns": edit["rpc_ns"] - total}
    if case == "P06":
        setup = worker.rpc("prepare_save", base=fixture["base"], wav=fixture["wav"])
        start = time.perf_counter_ns()
        saved = worker.rpc("save", out=out)
        reopened = reopener.rpc("reopen", out=out)
        wall = time.perf_counter_ns() - start
        sample = verify_bundle(out, fixture["uid"], fixture["pcm"])
        measured = saved["save_ns"] + reopened["reopen_ns"]
        return {"setup_rpc_ns": setup["rpc_ns"], "save_ns": saved["save_ns"],
                "reopen_ns": reopened["reopen_ns"], "save_to_original_open_ns": measured,
                "save_to_original_open_wall_ns": wall, "rpc_residual_ns": wall - measured,
                "sample": sample}
    result = worker.rpc("history", history=fixture["history"], out=out)
    verify_bundle(out, fixture["uid"], fixture["pcm"], result["selected"])
    return {**result, "rpc_residual_ns": result["rpc_ns"] - result["list_ns"] - result["restore_ns"]}


def summarize(values):
    values = sorted([value / 1e6 for value in values])
    return {"count": len(values), "median_ms": statistics.median(values),
            "p95_ms": values[(95 * len(values) + 99) // 100 - 1],
            "range_ms": [values[0], values[-1]]}


def report(rows, calibration):
    result = {"rounds": len([r for r in rows if r["phase"] == "warm"]) // 6,
              "calibration": calibration, "cases": {}}
    for case, thresholds in LIMITS_MS.items():
        result["cases"][case] = {}
        for side in ("original", "rust"):
            selected = [row["measurements"] for row in rows if (row["case"], row["side"], row["phase"]) == (case, side, "warm")]
            entry = {key: summarize([row[key] for row in selected]) for key in selected[0] if key.endswith("_ns")}
            baseline = calibration[side]["rpc_ns"]["median_ms"]
            if case == "P06":
                baseline += calibration["original_reopener"]["rpc_ns"]["median_ms"]
            entry["residual_above_idle_rpc_ns"] = summarize(
                [row["rpc_residual_ns"] - baseline * 1e6 for row in selected])
            entry["thresholds"] = {key: {"limit_ms": limit, "over": sum(row[key] / 1e6 > limit for row in selected)}
                                   for key, limit in thresholds.items()}
            entry["cold_process"] = next(row["measurements"] for row in rows
                                         if (row["case"], row["side"], row["phase"]) == (case, side, "cold"))
            result["cases"][case][side] = entry
    return result


def run(args):
    work = args.work
    binaries, env = build(args)
    wavdir = work / "external"
    wavdir.mkdir()
    fixture = {"wav": wavdir / "synthetic.wav", "base": work / "base.nota", "history": work / "history.nota"}
    fixture["raw_after_edit"] = args.raw_after_edit
    fixture["pcm"] = generate_wave(fixture["wav"])
    with Worker(binaries["original"], env, "seed", work) as worker:
        seed = worker.rpc("seed", **{key: fixture[key] for key in ("wav", "base", "history")})
        require(seed["notes"] == 1000 and seed["versions"] == 100, "Unexpected corpus dimensions")
    fixture["uid"] = json.loads((fixture["base"] / "project.json").read_text())["uid"]
    expected = {name: tree_digest(fixture[name]) for name in ("base", "history")}
    json_file(work / "fixtures.json", {"sha256": expected, "audio_payload_bytes": ASSET_BYTES,
                                      "audio_file_sha256": digest(fixture["wav"]),
                                      "audio_sample_sha256": fixture["pcm"], "project_uid": fixture["uid"]})
    rows = []
    with (work / "rows.jsonl").open("w", buffering=1) as log:
        def record(case, side, phase, index, order, results):
            row = {"case": case, "side": side, "phase": phase,
                   "pair": index, "order": order, "load_average": os.getloadavg(),
                   "measurements": results}
            rows.append(row)
            log.write(json.dumps(row) + "\n")

        for ordinal, case in enumerate(LIMITS_MS):
            order = ("original", "rust") if ordinal % 2 == 0 else ("rust", "original")
            for side in order:
                start = time.perf_counter_ns()
                label = f"{case}-{side}-cold"
                with contextlib.ExitStack() as stack:
                    worker = stack.enter_context(Worker(binaries[side], env, label, work))
                    verifier = (stack.enter_context(Worker(binaries["original"], env, label + "-verify", work))
                                if case == "P06" else None)
                    result = measure(case, worker, verifier, fixture, work / (label + ".nota"))
                    result["launch_and_validated_operation_ns"] = time.perf_counter_ns() - start
                record(case, side, "cold", 0, order, result)

        with contextlib.ExitStack() as stack:
            workers = {side: stack.enter_context(Worker(argv, env, side + "-warm", work))
                       for side, argv in binaries.items()}
            verifier = stack.enter_context(Worker(binaries["original"], env, "original-reopen-warm", work))
            calibration = {}
            for label, worker in {**workers, "original_reopener": verifier}.items():
                samples = [worker.rpc("ping") for _ in range(33)][1:]
                calibration[label] = {key: summarize([row[key] for row in samples])
                                      for key in ("timer_ns", "rpc_ns")}
            for case in LIMITS_MS:
                for side, worker in workers.items():
                    result = measure(case, worker, verifier, fixture, work / f"{case}-{side}-warmup.nota")
                    record(case, side, "warmup", 0, tuple(workers), result)
            for index in range(args.pairs):
                order = ("original", "rust") if index % 2 == 0 else ("rust", "original")
                for case in LIMITS_MS:
                    for side in order:
                        result = measure(case, workers[side], verifier, fixture,
                                         work / f"{case}-{index:02}-{side}.nota")
                        record(case, side, "warm", index, order, result)
                print(f"validated pair {index + 1}/{args.pairs}", flush=True)
    require(expected == {name: tree_digest(fixture[name]) for name in ("base", "history")},
            "A read or trial modified a shared input fixture")
    summary = report(rows, calibration)
    json_file(work / "summary.json", summary)
    print(work / "summary.json")


def main():
    parser = argparse.ArgumentParser(description="Compare fixed Nota with NDMS on P05–P07")
    parser.add_argument("capture", type=Path, help="P01 capture.json")
    parser.add_argument("work", type=Path, help="existing empty directory outside the repository")
    parser.add_argument("--revision", default="HEAD", help="committed NDMS input (default HEAD)")
    views = parser.add_mutually_exclusive_group()
    views.add_argument("--raw-note-view", action="store_true",
                       help="read P05 notes directly from the manifest, including on older revisions")
    views.add_argument("--raw-after-edit", action="store_true",
                       help="prepare typed moves, then read their JSON representation after commit and Undo")
    parser.add_argument("--working-tree", action="store_true", help="freeze the current Rust crates for comparison")
    parser.add_argument("--pairs", type=int, default=20, help="alternating warm pairs per case (default 20)")
    args = parser.parse_args()
    args.capture = args.capture.resolve()
    args.work = args.work.resolve()
    require(args.pairs >= 1, "Expected a positive pair count")
    require(not args.work.is_relative_to(REPO), "Benchmark outputs must stay outside the repository")
    run(args)


if __name__ == "__main__":
    main()
