#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Prepare offline managed ABI probes and run the pinned ABI suite on glibc Linux."""

import argparse
import json
import os
import platform
import re
from pathlib import Path
import shutil
import subprocess
import sys

import contract
import groups
import smoke

CORE = "core"
MAC_ONLY = {"hosted_rack_editor": "requires Apple AppKit and AULowpass"}
SEPARATE_EDITOR_CALLS = {
    "nota_engine_plugin_editor_sleep_selftest",
    "nota_pluginhost_open_test_window",
    "nota_rack_open_chain_device_editor",
    "nota_rack_open_chain_instrument_editor",
    "nota_rackdev_open_chain_device_editor",
    "nota_rackdev_open_chain_instrument_editor",
}
MANAGED_FILES = ("Nota.Engine.dll", "Probe.dll", "Probe.deps.json", "Probe.runtimeconfig.json")


def matrix():
    return {
        path.parent.name: (
            path,
            managed if (managed := path.with_name("Probe.cs")).is_file() else None,
        )
        for path in sorted(groups.GROUPS.glob("*/probe.c"))
        if path.parent.name not in MAC_ONLY
    }


def scratch(output):
    if not output.is_dir() or any(output.iterdir()):
        raise ValueError("output must be an existing empty scratch directory")


def environment(output):
    env = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith((
            "DYLD_", "LD_", "NDMS_TEST_", "NDMS_ABI_", "DOTNET_", "CORECLR_", "COMPlus_",
        ))
        and key not in {"NDMS_P29_STOCK_HOST", "DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY"}
    }
    env.update(
        HOME=str(output / "home"),
        XDG_CONFIG_HOME=str(output / "config"),
        XDG_DATA_HOME=str(output / "data"),
        XDG_CACHE_HOME=str(output / "cache"),
        DOTNET_CLI_HOME=str(output / "dotnet-home"),
        NUGET_PACKAGES=str(output / "packages"),
        DOTNET_CLI_TELEMETRY_OPTOUT="1",
        DOTNET_GENERATE_ASPNET_CERTIFICATE="false",
        DOTNET_NOLOGO="1",
        NDMS_ABI_NO_EDITOR_WINDOWS="1",
    )
    return env


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def prepare(dotnet, managed, output):
    scratch(output)
    if managed.name != "Nota.Engine.dll":
        raise ValueError("expected the original Nota.Engine.dll")
    managed_digest = contract.sha256(managed)
    env = environment(output)
    config = output / "NuGet.Config"
    config.write_text(
        "<configuration><packageSources><clear /></packageSources></configuration>\n",
        encoding="utf-8",
    )
    project_template = groups.HERE / "Client.csproj"
    project_digest = contract.sha256(project_template)
    sources = {CORE: groups.HERE / "Client.cs"} | {
        name: source for name, (_, source) in matrix().items() if source
    }
    manifest = {
        "original_commit": contract.PIN,
        "original_managed_sha256": managed_digest,
        "project_sha256": project_digest,
        "groups": {},
    }
    for name, source in sources.items():
        folder = output / name
        folder.mkdir()
        project = folder / "Probe.csproj"
        shutil.copyfile(project_template, project)
        shutil.copyfile(source, folder / "Probe.cs")
        source_digest = contract.sha256(folder / "Probe.cs")
        props = [f"-p:NotaManagedAssembly={managed}", "-p:UseAppHost=false", "-p:NuGetAudit=false"]
        binaries = folder / "bin"
        smoke.checked_process(
            [dotnet, "restore", project, "--configfile", config, *props],
            folder / "dotnet-restore.log",
            env,
        )
        smoke.checked_process(
            [dotnet, "build", project, "--no-restore", "-c", "Release", "-o", binaries, *props],
            folder / "dotnet-build.log",
            env,
        )
        files = {filename: contract.sha256(binaries / filename) for filename in MANAGED_FILES}
        if files["Nota.Engine.dll"] != managed_digest or contract.sha256(source) != source_digest:
            raise ValueError(f"{name}: original assembly or probe changed during preparation")
        manifest["groups"][name] = {"source_sha256": source_digest, "files": files}
    if contract.sha256(managed) != managed_digest or contract.sha256(project_template) != project_digest:
        raise ValueError("managed input changed during preparation")
    path = output / "prepared.json"
    write_json(path, manifest)
    return path


