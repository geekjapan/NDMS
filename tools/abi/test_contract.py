# SPDX-License-Identifier: AGPL-3.0-only

import json
import platform
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import contract


class ContractTests(unittest.TestCase):
    def setUp(self):
        self.functions = {
            name: {"type": "void (void)", "parameters": []}
            for name in (
                "nota_first",
                "nota_second",
                "nota_third",
                "nota_fourth",
                "nota_fifth",
            )
        }
        self.imports = {name: {"path": "Api.cs", "line": 1} for name in self.functions}
        self.one_layout = {"size": 8, "align": 4, "fields": {"pitch": 0, "velocity": 4}}
        self.layouts = {
            "NotaEvent": self.one_layout
            | {"field_types": {"pitch": "int", "velocity": "int"}}
        }

    def test_complete_requires_exports_calls_layout_and_provenance(self):
        symbols = dict.fromkeys(self.functions, "pass")
        clients = dict.fromkeys(contract.CLIENTS, set(self.functions))
        exports = dict.fromkeys(self.functions, "T")
        layouts = {"NotaEvent": self.one_layout}
        evidence = (symbols, clients, layouts, True)

        report = contract.audit(
            self.functions, self.imports, self.layouts, exports, evidence
        )
        self.assertTrue(report["complete"])
        self.assertEqual(report["summary"]["runtime"]["pass"], 5)
        self.assertFalse(
            contract.audit(
                self.functions,
                self.imports,
                self.layouts,
                exports,
                (*evidence[:3], False),
            )["complete"]
        )
        self.assertFalse(
            contract.audit(self.functions, {}, self.layouts, exports, evidence)[
                "complete"
            ]
        )

    def test_missing_wrong_kind_extra_symbol_and_layout_mismatch(self):
        exports = {"nota_first": "T", "nota_third": "D", "nota_internal": "T"}
        evidence = (
            {
                "nota_first": "pass",
                "nota_second": "unsupported",
                "nota_third": "pass",
                "nota_fourth": "fail",
            },
            {
                "c": {"nota_first", "nota_third", "nota_unknown"},
                "dotnet": {"nota_third"},
            },
            {
                "NotaEvent": self.one_layout | {"fields": {"pitch": 0, "velocity": 0}},
                "Other": self.one_layout,
            },
            True,
        )
        report = contract.audit(
            self.functions, self.imports, self.layouts, exports, evidence
        )

        self.assertFalse(report["complete"])
        self.assertEqual(
            report["summary"]["exports"], {"present": 1, "missing": 3, "wrong_kind": 1}
        )
        self.assertEqual(report["unexpected"]["binary_exports"], ["nota_internal"])
        self.assertEqual(report["unexpected"]["client_symbols"], ["nota_unknown"])
        self.assertEqual(report["unexpected"]["client_layouts"], ["Other"])
        statuses = {name: info["runtime"] for name, info in report["functions"].items()}
        self.assertEqual(
            statuses,
            {
                "nota_first": "partial_clients",
                "nota_second": "unsupported",
                "nota_third": "unsubstantiated",
                "nota_fourth": "fail",
                "nota_fifth": "not_run",
            },
        )
        self.assertEqual(report["layouts"]["NotaEvent"]["status"], "mismatch")

    def test_pass_without_call_and_unsupported_with_call_are_incomplete(self):
        exports = dict.fromkeys(self.functions, "T")
        evidence = (
            {"nota_first": "pass", "nota_second": "unsupported"},
            {"c": {"nota_second", "nota_third"}},
            {},
            True,
        )
        report = contract.audit(
            self.functions, self.imports, self.layouts, exports, evidence
        )
        self.assertFalse(report["complete"])
        for name, status in {
            "nota_first": "unsubstantiated",
            "nota_second": "conflict",
            "nota_third": "unsubstantiated",
        }.items():
            self.assertEqual(report["functions"][name]["runtime"], status)

    def test_evidence_must_describe_the_library_and_target(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "evidence.json"
            target = contract.target_key("aarch64-apple-darwin")
            fields = {
                "symbols": {"nota_first": "pass"},
                "clients": {"c": ["nota_first"]},
            }
            path.write_text(json.dumps(fields))
            self.assertFalse(contract.read_evidence(path, "abc", target)[3])
            path.write_text(
                json.dumps(
                    fields
                    | {"target": "arm64-apple-darwin27.2.0", "library_sha256": "abc"}
                )
            )
            self.assertTrue(contract.read_evidence(path, "abc", target)[3])
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                contract.read_evidence(path, "def", target)
            with self.assertRaisesRegex(ValueError, "target"):
                contract.read_evidence(path, "abc", ("aarch64", "linux"))
            path.write_text(json.dumps(fields | {"original_commit": "different"}))
            with self.assertRaisesRegex(ValueError, "different original revision"):
                contract.read_evidence(path, "abc", target)
            path.write_text('{"symbols": {}, "symbols": {}}')
            with self.assertRaisesRegex(ValueError, "duplicate"):
                contract.read_evidence(path, "abc", target)

    def test_coff_counts_ordinal_only_exports(self):
        listing = """Export {
  Ordinal: 2
  Name: nota_first
  RVA: 0x1000
}
Export {
  Ordinal: 3
  Name:
  RVA: 0x1010
}"""
        self.assertEqual(
            contract.coff_exports(listing), {"nota_first": "PE", "<ordinal:3>": "PE"}
        )

    def test_clang_layout_must_include_every_field(self):
        ast = {
            "inner": [
                {
                    "kind": "FunctionDecl",
                    "name": "nota_first",
                    "type": {"qualType": "void (void)"},
                },
                {
                    "kind": "RecordDecl",
                    "name": "NotaEvent",
                    "completeDefinition": True,
                    "inner": [
                        {
                            "kind": "FieldDecl",
                            "name": "pitch",
                            "type": {"qualType": "int"},
                        },
                        {
                            "kind": "FieldDecl",
                            "name": "velocity",
                            "type": {"qualType": "int"},
                        },
                    ],
                },
            ]
        }
        with patch.object(contract, "FUNCTION_COUNT", 1), patch.object(
            contract, "LAYOUT_COUNT", 1
        ):
            with self.assertRaisesRegex(ValueError, "omitted"):
                contract.parse_clang(ast, "")
            dump = "Type: struct NotaEvent\n\nLayout: <ASTRecordLayout\nSize:64\nDataSize:64\nAlignment:32\nFieldOffsets: [0]>"
            with self.assertRaisesRegex(ValueError, "unsupported or duplicate"):
                contract.parse_clang(ast, dump)
            functions, layouts = contract.parse_clang(
                ast, dump.replace("[0]", "[0, 32]")
            )
            self.assertEqual(list(functions), ["nota_first"])
            self.assertEqual(layouts, self.layouts)
            msvc_dump = dump.replace("DataSize:64\n", "").replace("[0]", "[0, 32]")
            self.assertEqual(contract.parse_clang(ast, msvc_dump)[1], self.layouts)

    @unittest.skipUnless(
        shutil.which("clang")
        and shutil.which("nm")
        and platform.system() in {"Darwin", "Linux"},
        "native clang and nm are required",
    )
    def test_clang_and_nm_on_a_real_synthetic_library(self):
        triple = contract.run("clang", "-dumpmachine").strip()
        source = """
            typedef struct NotaEvent { int pitch; int velocity; } NotaEvent;
            int nota_first(NotaEvent event);
        """
        with patch.object(contract, "FUNCTION_COUNT", 1), patch.object(
            contract, "LAYOUT_COUNT", 1
        ):
            functions, layouts = contract.clang_contract(source, "clang", triple)
        self.assertEqual(
            functions["nota_first"]["parameters"],
            [{"name": "event", "type": "NotaEvent"}],
        )
        self.assertEqual(layouts, self.layouts)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            path = root / "probe.c"
            path.write_text(
                source
                + "int nota_first(NotaEvent event) { return event.pitch; } int nota_data = 1;\n"
            )
            library = root / (
                "probe.dylib" if platform.system() == "Darwin" else "probe.so"
            )
            link = "-dynamiclib" if platform.system() == "Darwin" else "-shared"
            contract.run("clang", link, "-fPIC", path, "-o", library)
            result = contract.exports(
                library, contract.target_key(triple), "nm", "llvm-readobj"
            )
            self.assertEqual(result["nota_first"], "T")
            self.assertEqual(result["nota_data"], "D")


if __name__ == "__main__":
    unittest.main()
