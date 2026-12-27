#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Reconcile one trusted headless x86_64 Windows GNU ABI batch, offline."""

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path, PureWindowsPath

import contract
import groups
import portable_groups as portable
import smoke

TARGET = "x86_64-pc-windows-gnu"
LIBRARY = "nota_engine.dll"
CORE = portable.CORE
CORE_FILES = {f"core/{side}.{ext}" for side in ("c", "dotnet") for ext in ("pcm", "flac", "mp3")}
SYMBOL_CALL = re.compile(r"\bnota_[a-z_0-9]+(?=\()")
SHA_LINE = re.compile(r"([a-f0-9]{64}) [ *]([a-zA-Z0-9_.\-/]+)")


def matrix():
    rows = {
        (CORE, "c"): groups.HERE / "smoke.c",
        (CORE, "audition"): groups.HERE / "audition.c",
        (CORE, "dotnet"): groups.HERE / "Client.cs",
    }
    for name, (native, managed) in portable.matrix().items():
        rows[name, "c"] = native
        if managed:
            rows[name, "dotnet"] = managed
    return rows


def statuses(path, expected):
    rows = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        fields = line.split("\t")
        if len(fields) != 3:
            raise ValueError(f"invalid status row: {line}")
        group, side, status = fields
        if (group, side) not in expected or (group, side) in rows:
            raise ValueError(f"unexpected or duplicate status: {group}/{side}")
        rows[group, side] = status
    failed = [f"{group}/{side}={status}" for (group, side), status in rows.items() if status != "0"]
    missing = [f"{group}/{side}" for group, side in sorted(expected.keys() - rows.keys())]
    if failed or missing:
        raise ValueError(f"failed probes: {', '.join(failed) or 'none'}; missing: {', '.join(missing) or 'none'}")


def checksums(path, expected):
    entries = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        match = SHA_LINE.fullmatch(line)
        if not match or match[2] not in expected or match[2] in entries:
            raise ValueError(f"invalid or duplicate checksum entry in {path.name}: {line}")
        entries[match[2]] = match[1]
    if expected - entries.keys():
        raise ValueError(f"missing checksum entries in {path.name}: {sorted(expected - entries.keys())}")
    return entries


def verify_bundle(run, entries):
    for name, digest in entries.items():
        path = run / name
        if path.resolve(strict=True) != path or not path.is_file() or smoke.sha256(path) != digest:
            raise ValueError(f"run file differs from sealed batch: {name}")


def managed_manifest(run, rows, library_digest):
    manifest = portable.read_prepared(run)
    managed = {name: source for (name, side), source in rows.items() if side == "dotnet"}
    if manifest["groups"].keys() != managed.keys():
        raise ValueError("prepared managed matrix differs from this checkout")
    staged = {f"bin/{LIBRARY}": library_digest}
    for name, source in managed.items():
        row = manifest["groups"][name]
        if row["source_sha256"] != smoke.sha256(source) or row["files"].keys() != set(portable.MANAGED_FILES):
            raise ValueError(f"{name}: prepared manifest differs from the managed probe source")
        if row["files"]["Nota.Engine.dll"] != manifest["original_managed_sha256"]:
            raise ValueError(f"{name}: prepared Nota.Engine.dll differs from original managed digest")
        staged.update({f"{name}/{filename}": digest for filename, digest in row["files"].items()})
        staged[f"{name}/{LIBRARY}"] = library_digest
    if checksums(run / "managed.sha256", staged.keys()) != staged:
        raise ValueError("staged managed files differ from prepared manifest or expected engine")
    return manifest["original_managed_sha256"]


def c_imports(executable, coff_reader):
    listing = contract.run(coff_reader, "--coff-imports", executable)
    if "Format: COFF-x86-64\n" not in listing:
        raise ValueError(f"expected an x86_64 PE C probe: {executable.name}")
    imports = set()
    for block in re.findall(r"^Import \{\n(.*?)^\}", listing, re.MULTILINE | re.DOTALL):
        names = re.findall(r"^  Symbol: (nota_\w+) \(\d+\)$", block, re.MULTILINE)
        if names and not re.search(r"^  Name: nota_engine\.dll$", block, re.MULTILINE | re.IGNORECASE):
            raise ValueError(f"foreign Nota C import library: {executable.name}")
        imports.update(names)
    return imports


def verify_loader(path, name, side, executable):
    loaded = set()
    log = path.read_text(encoding="utf-8", errors="replace")
    if side != "dotnet" and log.splitlines().count("probe main returned 0") != 1:
        raise ValueError(f"{name}/{side}: missing or duplicated C main completion")
    for match in re.finditer(r':trace:loaddll:build_module Loaded L"([^"]+)" at [0-9a-fA-F]+: (\w+)', log):
        module = PureWindowsPath(match[1].replace("\\\\", "\\").casefold())
        if module.name in {LIBRARY, "nota.engine.dll", "probe.dll", executable}:
            loaded.add((str(module), match[2]))
    if side == "dotnet":
        base = rf"c:\ndms\{name}"
        expected = {r"c:\dotnet\dotnet.exe", rf"{base}\probe.dll", rf"{base}\nota.engine.dll", rf"{base}\{LIBRARY}"}
    else:
        expected = {rf"c:\ndms\bin\{executable}", rf"c:\ndms\bin\{LIBRARY}"}
    if loaded != {(module, "native") for module in expected}:
        raise ValueError(f"{name}/{side}: unexpected Wine loader paths or module kinds: {sorted(loaded)}")
    return sorted(expected)


