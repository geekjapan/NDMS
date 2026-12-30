#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

import argparse
import hashlib
import json
import mmap
import os
from pathlib import Path
import platform
import plistlib
import shutil
from stat import S_IMODE
import struct
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

from inventory import check_register, collect, collect_notices, is_release_version, release_version, sha256, source
from native import command, glibc_symbols, inspect, text, version
from source_build import ARCHIVE, compile_source, inventory_source, prepare_source, verify_build
from windows_setup import setup_files, without_uninstaller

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
LINUX_LAUNCH_ASSETS = {
    "AppRun": "packaging/linux/AppRun",
    f"{BUNDLE_ID}.desktop": f"packaging/linux/{BUNDLE_ID}.desktop",
    "ndms.png": "packaging/linux/ndms.png",
    ".DirIcon": "packaging/linux/ndms.png",
}
MANIFEST = "package.json"
ARTIFACT_CONTENT_CHECKS = {
    "macos": "read-only mount with strict signature, payload SHA-256 and mode verification",
    "windows": "7-Zip extraction with executable and payload SHA-256 verification",
    "linux": "SquashFS extraction with executable and payload SHA-256 verification",
}
STAGE_NAMES = {"macos": "NDMS.app", "windows": "NDMS", "linux": "NDMS.AppDir"}
FORMATS = {"macos": ("dmg", ".dmg"), "windows": ("setup", "-Setup.exe"),
           "linux": ("appimage", ".AppImage")}


def artifact_name(target, version):
    kind, _ = TARGETS[target]
    return f"NDMS-{version}-{target}{FORMATS[kind][1]}"


def layout(stage, kind):
    if kind == "macos":
        return stage / "Contents/MacOS", stage / "Contents/Resources"
    if kind == "linux":
        return stage / "usr/bin", stage / "usr/share/ndms"
    return stage, stage / "licenses"


def file_names(kind):
    suffix = ".exe" if kind == "windows" else ""
    return [binary + suffix for binary in BINARIES]


