#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Audit static C declarations, layouts and exports on 64-bit macOS, Linux and Windows."""

import argparse
import json
import sys
import tempfile
from pathlib import Path

import contract
import extension_contract

BASELINE = "arm64-apple-darwin"
INCLUDE = Path(__file__).resolve().parents[2] / "crates/ffi/include"
SIGNATURES = {
    name: signature
    for name, signature in extension_contract.SIGNATURES.items()
    if name != "ndms_pluginhost_allow_stock_au"
} | {
    "ndms_pluginhost_stage_scan_binary": (
        "int32_t (const char *, const char *, const char *, NdmsScanSelection *)"
    ),
    "ndms_pluginhost_approve_scan_binary": "int32_t (const NdmsScanSelection *)",
    "ndms_pluginhost_revoke_scan_binaries": "int32_t (void)",
    "ndms_pluginhost_stage_rack_effect": (
        "int32_t (NotaEngine *, const char *, const char *, const char *, NdmsRackEffectSelection *)"
    ),
    "ndms_pluginhost_approve_rack_effect": (
        "int32_t (NotaEngine *, const char *, const NdmsRackEffectSelection *)"
    ),
    "ndms_pluginhost_cancel_rack_effect_selection": "int32_t (NotaEngine *)",
    "ndms_pluginhost_revoke_rack_effect": "int32_t (NotaEngine *)",
}
LAYOUTS = dict.fromkeys(
    ("NdmsScanSelection", "NdmsRackEffectSelection", "NdmsRackInstrumentSelection"),
    extension_contract.LAYOUT | {"field_types": extension_contract.FIELD_TYPES},
)


def declare(header, compiler, triple):
    with tempfile.TemporaryDirectory(prefix="ndms-portable-abi-") as directory:
        root = Path(directory)
        extension_contract.write_header(root, header)
        path = root / "portable.c"
        path.write_text(
            "#ifdef __APPLE__\n"
            "#include <ndms/stock_au.h>\n"
            "#else\n"
            "#include <nota/nota_engine.h>\n"
            "#include <ndms/plugin_scan.h>\n"
            "#include <ndms/rack_effect.h>\n"
            "#endif\n"
            "#include <ndms/rack_instrument.h>\n"
            "#include <ndms/track_plugin.h>\n"
            '_Static_assert(sizeof(void *) == 8, "64-bit pointer");\n',
            encoding="utf-8",
        )
        return contract.parse_clang(
            *contract.read_clang(path, compiler, triple, "-I", root, "-I", INCLUDE),
            allow_extensions=True,
        )


def audit(baseline, declared, managed, exported, system):
    functions, layouts = baseline
    target_functions, target_layouts = declared
    export_kinds = {"darwin": {"T"}, "linux": {"T", "W"}, "windows": {"PE"}}[system]
    extensions = extension_contract.SIGNATURES if system == "darwin" else SIGNATURES
    signatures = functions | extensions
    target_signatures = {
        name: row["type"] if name in extensions else row
        for name, row in target_functions.items()
    }
    expected_layouts = layouts | (
        {extension_contract.RECORD: LAYOUTS[extension_contract.RECORD]}
        if system == "darwin" else LAYOUTS
    )
    problems = {
        "declarations_missing": sorted(signatures.keys() - target_signatures.keys()),
        "declarations_extra": sorted(target_signatures.keys() - signatures.keys()),
        "declarations_mismatch": sorted(
            name for name in signatures.keys() & target_signatures.keys()
            if signatures[name] != target_signatures[name]
        ),
        "managed_imports_missing": sorted(functions.keys() - managed.keys()),
        "managed_imports_extra": sorted(managed.keys() - functions.keys()),
        "exports_missing": sorted(signatures.keys() - exported.keys()),
        "exports_extra": sorted(exported.keys() - signatures.keys()),
        "exports_wrong_kind": sorted(
            name for name in signatures.keys() & exported.keys()
            if exported[name] not in export_kinds
        ),
        "layouts_missing": sorted(expected_layouts.keys() - target_layouts.keys()),
        "layouts_extra": sorted(target_layouts.keys() - expected_layouts.keys()),
        "layouts_mismatch": sorted(
            name for name in expected_layouts.keys() & target_layouts.keys()
            if expected_layouts[name] != target_layouts[name]
        ),
    }
    return {
        "static_complete": not any(problems.values()),
        "runtime": "not_run",
        "problems": problems,
        "declarations": target_functions,
        "managed_imports": managed,
        "exports": exported,
        "layouts": target_layouts,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True, help="pinned Nota checkout")
    parser.add_argument("--library", type=Path, required=True)
    parser.add_argument("--target", required=True, help="Clang target triple")
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--nm")
    parser.add_argument("--coff-reader", default="llvm-readobj")
    args = parser.parse_args(argv)
    try:
        target = contract.target_key(args.target)
        if target not in {
            ("aarch64", "darwin"),
            ("x86_64", "darwin"),
            ("aarch64", "linux"),
            ("x86_64", "linux"),
            ("x86_64", "windows"),
            ("aarch64", "windows"),
        }:
            raise ValueError(f"unsupported portable ABI target: {args.target}")
        nm = args.nm or ("nm" if target[1] == "darwin" else "llvm-nm")
        digest = contract.sha256(args.library)
        header = contract.pinned_header(args.source)
        report = audit(
            contract.clang_contract(header, args.clang, BASELINE),
            declare(header, args.clang, args.target),
            contract.managed_imports(args.source),
            contract.exports(args.library, target, nm, args.coff_reader),
            target[1],
        )
        if contract.sha256(args.library) != digest:
            raise ValueError("library changed during the audit")
        report.update(
            schema_version=1,
            pinned_revision=contract.PIN,
            baseline_target=BASELINE,
            target=args.target,
            library_sha256=digest,
        )
        print(json.dumps(report, indent=2, sort_keys=True))
        return 0 if report["static_complete"] else 1
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"Portable ABI audit: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