def core_checks(run):
    reference = (smoke.REPO / "tests/reference/offline128.f32le").read_bytes()
    for side in ("c", "dotnet"):
        if (run / f"core/{side}.pcm").read_bytes() != reference:
            raise ValueError(f"{side} core PCM differs from pinned reference")
        flac = (run / f"core/{side}.flac").read_bytes()
        if len(flac) < 42 or not flac.startswith(b"fLaC") or (run / f"core/{side}.mp3").stat().st_size < 400:
            raise ValueError(f"{side} core encoder output is incomplete")
    results = run / "results"
    if not re.fullmatch(r"track_info_10000_ns=\d+\s*", (results / "core.c.out").read_text(encoding="utf-8")):
        raise ValueError("missing C core timing receipt")
    audition = (results / "core.audition.out").read_text(encoding="utf-8").splitlines()
    labels = ("source", "cache-effect", "kit-midi-effect", "sampler", "mosaic")
    if len(audition) != len(labels) or any(
        not re.fullmatch(rf"{label} [1-9]\d* -?\d+(?:\.\d+)? -?\d+(?:\.\d+)?", line)
        for label, line in zip(labels, audition)
    ):
        raise ValueError("missing or malformed C audition results")
    if (results / "core.dotnet.out").read_text(encoding="utf-8").strip():
        raise ValueError("unexpected managed core stdout")
    return smoke.sha256(run / "core/c.pcm")


def layout_assertions(*sources):
    observed = {}
    for source in sources:
        text = source.read_text(encoding="utf-8")
        offsets = re.findall(r"(?:OFFSET\((Nota\w+), (\w+), (\d+)\)|"
                             r"offsetof\((Nota\w+), (\w+)\) == (\d+))", text)
        for record, field, offset, other_record, other_field, other_offset in offsets:
            name = record or other_record
            size = re.search(rf"sizeof\({name}\) == (\d+)", text)
            align = re.search(rf"_Alignof\({name}\) == (\d+)", text)
            if not size or not align:
                raise ValueError(f"missing core layout assertion: {name}")
            observation = observed.setdefault(name, {"size": int(size[1]), "align": int(align[1]), "fields": {}})
            observation["fields"][field or other_field] = int(offset or other_offset)
    if observed.keys() != {"NotaTrackInfo", "NotaClipInfo", "NotaMixTarget", "NotaAuditionNote"}:
        raise ValueError("core C layout assertions differ from the smoke suite")
    return observed


def coverage(run, rows, imports, functions, layouts, exports):
    symbols, clients, observed, receipts = {}, {}, {}, {}
    core_c = set(SYMBOL_CALL.findall(rows[CORE, "c"].read_text(encoding="utf-8")))
    core_managed = core_c - {
        "nota_track_get_clip_info",
        "nota_engine_render_device_block",
        "nota_engine_render_device_block_cue",
    }
    compile_time = layout_assertions(rows[CORE, "c"], rows[CORE, "audition"])
    groups.validate_receipts({}, {}, compile_time, functions, layouts, exports)
    for (name, side), source in rows.items():
        client = "c" if side == "audition" else side
        if name == CORE:
            calls = core_managed if side == "dotnet" else set(SYMBOL_CALL.findall(source.read_text(encoding="utf-8")))
            receipt = calls, set(), {}
        else:
            out = run / f"results/{name}.{side}.out"
            try:
                receipt = groups.parse_receipts(out.read_text(encoding="utf-8"), client)
            except ValueError as error:
                raise ValueError(f"{name}/{side}: {error}") from error
            calls, unsupported, seen_layouts = receipt
            if unsupported:
                raise ValueError(f"{name}/{side}: unsupported headless calls: {sorted(unsupported)}")
            if side == "c":
                expected_layouts = set(re.findall(r"(?:\blayout |\bLAYOUT\(|\bTOPOLOGY_HEADER\()(Nota\w+)", source.read_text(encoding="utf-8")))
                if expected_layouts != seen_layouts.keys():
                    raise ValueError(f"{name}/c: missing or unexpected layout receipts")
        if side != "dotnet" and calls - imports[name, side]:
            raise ValueError(f"{name}/{side}: claimed calls missing from nota_engine.dll imports")
        if called_editor := calls & portable.SEPARATE_EDITOR_CALLS:
            raise ValueError(f"{name}/{side}: editor calls in headless evidence: {sorted(called_editor)}")
        portable.record_receipts(symbols, clients, observed, {client: receipt}, functions, layouts, exports)
        if name != CORE:
            receipts.setdefault(name, {})[side] = {
                "calls": sorted(calls),
                "layouts": sorted(receipt[2]),
            }
    if missing_layouts := layouts.keys() - (observed.keys() | compile_time.keys()):
        raise ValueError(f"missing pinned C layouts: {sorted(missing_layouts)}")
    expected = functions.keys() - portable.SEPARATE_EDITOR_CALLS
    if len(expected) != 1258 or portable.SEPARATE_EDITOR_CALLS - functions.keys():
        raise ValueError("pinned declaration or editor exclusion set differs from P29")
    missing = {client: sorted(expected - clients.get(client, set())) for client in contract.CLIENTS}
    if any(missing.values()):
        raise ValueError(f"missing expected headless calls: {json.dumps(missing, sort_keys=True)}")
    explicit = {
        client: set().union(*(row.get(client, {}).get("calls", ()) for row in receipts.values()))
        for client in contract.CLIENTS
    }
    return {
        "expected_headless_per_client": len(expected),
        "group_receipts": receipts,
        "calls_in_group_receipts": {client: sorted(names) for client, names in explicit.items()},
        "core_only_inferred_calls": {client: sorted(clients[client] - names) for client, names in explicit.items()},
        "core_source_candidates": {
            "c": sorted(core_c | set(SYMBOL_CALL.findall(rows[CORE, "audition"].read_text(encoding="utf-8")))),
            "dotnet": sorted(core_managed),
        },
        "editor_calls_not_run": sorted(portable.SEPARATE_EDITOR_CALLS),
        "runtime_c_layouts": observed,
        "core_c_compile_assertions": compile_time,
    }


