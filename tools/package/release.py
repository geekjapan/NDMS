#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Build every package that this machine can, then write the draft of the release. Sends nothing."""

import argparse
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True

from check_rollup import check_builds, evaluate
from inventory import release_version, sha256
from native import text
from package import MANIFEST, ROOT, STAGE_NAMES, TARGETS, artifact_name, layout
from source_build import ARCHIVE

TOOLS = Path(__file__).resolve().parent
REPOSITORY = "https://github.com/geekjapan/NDMS"
HOST_TOOLS = {
    "macos": ("hdiutil", "codesign", "lipo", "otool"),
    "windows": ("makensis", "llvm-objdump", "7z"),
    "linux": ("readelf", "file", "appimagetool", "unsquashfs"),
}


def missing(target, sysroots, runtimes):
    """Name what this machine lacks to build one target."""
    kind, arch = TARGETS[target]
    reasons = [f"missing tool: {tool}" for tool in HOST_TOOLS[kind] if not shutil.which(tool)]
    machine = {"amd64": "x86_64", "arm64": "aarch64"}.get(platform.machine().lower(), platform.machine().lower())
    if kind == "macos" and sys.platform != "darwin":
        reasons.append("needs macOS")
    if kind == "windows" and sys.platform != "win32":
        reasons.append("needs Windows with the MSVC build tools")
    if kind == "linux":
        if target not in runtimes:
            reasons.append(f"missing option: --appimage-runtime {target} FILE")
        if target not in sysroots and (sys.platform != "linux" or machine != arch):
            reasons.append(f"missing option: --sysroot {target} FOLDER")
    try:
        library = Path(text(os.environ.get("RUSTC") or "rustc", "--print", "target-libdir", "--target", target).strip())
    except (OSError, subprocess.SubprocessError):
        library = None
    if library is None or not library.is_dir():
        reasons.append(f"missing Rust target: {target}")
    return reasons


def tool(log, name, *args, stdout=None):
    subprocess.run([sys.executable, "-B", TOOLS / name, *args], cwd=ROOT, check=True,
                   stdout=stdout or log, stderr=log)


def build(target, tag, output, archive, sysroots, runtimes):
    """Leave <target>/ only when its package was built and passed its own checks."""
    kind, _ = TARGETS[target]
    folder = output / target
    if folder.exists():
        raise ValueError(f"An unfinished build is in {folder}. Remove it and start again")
    options = ["--from-source", "--source-archive", archive]
    if target in sysroots:
        options += ["--sysroot", sysroots[target].resolve()]
    if target in runtimes:
        options += ["--appimage-runtime", runtimes[target].resolve()]
    with (output / f"{target}.log").open("wb") as log:
        tool(log, "package.py", "build", *options, target, folder)
        stage = folder / STAGE_NAMES[kind]
        _, resources = layout(stage, kind)
        report = folder / "distribution.tmp"
        with report.open("wb") as stdout:
            tool(log, "check_distribution.py", target, stage, sha256(resources / MANIFEST), ROOT,
                 "--check-local", tag, stdout=stdout)
        report.rename(folder / "distribution.json")


def receipts(output):
    return [(category, path, sha256(path)) for target in TARGETS
            for category, name in (("artifact", "artifact.json"), ("distribution", "distribution.json"))
            if (path := output / target / name).is_file()]


def release_body(note, tag):
    """The English note. Its links to files of the repository lead to the same files at the tag."""
    return re.sub(r"\]\((?![a-z]+:|#|/)([^)\s]+)\)", rf"]({REPOSITORY}/blob/{tag}/\1)", note)


