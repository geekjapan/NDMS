#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Exercise the installed CLI on the v39 reference using an isolated copy."""

import argparse
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import time

sys.dont_write_bytecode = True

from inventory import sha256
from package import ROOT, TARGETS, file_names, layout, signed_artifact_option, smoke_versions, verify_package
from update import check_manifest


def linux_runtime(root, binaries, document):
    root = root.resolve(strict=True)
    loader = root / "lib64/ld-linux-x86-64.so.2"
    if not loader.resolve(strict=True).is_relative_to(root):
        raise ValueError("Dynamic loader outside the sysroot")
    paths = [root / prefix / "x86_64-linux-gnu" for prefix in ("lib", "usr/lib")]
    runner = (loader, "--inhibit-cache", "--library-path", os.pathsep.join(map(str, paths)))
    libraries = {}
    for name, info in document["dependencies"].items():
        listing = subprocess.run([*runner, "--list", binaries / name], check=True, timeout=10,
                                 text=True, capture_output=True)
        # glibc 2.27 --list exits successfully even for missing symbol versions.
        if listing.stderr.strip():
            raise ValueError(f"Loader diagnostics for {name}: {listing.stderr.strip()}")
        loaded = set()
        for line in listing.stdout.splitlines():
            entry = line.strip().rsplit(" (", 1)[0]
            if entry == "linux-vdso.so.1":
                continue
            soname, _, location = entry.partition(" => ")
            path = Path(location or soname)
            if not path.is_absolute() or not path.resolve(strict=True).is_relative_to(root):
                raise ValueError(f"{name} resolved a library outside the sysroot: {entry}")
            key = Path(soname).name
            loaded.add(key)
            if libraries.setdefault(key, path) != path:
                raise ValueError(f"Inconsistent library resolution: {key}")
        if not set(info["linked_libraries"]) <= loaded:
            raise ValueError(f"Incomplete dynamic loader report for {name}")
    hashes = {name: sha256(path) for name, path in libraries.items()}
    build = document["source"]["binary_build_source"]
    if not isinstance(build, dict) or "linux_sysroot" not in build:
        raise ValueError("Missing build sysroot record")
    if hashes.get("libc.so.6") != build["linux_sysroot"]["libc_sha256"]:
        raise ValueError("Runtime libc differs from the build sysroot")
    return runner, hashes


def verify_pcm(path, reference):
    data = path.read_bytes()
    if len(data) != len(reference) or not data or len(data) % 8:
        raise ValueError("Wrong stereo PCM length")
    error = 0.0
    for (actual,), (expected,) in zip(struct.iter_unpack("<f", data), struct.iter_unpack("<f", reference)):
        difference = abs(actual - expected)
        if not math.isfinite(difference) or difference > 1e-6:
            raise ValueError("Rendered audio differs from the v39 reference")
        error = max(error, difference)
    return error


def exercise(cli, work, *, runner=()):
    reference = ROOT / "tests/reference"
    pin = json.loads((reference / "reference.json").read_bytes())
    pcm = reference / "offline128.f32le"
    if sha256(pcm) != pin["reference"]["sha256"] or pcm.stat().st_size != 8192 * 8:
        raise ValueError("Invalid PCM reference")
    expected = pcm.read_bytes()
    source = work / "source.nota"
    saved = work / "保存.nota"
    changed = work / "changed.nota"
    restored = work / "restored.nota"
    shutil.copytree(reference / source.name, source)
    env = {**os.environ, "HOME": str(work), "USERPROFILE": str(work),
           "NDMS_DESKTOP_STATE_DIR": str(work / "state")}

    def run(*args):
        result = subprocess.run([*runner, cli, *args], cwd=work, env=env, check=True,
                                stdout=subprocess.PIPE, timeout=60)
        return json.loads(result.stdout)

    def check_song(project, name):
        info = run("inspect", project)
        if (info["format_version"] != 39 or info["warnings"] or info["track_count"] != 1
                or info["bpm"] != 120 or info["tracks"][0]["name"] != name):
            raise ValueError(f"Unexpected reloaded edit in {project.name}")

    def render(project, block):
        path = work / f"{project.stem}-{block}.f32le"
        result = run("render", project, path, "--frames", "8192", "--block-size", str(block),
                     "--rate", "48000", "--format", "f32le")
        if result["frames"] != 8192:
            raise ValueError("Unexpected render length")
        return verify_pcm(path, expected)

    def original():
        return {p.relative_to(source): sha256(p) for p in source.rglob("*") if p.is_file()}

    before = original()
    start = time.perf_counter()
    errors = [render(source, 128)]
    elapsed = time.perf_counter() - start
    run("save-as", source, saved, "--name", "確認 1", "--version-note", "First edit")
    check_song(saved, "確認 1")
    first = run("history", saved)["head"]
    run("save-as", saved, changed, "--name", "確認 2", "--version-note", "Second edit")
    check_song(changed, "確認 2")
    history = run("history", changed)
    if not first or history["head"] == first or not any(
        item["id"] == history["head"] and item["parent"] == first for item in history["versions"]
    ):
        raise ValueError("The second edit did not retain its parent")
    run("checkout", changed, first, restored)
    check_song(restored, "確認 1")
    check_song(changed, "確認 2")
    errors.extend((render(changed, 64), render(restored, 512)))
    if original() != before:
        raise ValueError("The source project changed")
    return {"first_cli_render_seconds": elapsed, "restored_parent": True,
            "original_unchanged": True, "frames_per_render": 8192,
            "block_sizes": [128, 64, 512], "max_sample_error": max(errors)}