def read_prepared(prepared):
    path = prepared / "prepared.json"
    manifest = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=contract.json_object)
    if (
        manifest.get("original_commit") != contract.PIN
        or manifest.get("project_sha256") != contract.sha256(groups.HERE / "Client.csproj")
        or not re.fullmatch(r"[0-9a-f]{64}", manifest.get("original_managed_sha256", ""))
    ):
        raise ValueError("prepared assemblies do not match the pinned managed inputs")
    return manifest


def stage_managed(prepared, manifest, name, source, folder, library):
    row = manifest["groups"][name]
    if row["source_sha256"] != contract.sha256(source) or row["files"].keys() != set(MANAGED_FILES):
        raise ValueError(f"{name}: managed build manifest does not match this probe")
    binaries = folder / "managed"
    binaries.mkdir()
    for filename in MANAGED_FILES:
        candidate = binaries / filename
        shutil.copyfile(prepared / name / "bin" / filename, candidate)
        if contract.sha256(candidate) != row["files"][filename]:
            raise ValueError(f"{name}: prepared file digest differs: {filename}")
    if row["files"]["Nota.Engine.dll"] != manifest["original_managed_sha256"]:
        raise ValueError(f"{name}: prepared original assembly digest differs")
    (binaries / library.name).symlink_to(library)
    return binaries / "Probe.dll"


def verify_loader(log, library):
    paths = {
        match[1]
        for line in log.read_text(errors="replace").splitlines()
        if (match := re.fullmatch(r"\s*\d+:\s+calling init: (.+)", line))
        and Path(match[1]).name == library.name
    }
    if not paths or any(not Path(path).is_absolute() or not Path(path).samefile(library) for path in paths):
        raise ValueError(f"could not verify the exact initialized Nota library: {log}")
    return sorted(paths)


def verify_imports(received, *binaries):
    imports = {
        line.split()[0].split("@", 1)[0]
        for binary in binaries
        for line in contract.run("nm", "-D", "--undefined-only", "-P", binary).splitlines()
        if line.strip()
    }
    if missing := received - imports:
        raise ValueError(f"C probe claimed symbols it never imported: {', '.join(sorted(missing))}")


def run_group_client(command, folder, client, library, env, timeout):
    work = folder / f"{client}-work"
    work.mkdir()
    stdout = folder / f"{client}.out"
    stderr = folder / f"{client}.err"
    with stdout.open("wb") as out, stderr.open("wb") as err:
        result = subprocess.run(
            [*command, work],
            cwd=work,
            env=dict(env, LD_DEBUG="libs", NOTA_DATA_DIR=str(work / "nota-data")),
            stdout=out,
            stderr=err,
            timeout=timeout,
            check=False,
        )
    if result.returncode:
        raise ValueError(f"{client} probe exited {result.returncode}; see {stderr}")
    loaded = verify_loader(stderr, library)
    received = groups.parse_receipts(stdout.read_text(encoding="utf-8"), client)
    if client == "c":
        verify_imports(received[0], command[0])
    return received, loaded


def record_receipts(symbols, clients, observed, receipts, functions, layouts, exports):
    new_symbols, new_clients, new_layouts = dict(symbols), {
        client: set(names) for client, names in clients.items()
    }, dict(observed)
    for client, receipt in receipts.items():
        groups.merge_receipts(new_symbols, new_clients, new_layouts, client, receipt)
    groups.validate_receipts(new_symbols, new_clients, new_layouts, functions, layouts, exports)
    symbols.update(new_symbols)
    clients.update(new_clients)
    observed.update(new_layouts)


