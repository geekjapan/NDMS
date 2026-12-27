# SPDX-License-Identifier: AGPL-3.0-only

"""Reopen and check out an NDMS Save As copy through the original 0.42.1 ProjectStore."""

import argparse
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys

sys.dont_write_bytecode = True

from run import ASSEMBLIES, FIXTURE, build_probe, files_digest, sha256, smoke


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check_rollback(ndms, managed, capture, sdk, output):
    require(os.uname().sysname == "Darwin" and os.uname().machine == "arm64",
            "This ProjectStore probe requires macOS arm64.")
    require(output.is_dir() and not any(output.iterdir()),
            "Expected an existing empty output directory.")
    original = json.loads(capture.read_text())
    reference = FIXTURE / "offline128.f32le"
    require(original["original_commit"] == smoke.COMMIT
            and original["library"]["version"] == "0.42.1"
            and original["reference"]["sha256"] == sha256(reference),
            "Expected the original 0.42.1 capture and its pinned reference PCM.")
    library = (capture.parent / original["library"]["path"]).resolve()
    library_digest = sha256(library)
    require(library.name == "libnota_engine.dylib"
            and library_digest == original["library"]["sha256"],
            "The original library does not match the pinned capture.")
    assemblies = {name: sha256(managed / name) for name in ASSEMBLIES}
    ndms_digest = sha256(ndms)

    for name in ("home", "tmp", "settings", "cache", "config", "data", "state"):
        (output / name).mkdir()
    # NuGet's first-run migration otherwise creates a process mutex under /tmp/.dotnet.
    migrations = output / "data" / "NuGet" / "Migrations"
    migrations.mkdir(parents=True)
    (migrations / "1").touch()
    dotnet_root = output / "dotnet-sdk"
    subprocess.run(["/bin/cp", "-Rc", sdk, dotnet_root], check=True, timeout=60)
    dotnet = dotnet_root / "dotnet"
    env = {
        "PATH": f"{dotnet_root}:/usr/bin:/bin",
        "HOME": str(output / "home"),
        "TMPDIR": str(output / "tmp"),
        "XDG_CONFIG_HOME": str(output / "config"),
        "XDG_DATA_HOME": str(output / "data"),
        "XDG_CACHE_HOME": str(output / "cache"),
        "XDG_STATE_HOME": str(output / "state"),
        "DOTNET_ROOT": str(dotnet_root),
        "DOTNET_CLI_HOME": str(output / "home"),
        "DOTNET_CLI_TELEMETRY_OPTOUT": "1",
        "DOTNET_SKIP_FIRST_TIME_EXPERIENCE": "1",
        "DOTNET_GENERATE_ASPNET_CERTIFICATE": "false",
        "DOTNET_CLI_WORKLOAD_UPDATE_NOTIFY_DISABLE": "true",
        "DOTNET_NOLOGO": "1",
        "DOTNET_CLI_USE_MSBUILD_SERVER": "0",
        "MSBUILDDISABLENODEREUSE": "1",
        "NUGET_PACKAGES": str(output / "packages"),
        "NUGET_HTTP_CACHE_PATH": str(output / "cache" / "nuget"),
        "NUGET_PLUGINS_CACHE_PATH": str(output / "cache" / "nuget-plugins"),
        "NOTA_DATA_DIR": str(output / "settings"),
    }
    os.chdir(output)
    binaries = build_probe(output, managed, assemblies, env, dotnet)
    (binaries / library.name).symlink_to(library)

    source = output / "source.nota"
    shutil.copytree(FIXTURE / "source.nota", source)
    manifest = source / "project.json"
    song = json.loads(manifest.read_text())
    song["tracks"][0]["devices"] = [
        {"builtinKind": 4, "bypassed": True, "params": [-12, 0, 75]}
    ]
    manifest.write_text(json.dumps(song) + "\n")
    layout = "window-layout.json"
    (source / layout).write_text('{"layout":"first"}\n')
    source_digest = files_digest(source)

    first = output / "first.nota"
    current = output / "saved.nota"
    smoke.checked_process(
        [ndms, "save-as", source, first, "--name", "初版", "--version-note", "first"],
        output / "ndms-first.log", env, timeout=60,
    )
    (first / layout).write_text('{"layout":"current"}\n')
    first_digest = files_digest(first)
    smoke.checked_process(
        [ndms, "save-as", first, current, "--name", "最新版", "--bpm", "96",
         "--volume", "0.25", "--version-note", "second"],
        output / "ndms-current.log", env, timeout=60,
    )
    current_digest = files_digest(current)
    shutil.copytree(current, output / "original.nota")

    for name, project in (("first", first), ("current", current)):
        smoke.checked_process(
            [ndms, "render", project, output / f"ndms-{name}.pcm",
             "--rate", "48000", "--frames", "8192", "--block-size", "128", "--format", "f32le"],
            output / f"ndms-render-{name}.log", env, timeout=60,
        )

    stdout_log = output / "original.out"
    stderr_log = output / "original.err"
    with stdout_log.open("wb") as stdout, stderr_log.open("wb") as stderr:
        process = subprocess.run(
            [dotnet, binaries / "Probe.dll", output, "rollback"],
            env={**env, "DYLD_PRINT_LIBRARIES": "1"},
            stdout=stdout, stderr=stderr, timeout=60, check=False,
        )
    loaded = smoke.verify_loader(stderr_log, library)
    require(process.returncode == 0 and stdout_log.read_text().splitlines()[-1:]
            == ["PASS original ProjectStore and ProjectHistory rollback"],
            f"Original project or history load failed. See {stdout_log} and {stderr_log}.")
    require(library_digest == sha256(library) and ndms_digest == sha256(ndms)
            and assemblies == {name: sha256(managed / name) for name in ASSEMBLIES},
            "A supplied artifact changed during verification.")
    require(files_digest(source) == source_digest and files_digest(first) == first_digest
            and files_digest(current) == current_digest,
            "A source or NDMS-saved bundle changed during verification.")

    expected_first = reference.read_bytes()
    expected_current = b"".join(
        struct.pack("<f", sample / 2) for (sample,) in struct.iter_unpack("<f", expected_first)
    )
    pcm = {}
    for name, expected in (
        ("original-first", expected_first), ("ndms-first", expected_first),
        ("original-current", expected_current), ("original-return", expected_current),
        ("ndms-current", expected_current),
    ):
        path = output / f"{name}.pcm"
        require(path.read_bytes() == expected, f"PCM mismatch for {name}.")
        pcm[name] = sha256(path)
    receipt = output / "rollback.json"
    receipt.write_text(json.dumps({
        "status": "pass",
        "original_commit": smoke.COMMIT,
        "original_version": original["library"]["version"],
        "original_library_sha256": library_digest,
        "original_assemblies_sha256": assemblies,
        "original_loaded_paths": loaded,
        "ndms_sha256": ndms_digest,
        "ndms_saved_files_sha256": current_digest,
        "source_and_ndms_saves_unchanged": True,
        "pcm_sha256": pcm,
    }, indent=2) + "\n")
    print(receipt)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ndms", type=Path, required=True)
    parser.add_argument("--managed-dir", type=Path, required=True)
    parser.add_argument("--original-capture", type=Path, required=True)
    parser.add_argument("--dotnet-root", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    check_rollback(args.ndms.resolve(), args.managed_dir.resolve(),
                   args.original_capture.resolve(), args.dotnet_root.resolve(), args.output.resolve())


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