def exercise_x11(stage, cli, work):
    home = work / "x11"
    home.mkdir(mode=0o700)
    source = home / "probe.nota"
    source.mkdir()
    original = b'{"formatVersion":39,"transport":{"bpm":120},"tracks":[{"name":"Synthetic","volume":0.4}]}'
    (source / "project.json").write_bytes(original)
    env = {"PATH": os.environ["PATH"], "HOME": str(home), "TMPDIR": str(home), "LC_ALL": "C.UTF-8",
           "XDG_RUNTIME_DIR": str(home), "NDMS_DESKTOP_STATE_DIR": str(home / "state"),
           "DBUS_SESSION_BUS_ADDRESS": f"unix:path={home}/no-bus", "PULSE_SERVER": f"unix:{home}/no-pulse",
           "ALSA_CONFIG_PATH": os.devnull, "NDMS_NO_AUDIO_DEVICE": "1",
           "NDMS_NO_MIDI_DEVICE": "1",
           "LIBGL_ALWAYS_SOFTWARE": "1", "GALLIUM_DRIVER": "llvmpipe"}
    subprocess.run(["bash", Path(__file__).resolve().with_name("check_x11.sh"), stage.resolve() / "AppRun"],
                   cwd=home, env=env, check=True, stdout=sys.stderr)
    saved = home / "probe copy.nota"
    info = json.loads(subprocess.check_output([cli, "inspect", saved], cwd=home, env=env, timeout=30))
    if info["track_count"] != 1 or info["tracks"][0]["name"] != "Renamed" or info["warnings"]:
        raise ValueError("Cannot reopen the X11 edit")
    if (source / "project.json").read_bytes() != original:
        raise ValueError("X11 edit modified the original project")
    return {"launcher": "AppRun", "window_class": "ndms.desktop", "rename_undo_redo_save_as": True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("stage", type=Path)
    parser.add_argument("manifest_sha256")
    parser.add_argument("work", type=Path, help="new directory for projects and rendered PCM")
    linux = parser.add_mutually_exclusive_group()
    linux.add_argument("--linux-x11", action="store_true",
                       help="also exercise AppRun, Undo, Redo and Save As in an offline Xvfb test environment")
    linux.add_argument("--linux-sysroot", type=Path,
                       help="use the trusted x86_64 GNU sysroot loader and libraries for the headless checks")
    signed_artifact_option(parser)
    args = parser.parse_args()
    try:
        kind, _ = TARGETS[args.target]
        if args.linux_x11 and (kind != "linux" or Path("/dev/snd").exists()):
            raise ValueError("X11 exercise requires a Linux package and no /dev/snd")
        if args.linux_sysroot and args.target != "x86_64-unknown-linux-gnu":
            raise ValueError("Runtime sysroot check requires Linux x86_64")
        if args.work.resolve().is_relative_to(args.stage.resolve()):
            raise ValueError("Keep project results outside the package")
        check_manifest(args.target, args.stage, args.manifest_sha256)
        document = verify_package(args.target, args.stage, signed_artifact=args.signed_artifact)
        binaries, _ = layout(args.stage, kind)
        runner = ()
        if args.linux_sysroot:
            runner, libraries = linux_runtime(args.linux_sysroot, binaries.absolute(), document)
        smoke_versions(args.target, args.stage, document, runner=runner)
        cli = binaries.absolute() / file_names(kind)[1]
        args.work.mkdir(mode=0o700)
        report = exercise(cli, args.work.resolve(), runner=runner)
        if args.linux_sysroot:
            report["linux_sysroot_libraries"] = libraries
        if args.linux_x11:
            report["linux_x11"] = exercise_x11(args.stage, cli, args.work.resolve())
        report.update(target=args.target, version=document["version"],
                      manifest_sha256=args.manifest_sha256, cli_sha256=sha256(cli))
        if args.signed_artifact:
            report["signed_artifact_receipt_sha256"] = args.signed_artifact[1]
        print(json.dumps(report, indent=2, sort_keys=True))
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        print(f"ndms packaged project: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
