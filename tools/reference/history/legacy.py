#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

"""Verify fixed Nota managed writers and NDMS Save As from local Git objects and NuGet packages."""

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess

from build import ASSEMBLIES, HERE, MANAGED, MANUAL, PINNED, checked, extract_sources, git, sha256
from run import RATE, execute, manifest, require, snapshot


LATEST = 39
FRAMES = 65536
SOURCE_PATHS = ("VERSION", "Directory.Build.props", "Directory.Build.targets", "Directory.Packages.props",
                MANUAL, *(f"{MANAGED}/{name}" for name in (*ASSEMBLIES, "Nota.Domain")))
SOURCE_SUFFIXES = {".cs", ".csproj", ".props", ".targets", ".resx", ".editorconfig", ".json"}


def build_probe(directory, config, env):
    probe = directory / "probe"
    probe.mkdir()
    for name in ("Legacy.cs", "Legacy.csproj"):
        shutil.copyfile(HERE / name, probe / name)
    checked(["dotnet", "restore", "Legacy.csproj", "--configfile", config, "--disable-parallel",
             "-p:NuGetAudit=false"], probe, directory / "restore.log", env)
    checked(["dotnet", "build", "Legacy.csproj", "--no-restore", "-m:1", "-c", "Release",
             "-p:UseSharedCompilation=false"], probe, directory / "build.log", env)
    return probe / "bin/Release/net10.0/Legacy.dll"


def verify(directory, env, version, writer, reader, cli):
    original = directory / "original.nota"
    copy = directory / "copy.nota"
    edited = directory / "edited.nota"

    def managed(label, probe, mode, bundle):
        execute(directory, env, label, ["dotnet", probe, mode, bundle, str(version)])

    def rust(label, *args):
        execute(directory, env, label, [cli, *args])

    managed("write", writer, "write", original)
    before = snapshot(original)
    require(manifest(original)["formatVersion"] == version, f"Unexpected original format for v{version}")
    managed("read-original", reader, "read", original)
    rust("save-copy", "save-as", original, copy)
    rust("save-edited", "save-as", original, edited, "--volume", "0.625")
    for bundle, mode in ((copy, "read"), (edited, "edited")):
        require(manifest(bundle)["formatVersion"] == LATEST, f"Unexpected saved format in {bundle}")
        managed(f"read-{bundle.stem}", reader, mode, bundle)

    pcm = {}
    baseline = None
    gain_error = None
    for bundle in (original, copy, edited):
        label = bundle.stem
        raw = directory / f"{label}.f32le"
        rust(f"render-{label}", "render", bundle, raw, "--rate", str(RATE), "--frames", str(FRAMES),
             "--block-size", "128", "--format", "f32le")
        data = raw.read_bytes()
        require(len(data) == FRAMES * 2 * 4, f"Unexpected PCM size in {raw}")
        samples = struct.unpack(f"<{FRAMES * 2}f", data)
        require(all(map(math.isfinite, samples)) and max(map(abs, samples)) > 1e-3,
                f"Expected finite, non-silent PCM in {raw}")
        pcm[label] = hashlib.sha256(data).hexdigest()
        if bundle == original:
            baseline = samples
        elif bundle == edited:
            gain_error = max(abs(a * (0.625 / 0.75) - b) for a, b in zip(baseline, samples, strict=True))
            require(gain_error < 1e-7, f"Unexpected rendered gain in v{version}: {gain_error}")

    require(pcm["original"] == pcm["copy"], f"Save As changed PCM in v{version}")
    require(pcm["original"] != pcm["edited"], f"The gain edit did not change PCM in v{version}")
    require(before == snapshot(original), f"The v{version} source bundle changed")
    print(f"PASS v{version} managed Save → NDMS Save As → v{LATEST} managed Load; PCM {pcm['original']}", flush=True)
    return {"original_unchanged": True, "source_sha256": before, "copy_sha256": snapshot(copy),
            "edited_sha256": snapshot(edited), "pcm_sha256": pcm, "gain_max_abs_error": gain_error}