def file_inventory(stage, manifest=None):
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

    launch_assets = LINUX_LAUNCH_ASSETS if kind == "linux" else {}
    archived = dict.fromkeys(launch_assets.values())
    build = None
    if source_build is not None:
        archive, record = source_build
        shutil.copyfile(archive, resources / ARCHIVE)
        source_inventory["binary_build_source"] = record
        with tempfile.TemporaryDirectory(prefix="ndms-stage-notices-") as scratch:
            extracted = Path(scratch) / "source"
            hashes = {name: sha256(executable_dir / name) for name in file_names(kind)}
            build = verify_build(ROOT, triple, source_inventory, resources / ARCHIVE, hashes,
                                 assets=archived, destination=extracted)
            notice_repo, cargo_options = inventory_source(ROOT, build, extracted)
            third_party = collect(notice_repo, triple, resources, **cargo_options)
            bundled_notices = collect_notices(notice_repo, resources)
            check_register(notice_repo, triple, resources, third_party, bundled_notices)
    else:
        third_party = collect(ROOT, triple, resources)
        bundled_notices = collect_notices(ROOT, resources)
        check_register(ROOT, triple, resources, third_party, bundled_notices)
    if kind == "linux":
        for name, relative in launch_assets.items():
            data = archived[relative] if build is not None else (ROOT / relative).read_bytes()
            if data is None:
                raise ValueError(f"Missing Linux launch asset in source archive: {relative}")
            (stage / name).write_bytes(data)
        (stage / "AppRun").chmod(0o755)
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
        **bundled_notices,
        "signing_candidates": [
            (executable_dir / name).relative_to(stage).as_posix() for name in file_names(kind)
        ] + ([stage.name] if kind == "macos" else []),
        "release_checks": {"signing": "NOT RUN", "updater": "NOT RUN", "target_acceptance": "NOT RUN"},
        "files": file_inventory(stage, manifest),
    }
    manifest.write_text(json.dumps(document, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return verify_package(triple, stage)


def signed_artifact_option(parser):
    parser.add_argument("--signed-artifact", nargs=2, metavar=("ARTIFACT_JSON", "SHA256"),
                        help="verify a signed macOS app using a separately trusted artifact.json digest")


def verify_signed_app(triple, stage, document, manifest_digest, signed_artifact):
    if TARGETS[triple][0] != "macos" or stage.name != STAGE_NAMES["macos"] or stage.is_symlink():
        raise ValueError("A signed receipt requires a macOS app bundle")
    path, digest = signed_artifact
    raw = Path(path).read_bytes()
    if hashlib.sha256(raw).hexdigest() != digest:
        raise ValueError("Signed artifact receipt checksum differs from the trusted value")
    report = json.loads(raw)
    signing = report["macos_ad_hoc_signing"]
    if (report["target"] != triple or report["version"] != document["version"]
            or signing["status"] != "PASS" or signing["pre_sign_manifest_sha256"] != manifest_digest):
        raise ValueError("Signed artifact receipt differs from the package manifest")
    files = file_inventory(stage)
    check_signed_payload(stage, document, manifest_digest, files)
    if files != signing["signed_files"] or bundle_modes(stage) != signing["signed_modes"]:
        raise ValueError("App contents or permissions differ from the signed receipt")
    verify_signatures(stage)


def check_signed_payload(stage, document, manifest_digest, files):
    executable_dir, resources = layout(stage, "macos")
    before = {**document["files"], (resources / MANIFEST).relative_to(stage).as_posix(): manifest_digest}
    binaries = {(executable_dir / name).relative_to(stage).as_posix() for name in file_names("macos")}
    seal = "Contents/_CodeSignature/CodeResources"
    if (seal in before or not binaries.issubset(before) or files.keys() != before.keys() | {seal}
            or any(files[name] != digest for name, digest in before.items() if name not in binaries)
            or (stage / seal).stat().st_size == 0):
        raise ValueError("Ad-hoc signing changed payload beyond executable signatures and CodeResources")


def verify_signatures(stage):
    executable_dir, _ = layout(stage, "macos")
    for path in [stage, *(executable_dir / name for name in file_names("macos")[1:])]:
        command("/usr/bin/codesign", "--verify", "--strict", path)


def verify_package(triple, stage, *, signed_artifact=None):
    kind, _ = TARGETS[triple]
    executable_dir, resources = layout(stage, kind)
    manifest = resources / MANIFEST
    raw_manifest = manifest.read_bytes()
    document = json.loads(raw_manifest)
    if document["schema_version"] != 1 or document["target"] != triple:
        raise ValueError("Package metadata schema or architecture target differs")
    if not is_release_version(document["version"]):
        raise ValueError("Expected a three-part numeric NDMS release version")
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
    if signed_artifact:
        verify_signed_app(triple, stage, document, hashlib.sha256(raw_manifest).hexdigest(), signed_artifact)
    elif file_inventory(stage, manifest) != document["files"]:
        raise ValueError("Staged package contents differ from the checksum inventory")
    return document


def smoke_versions(triple, stage, document, *, runner=()):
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
                *runner, executable_dir.resolve() / file, "--version", cwd=scratch, timeout=10,
                env={**os.environ, "NDMS_DESKTOP_STATE_DIR": scratch},
            ).strip()
            expected = f"{label} {document['version']}"
            if reported != expected:
                raise ValueError(f"{file} version differs: expected {expected}, got {reported!r}")


def bundle_modes(stage):
    return {path.relative_to(stage).as_posix(): S_IMODE(path.stat().st_mode)
            for path in (stage, *stage.rglob("*"))}


def image_macos(triple, stage, artifact, document):
    executable_dir, resources = layout(stage, "macos")
    executables = [(executable_dir / name).relative_to(stage) for name in file_names("macos")]
    manifest = (resources / MANIFEST).relative_to(stage).as_posix()
    seal = "Contents/_CodeSignature/CodeResources"
    seal_dir = "Contents/_CodeSignature"
    # The sealed manifest still records the exact pre-sign build outputs.
    manifest_digest = sha256(stage / manifest)
    before_modes = bundle_modes(stage)
    codesign = "/usr/bin/codesign"
    hdiutil = "/usr/bin/hdiutil"
    with tempfile.TemporaryDirectory(prefix="dmg-", dir=artifact.parent) as temp:
        work = Path(temp)
        signed = work / "payload" / stage.name
        shutil.copytree(stage, signed, symlinks=True)
        if verify_package(triple, signed) != document:
            raise ValueError("Package metadata changed before ad-hoc signing")
        for path in [*(signed / name for name in executables[1:]), signed]:
            command(codesign, "--force", "--sign", "-", "--timestamp=none", path)

        signed_files = file_inventory(signed)
        signed_modes = bundle_modes(signed)
        check_signed_payload(signed, document, manifest_digest, signed_files)
        payload_modes = {name: mode for name, mode in signed_modes.items() if name not in (seal, seal_dir)}
        if payload_modes != before_modes:
            raise ValueError("Ad-hoc signing changed package metadata or permissions")

        mount = work / "mount"
        mount.mkdir()
        command(hdiutil, "create", "-srcfolder", signed.parent, "-volname", "NDMS", "-format", "UDZO", artifact)
        command(hdiutil, "verify", artifact)
        command(hdiutil, "attach", artifact, "-mountpoint", mount, "-readonly", "-nobrowse", "-noautoopen")
        try:
            mounted = mount / stage.name
            if (mounted.is_symlink() or file_inventory(mounted) != signed_files
                    or bundle_modes(mounted) != signed_modes):
                raise ValueError("Mounted app differs from the signed payload inventory or permissions")
            for name in executables:
                if inspect(mounted / name, TARGETS[triple]) != document["dependencies"][name.name]:
                    raise ValueError(f"Native dependency inventory changed: {name.name}")
            verify_signatures(mounted)
        finally:
            command(hdiutil, "detach", mount)
    return {
        "status": "PASS",
        "pre_sign_manifest_sha256": manifest_digest,
        "signed_modes": signed_modes,
        "signed_files": signed_files,
    }


def appimage_architecture(path):
    with path.open("rb") as source:
        header = source.read(20)
    if not header.startswith(b"\x7fELF\x02\x01") or header[8:11] != b"AI\x02":
        raise ValueError(f"Not a 64-bit little-endian type-2 AppImage runtime: {path}")
    return {62: "x86_64", 183: "aarch64"}.get(int.from_bytes(header[18:20], "little"))



def verify_appimage_runtime(artifact, arch, expected):
    if appimage_architecture(artifact) != arch:
        raise ValueError(f"AppImage artifact architecture differs from {arch}")
    with artifact.open("rb") as source, mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ) as image:
        if len(image) < 64:
            raise ValueError("Truncated AppImage runtime header")
        sections = struct.unpack_from("<Q", image, 40)[0]
        stride, count, names_index = struct.unpack_from("<HHH", image, 58)
        end = sections + stride * count
        if (sections < 64 or stride != 64 or not 0 < names_index < count
                or image[end:end + 4] != b"hsqs"):
            raise ValueError("AppImage runtime boundary differs from the SquashFS offset")
        with memoryview(image) as data:
            embedded = hashlib.sha256(data[:end]).hexdigest()
            if embedded == expected:
                return embedded
            names, names_size = struct.unpack_from("<QQ", image, sections + stride * names_index + 24)
            if not 64 <= names < names + names_size <= sections:
                raise ValueError("Invalid AppImage runtime section names")
            for offset in range(sections, end, stride):
                name = struct.unpack_from("<I", image, offset)[0]
                if name + 12 > names_size or image[names + name:names + name + 12] != b".digest_md5\0":
                    continue
                digest, size = struct.unpack_from("<QQ", image, offset + 24)
                if size != 16 or not 64 <= digest <= sections - size:
                    raise ValueError("Invalid AppImage runtime .digest_md5 section")
                # appimagetool fills the 16-byte slot in the otherwise unchanged runtime.
                original = hashlib.sha256(data[:digest])
                original.update(bytes(size))
                original.update(data[digest + size:end])
                if original.hexdigest() == expected:
                    return embedded
                break
    raise ValueError("AppImage embedded runtime checksum differs from the recorded source")


