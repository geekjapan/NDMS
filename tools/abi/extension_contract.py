#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Capture and validate C receipts for the public NDMS permission extensions."""

import argparse
import json
import os
import platform
import subprocess
import sys
import tempfile
from pathlib import Path

import contract
import smoke

ABI = Path(__file__).resolve().parent
INCLUDE = ABI.parents[1] / "crates/ffi/include"
PROBE = ABI / "extension_probe.c"
SIGNATURES = {
    "ndms_pluginhost_stage_track_effect": (
        "int32_t (NotaEngine *, const char *, const char *, const char *, NdmsTrackEffectSelection *)"
    ),
    "ndms_pluginhost_approve_track_effect": (
        "int32_t (NotaEngine *, const char *, const NdmsTrackEffectSelection *)"
    ),
    "ndms_pluginhost_attach_track_effect": "int32_t (NotaEngine *, int32_t, int32_t)",
    "ndms_pluginhost_revoke_track_effect": "int32_t (NotaEngine *)",
    "ndms_pluginhost_allow_stock_au": "NotaResult (NotaEngine *, const char *)",
    "ndms_pluginhost_stage_rack_instrument": (
        "int32_t (NotaEngine *, const char *, const char *, const char *, NdmsRackInstrumentSelection *)"
    ),
    "ndms_pluginhost_approve_rack_instrument": (
        "int32_t (NotaEngine *, const char *, const NdmsRackInstrumentSelection *)"
    ),
    "ndms_pluginhost_cancel_rack_instrument_selection": "int32_t (NotaEngine *)",
    "ndms_pluginhost_revoke_rack_instrument": "int32_t (NotaEngine *)",
}
RECORD = "NdmsRackInstrumentSelection"
FIELD_TYPES = {"token": "uint64_t", "digest": "uint8_t[32]"}
LAYOUT = {"size": 40, "align": 8, "fields": {"token": 0, "digest": 8}}


