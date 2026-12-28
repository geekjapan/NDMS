#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

import argparse
import json
import os
from pathlib import Path
import platform
import plistlib
import shutil
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

from inventory import collect, collect_notices, release_version, sha256, source
from native import command, inspect, text, version
from source_build import ARCHIVE, compile_source, verify_build

ROOT = Path(__file__).resolve().parents[2]
CONFIG = ROOT / "packaging"
BINARIES = ("ndms-desktop", "ndms", "ndms-plugin-host", "ndms-plugin-scan", "ndms-script-host")
TARGETS = {
    "aarch64-apple-darwin": ("macos", "arm64"),
    "x86_64-apple-darwin": ("macos", "x86_64"),
    "x86_64-pc-windows-msvc": ("windows", "x86_64"),
    "aarch64-pc-windows-msvc": ("windows", "aarch64"),
    "x86_64-unknown-linux-gnu": ("linux", "x86_64"),
    "aarch64-unknown-linux-gnu": ("linux", "aarch64"),
}
BUNDLE_ID = "io.github.geekjapan.ndms"
MANIFEST = "package.json"
STAGE_NAMES = {"macos": "NDMS.app", "windows": "NDMS", "linux": "NDMS.AppDir"}


def layout(stage, kind):
    if kind == "macos":
        return stage / "Contents/MacOS", stage / "Contents/Resources"
    if kind == "linux":
        return stage / "usr/bin", stage / "usr/share/ndms"
    return stage, stage / "licenses"


def file_names(kind):
    suffix = ".exe" if kind == "windows" else ""
    return [binary + suffix for binary in BINARIES]


def file_inventory(stage, manifest):
    result = {}
    for path in sorted(stage.rglob("*")):
        if path.is_symlink():
            raise ValueError(f"Unexpected symlink: {path.relative_to(stage)}")
        if not path.is_file():
            if not path.is_dir():
                raise ValueError(f"Unexpected filesystem entry: {path.relative_to(stage)}")
            continue
        if path != manifest:
            result[path.relative_to(stage).as_posix()] = sha256(path)
    return result


