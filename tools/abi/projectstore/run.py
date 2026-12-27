# SPDX-License-Identifier: AGPL-3.0-only

"""Exercise the unchanged Nota ProjectStore against a Rust ABI build."""

import argparse
from importlib import import_module
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE.parent))

sha256 = import_module("contract").sha256
smoke = import_module("smoke")

ASSEMBLIES = ("Nota.Engine.dll", "Nota.Application.dll", "Nota.Infrastructure.dll")
FIXTURE = REPO / "tests/reference"


def files_digest(root):
    return {
        str(path.relative_to(root)): sha256(path)
        for path in sorted(root.rglob("*"))
        if path.is_file()
    }


def build_probe(output, managed, assemblies_digest, env, dotnet="dotnet"):
    build = output / "managed"
    build.mkdir()
    for name in ("Program.cs", "Probe.csproj"):
        shutil.copyfile(HERE / name, build / name)
    restore = build / "NuGet.Config"
    restore.write_text(
        "<configuration><packageSources><clear /></packageSources></configuration>\n"
    )
    project = build / "Probe.csproj"
    smoke.checked_process(
        [dotnet, "restore", project, "--configfile", restore, "-p:NuGetAudit=false"],
        output / "restore.log",
        env,
    )
    smoke.checked_process(
        [
            dotnet,
            "build",
            project,
            "--no-restore",
            "-p:UseSharedCompilation=false",
            "-c",
            "Release",
            f"-p:NotaManagedDirectory={managed}",
        ],
        output / "build.log",
        env,
    )
    binaries = build / "bin/Release/net10.0"
    for name, digest in assemblies_digest.items():
        if sha256(binaries / name) != digest:
            raise ValueError(
                f"The managed build did not copy the supplied assembly: {name}"
            )
    return binaries


def run(library, managed, output):
    if os.uname().sysname != "Darwin" or os.uname().machine != "arm64":
        raise ValueError("This ProjectStore probe requires macOS arm64.")
    if not output.is_dir() or any(output.iterdir()):
        raise ValueError("Expected an existing empty output directory.")
    if not library.is_file() or library.name != "libnota_engine.dylib":
        raise ValueError("Expected the Rust libnota_engine.dylib.")
    reference = json.loads((FIXTURE / "reference.json").read_text())
    baseline = sha256(FIXTURE / "offline128.f32le")
    if (
        reference["original_commit"] != smoke.COMMIT
        or reference["reference"]["sha256"] != baseline
    ):
        raise ValueError("The pinned PCM reference does not match its manifest.")
    library_digest = sha256(library)
    assemblies_digest = {name: sha256(managed / name) for name in ASSEMBLIES}
    source = output / "source.nota"
    shutil.copytree(FIXTURE / "source.nota", source)
    source_digest = files_digest(source)
    env = {
        key: value for key, value in os.environ.items() if not key.startswith("DYLD_")
    }
    env.update(
        DOTNET_CLI_HOME=str(output / "dotnet-home"),
        DOTNET_CLI_TELEMETRY_OPTOUT="1",
        DOTNET_GENERATE_ASPNET_CERTIFICATE="false",
        DOTNET_NOLOGO="1",
        NUGET_PACKAGES=str(output / "packages"),
        NOTA_DATA_DIR=str(output / "settings"),
    )
    binaries = build_probe(output, managed, assemblies_digest, env)
    (binaries / library.name).symlink_to(library)

    stdout_log = output / "projectstore.out"
    stderr_log = output / "projectstore.err"
    host = smoke.dotnet_host(env)
    with stdout_log.open("wb") as stdout, stderr_log.open("wb") as stderr:
        process = subprocess.run(
            [host, binaries / "Probe.dll", output],
            env={**env, "DYLD_PRINT_LIBRARIES": "1"},
            stdout=stdout,
            stderr=stderr,
            check=False,
            timeout=60,
        )
    loaded = smoke.verify_loader(stderr_log, library)
    if sha256(library) != library_digest or any(
        sha256(managed / name) != digest for name, digest in assemblies_digest.items()
    ):
        raise ValueError("A supplied library changed during verification.")
    lines = stdout_log.read_text().splitlines()
    phases = [line.split(maxsplit=1)[1] for line in lines if line.startswith("phase ")]
    result = {
        "status": "fail",
        "exit_code": process.returncode,
        "phase": phases[-1] if phases else None,
        "reference_original_commit": smoke.COMMIT,
        "reference_pcm_sha256": baseline,
        "library_sha256": library_digest,
        "original_assemblies_sha256": assemblies_digest,
        "loaded_paths": loaded,
        "source_unchanged": files_digest(source) == source_digest,
    }
    missing = re.search(
        r"EntryPointNotFoundException: Unable to find an entry point named '([^']+)'",
        stderr_log.read_text(),
    )
    if missing:
        result["missing_symbol"] = missing[1]
    pcm = {
        name: sha256(output / f"{name}.pcm")
        for name in ("before", "after")
        if (output / f"{name}.pcm").is_file()
    }
    result["pcm_sha256"] = pcm
    if (
        process.returncode == 0
        and lines[-1:]
        == ["PASS unchanged ProjectStore load, Save As, reopen and render"]
        and result["source_unchanged"]
        and pcm == {"before": baseline, "after": baseline}
    ):
        result["status"] = "pass"
    receipt = output / "result.json"
    receipt.write_text(json.dumps(result, indent=2) + "\n")
    print(receipt)
    return int(result["status"] != "pass")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path, required=True)
    parser.add_argument("--managed-dir", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    return run(
        args.library.resolve(), args.managed_dir.resolve(), args.output.resolve()
    )


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
