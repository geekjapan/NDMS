#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Run pinned C and optional unchanged .NET ABI probes on macOS arm64."""

import argparse
import json
import mmap
import os
import platform
import re
import shutil
import subprocess
import sys
from pathlib import Path

import contract
import smoke

HERE = Path(__file__).resolve().parent
GROUPS = HERE / "groups"


def parse_receipts(text, client):
    calls, unsupported, layouts = set(), set(), {}
    for number, line in enumerate(text.splitlines(), 1):
        parts = line.split()
        if not parts:
            continue
        tag, *values = parts
        if tag in {"call", "unsupported"} and len(values) == 1:
            name = values[0]
            if not contract.SYMBOL_NAME.fullmatch(name) or name in calls | unsupported:
                raise ValueError(
                    f"invalid or repeated symbol receipt on line {number}: {line}"
                )
            (calls if tag == "call" else unsupported).add(name)
        elif tag == "layout" and client == "c" and len(values) >= 4:
            name, size, align, *offsets = values
            if not re.fullmatch(r"\w+", name) or name in layouts:
                raise ValueError(f"invalid or repeated layout on line {number}: {line}")
            fields = {}
            try:
                for offset in offsets:
                    field, position = offset.split("=")
                    if not re.fullmatch(r"\w+", field) or field in fields:
                        raise ValueError("invalid or repeated field")
                    fields[field] = int(position)
                layouts[name] = {
                    "size": int(size),
                    "align": int(align),
                    "fields": fields,
                }
            except ValueError as error:
                raise ValueError(
                    f"malformed layout on line {number}: {line}"
                ) from error
        else:
            raise ValueError(f"unexpected {client} receipt on line {number}: {line}")
    if not calls and not unsupported:
        raise ValueError(f"{client} probe emitted no function receipts")
    return calls, unsupported, layouts


def merge_receipts(symbols, clients, layouts, client, received):
    calls, unsupported, observed = received
    for status, names in (("pass", calls), ("unsupported", unsupported)):
        for name in names:
            if symbols.setdefault(name, status) != status:
                raise ValueError(f"conflicting receipts for {name}")
    clients.setdefault(client, set()).update(calls)
    for name, layout in observed.items():
        if layouts.setdefault(name, layout) != layout:
            raise ValueError(f"conflicting layouts for {name}")


def validate_receipts(symbols, clients, observed, functions, layouts, exports):
    names = set(symbols).union(*clients.values())
    if unknown := names - functions.keys():
        raise ValueError(
            f"undeclared symbols in receipts: {', '.join(sorted(unknown))}"
        )
    called = set().union(*clients.values())
    claimed = {name for name, status in symbols.items() if status == "pass"}
    if called != claimed:
        raise ValueError(
            "successful symbol receipts do not match the listed client calls"
        )
    if missing := {
        name for name in called if exports.get(name) not in {"T", "W", "PE"}
    }:
        raise ValueError(
            f"successful calls have no function export: {', '.join(sorted(missing))}"
        )
    for name, layout in observed.items():
        expected = layouts.get(name, {})
        if layout != {key: expected.get(key) for key in ("size", "align", "fields")}:
            raise ValueError(
                f"layout receipt differs from the pinned Clang layout: {name}"
            )


def run_client(binary, group, name, library, env):
    work = group / f"{name}-work"
    work.mkdir()
    stdout = group / f"{name}.out"
    stderr = group / f"{name}.err"
    runtime_env = dict(
        env, DYLD_PRINT_LIBRARIES="1", NOTA_DATA_DIR=str(work / "nota-data")
    )
    with stdout.open("wb") as out, stderr.open("wb") as err:
        result = subprocess.run(
            [*binary, str(work)],
            cwd=work,
            env=runtime_env,
            stdout=out,
            stderr=err,
            check=False,
            timeout=60,
        )
    if result.returncode:
        raise ValueError(f"{name} probe exited {result.returncode}; see {stderr}")
    loaded = smoke.verify_loader(stderr, library)
    return parse_receipts(stdout.read_text(encoding="utf-8"), name), loaded


def native_probe(source, group, include, library, env):
    binary = group / "probe"
    log = group / "c-build.log"
    smoke.checked_process(
        [
            "clang",
            "-std=c11",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-I",
            include,
            source,
            library,
            f"-Wl,-rpath,{library.parent}",
            "-o",
            binary,
        ],
        log,
        env,
    )
    receipt, loaded = run_client([binary], group, "c", library, env)
    undefined = contract.run("nm", "-u", "-j", binary)
    imported = {name.removeprefix("_") for name in undefined.splitlines()}
    if missing := receipt[0] - imported:
        raise ValueError(
            f"C probe claimed symbols it never imported: {', '.join(sorted(missing))}"
        )
    return receipt, loaded