def stage_package(triple, binaries, stage, *, source_build=None):
    kind, _ = TARGETS[triple]
    executable_dir, resources = layout(stage, kind)
    dependencies = {}
    package_version = release_version(ROOT)
    source_inventory = source(ROOT)
    if not binaries.is_dir():
        raise ValueError(f"Binary directory does not exist: {binaries}")
    executable_dir.mkdir(parents=True)
    resources.mkdir(parents=True)
    for name in file_names(kind):
        original = binaries / name
        if original.is_symlink() or not original.is_file():
            raise ValueError(f"Missing regular release binary: {original}")
        destination = executable_dir / name
        shutil.copyfile(original, destination)
        destination.chmod(0o755)
        dependencies[name] = inspect(destination, TARGETS[triple])
    for name in ("LICENSE", "AUTHORS", "Cargo.lock"):
        shutil.copyfile(ROOT / name, resources / name)
    if kind == "macos":
        plist = plistlib.loads((CONFIG / "macos/Info.plist").read_bytes())
        plist["CFBundleShortVersionString"] = package_version
        plist["CFBundleVersion"] = package_version
        minimums = [item["minimum_macos"] for item in dependencies.values()]
        if any(item is None for item in minimums):
            raise ValueError("macOS deployment target missing from a Mach-O load command")
        plist["LSMinimumSystemVersion"] = max(minimums, key=version)
        (stage / "Contents/Info.plist").write_bytes(plistlib.dumps(plist))
    elif kind == "linux":
        for name in ("AppRun", f"{BUNDLE_ID}.desktop", "ndms.png"):
            shutil.copyfile(CONFIG / "linux" / name, stage / name)
        shutil.copyfile(CONFIG / "linux/ndms.png", stage / ".DirIcon")
        (stage / "AppRun").chmod(0o755)

    if source_build is not None:
        archive, record = source_build
        shutil.copyfile(archive, resources / ARCHIVE)
        source_inventory["binary_build_source"] = record
        verify_build(ROOT, triple, source_inventory, resources / ARCHIVE, executable_dir, file_names(kind))
    third_party = collect(ROOT, triple, resources)
    if sha256(ROOT / "Cargo.lock") != source_inventory["cargo_lock_sha256"]:
        raise ValueError("Cargo.lock changed while collecting dependencies")
    manifest = resources / MANIFEST
    document = {
        "schema_version": 1,
        "target": triple,
        "version": package_version,
        "source": source_inventory,
        "dependencies": dependencies,
        "cargo_normal_and_build_dependencies": third_party,
        **collect_notices(ROOT, resources),
        "signing_candidates": [
            (executable_dir / name).relative_to(stage).as_posix() for name in file_names(kind)
        ] + ([stage.name] if kind == "macos" else []),
        "release_checks": {"signing": "NOT RUN", "updater": "NOT RUN", "target_acceptance": "NOT RUN"},
        "files": file_inventory(stage, manifest),
    }
    manifest.write_text(json.dumps(document, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return verify_package(triple, stage)


def verify_package(triple, stage):
    kind, _ = TARGETS[triple]
    executable_dir, resources = layout(stage, kind)
    manifest = resources / MANIFEST
    document = json.loads(manifest.read_bytes())
    if document["schema_version"] != 1 or document["target"] != triple:
        raise ValueError("Package metadata schema or architecture target differs")
    if set(document["dependencies"]) != set(file_names(kind)):
        raise ValueError("Expected desktop, CLI and all three sibling helper executables")
    for name in file_names(kind):
        executable = executable_dir / name
        if not executable.is_file() or executable.is_symlink():
            raise ValueError(f"Missing regular sibling executable: {name}")
        if kind != "windows" and not os.access(executable, os.X_OK):
            raise ValueError(f"Executable bit is missing: {name}")
        if inspect(executable, TARGETS[triple]) != document["dependencies"][name]:
            raise ValueError(f"Native dependency inventory changed: {name}")
    for name in ("LICENSE", "AUTHORS", "Cargo.lock"):
        if not (resources / name).is_file():
            raise ValueError(f"Missing package notice or source inventory: {name}")
    if sha256(resources / "Cargo.lock") != document["source"]["cargo_lock_sha256"]:
        raise ValueError("Packaged Cargo.lock differs from the source inventory")
    if kind == "macos":
        plist = plistlib.loads((stage / "Contents/Info.plist").read_bytes())
        expected = {
            "CFBundleExecutable": BINARIES[0],
            "CFBundleIdentifier": BUNDLE_ID,
            "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": document["version"],
            "CFBundleVersion": document["version"],
            "LSMinimumSystemVersion": max(
                (item["minimum_macos"] for item in document["dependencies"].values()), key=version
            ),
        }
        if any(plist.get(key) != value for key, value in expected.items()):
            raise ValueError("Incorrect macOS bundle identity, executable binding, minimum OS or version")
        if not plist.get("NSMicrophoneUsageDescription", "").strip():
            raise ValueError("Missing NSMicrophoneUsageDescription")
    if kind == "linux":
        if not os.access(stage / "AppRun", os.X_OK):
            raise ValueError("AppRun is missing or cannot execute")
        for name in (".DirIcon", f"{BUNDLE_ID}.desktop", "ndms.png"):
            if not (stage / name).is_file():
                raise ValueError(f"Missing AppDir resource: {name}")
    if file_inventory(stage, manifest) != document["files"]:
        raise ValueError("Staged package contents differ from the checksum inventory")
    return document


def smoke_versions(triple, stage, document):
    kind, arch = TARGETS[triple]
    native = {"darwin": "macos", "win32": "windows", "linux": "linux"}.get(sys.platform)
    machine = platform.machine().lower()
    aliases = {"amd64": "x86_64", "arm64": "aarch64"}
    if kind != native or aliases.get(machine, machine) != aliases.get(arch, arch):
        raise ValueError("Headless version smoke requires the matching native OS and CPU")
    executable_dir, _ = layout(stage, kind)
    with tempfile.TemporaryDirectory(prefix="ndms-package-smoke-") as scratch:
        for file, label in zip(file_names(kind)[:2], ("ndms-desktop", "ndms-cli"), strict=True):
            reported = text(
                executable_dir.resolve() / file, "--version", cwd=scratch, timeout=10,
                env={**os.environ, "NDMS_DESKTOP_STATE_DIR": scratch},
            ).strip()
            expected = f"{label} {document['version']}"
            if reported != expected:
                raise ValueError(f"{file} version differs: expected {expected}, got {reported!r}")


def image_macos(triple, stage, artifact):
    with tempfile.TemporaryDirectory(prefix="dmg-", dir=artifact.parent) as mount:
        command("/usr/bin/hdiutil", "create", "-srcfolder", stage.parent, "-volname", "NDMS",
                "-format", "UDZO", artifact)
        command("/usr/bin/hdiutil", "verify", artifact)
        command("/usr/bin/hdiutil", "attach", artifact, "-mountpoint", mount,
                "-readonly", "-nobrowse", "-noautoopen")
        try:
            verify_package(triple, Path(mount) / stage.name)
        finally:
            command("/usr/bin/hdiutil", "detach", mount)


def appimage_architecture(path):
    with path.open("rb") as source:
        header = source.read(20)
    if not header.startswith(b"\x7fELF\x02\x01") or header[8:11] != b"AI\x02":
        raise ValueError(f"Not a 64-bit little-endian type-2 AppImage runtime: {path}")
    return {62: "x86_64", 183: "aarch64"}.get(int.from_bytes(header[18:20], "little"))


def container(triple, stage, artifact, runtime, document):
    kind, arch = TARGETS[triple]
    receipt = {"artifact": artifact.name, "target": triple, "version": document["version"]}
    if kind == "macos":
        image_macos(triple, stage, artifact)
        receipt["contents_check"] = "read-only mount with executable and payload SHA-256 verification"
    elif kind == "windows":
        define = "/D" if os.name == "nt" else "-D"
        command("makensis", f"{define}VERSION={document['version']}", f"{define}OUTPUT={artifact}",
                f"{define}STAGE={stage}", CONFIG / "windows/ndms.nsi")
        with tempfile.TemporaryDirectory(prefix="setup-", dir=artifact.parent) as scratch:
            extracted = Path(scratch)
            command("7z", "x", "-y", f"-o{extracted}", artifact)
            if (extracted / "$INSTDIR").is_dir():
                extracted = extracted / "$INSTDIR"
            verify_package(triple, extracted)
        receipt["contents_check"] = "7-Zip extraction with executable and payload SHA-256 verification"
    else:
        if runtime is None or not runtime.is_file():
            raise ValueError("AppImage requires --appimage-runtime pointing to a local type-2 runtime")
        if appimage_architecture(runtime) != arch:
            raise ValueError(f"AppImage runtime architecture differs from {arch}")
        env = {key: value for key, value in os.environ.items() if key != "VERSION"}
        command("appimagetool", "--no-appstream", "--runtime-file", runtime, stage, artifact,
                env={**env, "ARCH": arch})
        if appimage_architecture(artifact) != arch:
            raise ValueError(f"AppImage artifact architecture differs from {arch}")
        with tempfile.TemporaryDirectory(prefix="appimage-", dir=artifact.parent) as scratch:
            extracted = Path(scratch) / "payload"
            command("unsquashfs", "-o", str(runtime.stat().st_size), "-d", extracted, artifact)
            verify_package(triple, extracted)
        receipt["appimage_runtime"] = {"file": runtime.name, "sha256": sha256(runtime), "notice_review": "REQUIRED"}
        receipt["contents_check"] = "SquashFS extraction with executable and payload SHA-256 verification"
    if not artifact.is_file() or artifact.stat().st_size == 0:
        raise ValueError(f"Missing distribution artifact: {artifact}")
    receipt["sha256"] = sha256(artifact)
    receipt["publication_status"] = "LOCAL ONLY"
    return receipt


def assemble(args):
    kind, _ = TARGETS[args.target]
    stage_name = STAGE_NAMES[kind]
    extension = {"macos": ".dmg", "windows": "-Setup.exe", "linux": ".AppImage"}[kind]
    output = args.output.resolve()
    output.mkdir()
    try:
        with tempfile.TemporaryDirectory(prefix=".assembly-", dir=output) as temp:
            work = Path(temp)
            payload = work / "payload"
            payload.mkdir()
            stage = payload / stage_name
            if args.from_source:
                binaries, archive, record = compile_source(ROOT, args.target, work, file_names(kind))
                document = stage_package(args.target, binaries, stage, source_build=(archive, record))
            else:
                document = stage_package(args.target, args.binaries.resolve(), stage)
            artifact = None
            if args.operation == "build":
                artifact = work / f"NDMS-{document['version']}-{args.target}{extension}"
                receipt = container(args.target, stage, artifact, args.appimage_runtime, document)
                verify_package(args.target, stage)
            stage.rename(output / stage.name)
            if artifact:
                artifact.rename(output / artifact.name)
                (output / "artifact.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
                print(f"{receipt['sha256']}  {output / artifact.name}")
    except Exception:
        if not any(output.iterdir()):
            output.rmdir()
        raise
    print(output / stage_name)


def main():
    parser = argparse.ArgumentParser(description="Assemble or verify local NDMS release artifacts.")
    operations = parser.add_subparsers(dest="operation", required=True)
    for name in ("stage", "build", "verify"):
        operation = operations.add_parser(name)
        operation.add_argument("target", choices=TARGETS)
        if name == "verify":
            operation.add_argument("stage", type=Path)
            operation.add_argument("--smoke", action="store_true", help="execute only CLI and desktop --version")
        else:
            operation.add_argument("--from-source", action="store_true",
                                   help="build from a clean Git archive and include that archive")
            operation.add_argument("binaries", type=Path, nargs="?",
                                   help="directory containing all five prebuilt binaries")
            operation.add_argument("output", type=Path, help="new output directory")
        if name == "build":
            operation.add_argument("--appimage-runtime", type=Path)
    args = parser.parse_args()
    if args.operation != "verify" and args.from_source == (args.binaries is not None):
        parser.error("Specify either a binary directory or --from-source")
    try:
        if args.operation == "verify":
            document = verify_package(args.target, args.stage)
            if args.smoke:
                smoke_versions(args.target, args.stage, document)
                print("PASS native headless --version")
            print(f"PASS contents: {document['version']} {args.target} ({len(document['files'])} files)")
        else:
            assemble(args)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        print(f"ndms package: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