def declare(header, compiler, triple):
    with tempfile.TemporaryDirectory(prefix="ndms-extension-headers-") as temp:
        root = Path(temp)
        write_header(root, header)
        source = root / "extensions.c"
        source.write_text(
            "#include <ndms/rack_instrument.h>\n"
            "#include <ndms/track_plugin.h>\n#include <ndms/stock_au.h>\n",
            encoding="utf-8",
        )
        args = (
            compiler,
            "-target",
            triple,
            "-std=c11",
            "-ffreestanding",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-fsyntax-only",
            "-I",
            root,
            "-I",
            INCLUDE,
        )
        ast = json.loads(contract.run(*args, "-Xclang", "-ast-dump=json", source))
        dump = contract.run(
            *args,
            "-Xclang",
            "-fdump-record-layouts-complete",
            "-Xclang",
            "-fdump-record-layouts-simple",
            source,
        )

    functions = {}
    field_types = None
    for item in ast["inner"]:
        name = item.get("name", "")
        if item["kind"] == "FunctionDecl" and not contract.SYMBOL_NAME.fullmatch(name):
            if name in functions:
                raise ValueError(f"duplicate NDMS extension declaration: {name}")
            functions[name] = item["type"]["qualType"]
        if (
            item["kind"] == "RecordDecl"
            and name == RECORD
            and item.get("completeDefinition")
        ):
            field_types = {
                field["name"]: field["type"]["qualType"]
                for field in item["inner"]
                if field["kind"] == "FieldDecl"
            }
    layout = None
    for name, size, align, offsets in contract.RECORD_LAYOUT.findall(dump):
        if name == RECORD and field_types is not None:
            bits = [int(offset) for offset in offsets.split(",")]
            if len(bits) == len(field_types) and not any(
                value % 8 for value in (int(size), int(align), *bits)
            ):
                layout = {
                    "size": int(size) // 8,
                    "align": int(align) // 8,
                    "fields": dict(
                        zip(field_types, (bit // 8 for bit in bits), strict=True)
                    ),
                }
    return functions, field_types, layout


def write_header(root, header):
    path = root / "nota/nota_engine.h"
    path.parent.mkdir()
    path.write_text(header, encoding="utf-8")


def parse_receipts(stdout):
    calls = {name: {} for name in SIGNATURES}
    layout = None
    for line in stdout.splitlines():
        words = line.split()
        if len(words) == 5 and words[0] == "layout" and layout is None:
            size, align, token, digest = map(int, words[1:])
            layout = {
                "size": size,
                "align": align,
                "fields": {"token": token, "digest": digest},
            }
        elif len(words) == 2 and words[0] in ("allow", "deny") and words[1] in calls:
            operation, name = words
            if operation in calls[name]:
                raise ValueError(f"duplicate extension receipt: {line}")
            calls[name][operation] = "pass"
        else:
            raise ValueError(f"unexpected extension receipt: {line}")
    return calls, layout


def verify_evidence(receipt, digest, triple):
    if (
        not isinstance(receipt, dict)
        or receipt.keys()
        != {
            "schema_version",
            "library_sha256",
            "target",
            "original_commit",
            "probe_sha256",
            "calls",
            "layout",
        }
        or type(receipt["schema_version"]) is not int
        or receipt["schema_version"] != 1
    ):
        raise ValueError("invalid NDMS extension evidence schema")
    for field, expected, description in (
        ("library_sha256", digest, "library SHA-256"),
        ("target", triple, "compiler target"),
        ("original_commit", contract.PIN, "pinned revision"),
        ("probe_sha256", contract.sha256(PROBE), "C probe revision"),
    ):
        if receipt[field] != expected:
            raise ValueError(f"extension evidence does not match the {description}")
    layout = receipt["layout"]
    if layout is not None and (
        not isinstance(layout, dict)
        or layout.keys() != {"size", "align", "fields"}
        or not isinstance(layout["fields"], dict)
        or any(
            type(value) is not int or value < 0
            for value in (layout["size"], layout["align"], *layout["fields"].values())
        )
    ):
        raise ValueError("invalid NDMS extension layout receipt")
    calls = receipt["calls"]
    if (
        not isinstance(calls, dict)
        or calls.keys() - SIGNATURES.keys()
        or any(
            not isinstance(operations, dict)
            or operations.keys() - {"allow", "deny"}
            or any(
                status not in ("pass", "fail", "unsupported")
                for status in operations.values()
            )
            for operations in calls.values()
        )
    ):
        raise ValueError("invalid NDMS extension call receipts")


def audit(receipt, digest, triple, exported, declarations):
    if contract.target_key(triple)[1] != "darwin":
        raise ValueError(
            "the declared NDMS permission extensions require a macOS target"
        )
    verify_evidence(receipt, digest, triple)
    declared, field_types, layout = declarations
    functions = {}
    for name, signature in SIGNATURES.items():
        calls = receipt["calls"].get(name, {})
        kind = exported.get(name)
        functions[name] = {
            "signature": signature,
            "declared_signature": declared.get(name),
            "export_kind": kind,
            "c_authorization": calls,
            "pass": declared.get(name) == signature
            and kind == "T"
            and calls == {"allow": "pass", "deny": "pass"},
        }
    record = {
        "expected": LAYOUT,
        "declared": layout,
        "observed": receipt["layout"],
        "expected_field_types": FIELD_TYPES,
        "declared_field_types": field_types,
        "pass": field_types == FIELD_TYPES
        and layout == LAYOUT
        and receipt["layout"] == LAYOUT,
    }
    extra_declarations = sorted(declared.keys() - SIGNATURES.keys())
    return {
        "complete": not extra_declarations
        and record["pass"]
        and all(function["pass"] for function in functions.values()),
        "functions": functions,
        "layouts": {RECORD: record},
        "unexpected_declarations": extra_declarations,
    }


def capture(source, library, worker, fixture, effect_fixture, output):
    if platform.system() != "Darwin" or library.name != "libnota_engine.dylib":
        raise ValueError(
            "extension receipts require a native macOS libnota_engine.dylib"
        )
    if not output.is_dir() or any(output.iterdir()):
        raise ValueError("output must be an existing empty scratch directory")
    if not worker.is_file() or not os.access(worker, os.X_OK):
        raise ValueError("expected the locally built ndms-plugin-host executable")
    if not fixture.is_dir() or fixture.suffix != ".vst3":
        raise ValueError("expected the self-built NDMS note fixture VST3 bundle")

    if not effect_fixture.is_dir() or effect_fixture.suffix != ".vst3":
        raise ValueError("expected the self-built NDMS gain fixture VST3 bundle")

    triple = contract.run("clang", "-dumpmachine").strip()
    digest = contract.sha256(library)
    probe_digest = contract.sha256(PROBE)
    pinned = contract.pinned_header(source)
    declarations = declare(pinned, "clang", triple)
    exported = contract.exports(
        library, contract.target_key(triple), "nm", "llvm-readobj"
    )
    if declarations != (SIGNATURES, FIELD_TYPES, LAYOUT):
        raise ValueError(
            "declared extension signatures or layout differ from the fixed ABI"
        )
    if any(exported.get(name) != "T" for name in SIGNATURES):
        raise ValueError(
            "the library does not provide all five extension function exports"
        )
    write_header(output, pinned)
    binary = output / "extension-probe"
    contract.run(
        "clang",
        "-target",
        triple,
        "-std=c11",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-I",
        output,
        "-I",
        INCLUDE,
        PROBE,
        library,
        f"-Wl,-rpath,{library.parent}",
        "-o",
        binary,
    )
    scratch = output / "work"
    scratch.mkdir()
    env = {
        key: value for key, value in os.environ.items() if not key.startswith("DYLD_")
    }
    env.update(DYLD_PRINT_LIBRARIES="1", NOTA_DATA_DIR=str(scratch))
    stderr = output / "probe.err"
    with (
        (output / "probe.out").open("w", encoding="utf-8") as out,
        stderr.open("wb") as err,
    ):
        result = subprocess.run(
            [binary, scratch, worker, fixture, effect_fixture],
            cwd=scratch,
            env=env,
            stdout=out,
            stderr=err,
            check=False,
            timeout=60,
        )
    if result.returncode:
        raise ValueError(f"C permission probe exited {result.returncode}; see {stderr}")
    smoke.verify_loader(stderr, library)
    if contract.sha256(library) != digest or contract.sha256(PROBE) != probe_digest:
        raise ValueError("library or C probe changed during capture")
    calls, layout = parse_receipts((output / "probe.out").read_text(encoding="utf-8"))
    receipt = {
        "schema_version": 1,
        "library_sha256": digest,
        "target": triple,
        "original_commit": contract.PIN,
        "probe_sha256": probe_digest,
        "calls": calls,
        "layout": layout,
    }
    if not audit(receipt, digest, triple, exported, declarations)["complete"]:
        raise ValueError(
            "permission probe did not produce complete positive and rejection receipts"
        )
    path = output / "tested.json"
    path.write_text(
        json.dumps(receipt, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("source", "library", "worker", "fixture", "effect-fixture", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    try:
        print(capture(**{key: path.resolve() for key, path in vars(args).items()}))
        return 0
    except (OSError, ValueError, subprocess.TimeoutExpired) as error:
        print(f"NDMS extension capture: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