def run(args):
    out = args.output.resolve()
    cache = args.nuget_cache.resolve(strict=True)
    require(args.output.is_dir() and not args.output.is_symlink() and not any(out.iterdir())
            and (out.stat().st_mode & 0o077) == 0, "Output must be an existing empty private directory (mode 0700)")
    require(all(not out.is_relative_to(path.resolve()) for path in (args.nota_source, args.ndms_source, cache)),
            "Output must be outside the source checkouts and NuGet cache")
    require(cache.is_dir() and not any(path.is_symlink() for path in cache.rglob("*")),
            "Expected a local NuGet package directory without symlinks")
    ndms_commit = git(args.ndms_source, "rev-parse", "--verify", "--end-of-options",
                      f"{args.ndms_ref}^{{commit}}").decode().strip()
    require(ndms_commit == args.ndms_ref, "Use the full NDMS source commit ID")
    cli = args.rust_cli.resolve(strict=True)
    cli_sha = sha256(cli)

    work = out / "work"
    work.mkdir(mode=0o700)
    home, temp = work / "home", work / "tmp"
    home.mkdir()
    temp.mkdir()
    env = {"PATH": os.environ["PATH"], "HOME": str(home), "TMPDIR": str(temp), "DOTNET_CLI_HOME": str(home),
           "DOTNET_CLI_TELEMETRY_OPTOUT": "1", "DOTNET_NOLOGO": "1", "DOTNET_GENERATE_ASPNET_CERTIFICATE": "false",
           "DOTNET_CLI_WORKLOAD_UPDATE_NOTIFY_DISABLE": "1", "DOTNET_CLI_DO_NOT_USE_MSBUILD_SERVER": "1",
           "DOTNET_PROCESSOR_COUNT": "2", "NUGET_PACKAGES": str(work / "packages"),
           "NUGET_HTTP_CACHE_PATH": str(work / "nuget-http")}
    config = work / "NuGet.Config"
    config.write_text("<configuration><packageSources><clear /></packageSources></configuration>\n")

    writers = {int(version): commit for version, commit in json.loads((HERE / "legacy-versions.json").read_text()).items()}
    require(writers[LATEST] == PINNED, "The latest managed reader must use the fixed Nota revision")
    references = {}
    for version, commit in writers.items():
        resolved = git(args.nota_source, "rev-parse", "--verify", "--end-of-options", f"{commit}^{{commit}}").decode().strip()
        require(resolved == commit, f"Expected the pinned local Nota commit for v{version}")
        directory = work / f"v{version}"
        directory.mkdir()
        archive_sha = extract_sources(args.nota_source, commit, directory / "source", SOURCE_PATHS, SOURCE_SUFFIXES)
        references[version] = {"commit": commit, "source_archive_sha256": archive_sha}

    shutil.copytree(cache, work / "packages")
    sdk = execute(out, env, "dotnet-version", ["dotnet", "--version"]).strip()
    cli_version = execute(out, env, "ndms-version", [cli, "--version"]).strip()
    probes = {}
    results = {}
    for version in (LATEST, *(version for version in writers if version != LATEST)):
        print(f"Building managed Nota v{version}", flush=True)
        directory = work / f"v{version}"
        probe = build_probe(directory, config, env)
        probes[version] = probe
        references[version]["probe_sha256"] = sha256(probe)
        references[version]["managed_sha256"] = {path.name: sha256(path)
                                                  for path in sorted(probe.parent.glob("Nota.*.dll"))}
        case = out / f"v{version}"
        case.mkdir()
        results[version] = verify(case, env, version, probe, probes[LATEST], cli)

    require(cli_sha == sha256(cli), "NDMS CLI changed during verification")
    receipt = out / "legacy-result.json"
    receipt.write_text(json.dumps({"status": "PASS", "references": references, "dotnet_sdk": sdk,
                                   "ndms_source_commit_declared_by_caller": ndms_commit,
                                   "ndms_cli_sha256": cli_sha, "ndms_cli_version": cli_version,
                                   "sample_rate": RATE, "stereo_frames": FRAMES,
                                   "results": results}, indent=2) + "\n")
    return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("nota-source", "ndms-source", "rust-cli", "nuget-cache", "output"):
        parser.add_argument(f"--{option}", type=Path, required=True)
    parser.add_argument("--ndms-ref", required=True, help="Full source commit used to build the supplied CLI")
    try:
        print(run(parser.parse_args()))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f"Legacy managed writer probe: {error}\n")


if __name__ == "__main__":
    main()
