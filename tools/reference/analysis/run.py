#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

"""Run the pinned Nota managed analysis and compare the resulting NDMS CLI project bundles."""

import argparse
from array import array
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import time
import wave


HERE = Path(__file__).resolve().parent
FIXTURE_SHA256 = "58fc4af4eec8d67eae4754c3d65a67153153363765958cd9398ab7ca330fe8ab"
ASSETS = {
    "nmp.onnx": (230444, "2c3c1d144bfa61ad236e92e169c13535c880469a12a047d4e73451f2c059a0ec"),
    "htdemucs.onnx": (174264717, "04c2b1a149788d048f710a6140446a72f7b4bab3171bc42189176a64ed609c78"),
    "libonnxruntime.1.23.2.dylib": (
        35138784, "d306d2bc768540766c7ed8a1e0ff05d2870c77a934ebeee4a7bafa1b732ef299",
    ),
}
ORIGINAL_COMMIT = "ea4778c2d0b1048340542d955fdaec28642636e7"
ASSEMBLIES = ("Nota.Infrastructure.dll", "Nota.Application.dll", "Nota.Engine.dll")
STEMS = ("Drums", "Bass", "Other", "Vocals")
PCM24_SCALE = 1 << 23


def sha256(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def calibration(path):
    data = bytearray()
    for frame in range(480000):
        seconds = frame / 48000
        envelope = max(0, min(1, (seconds - 0.25) / 0.01, (1.65 - seconds) / 0.05))
        phase = 2 * math.pi * 440 * seconds
        sample = round(14500 * envelope * (math.sin(phase) + 0.1 * math.sin(2 * phase)))
        sample += 18000 if frame == 336000 else 0
        data.extend(struct.pack("<hh", sample, sample))
    with wave.open(str(path), "wb") as handle:
        handle.setparams((2, 2, 48000, 0, "NONE", "not compressed"))
        handle.writeframes(data)


def checked(command, directory, log, env, timeout=180):
    start = time.monotonic()
    with log.with_suffix(".out").open("w") as stdout, log.with_suffix(".err").open("w") as stderr:
        result = subprocess.run(command, cwd=directory, env=env, stdout=stdout,
                                stderr=stderr, timeout=timeout, check=False)
    if result.returncode:
        raise ValueError(f"{command[0]} exited {result.returncode}. See {log.with_suffix('.err')}")
    return (time.monotonic() - start) * 1000


def read_wave(path, encoding, bits):
    """Read stereo PCM24 or Float32. Return decoded floats using Nota's PCM scale."""
    with path.open("rb") as handle:
        signature, _, wave = struct.unpack("<4sI4s", handle.read(12))
        if signature != b"RIFF" or wave != b"WAVE":
            raise ValueError(f"Expected a RIFF WAV in {path.name}")
        fmt = None
        while header := handle.read(8):
            chunk, length = struct.unpack("<4sI", header)
            payload = handle.read(length)
            if len(payload) != length:
                raise ValueError(f"Truncated WAV in {path.name}")
            if length & 1:
                handle.read(1)
            if chunk == b"fmt ":
                fmt = struct.unpack_from("<HHIIHH", payload)
            if chunk == b"data":
                if fmt != (encoding, 2, 48000, 48000 * (bits // 4), bits // 4, bits):
                    raise ValueError(f"Unexpected WAV format in {path.name}: {fmt}")
                if len(payload) != 480000 * (bits // 4):
                    raise ValueError(f"Unexpected sample count in {path.name}")
                result = array("f")
                if encoding == 1:
                    result.extend(int.from_bytes(payload[i:i + 3], "little", signed=True) /
                                  PCM24_SCALE for i in range(0, len(payload), 3))
                else:
                    result.frombytes(payload)
                    if sys.byteorder != "little":
                        result.byteswap()
                return result
    raise ValueError(f"WAV data chunk missing in {path.name}")


def compare_notes(reference, manifest):
    track, = manifest["tracks"]
    clip, = track["midiClips"]
    actual = clip["notes"]
    if len(reference) != 1 or len(actual) != 1 or manifest["transport"]["bpm"] != 120:
        raise ValueError("Expected one calibration note at 120 BPM")
    note, = reference
    result, = actual
    if note["Pitch"] != 69 or result["pitch"] != note["Pitch"]:
        raise ValueError("Calibration pitch differs")
    for key, value in (
        ("start", note["Start"] * 2),
        ("length", (note["End"] - note["Start"]) * 2),
        ("velocity", note["Amplitude"]),
    ):
        if not math.isclose(result[key], value, abs_tol=1e-8, rel_tol=0):
            raise ValueError(f"Calibration note field differs: {key}")


def compare_stems(directory, bundle):
    manifest = json.loads((bundle / "project.json").read_text())
    tracks = manifest["tracks"]
    if tuple(track["name"] for track in tracks) != STEMS:
        raise ValueError("Unexpected stem order")
    metrics = {}
    for name, track in zip(STEMS, tracks, strict=True):
        clip, = track["audioClips"]
        if (clip["startBeat"], clip["sourceOffsetFrames"], clip["lengthFrames"]) != (0, 0, 480000):
            raise ValueError(f"Misaligned stem: {name}")
        reference = read_wave(directory / f"{name}.wav", 1, 24)
        actual = read_wave(bundle / clip["sample"], 3, 32)
        if any(not math.isfinite(value) for value in actual):
            raise ValueError(f"Non-finite stem PCM: {name}")
        delta = max(abs(a - b) for a, b in zip(reference, actual, strict=True))
        if delta > 3 / PCM24_SCALE:
            raise ValueError(f"{name} exceeds three PCM24 steps: {delta}")
        limit = 1 - 1 / PCM24_SCALE
        saturated = sum(abs(x) >= limit for x in reference)
        if sum(abs(x) >= limit for x in actual) != saturated:
            raise ValueError(f"Full-scale sample count differs: {name}")
        metrics[name] = {"decoded_max_delta": delta, "decoded_peak": max(map(abs, actual)),
                         "saturated_samples": saturated}
    return metrics


def run(args):
    if sys.platform != "darwin" or os.uname().machine != "arm64":
        raise ValueError("This probe uses the pinned macOS arm64 runtime")
    out = args.output
    if not out.is_dir() or any(out.iterdir()):
        raise ValueError("Output must be an existing empty directory")
    fixture = args.calibration
    if fixture is None:
        fixture = out / "calibration.wav"
        calibration(fixture)
    if sha256(fixture) != FIXTURE_SHA256:
        raise ValueError("Expected the fixed synthetic calibration WAV")
    for name, (size, digest) in ASSETS.items():
        path = args.models / name
        if path.stat().st_size != size or sha256(path) != digest:
            raise ValueError(f"Model catalog hash/size mismatch for {name}")

    build = out / "managed"
    lib = build / "lib"
    lib.mkdir(parents=True)
    for name in ASSEMBLIES:
        shutil.copyfile(args.managed_dir / name, lib / name)
    ort_assembly = lib / "Microsoft.ML.OnnxRuntime.dll"
    shutil.copyfile(args.managed_ort, ort_assembly)
    hashes = {path.name: sha256(path) for path in lib.iterdir()}
    shutil.copyfile(HERE / "AnalysisProbe.csproj", build / "AnalysisProbe.csproj")
    shutil.copyfile(HERE / "Program.cs.template", build / "Program.cs")
    config = build / "NuGet.Config"
    config.write_text("<configuration><packageSources><clear /></packageSources></configuration>\n")
    env = {**os.environ, "DOTNET_CLI_HOME": str(out / "dotnet-home"),
           "DOTNET_CLI_TELEMETRY_OPTOUT": "1", "DOTNET_NOLOGO": "1",
           "DOTNET_GENERATE_ASPNET_CERTIFICATE": "false",
           "NOTA_DATA_DIR": str(out / "isolated")}
    checked(["dotnet", "build", "-c", "Release", "--configfile", config], build, out / "build", env)
    binaries = build / "bin/Release/net10.0"
    for name, digest in hashes.items():
        if sha256(binaries / name) != digest:
            raise ValueError(f"Managed assembly differs from supplied original: {name}")

    result = {"reference_commit": ORIGINAL_COMMIT, "managed_sha256": hashes,
              "rust_cli_sha256": sha256(args.rust_cli), "fixture_sha256": FIXTURE_SHA256,
              "model_sha256": {name: digest for name, (_, digest) in ASSETS.items()},
              "wall_ms": {}, "reference_analysis_ms": {}}
    for command in ("transcribe", "separate"):
        log = out / f"dotnet-{command}"
        fixed_ms = checked(["dotnet", binaries / "AnalysisProbe.dll", fixture,
                            args.models, command], out, log, env)
        reference = json.loads(log.with_suffix(".out").read_text())
        bundle = out / f"{command}.nota"
        rust_ms = checked([args.rust_cli, "analyze", "--models", args.models,
                           command, fixture, bundle], out, out / f"rust-{command}", env)
        result["wall_ms"][command] = {"dotnet": fixed_ms, "rust_cli": rust_ms}
        result["reference_analysis_ms"][command] = reference["analysis_ms"]
        if command == "transcribe":
            compare_notes(reference["notes"], json.loads((bundle / "project.json").read_text()))
            result["notes"] = reference["notes"]
        else:
            result["raw_reference_stems"] = reference["raw"]
            result["decoded_stems"] = compare_stems(out, bundle)
    if sha256(args.rust_cli) != result["rust_cli_sha256"] or sha256(fixture) != FIXTURE_SHA256:
        raise ValueError("Rust CLI or calibration WAV changed during the probe")
    for name, (_, digest) in ASSETS.items():
        if sha256(args.models / name) != digest:
            raise ValueError(f"Model catalog asset changed during the probe: {name}")
    result["status"] = "PASS"
    evidence = out / "result.json"
    evidence.write_text(json.dumps(result, indent=2) + "\n")
    return evidence


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ("rust-cli", "managed-dir", "managed-ort", "models", "output"):
        cli.add_argument(f"--{name}", required=True, type=lambda value: Path(value).resolve())
    cli.add_argument("--calibration", type=lambda value: Path(value).resolve(),
                     help="reuse the exact synthetic WAV instead of generating it")
    args = cli.parse_args()
    try:
        print(run(args))
    except (OSError, subprocess.SubprocessError, ValueError) as error:
        cli.exit(1, f"Analysis parity probe: {error}\n")


if __name__ == "__main__":
    main()