def managed_probe(source, group, assembly, digest, library, env):
    build = group / "managed"
    build.mkdir()
    shutil.copyfile(source, build / "Probe.cs")
    project = build / "Probe.csproj"
    shutil.copyfile(HERE / "Client.csproj", project)
    config = build / "NuGet.Config"
    config.write_text(
        "<configuration><packageSources><clear /></packageSources></configuration>\n",
        encoding="utf-8",
    )
    smoke.checked_process(
        ["dotnet", "restore", project, "--configfile", config],
        group / "dotnet-restore.log",
        env,
    )
    smoke.checked_process(
        [
            "dotnet",
            "build",
            project,
            "--no-restore",
            "-c",
            "Release",
            f"-p:NotaManagedAssembly={assembly}",
        ],
        group / "dotnet-build.log",
        env,
    )
    binaries = build / "bin/Release/net10.0"
    if contract.sha256(binaries / assembly.name) != digest:
        raise ValueError(
            "managed probe did not build with the supplied original assembly"
        )
    (binaries / library.name).symlink_to(library)
    return run_client(
        [smoke.dotnet_host(env), binaries / "Probe.dll"], group, "dotnet", library, env
    )


def require_transparent_editors(library, env):
    # Older binaries silently ignore the opt-in and would show a window.
    paths = {library}
    for key in ("NDMS_TEST_HOSTED_WORKER", "NDMS_TEST_MANAGED_STOCK_EDITOR",
                "NDMS_TEST_VST3_GUI_WORKER", "NDMS_P29_STOCK_HOST"):
        if env.get(key):
            paths.add(Path(env[key]))
    for path in paths:
        if path.is_file() and path.stat().st_size:
            with path.open("rb") as file, mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ) as data:
                if data.find(b"NDMS_ABI_TRANSPARENT_EDITORS") >= 0:
                    continue
        raise ValueError(f"no transparent editor support in {path.name}")


