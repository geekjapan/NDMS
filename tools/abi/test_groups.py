# SPDX-License-Identifier: AGPL-3.0-only

import json
import platform
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import contract
import groups


class GroupTests(unittest.TestCase):
    def test_transparent_editor_checks_require_real_windows(self):
        with self.assertRaisesRegex(ValueError, "choose either"):
            groups.collect(None, None, None, None, [], no_editor_windows=True, transparent_editors=True)

    def test_transparent_editors_reject_mismatched_workers_and_libraries(self):
        with tempfile.TemporaryDirectory() as tmp:
            old = Path(tmp) / "old"
            current = Path(tmp) / "current"
            old.write_bytes(b"previous")
            current.write_bytes(b"binary\0NDMS_ABI_TRANSPARENT_EDITORS\0")
            with self.assertRaisesRegex(ValueError, "no transparent editor support in old"):
                groups.require_transparent_editors(old, {})
            for key in ("NDMS_TEST_HOSTED_WORKER", "NDMS_TEST_MANAGED_STOCK_EDITOR",
                        "NDMS_TEST_VST3_GUI_WORKER", "NDMS_P29_STOCK_HOST"):
                with self.assertRaisesRegex(ValueError, "no transparent editor support in old"):
                    groups.require_transparent_editors(current, {key: str(old)})
                groups.require_transparent_editors(current, {key: str(current)})

    def test_no_editor_windows_refuses_the_rack_probe_before_launch(self):
        with self.assertRaisesRegex(ValueError, "requires visible editor windows"):
            groups.collect(None, None, None, None, ["hosted_rack_editor"], no_editor_windows=True)

    def test_parses_calls_unsupported_and_complete_layout(self):
        receipt = groups.parse_receipts(
            "call nota_create\nunsupported nota_later\n"
            "layout NotaItem 8 4 id=0 value=4\n",
            "c",
        )
        self.assertEqual(
            receipt,
            (
                {"nota_create"},
                {"nota_later"},
                {"NotaItem": {"size": 8, "align": 4, "fields": {"id": 0, "value": 4}}},
            ),
        )

    def test_empty_duplicate_or_invalid_logs_cannot_be_evidence(self):
        for output in (
            "",
            "nothing ran",
            "call create",
            "call nota_create\nunsupported nota_create",
            "call nota_create\nlayout NotaItem 8 4 id=0 id=4",
        ):
            with self.subTest(output=output), self.assertRaises(ValueError):
                groups.parse_receipts(output, "c")
        with self.assertRaisesRegex(ValueError, "unexpected dotnet"):
            groups.parse_receipts(
                "call nota_create\nlayout NotaItem 8 4 id=0", "dotnet"
            )

    def test_conflicting_client_outcomes_cannot_be_merged(self):
        symbols = {"nota_later": "unsupported"}
        with self.assertRaisesRegex(ValueError, "conflicting receipts"):
            groups.merge_receipts(
                symbols, {}, {}, "dotnet", ({"nota_later"}, set(), {})
            )

    def test_claims_must_have_receipts_exports_and_matching_layouts(self):
        functions = {"nota_create": {}, "nota_silent": {}}
        clients = {"c": {"nota_create"}}
        symbols = {"nota_create": "pass", "nota_silent": "unsupported"}
        layout = {"size": 8, "align": 4, "fields": {"id": 0, "value": 4}}
        matching = {"NotaItem": layout | {"field_types": {"id": "int", "value": "int"}}}
        groups.validate_receipts(
            symbols,
            clients,
            {"NotaItem": layout},
            functions,
            matching,
            {"nota_create": "T"},
        )
        with self.assertRaisesRegex(ValueError, "no function export"):
            groups.validate_receipts(
                symbols, clients, {}, functions, matching, {"nota_create": "D"}
            )
        with self.assertRaisesRegex(ValueError, "do not match"):
            groups.validate_receipts(
                symbols, {}, {}, functions, matching, {"nota_create": "T"}
            )
        with self.assertRaisesRegex(ValueError, "undeclared"):
            groups.validate_receipts(
                symbols | {"nota_unknown": "unsupported"},
                clients,
                {},
                functions,
                matching,
                {"nota_create": "T"},
            )
        with self.assertRaisesRegex(ValueError, "differs from the pinned"):
            groups.validate_receipts(
                symbols,
                clients,
                {"NotaItem": layout | {"fields": {"id": 0}}},
                functions,
                matching,
                {"nota_create": "T"},
            )

    @unittest.skipUnless(
        platform.system() == "Darwin"
        and platform.machine() == "arm64"
        and shutil.which("clang")
        and shutil.which("nm"),
        "requires native macOS arm64 clang and nm",
    )
    def test_collect_compiles_and_runs_real_c_probe_and_validates_base(self):
        header = "int nota_probe(void);"
        main = """#include "nota/nota_engine.h"
#include <assert.h>
#include <stdio.h>

int main(int argc, char **argv) {
    assert(argc == 2 && argv[1][0] == '/');
    assert(nota_probe() == 42);
    puts("call nota_probe");
    return 0;
}
"""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            library = root / "libnota_engine.dylib"
            source = root / "library.c"
            source.write_text("int nota_probe(void) { return 42; }\n", encoding="utf-8")
            contract.run(
                "clang",
                "-dynamiclib",
                source,
                "-Wl,-install_name,@rpath/libnota_engine.dylib",
                "-o",
                library,
            )
            selected = root / "probe-files" / "fixture"
            selected.mkdir(parents=True)
            (selected / "probe.c").write_text(main, encoding="utf-8")
            target = contract.run("clang", "-dumpmachine").strip()
            base = root / "base.json"
            original = {
                "target": target,
                "original_commit": contract.PIN,
                "library_sha256": contract.sha256(library),
                "clients": {"c": ["nota_probe"]},
                "symbols": {"nota_probe": "pass"},
            }
            base.write_text(json.dumps(original), encoding="utf-8")
            output = root / "proof"
            output.mkdir()
            with (
                patch.object(groups, "GROUPS", selected.parent),
                patch.object(contract, "pinned_header", return_value=header),
                patch.object(contract, "FUNCTION_COUNT", 1),
                patch.object(contract, "LAYOUT_COUNT", 0),
            ):
                receipt = groups.collect(root, library, None, output, ["fixture"], base)
                data = json.loads(receipt.read_text())
                self.assertEqual(data["clients"], {"c": ["nota_probe"]})
                self.assertEqual(data["symbols"], {"nota_probe": "pass"})
                self.assertEqual(data["base_receipt"]["sha256"], contract.sha256(base))
                invalid = root / "invalid"
                invalid.mkdir()
                base.write_text(
                    json.dumps(original | {"target": "arm64-apple-darwin0"})
                )
                with self.assertRaisesRegex(ValueError, "exact compiler target"):
                    groups.collect(root, library, None, invalid, ["fixture"], base)
                self.assertFalse((invalid / "tested.json").exists())
                forged = root / "forged"
                forged.mkdir()
                (selected / "probe.c").write_text(
                    main.replace("call nota_probe", "call nota_not_imported"),
                    encoding="utf-8",
                )
                with self.assertRaisesRegex(ValueError, "never imported"):
                    groups.collect(root, library, None, forged, ["fixture"])
                self.assertFalse((forged / "tested.json").exists())
                failed = root / "failed"
                failed.mkdir()
                (selected / "probe.c").write_text(
                    main.replace("return 0;", "return 11;"),
                    encoding="utf-8",
                )
                with self.assertRaisesRegex(ValueError, "probe exited 11"):
                    groups.collect(root, library, None, failed, ["fixture"])
                self.assertFalse((failed / "tested.json").exists())


if __name__ == "__main__":
    unittest.main()
