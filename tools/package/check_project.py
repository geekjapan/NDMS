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


def exercise(cli, work):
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
        result = subprocess.run([cli, *args], cwd=work, env=env, check=True,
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("stage", type=Path)
    parser.add_argument("manifest_sha256")
    parser.add_argument("work", type=Path, help="new directory for projects and rendered PCM")
    signed_artifact_option(parser)
    args = parser.parse_args()
    try:
        if args.work.resolve().is_relative_to(args.stage.resolve()):
            raise ValueError("Keep project results outside the package")
        check_manifest(args.target, args.stage, args.manifest_sha256)
        document = verify_package(args.target, args.stage, signed_artifact=args.signed_artifact)
        smoke_versions(args.target, args.stage, document)
        kind, _ = TARGETS[args.target]
        binaries, _ = layout(args.stage, kind)
        cli = binaries.absolute() / file_names(kind)[1]
        args.work.mkdir(mode=0o700)
        report = exercise(cli, args.work.resolve())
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