def collect(source, library, original_managed, output, groups, base=None, *, no_editor_windows=False, transparent_editors=False):
    if no_editor_windows and transparent_editors:
        raise ValueError("choose either no editor windows or transparent editors")
    if no_editor_windows and "hosted_rack_editor" in groups:
        raise ValueError("hosted_rack_editor requires visible editor windows")
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise ValueError("group runtime probes require macOS arm64")
    if not output.is_dir() or any(output.iterdir()):
        raise ValueError("output must be an existing empty scratch directory")
    if library.name != "libnota_engine.dylib" or (
        original_managed is not None and original_managed.name != "Nota.Engine.dll"
    ):
        raise ValueError(
            "expected Rust libnota_engine.dylib and optional original Nota.Engine.dll"
        )
    if len(groups) != len(set(groups)):
        raise ValueError("group selected more than once")
    selected = {}
    for group in groups:
        if not re.fullmatch(r"[a-z0-9][a-z0-9_-]*", group):
            raise ValueError(f"invalid group name: {group}")
        root = GROUPS / group
        native = root / "probe.c"
        managed = root / "Probe.cs"
        if not native.is_file():
            raise ValueError(f"missing C probe: {native}")
        if managed.is_file() and original_managed is None:
            raise ValueError(f"group {group} requires --managed")
        selected[group] = (
            native.resolve(),
            managed.resolve() if managed.is_file() else None,
        )

    target = contract.run("clang", "-dumpmachine").strip()
    target_id = contract.target_key(target)
    digest = contract.sha256(library)
    managed_digest = contract.sha256(original_managed) if original_managed else None
    header = contract.pinned_header(source)
    reference, layouts = contract.clang_contract(header, "clang", target)
    exports = contract.exports(library, target_id, "nm", "llvm-readobj")
    included = output / "include"
    path = included / "nota/nota_engine.h"
    path.parent.mkdir(parents=True)
    path.write_text(header, encoding="utf-8")
    symbols, clients, observed = {}, {}, {}
    base_digest = contract.sha256(base) if base else None
    if base:
        symbols, clients, observed, bound = contract.read_evidence(
            base, digest, target_id
        )
        previous = json.loads(base.read_text(encoding="utf-8"))
        if (
            not bound
            or previous.get("target") != target
            or previous.get("original_commit") != contract.PIN
        ):
            raise ValueError(
                "base evidence must match the exact compiler target and pinned revision"
            )
        if clients.get("dotnet"):
            old_digest = previous.get("original_managed_sha256")
            if not isinstance(old_digest, str) or not re.fullmatch(
                "[a-f0-9]{64}", old_digest
            ):
                raise ValueError(
                    "base .NET evidence does not identify its original assembly"
                )
            if managed_digest is not None and old_digest != managed_digest:
                raise ValueError(
                    "base evidence used a different original managed assembly"
                )
            managed_digest = old_digest
        validate_receipts(symbols, clients, observed, reference, layouts, exports)

    env = {key: val for key, val in os.environ.items() if not key.startswith("DYLD_")}
    env.update(
        DOTNET_CLI_HOME=str(output / "dotnet-home"),
        NUGET_PACKAGES=str(output / "packages"),
        DOTNET_CLI_TELEMETRY_OPTOUT="1",
        DOTNET_GENERATE_ASPNET_CERTIFICATE="false",
        DOTNET_NOLOGO="1",
        CARGO_BUILD_JOBS="2",
    )
    env.pop("NDMS_ABI_NO_EDITOR_WINDOWS", None)
    env.pop("NDMS_ABI_TRANSPARENT_EDITORS", None)
    if transparent_editors:
        require_transparent_editors(library, env)
        env["NDMS_ABI_TRANSPARENT_EDITORS"] = "1"
    if no_editor_windows:
        env["NDMS_ABI_NO_EDITOR_WINDOWS"] = "1"
        env.pop("NDMS_TEST_MANAGED_STOCK_EDITOR", None)
    traces = {}
    for name, (native, managed) in selected.items():
        folder = output / name
        folder.mkdir()
        source_hashes = {"c": contract.sha256(native)}
        if managed:
            source_hashes["dotnet"] = contract.sha256(managed)
        receipt, loaded = native_probe(native, folder, included, library, env)
        merge_receipts(symbols, clients, observed, "c", receipt)
        traces[name] = {
            "c": loaded,
            "receipts": {"c": "c.out"},
            "source_sha256": source_hashes,
        }
        if managed:
            receipt, loaded = managed_probe(
                managed, folder, original_managed, managed_digest, library, env
            )
            merge_receipts(symbols, clients, observed, "dotnet", receipt)
            traces[name]["dotnet"] = loaded
            traces[name]["receipts"]["dotnet"] = "dotnet.out"
        if contract.sha256(native) != source_hashes["c"] or (
            managed and contract.sha256(managed) != source_hashes["dotnet"]
        ):
            raise ValueError(f"group {name} probe source changed while running")
        validate_receipts(symbols, clients, observed, reference, layouts, exports)
    if contract.sha256(library) != digest:
        raise ValueError("Rust library changed during probing")
    if original_managed and contract.sha256(original_managed) != managed_digest:
        raise ValueError("original managed assembly changed during probing")
    evidence = {
        "target": target,
        "library_sha256": digest,
        "original_commit": contract.PIN,
        "clients": {client: sorted(names) for client, names in clients.items()},
        "symbols": symbols,
        "layouts": observed,
        "groups": traces,
        "no_editor_windows": no_editor_windows,
        "transparent_editors": transparent_editors,
    }
    if base:
        if contract.sha256(base) != base_digest:
            raise ValueError("base evidence changed during probing")
        evidence["base_receipt"] = {"path": str(base), "sha256": base_digest}
    if managed_digest:
        evidence["original_managed_sha256"] = managed_digest
    path = output / "tested.json"
    path.write_text(
        json.dumps(evidence, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    return path


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--library", type=Path, required=True)
    parser.add_argument("--managed", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--group", action="append", required=True)
    parser.add_argument("--base-evidence", type=Path)
    parser.add_argument(
        "--no-editor-windows", action="store_true",
        help="run only non-window checks in plugin_editor and managed_device_editor",
    )
    parser.add_argument(
        "--transparent-editors", action="store_true",
        help="use transparent, mouse-ignoring AppKit windows with matching NDMS binaries",
    )
    args = parser.parse_args(argv)
    try:
        print(
            collect(
                args.source.resolve(),
                args.library.resolve(),
                args.managed.resolve() if args.managed else None,
                args.output.resolve(),
                args.group,
                args.base_evidence.resolve() if args.base_evidence else None,
                no_editor_windows=args.no_editor_windows,
                transparent_editors=args.transparent_editors,
            )
        )
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"ABI group probes: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