def build_setup(stage, artifact, version, files):
    files.write_text(setup_files(file_inventory(stage), file_names("windows")), encoding="utf-8")
    define = "/D" if os.name == "nt" else "-D"
    command("makensis", f"{define}VERSION={version}", f"{define}OUTPUT={artifact}",
            f"{define}STAGE={stage}", f"{define}FILES={files}", CONFIG / "windows/ndms.nsi")


def container(triple, stage, artifact, runtime, document):
    kind, arch = TARGETS[triple]
    _, resources = layout(stage, kind)
    manifest_digest = sha256(resources / MANIFEST)

    def check_extracted(extracted):
        _, installed_resources = layout(extracted, kind)
        if sha256(installed_resources / MANIFEST) != manifest_digest:
            raise ValueError("Extracted package manifest differs from the staged package")
        if kind == "windows":
            without_uninstaller(extracted)
        verify_package(triple, extracted)

    receipt = {"artifact": artifact.name, "target": triple, "version": document["version"],
               "manifest_sha256": manifest_digest, "contents_check": ARTIFACT_CONTENT_CHECKS[kind]}
    if kind == "macos":
        receipt["macos_ad_hoc_signing"] = image_macos(triple, stage, artifact, document)
    elif kind == "windows":
        with tempfile.TemporaryDirectory(prefix="setup-", dir=artifact.parent) as scratch:
            build_setup(stage, artifact, document["version"], Path(scratch) / "files.nsh")
            extracted = Path(scratch) / "payload"
            extracted.mkdir()
            command("7z", "x", "-y", f"-o{extracted}", artifact)
            if (extracted / "$INSTDIR").is_dir():
                extracted = extracted / "$INSTDIR"
            check_extracted(extracted)
    else:
        if runtime is None or not runtime.is_file():
            raise ValueError("AppImage requires --appimage-runtime pointing to a local type-2 runtime")
        if appimage_architecture(runtime) != arch:
            raise ValueError(f"AppImage runtime architecture differs from {arch}")
        env = {key: value for key, value in os.environ.items() if key != "VERSION"}
        command("appimagetool", "--no-appstream", "--runtime-file", runtime, stage, artifact,
                env={**env, "ARCH": arch})
        runtime_digest = sha256(runtime)
        embedded_digest = verify_appimage_runtime(artifact, arch, runtime_digest)
        with tempfile.TemporaryDirectory(prefix="appimage-", dir=artifact.parent) as scratch:
            extracted = Path(scratch) / "payload"
            command("unsquashfs", "-o", str(runtime.stat().st_size), "-d", extracted, artifact)
            check_extracted(extracted)
        receipt["appimage_runtime"] = {"file": runtime.name, "sha256": runtime_digest,
                                       "embedded_sha256": embedded_digest, "notice_review": "REQUIRED"}
    if not artifact.is_file() or artifact.stat().st_size == 0:
        raise ValueError(f"Missing distribution artifact: {artifact}")
    receipt["sha256"] = sha256(artifact)
    receipt["publication_status"] = "LOCAL ONLY"
    return receipt