def report(run, source, run_digest, library_digest, compiler, coff_reader):
    rows = matrix()
    statuses(run / "status.tsv", rows)
    manifest_path = run / "run.sha256"
    if manifest_path.is_symlink() or smoke.sha256(manifest_path) != run_digest:
        raise ValueError("run manifest differs from independently recorded digest")
    names = (run / "groups").read_text(encoding="utf-8").splitlines()
    if set(names) != {name for name, _ in rows} or len(names) != len(set(names)):
        raise ValueError("run groups differ from the full portable matrix")
    executables = {
        (name, side): f"c-probes/{('smoke' if side == 'c' else 'audition') if name == CORE else name}.exe"
        for name, side in rows if side != "dotnet"
    }
    expected = CORE_FILES | {"groups", "status.tsv", "prepared.json", "managed.sha256", f"core/{LIBRARY}"}
    expected.update(f"results/{name}.{side}.{ext}" for name, side in rows for ext in ("out", "err"))
    expected.update(executables.values())
    entries = checksums(manifest_path, expected)
    verify_bundle(run, entries)
    if entries[f"core/{LIBRARY}"] != library_digest:
        raise ValueError("run used a different engine digest")
    managed_digest = managed_manifest(run, rows, library_digest)
    pcm_digest = core_checks(run)
    functions, layouts = contract.clang_contract(contract.pinned_header(source), compiler, TARGET)
    if functions.keys() != contract.managed_imports(source).keys():
        raise ValueError("pinned C declarations and original managed entry points differ")
    exports = contract.exports(run / "core" / LIBRARY, contract.target_key(TARGET), "nm", coff_reader)
    if missing := functions.keys() - exports.keys():
        raise ValueError(f"pinned declarations missing from engine exports: {sorted(missing)}")
    loader_paths = {
        f"{name}.{side}": verify_loader(
            run / f"results/{name}.{side}.err", name, side,
            Path(executables[name, side]).name if side != "dotnet" else "dotnet.exe",
        )
        for name, side in rows
    }
    imports = {key: c_imports(run / path, coff_reader) for key, path in executables.items()}
    evidence = coverage(run, rows, imports, functions, layouts, exports)
    verify_bundle(run, entries)
    if smoke.sha256(manifest_path) != run_digest:
        raise ValueError("run manifest changed during verification")
    return {
        "target": TARGET,
        "original_commit": contract.PIN,
        "run_manifest_sha256": run_digest,
        "library_sha256": library_digest,
        "original_managed_sha256": managed_digest,
        "core_pcm_sha256": pcm_digest,
        "wine_loader_paths": loader_paths,
        "mac_only_groups_not_run": portable.MAC_ONLY,
        **evidence,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", type=Path, required=True)
    parser.add_argument("--source", type=Path, required=True, help="pinned Nota Git checkout")
    parser.add_argument("--run-sha256", required=True)
    parser.add_argument("--library-sha256", required=True)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--llvm-readobj", default="llvm-readobj")
    args = parser.parse_args(argv)
    try:
        evidence = report(
            args.run.resolve(strict=True), args.source.resolve(strict=True),
            args.run_sha256, args.library_sha256, args.clang, args.llvm_readobj,
        )
    except (OSError, ValueError, TypeError, KeyError, AttributeError, subprocess.SubprocessError) as error:
        print(f"Windows Wine ABI report: {error}", file=sys.stderr)
        return 1
    print(json.dumps(evidence, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
