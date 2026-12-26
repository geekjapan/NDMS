#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Compare a built Rust ABI and its runtime receipts with the pinned Nota sources.

Evidence JSON contains symbols (name to pass/fail/unsupported), clients (c and
dotnet, each listing successful calls), layouts (name to size/align/fields in
bytes), library_sha256, and target. Reports exit 0 when complete, 1 when evidence
is incomplete or differs, and 2 for invalid input or tooling failures.
"""

import argparse
import hashlib
import json
import platform
import re
import subprocess
import sys
import tempfile
from pathlib import Path

PIN = "ea4778c2d0b1048340542d955fdaec28642636e7"
HEADER = "src/native/nota.engine/modules/c_abi/include/nota/nota_engine.h"
MANAGED = "src/managed/Nota.Engine"
FUNCTION_COUNT = 1264
LAYOUT_COUNT = 53
CLIENTS = ("c", "dotnet")
SYMBOL_NAME = re.compile(r"nota_[a-z0-9_]+")
IMPORT_LINE = re.compile(
    r'^.*:\d+:\s*\[(?:LibraryImport|DllImport)\([^\n]*\bEntryPoint\s*=\s*"(nota_[a-z0-9_]+)"'
)
RECORD_LAYOUT = re.compile(
    r"^Type: (?:struct|union) (\w+)\n\s*Layout: <ASTRecordLayout\s+"
    r"Size:(\d+)\s+(?:DataSize:\d+\s+)?Alignment:(\d+)\s+FieldOffsets: \[([^\]]*)\]>",
    re.MULTILINE,
)


def run(*args):
    result = subprocess.run(
        args, text=True, encoding="utf-8", capture_output=True, check=False
    )
    if result.returncode:
        raise ValueError(
            f"{' '.join(str(arg) for arg in args)}: {result.stderr.strip()}"
        )
    return result.stdout


def pinned_header(source):
    return run("git", "-C", source, "show", f"{PIN}:{HEADER}")


def managed_imports(source):
    lines = run(
        "git",
        "-C",
        source,
        "grep",
        "-n",
        "-E",
        r"\[(LibraryImport|DllImport)\(",
        PIN,
        "--",
        f"{MANAGED}/*.cs",
    )
    imports = {}
    for line in lines.splitlines():
        match = IMPORT_LINE.match(line)
        if match is None:
            raise ValueError(f"cannot identify an explicit managed entry point: {line}")
        name = match[1]
        if name in imports:
            raise ValueError(f"duplicate managed import {name}")
        path, number, _ = line.removeprefix(f"{PIN}:").split(":", 2)
        imports[name] = {"path": path, "line": int(number)}
    if len(imports) != FUNCTION_COUNT:
        raise ValueError(
            f"expected {FUNCTION_COUNT} managed imports, found {len(imports)}"
        )
    return imports


def parse_clang(ast, dump, *, allow_extensions=False):
    functions = {}
    records = {}
    for item in ast["inner"]:
        if item["kind"] == "FunctionDecl":
            name = item["name"]
            is_extension = allow_extensions and name.startswith("ndms_")
            if (
                not (SYMBOL_NAME.fullmatch(name) or is_extension) or name in functions
            ):
                raise ValueError(f"unexpected or duplicate C function {name}")
            functions[name] = {
                "type": item["type"]["qualType"],
                "parameters": [
                    {"name": param.get("name"), "type": param["type"]["qualType"]}
                    for param in item.get("inner", [])
                    if param["kind"] == "ParmVarDecl"
                ],
            }
        elif item["kind"] == "RecordDecl" and item.get("completeDefinition"):
            records[item["name"]] = {
                field["name"]: field["type"]["qualType"]
                for field in item.get("inner", [])
                if field["kind"] == "FieldDecl"
            }
    if not allow_extensions and (
        len(functions) != FUNCTION_COUNT or len(records) != LAYOUT_COUNT
    ):
        raise ValueError(
            f"expected {FUNCTION_COUNT} C functions and {LAYOUT_COUNT} records, "
            f"found {len(functions)} and {len(records)}"
        )

    layouts = {}
    for name, size, align, offsets in RECORD_LAYOUT.findall(dump):
        if name not in records:
            continue
        fields = records[name]
        offsets = [int(offset) for offset in offsets.split(",") if offset.strip()]
        bits = [int(size), int(align), *offsets]
        if (
            any(bit % 8 for bit in bits)
            or len(offsets) != len(fields)
            or name in layouts
        ):
            raise ValueError(f"unsupported or duplicate layout for {name}")
        layouts[name] = {
            "size": bits[0] // 8,
            "align": bits[1] // 8,
            "fields": dict(
                zip(fields, (offset // 8 for offset in offsets), strict=True)
            ),
            "field_types": fields,
        }
    if missing := records.keys() - layouts.keys():
        raise ValueError(f"Clang omitted layouts for {', '.join(sorted(missing))}")
    return functions, layouts


def read_clang(path, compiler, target, *options):
    args = (
        compiler,
        "-target",
        target,
        "-x",
        "c",
        "-std=c11",
        "-ffreestanding",
        "-fsyntax-only",
        *options,
    )
    ast = run(*args, "-Xclang", "-ast-dump=json", path)
    layouts = run(
        *args,
        "-Xclang",
        "-fdump-record-layouts-complete",
        "-Xclang",
        "-fdump-record-layouts-simple",
        path,
    )
    return json.loads(ast), layouts


def clang_contract(header, compiler, target):
    with tempfile.TemporaryDirectory(prefix="ndms-abi-") as directory:
        path = Path(directory) / "nota_engine.h"
        path.write_text(header, encoding="utf-8")
        return parse_clang(*read_clang(path, compiler, target))


def target_key(triple):
    triple = triple.lower()
    aliases = {"arm64": "aarch64", "amd64": "x86_64"}
    arch = triple.split("-")[0]
    arch = aliases.get(arch, arch)
    if arch not in {"aarch64", "x86_64"}:
        raise ValueError(f"unsupported ABI target architecture: {triple}")
    for system, tokens in (
        ("darwin", ("darwin", "macos")),
        ("linux", ("linux",)),
        ("windows", ("windows", "mingw")),
    ):
        if any(token in triple for token in tokens):
            return arch, system
    raise ValueError(f"unsupported ABI target system: {triple}")


def machine_header(library, target):
    arch, system = target
    if system == "darwin":
        return  # nm selects and verifies the requested Mach-O architecture.
    with library.open("rb") as file:
        header = file.read(64)
        if system == "linux":
            if (
                len(header) != 64
                or header[:6] != b"\x7fELF\x02\x01"
                or header[16:18] != b"\x03\x00"
            ):
                raise ValueError("expected a little-endian 64-bit ELF shared object")
            machine = int.from_bytes(header[18:20], "little")
            expected = {"x86_64": 62, "aarch64": 183}[arch]
        else:
            if len(header) != 64 or header[:2] != b"MZ":
                raise ValueError("expected a PE library")
            file.seek(int.from_bytes(header[60:64], "little"))
            pe = file.read(26)
            if len(pe) != 26 or pe[:4] != b"PE\x00\x00":
                raise ValueError("invalid PE signature")
            if pe[24:26] != b"\x0b\x02" or not pe[23] & 0x20:
                raise ValueError("expected a 64-bit PE DLL")
            machine = int.from_bytes(pe[4:6], "little")
            expected = {"x86_64": 0x8664, "aarch64": 0xAA64}[arch]
    if machine != expected:
        raise ValueError(f"library machine {machine:#x} does not match {arch}")


def coff_exports(listing):
    names = {}
    for block in re.findall(r"^Export \{\n(.*?)^\}", listing, re.MULTILINE | re.DOTALL):
        ordinal = re.search(r"^ *Ordinal: (\d+) *$", block, re.MULTILINE)
        name = re.search(r"^ *Name: *([^\n]*)$", block, re.MULTILINE)
        if ordinal is None or name is None:
            raise ValueError("cannot parse a PE export")
        symbol = name[1].strip() or f"<ordinal:{ordinal[1]}>"
        if symbol in names:
            raise ValueError(f"duplicate export {symbol}")
        names[symbol] = "PE"
    return names


def exports(library, target, nm, coff_reader):
    machine_header(library, target)
    arch, system = target
    if system == "windows":
        return coff_exports(run(coff_reader, "--coff-exports", library))
    if system == "darwin":
        macho_arch = "arm64" if arch == "aarch64" else arch
        listing = run(nm, "-arch", macho_arch, "-gUP", library)
    else:
        listing = run(nm, "-D", "-g", "--defined-only", "-P", library)

    names = {}
    for line in listing.splitlines():
        if not line.strip():
            continue
        parts = line.split()
        if len(parts) not in (3, 4) or len(parts[1]) != 1:
            raise ValueError(f"unexpected nm output: {line}")
        name, kind = parts[:2]
        name = name.removeprefix("_") if system == "darwin" else name.split("@@", 1)[0]
        if name in names:
            raise ValueError(f"duplicate export {name}")
        names[name] = kind
    return names


def json_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate evidence key {key}")
        result[key] = value
    return result


def read_evidence(path, digest, target):
    raw = (
        json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=json_object)
        if path
        else {}
    )
    if not isinstance(raw, dict):
        raise ValueError("evidence must be a JSON object")
    symbols = raw.get("symbols", {})
    clients = raw.get("clients", {})
    layouts = raw.get("layouts", {})
    if not all(isinstance(section, dict) for section in (symbols, clients, layouts)):
        raise ValueError("evidence symbols, clients, and layouts must be objects")
    if any(value not in ("pass", "fail", "unsupported") for value in symbols.values()):
        raise ValueError("evidence symbol status must be pass, fail, or unsupported")
    for client, names in clients.items():
        if (
            client not in CLIENTS
            or not isinstance(names, list)
            or not all(isinstance(name, str) for name in names)
        ):
            raise ValueError(f"invalid evidence for client {client}")
        if len(names) != len(set(names)):
            raise ValueError(f"duplicate call receipt for client {client}")
    for name, layout in layouts.items():
        if not isinstance(layout, dict) or layout.keys() != {"size", "align", "fields"}:
            raise ValueError(f"invalid layout evidence for {name}")
        fields = layout["fields"]
        if (
            not isinstance(fields, dict)
            or type(layout["size"]) is not int
            or layout["size"] <= 0
            or type(layout["align"]) is not int
            or layout["align"] <= 0
            or any(type(offset) is not int or offset < 0 for offset in fields.values())
        ):
            raise ValueError(f"invalid size, alignment, or field offsets for {name}")

    receipt_revision = raw.get("original_commit")
    if receipt_revision is not None and receipt_revision != PIN:
        raise ValueError("client evidence uses a different original revision")
    bound_digest = raw.get("library_sha256")
    bound_target = raw.get("target")
    if bound_digest is not None and bound_digest != digest:
        raise ValueError("client evidence does not match the library SHA-256")
    if bound_target is not None and (
        not isinstance(bound_target, str) or target_key(bound_target) != target
    ):
        raise ValueError("client evidence does not match the target")
    bound = bound_digest is not None and bound_target is not None
    return (
        symbols,
        {client: set(names) for client, names in clients.items()},
        layouts,
        bound,
    )


def audit(
    functions, managed, layouts, binary_exports, evidence, *, extension_report=None
):
    symbols, clients, observed_layouts, bound = evidence
    declarations = {}
    for name, signature in sorted(functions.items()):
        kind = binary_exports.get(name)
        published = (
            "missing"
            if kind is None
            else "present" if kind in {"T", "W", "PE"} else "wrong_kind"
        )
        tested_clients = [
            client for client in CLIENTS if name in clients.get(client, ())
        ]
        claimed = symbols.get(name)
        if claimed in ("fail", "unsupported"):
            runtime = "conflict" if tested_clients else claimed
        elif claimed == "pass":
            if published != "present" or not tested_clients:
                runtime = "unsubstantiated"
            else:
                runtime = (
                    "pass" if len(tested_clients) == len(CLIENTS) else "partial_clients"
                )
        else:
            runtime = "unsubstantiated" if tested_clients else "not_run"
        declarations[name] = {
            "c": signature,
            "dotnet": managed.get(name),
            "export": published,
            "export_kind": kind,
            "evidence": claimed,
            "runtime": runtime,
            "clients": tested_clients,
        }

    records = {}
    for name, expected in sorted(layouts.items()):
        layout = {key: expected[key] for key in ("size", "align", "fields")}
        observed = observed_layouts.get(name)
        status = (
            "not_run"
            if observed is None
            else "pass" if observed == layout else "mismatch"
        )
        records[name] = {"clang": expected, "observed": observed, "status": status}

    claimed_names = set(symbols).union(*(names for names in clients.values()))
    unexpected = {
        "managed_imports": sorted(managed.keys() - functions.keys()),
        "binary_exports": sorted(binary_exports.keys() - functions.keys()),
        "client_symbols": sorted(claimed_names - functions.keys()),
        "client_layouts": sorted(observed_layouts.keys() - layouts.keys()),
    }
    summary = {
        "c_declarations": len(functions),
        "managed_imports": len(managed),
        "binary_exports": len(binary_exports),
        "missing_managed_imports": sum(
            row["dotnet"] is None for row in declarations.values()
        ),
        "exports": {
            status: sum(row["export"] == status for row in declarations.values())
            for status in ("present", "missing", "wrong_kind")
        },
        "runtime": {
            status: sum(row["runtime"] == status for row in declarations.values())
            for status in (
                "pass",
                "partial_clients",
                "unsupported",
                "fail",
                "conflict",
                "unsubstantiated",
                "not_run",
            )
        },
        "layouts": {
            status: sum(row["status"] == status for row in records.values())
            for status in ("pass", "mismatch", "not_run")
        },
    }
    pinned_requirements_met = (
        bound
        and summary["missing_managed_imports"] == 0
        and summary["exports"]["present"] == len(functions)
        and summary["runtime"]["pass"] == len(functions)
        and summary["layouts"]["pass"] == len(layouts)
    )
    exact_complete = pinned_requirements_met and not any(unexpected.values())
    report = {
        "complete": exact_complete,
        "evidence_bound_to_library_and_target": bound,
        "summary": summary,
        "unexpected": unexpected,
        "functions": declarations,
        "layouts": records,
    }
    if extension_report is not None:
        report["pinned_nota_exact_complete"] = exact_complete
        report["ndms_extensions"] = extension_report
        if extension_report["complete"]:
            unexpected["binary_exports"] = sorted(
                set(unexpected["binary_exports"]) - extension_report["functions"].keys()
            )
        report["complete"] = (
            extension_report["complete"]
            and pinned_requirements_met
            and not any(unexpected.values())
        )
    return report


def sha256(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--source",
        type=Path,
        required=True,
        help="Nota checkout containing the pinned revision",
    )
    parser.add_argument(
        "--library", type=Path, required=True, help="built Rust dynamic library"
    )
    parser.add_argument(
        "--evidence",
        type=Path,
        help="JSON receipts from the C and unchanged .NET client probes",
    )
    parser.add_argument(
        "--ndms-extension-evidence",
        type=Path,
        help="opt in to the five NDMS permission extensions using separate C receipts",
    )
    parser.add_argument(
        "--output",
        type=Path,
        help="write JSON report to this path instead of standard output",
    )
    parser.add_argument(
        "--target", help="Clang triple, defaults to the compiler's target"
    )
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--nm", default="nm")
    parser.add_argument("--coff-reader", default="llvm-readobj")
    args = parser.parse_args(argv)
    try:
        triple = args.target or run(args.clang, "-dumpmachine").strip()
        target = target_key(triple)
        digest = sha256(args.library)
        evidence = read_evidence(args.evidence, digest, target)
        header = pinned_header(args.source)
        functions, layouts = clang_contract(header, args.clang, triple)
        managed = managed_imports(args.source)
        exported = exports(args.library, target, args.nm, args.coff_reader)
        extension_report = None
        if args.ndms_extension_evidence:
            import extension_contract

            receipt = json.loads(
                args.ndms_extension_evidence.read_text(encoding="utf-8"),
                object_pairs_hook=json_object,
            )
            extension_report = extension_contract.audit(
                receipt,
                digest,
                triple,
                exported,
                extension_contract.declare(header, args.clang, triple),
            )
        report = audit(
            functions, managed, layouts, exported, evidence,
            extension_report=extension_report,
        )
        if sha256(args.library) != digest:
            raise ValueError("library changed during the audit")
        report.update(
            schema_version=1,
            pinned_revision=PIN,
            target=triple,
            library_sha256=digest,
            host={"machine": platform.machine(), "system": platform.system()},
        )
        output = json.dumps(report, indent=2, sort_keys=True) + "\n"
        if args.output:
            for path in (args.library, args.evidence, args.ndms_extension_evidence):
                if path is not None and (
                    args.output.resolve() == path.resolve()
                    or (args.output.exists() and args.output.samefile(path))
                ):
                    raise ValueError(
                        "output must not replace the library or client evidence"
                    )
            args.output.write_text(output, encoding="utf-8")
        else:
            sys.stdout.write(output)
        return 0 if report["complete"] else 1
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"ABI audit: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