def run(source, library, prepared, dotnet, worker, effect, instrument, output, selected, timeout):
    if platform.system() != "Linux" or library.name != "libnota_engine.so":
        raise ValueError("runtime requires native glibc Linux and libnota_engine.so")
    scratch(output)
    available = matrix()
    selected = selected or [CORE, *available]
    if len(set(selected)) != len(selected) or set(selected) - {CORE, *available}:
        raise ValueError(f"duplicate or unknown portable groups: {selected}")
    if not worker.is_file() or not os.access(worker, os.X_OK):
        raise ValueError("expected the executable self-built ndms-plugin-host")
    for fixture in (effect, instrument):
        if fixture.suffix != ".vst3" or not fixture.is_dir() or any(c in str(fixture) for c in '&<"\r\n'):
            raise ValueError(f"expected a self-built VST3 bundle at an XML-safe path: {fixture}")
    env = environment(output)
    tmp = output / "tmp"
    tmp.mkdir()
    env.update(
        TMPDIR=str(tmp),
        NDMS_TEST_HOSTED_WORKER=str(worker),
        NDMS_ABI_EFFECT_FIXTURE=str(effect),
        NDMS_TEST_VST3_INSTRUMENT=str(instrument),
    )
    target = contract.run("clang", "-dumpmachine").strip()
    target_key = contract.target_key(target)
    if target_key != contract.target_key(f"{platform.machine()}-linux") or "gnu" not in target:
        raise ValueError(f"expected a native glibc Linux compiler, found {target}")
    prepared_path = prepared / "prepared.json"
    arch = target_key[0]
    fixture_files = [
        fixture / "Contents" / f"{arch}-linux" / f"{fixture.stem}.so"
        for fixture in (effect, instrument)
    ]
    for path in fixture_files:
        contract.machine_header(path, target_key)
    inputs = {
        path: contract.sha256(path) for path in (library, worker, dotnet, prepared_path, *fixture_files)
    }
    manifest = read_prepared(prepared)
    digest = inputs[library]
    managed_digest = manifest["original_managed_sha256"]
    header = contract.pinned_header(source)
    functions, layouts = contract.clang_contract(header, "clang", target)
    exports = contract.exports(library, target_key, "nm", "llvm-readobj")
    include = output / "include"
    (include / "nota").mkdir(parents=True)
    (include / "nota/nota_engine.h").write_text(header, encoding="utf-8")
    repo_include = smoke.REPO / "crates/ffi/include"
    symbols, clients, observed = {}, {}, {}
    traces = {
        name: {"status": "not_run", "reason": reason}
        for name, reason in MAC_ONLY.items()
    }
    traces.update({
        name: {"status": "not_run", "reason": "not selected"}
        for name in (CORE, *available) if name not in selected
    })
    failures = 0
    for name in selected:
        folder = output / name
        folder.mkdir()
        try:
            if name == CORE:
                sources = {"c": groups.HERE / "smoke.c", "c_audition": groups.HERE / "audition.c",
                           "dotnet": groups.HERE / "Client.cs"}
                source_hashes = {client: contract.sha256(path) for client, path in sources.items()}
                (folder / "include").symlink_to(include, target_is_directory=True)
                managed = stage_managed(prepared, manifest, name, sources["dotnet"], folder, library)
                core = smoke.run_clients(
                    library, digest, managed_digest, folder, [dotnet, managed],
                    dict(env, NOTA_DATA_DIR=str(folder / "nota-data")), verify_loader, timeout=timeout,
                )
                verify_imports(set(core["clients"]["c"]), folder / "c-smoke", folder / "c-audition")
                receipts = {client: (set(calls), set(), core["layouts"] if client == "c" else {})
                            for client, calls in core["clients"].items()}
                trace = {"loader_paths": core["loader_paths"], "pcm_sha256": core["pcm_sha256"]}
            else:
                native, managed_source = available[name]
                sources = {"c": native}
                if managed_source:
                    sources["dotnet"] = managed_source
                details = {}
                for client, path in sources.items():
                    try:
                        digest_before = contract.sha256(path)
                        if client == "c":
                            binary = folder / "probe"
                            smoke.checked_process(
                                ["clang", "-std=c11", "-D_POSIX_C_SOURCE=200809L",
                                 "-Wall", "-Wextra", "-Werror", "-I", include,
                                 "-I", repo_include, native, library, "-lm", "-ldl",
                                 f"-Wl,-rpath,{library.parent}", "-o", binary],
                                folder / "c-build.log", env, timeout=timeout,
                            )
                            command = [binary]
                        else:
                            program = stage_managed(prepared, manifest, name, path, folder, library)
                            command = [dotnet, program]
                        receipt, loaded = run_group_client(command, folder, client, library, env, timeout)
                        if contract.sha256(path) != digest_before:
                            raise ValueError(f"{name}: probe source changed while running")
                        record_receipts(
                            symbols, clients, observed, {client: receipt}, functions, layouts, exports,
                        )
                        details[client] = {
                            "status": "pass" if receipt[0] else "unsupported",
                            "source_sha256": digest_before,
                            "loader_paths": loaded,
                            "receipt": f"{client}.out",
                            "unsupported": sorted(receipt[1]),
                        }
                    except (OSError, TypeError, KeyError, ValueError, subprocess.SubprocessError) as error:
                        details[client] = {"status": "fail", "error": str(error)}
                        print(f"{name}/{client}: {error}; see {folder}", file=sys.stderr)
                failed = any(row["status"] == "fail" for row in details.values())
                failures += int(failed)
                status = "fail" if failed else "pass" if any(
                    row["status"] == "pass" for row in details.values()
                ) else "unsupported"
                traces[name] = {"status": status, "clients": details}
                continue
            if any(contract.sha256(path) != source_hashes[client] for client, path in sources.items()):
                raise ValueError(f"{name}: probe sources changed while running")
            record_receipts(symbols, clients, observed, receipts, functions, layouts, exports)
            traces[name] = {"status": "pass", "source_sha256": source_hashes, **trace}
        except (OSError, TypeError, KeyError, ValueError, subprocess.SubprocessError) as error:
            failures += 1
            traces[name] = {"status": "fail", "error": str(error)}
            print(f"{name}: {error}; see {folder}", file=sys.stderr)
    if any(contract.sha256(path) != expected for path, expected in inputs.items()):
        raise ValueError("runtime inputs changed during probing")
    declared = functions.keys() - SEPARATE_EDITOR_CALLS
    missing = {client: sorted(declared - clients.get(client, set())) for client in contract.CLIENTS}
    full_matrix = set(selected) == {CORE, *available}
    if full_matrix:
        for client, names in missing.items():
            if names:
                failures += 1
                print(f"{client}: {len(names)} expected headless calls have no passing receipt", file=sys.stderr)
    evidence = {
        "target": target,
        "library_sha256": digest,
        "original_commit": contract.PIN,
        "original_managed_sha256": managed_digest,
        "clients": {client: sorted(names) for client, names in clients.items()},
        "symbols": symbols,
        "layouts": observed,
        "groups": traces,
        "inputs_sha256": {str(path): expected for path, expected in inputs.items()},
        "no_editor_windows": True,
        "coverage": {
            "headless_expected_per_client": len(declared),
            "missing_headless_by_client": missing,
            "editor_probe_calls": sorted(SEPARATE_EDITOR_CALLS),
            "full_matrix_selected": full_matrix,
        },
        "excluded_operations": {
            "stock_au": "Apple AULowpass runtime scenarios are macOS-only; portable hosted tests use VST3",
            "editor_windows": "run portable_editor_probe.c and .cs separately against the exact library",
        },
    }
    path = output / "tested.json"
    write_json(path, evidence)
    return path, failures


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    prep = commands.add_parser("prepare", help="build runtime-neutral .NET 10 group assemblies")
    prep.add_argument("--dotnet", type=Path, required=True)
    prep.add_argument("--managed", type=Path, required=True)
    prep.add_argument("--output", type=Path, required=True)
    runner = commands.add_parser("run", help="compile C and execute the ABI matrix on native glibc Linux")
    for name in ("source", "library", "prepared", "dotnet", "worker", "effect-fixture", "instrument-fixture", "output"):
        runner.add_argument(f"--{name}", type=Path, required=True)
    runner.add_argument("--timeout", type=int, default=180, help="per-process timeout in seconds")
    runner.add_argument("--group", action="append", help="select a subset, including core")
    args = parser.parse_args(argv)
    try:
        locate = lambda path: path.resolve(strict=True)
        if args.command == "prepare":
            print(prepare(locate(args.dotnet), locate(args.managed), locate(args.output)))
            return 0
        if args.timeout <= 0:
            raise ValueError("--timeout must be positive")
        path, failures = run(
            locate(args.source), locate(args.library), locate(args.prepared), locate(args.dotnet),
            locate(args.worker), locate(args.effect_fixture), locate(args.instrument_fixture),
            locate(args.output), args.group, args.timeout,
        )
        print(path)
        return int(failures != 0)
    except (OSError, TypeError, KeyError, ValueError, subprocess.SubprocessError) as error:
        print(f"Portable ABI groups: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