def draft(output, tag, version, commit, note):
    """What a person needs to enter in GitHub's form for a new release."""
    folder = output / "draft"
    folder.mkdir()
    assets = []
    for target, (kind, _) in TARGETS.items():
        names = [(artifact_name(target, version),) * 2]
        if kind == "macos":
            # Each Mac needs its own receipt, and one release cannot hold a name twice.
            names.append(("artifact.json", f"NDMS-{version}-{target}.artifact.json"))
        for source, name in names:
            path = output / target / source
            shutil.copyfile(path, folder / name)
            assets.append({"name": name, "size": path.stat().st_size, "sha256": sha256(folder / name)})
    (folder / "SHA256SUMS").write_text("".join(f"{a['sha256']}  {a['name']}\n" for a in assets), encoding="utf-8")
    (folder / "body.md").write_text(release_body(note, tag), encoding="utf-8")
    (folder / "release.json").write_text(json.dumps({
        "tag_name": tag, "target_commitish": commit, "name": f"NDMS {version}", "body_file": "body.md",
        "draft": True, "prerelease": False, "assets": assets, "publication_status": "LOCAL ONLY",
    }, indent=2) + "\n", encoding="utf-8")


def release(args):
    version = release_version(ROOT)
    if args.tag != f"v{version}":
        raise ValueError(f"Expected the proposed tag v{version}")
    output = args.output.resolve()
    output.mkdir(exist_ok=True)
    sysroots, runtimes = dict(args.sysroot), dict(args.appimage_runtime)
    unknown = (sysroots.keys() | runtimes.keys()) - TARGETS.keys()
    if unknown:
        raise ValueError(f"Unknown target: {', '.join(sorted(unknown))}")
    if (output / "draft").exists():
        raise ValueError(f"A draft is already in {output}. Choose a new folder")
    archive = output / "source" / ARCHIVE
    if not archive.is_file():
        with (output / "source.log").open("wb") as log:
            tool(log, "package.py", "source", archive.parent)
    problems = {}
    for target in args.target or TARGETS:
        if (output / target / "distribution.json").is_file():
            continue
        reasons = missing(target, sysroots, runtimes)
        if reasons:
            problems[target] = ("NOT RUN", reasons)
            continue
        print(f"{target}: building", flush=True)
        try:
            build(target, args.tag, output, archive, sysroots, runtimes)
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            problems[target] = ("FAIL", [str(error), f"see {output / f'{target}.log'}"])

    targets = evaluate(receipts(output), version)
    report = check_builds(targets, version, args.tag)
    archive_digest = sha256(archive)
    for target, row in report["targets"].items():
        artifact = targets[target].get("artifact")
        if row["status"] == "PASS" and not (artifact and artifact["file_valid"]):
            row.update(status="FAIL", issues=[*row["issues"], "artifact"])
        if row["status"] == "PASS" and row["archive_sha256"] != archive_digest:
            row.update(status="FAIL", issues=[*row["issues"], "source_archive"])
        if target in problems:
            status, issues = problems[target]
            row.update(status=status, issues=issues)
    statuses = {row["status"] for row in report["targets"].values()}
    report["status"] = "FAIL" if "FAIL" in statuses else "INCOMPLETE" if "NOT RUN" in statuses else "PASS"
    report["scope"] = "Local packages built from one source archive, and the draft of their release"
    (output / "report.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    for target, row in report["targets"].items():
        print(f"{row['status']:8} {target}" + "".join(f"\n         {issue}" for issue in row["issues"]))
    if report["status"] == "PASS":
        draft(output, args.tag, version, report["checkout_commit"], report["release_notes"]["en"])
        print(f"Draft: {output / 'draft'}")
    return {"PASS": 0, "FAIL": 1, "INCOMPLETE": 2}[report["status"]]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tag", metavar="vX.Y.Z", help="the proposed tag, which is neither read nor created")
    parser.add_argument("output", type=Path,
                        help="a new folder, or one that holds finished targets of the same source archive")
    parser.add_argument("--target", action="append", choices=TARGETS, help="build only this one (repeat)")
    for name, metavar, text_ in (
        ("--sysroot", "FOLDER", "Linux sysroot of one target (repeat)"),
        ("--appimage-runtime", "FILE", "type-2 AppImage runtime of one target (repeat)"),
    ):
        parser.add_argument(name, nargs=2, action="append", default=[], metavar=("TARGET", metavar), help=text_)
    args = parser.parse_args()
    for name in ("sysroot", "appimage_runtime"):
        setattr(args, name, [(target, Path(path)) for target, path in getattr(args, name)])
    try:
        return release(args)
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        print(f"ndms release: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