def assemble(args):
    output = args.output.resolve()
    output.mkdir()
    try:
        with tempfile.TemporaryDirectory(prefix=".assembly-", dir=output) as temp:
            work = Path(temp)
            if args.operation == "source":
                archive = work / ARCHIVE
                prepare_source(ROOT, archive)
                archive.rename(output / ARCHIVE)
                print(f"{sha256(output / ARCHIVE)}  {output / ARCHIVE}")
                return
            kind, _ = TARGETS[args.target]
            stage_name = STAGE_NAMES[kind]
            payload = work / "payload"
            payload.mkdir()
            stage = payload / stage_name
            if args.from_source:
                binaries, archive, record = compile_source(
                    ROOT, args.target, work, file_names(kind), source_archive=args.source_archive,
                    sysroot=args.sysroot,
                )
                document = stage_package(args.target, binaries, stage, source_build=(archive, record))
            else:
                document = stage_package(args.target, args.binaries.resolve(), stage)
            artifact = None
            if args.operation == "build":
                artifact = work / artifact_name(args.target, document["version"])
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
    archive = operations.add_parser("source", help="export a verified offline source archive from HEAD")
    archive.add_argument("output", type=Path, help="new output directory")
    for name in ("stage", "build", "verify"):
        operation = operations.add_parser(name)
        operation.add_argument("target", choices=TARGETS)
        if name == "verify":
            operation.add_argument("stage", type=Path)
            signed_artifact_option(operation)
            operation.add_argument("--glibc-2-28", action="store_true",
                                   help="reject Linux executables with unknown or newer GLIBC requirements")
            operation.add_argument("--smoke", action="store_true", help="execute only CLI and desktop --version")
        else:
            operation.add_argument("--from-source", action="store_true",
                                   help="build from a clean Git archive and include that archive")
            operation.add_argument("--sysroot", type=Path, help="Linux GNU target sysroot for --from-source")
            operation.add_argument("--source-archive", type=Path,
                                   help="with --from-source, reuse an offline archive matching HEAD and Cargo.lock")
            operation.add_argument("binaries", type=Path, nargs="?",
                                   help="directory containing all five prebuilt binaries")
            operation.add_argument("output", type=Path, help="new output directory")
        if name == "build":
            operation.add_argument("--appimage-runtime", type=Path)
    args = parser.parse_args()
    if args.operation in ("stage", "build"):
        if args.from_source == (args.binaries is not None):
            parser.error("Specify either a binary directory or --from-source")
        if args.sysroot and (not args.from_source or TARGETS[args.target][0] != "linux"):
            parser.error("--sysroot requires --from-source and a Linux target")
        if args.source_archive and not args.from_source:
            parser.error("--source-archive requires --from-source")
    try:
        if args.operation == "verify":
            document = verify_package(args.target, args.stage, signed_artifact=args.signed_artifact)
            if args.glibc_2_28:
                if TARGETS[args.target][0] != "linux":
                    raise ValueError("--glibc-2-28 requires a Linux target")
                result = glibc_symbols(document["dependencies"])
                print(json.dumps(result, sort_keys=True))
                if result["issues"]:
                    return 1
            if args.smoke:
                smoke_versions(args.target, args.stage, document)
                print("PASS native headless --version")
            count = len(document["files"]) + int(bool(args.signed_artifact))
            print(f"PASS contents: {document['version']} {args.target} ({count} files excluding package.json)")
        else:
            assemble(args)
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        print(f"ndms package: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
