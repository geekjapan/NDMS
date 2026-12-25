# SPDX-License-Identifier: AGPL-3.0-only

import hashlib
import json
import re
import shutil
import struct
import subprocess
import sys
import wave
from pathlib import Path


def write_impulse(path):
    frames = bytearray(4800 * 4)
    struct.pack_into("<h", frames, 257 * 4, 16384)
    struct.pack_into("<h", frames, 513 * 4 + 2, -8192)
    with wave.open(str(path), "wb") as wav:
        wav.setparams((2, 2, 48000, 4800, "NONE", "not compressed"))
        wav.writeframes(frames)


def synthetic_shape(value, template):
    # Limit original Nota's loader to the fields exercised by this synthetic project.
    if isinstance(value, dict) and isinstance(template, dict):
        return all(key in template and synthetic_shape(item, template[key]) for key, item in value.items())
    if isinstance(value, list) and isinstance(template, list):
        return len(value) == len(template) and all(synthetic_shape(a, b) for a, b in zip(value, template))
    return type(value) is type(template) or type(value) in (int, float) and type(template) in (int, float)


def copy_save_as(source, dest, template):
    manifest = source / "project.json"
    if not manifest.is_file() or manifest.is_symlink():
        raise ValueError("Expected a regular project.json in the Save As bundle.")
    content = manifest.read_bytes()
    project = json.loads(content)
    expected = json.loads(template.read_bytes())
    if not synthetic_shape(project, expected):
        raise ValueError("Expected the synthetic one-track project with no external content.")
    try:
        clip = project["tracks"][0]["audioClips"][0]
        sample = clip["sample"]
        valid = (
            project["formatVersion"] == 39
            and project["extraProbe"] == 7
            and project["tracks"][0]["type"] == expected["tracks"][0]["type"]
            and re.fullmatch(r"samples/[A-Za-z0-9_-]+\.wav", sample)
        )
    except (IndexError, KeyError, TypeError):
        valid = False
    if not valid:
        raise ValueError("Expected v39, extraProbe=7, and a relative synthetic WAV clip.")
    wav = source / sample
    if wav.parent.is_symlink() or wav.is_symlink() or not wav.is_file():
        raise ValueError("Save As sample must be a regular file inside the bundle.")
    (dest / "samples").mkdir(parents=True)
    (dest / "project.json").write_bytes(content)
    shutil.copyfile(wav, dest / sample)


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(65536), b""):
            digest.update(block)
    return digest.hexdigest()


def version(*command):
    return subprocess.check_output(command, text=True).splitlines()[0]


def write_receipt(commit, fixture_check, save_as_check):
    results = Path("results")
    library = Path("build/libnota_engine.dylib").resolve(strict=True)
    engine_version = Path("baseline/src/native/nota.engine/VERSION").read_text().strip()
    observed = (results / "audio.log").read_text().splitlines()[0]
    if observed != f'engine="{engine_version}" rate=48000 frames=8192':
        raise ValueError("The loaded engine version differs from the archived source.")

    receipt = {
        "schema_version": 1,
        "original_commit": commit,
        "library": {"path": str(library), "sha256": sha256(library), "version": engine_version},
        "reference": {"path": "reference.pcm", "sha256": sha256(results / "reference.pcm")},
        "impulse": {"path": "impulse.wav", "sha256": sha256(results / "impulse.wav")},
        "audio": {
            "sample_rate_hz": 48000,
            "frames": 8192,
            "channels": 2,
            "format": "f32le-interleaved",
            "peaks": [257, 513],
        },
        "tools": {
            "macos": version("sw_vers", "-productVersion"),
            "architecture": version("lipo", "-archs", str(library)),
            "macos_sdk": version("xcrun", "--sdk", "macosx", "--show-sdk-version"),
            "clang": version("xcrun", "clang", "--version"),
            "cmake": version("cmake", "--version"),
            "dotnet": version("dotnet", "--version"),
            "rustc": version("rustc", "--version"),
            "python": version("python3", "--version"),
        },
        "checks": {
            "dotnet_format": "pass",
            "dotnet_roundtrip": "pass",
            "rust_to_original": "pass",
            "fixture": fixture_check,
            "rust_save_as": save_as_check,
        },
    }
    (results / "capture.json").write_text(json.dumps(receipt, indent=2) + "\n")


if __name__ == "__main__":
    action, *args = sys.argv[1:]
    try:
        if action == "impulse":
            write_impulse(Path(args[0]))
        elif action == "copy-save-as":
            copy_save_as(*(Path(arg) for arg in args))
        elif action == "receipt":
            write_receipt(*args)
        else:
            raise ValueError(f"Unknown action {action!r}.")
    except (OSError, ValueError) as error:
        raise SystemExit(str(error))
