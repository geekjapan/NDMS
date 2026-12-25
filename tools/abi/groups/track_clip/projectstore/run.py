#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

"""Run the unmodified Nota ProjectStore against a specified macOS arm64 dylib."""

import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE.parents[2]))
from contract import sha256
from smoke import checked_process, dotnet_host, verify_loader

ASSEMBLIES = ("Nota.Engine.dll", "Nota.Application.dll", "Nota.Infrastructure.dll")
EXPECTED = "PASS unchanged ProjectStore.Load with audio ADSR, MIDI notes, expression, envelope and CC"


def run(library, managed, output):
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise ValueError("the loader check requires macOS arm64")
    if not output.is_dir() or any(output.iterdir()):
        raise ValueError("output must be an existing empty directory")
    if not library.is_file() or library.name != "libnota_engine.dylib":
        raise ValueError("expected the native libnota_engine.dylib under test")
    library_digest = sha256(library)
    originals = {name: sha256(managed / name) for name in ASSEMBLIES}
    env = {
        **os.environ,
        "DOTNET_CLI_HOME": str(output / "dotnet-home"),
        "DOTNET_CLI_TELEMETRY_OPTOUT": "1",
        "DOTNET_NOLOGO": "1",
        "DOTNET_GENERATE_ASPNET_CERTIFICATE": "false",
    }
    build = output / "managed"
    build.mkdir()
    for name in ("Program.cs", "ProjectStoreProbe.csproj"):
        shutil.copyfile(HERE / name, build / name)
    config = build / "NuGet.Config"
    config.write_text("<configuration><packageSources><clear /></packageSources></configuration>\n",
                      encoding="utf-8")
    project = build / "ProjectStoreProbe.csproj"
    checked_process(["dotnet", "restore", project, "--configfile", config], output / "restore.log", env)
    checked_process(
        ["dotnet", "build", project, "--no-restore", "-c", "Release",
         f"-p:NotaManagedDirectory={managed}"],
        output / "build.log",
        env,
    )
    binaries = build / "bin/Release/net10.0"
    for name, digest in originals.items():
        if sha256(binaries / name) != digest:
            raise ValueError(f"managed assembly differs from supplied original: {name}")
    (binaries / library.name).symlink_to(library)
    work = output / "work"
    work.mkdir()
    receipt = output / "projectstore.out"
    loader = output / "projectstore.err"
    with receipt.open("wb") as stdout, loader.open("wb") as stderr:
        process = subprocess.run(
            [dotnet_host(env), binaries / "ProjectStoreProbe.dll", work],
            cwd=work,
            env={**env, "DYLD_PRINT_LIBRARIES": "1", "NOTA_DATA_DIR": str(work / "isolated")},
            stdout=stdout,
            stderr=stderr,
            timeout=60,
            check=False,
        )
    if process.returncode:
        raise ValueError(f"ProjectStore probe exited {process.returncode}; see {loader}")
    loaded = verify_loader(loader, library)
    if receipt.read_text(encoding="utf-8").strip() != EXPECTED:
        raise ValueError(f"missing ProjectStore checks; see {receipt}")
    if sha256(library) != library_digest or any(
        sha256(managed / name) != digest for name, digest in originals.items()
    ):
        raise ValueError("input library changed during the probe")
    evidence = output / "result.json"
    evidence.write_text(json.dumps({
        "loaded_paths": loaded,
        "library_sha256": library_digest,
        "original_assemblies_sha256": originals,
        "result": EXPECTED,
    }, indent=2) + "\n", encoding="utf-8")
    return evidence


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--library", type=Path, required=True)
    cli.add_argument("--managed-dir", type=Path, required=True,
                     help="directory with the three original Nota assemblies")
    cli.add_argument("--output", type=Path, required=True,
                     help="existing empty scratch directory")
    args = cli.parse_args()
    print(run(args.library.resolve(), args.managed_dir.resolve(), args.output.resolve()))


if __name__ == "__main__":
    main()
