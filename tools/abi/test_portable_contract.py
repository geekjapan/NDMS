# SPDX-License-Identifier: AGPL-3.0-only

import shutil
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import contract
import portable_contract


class PortableContractTests(unittest.TestCase):
    def test_public_contract_rejects_missing_extra_and_drift(self):
        header = """
#include <stdint.h>
typedef int32_t NotaResult;
typedef struct NotaEngine NotaEngine;
typedef struct NotaEvent { uint32_t time; uint64_t duration; } NotaEvent;
void nota_event(const NotaEvent *event);
"""
        with patch.multiple(contract, FUNCTION_COUNT=1, LAYOUT_COUNT=1):
            baseline = contract.clang_contract(header, "clang", portable_contract.BASELINE)

        for triple, kind in (
            ("arm64-apple-darwin", "T"),
            ("x86_64-apple-darwin", "T"),
            ("aarch64-unknown-linux-gnu", "T"),
            ("x86_64-unknown-linux-gnu", "T"),
            ("x86_64-w64-windows-gnu", "PE"),
            ("x86_64-pc-windows-msvc", "PE"),
            ("aarch64-pc-windows-msvc", "PE"),
            ("aarch64-w64-windows-gnu", "PE"),
        ):
            with self.subTest(target=triple):
                system = contract.target_key(triple)[1]
                mac = system == "darwin"
                declared = portable_contract.declare(header, "clang", triple)
                managed = {"nota_event": {"path": "Imports.cs", "line": 1}}
                exports = dict.fromkeys(declared[0], kind)
                good = portable_contract.audit(baseline, declared, managed, exports, system)
                self.assertTrue(good["static_complete"])
                self.assertEqual(good["runtime"], "not_run")
                self.assertEqual(len(good["declarations"]), 10 if mac else 16)
                self.assertEqual(len(good["layouts"]), 2 if mac else 4)

                missing = "ndms_pluginhost_approve_scan_binary"
                extra = "ndms_pluginhost_allow_stock_au"
                if mac:
                    missing, extra = extra, missing
                del exports[missing]
                exports[extra] = kind
                bad = portable_contract.audit(baseline, declared, managed, exports, system)
                self.assertFalse(bad["static_complete"])
                self.assertEqual(bad["problems"]["exports_missing"], [missing])
                self.assertEqual(
                    bad["problems"]["exports_extra"], [extra]
                )

                bad_header = header.replace("uint64_t duration", "uint32_t duration")
                changed = portable_contract.declare(bad_header, "clang", triple)
                bad = portable_contract.audit(
                    baseline, changed, managed, good["exports"], system
                )
                self.assertFalse(bad["static_complete"])
                self.assertEqual(bad["problems"]["layouts_mismatch"], ["NotaEvent"])

        triple = "aarch64-unknown-linux-gnu"
        declared = portable_contract.declare(header, "clang", triple)
        exports = dict.fromkeys(declared[0], "T")
        with tempfile.TemporaryDirectory() as directory:
            include = Path(directory)
            shutil.copytree(portable_contract.INCLUDE / "ndms", include / "ndms")
            scan = include / "ndms/plugin_scan.h"
            scan.write_text(
                scan.read_text()
                .replace("uint8_t digest[32]", "uint8_t digest[31]")
                .replace("const NdmsScanSelection *selection", "NdmsScanSelection *selection"),
                encoding="utf-8",
            )
            with patch.object(portable_contract, "INCLUDE", include):
                changed = portable_contract.declare(header, "clang", triple)
            bad = portable_contract.audit(
                baseline, changed, managed, exports, "linux"
            )
            self.assertFalse(bad["static_complete"])
            self.assertEqual(
                bad["problems"]["declarations_mismatch"],
                ["ndms_pluginhost_approve_scan_binary"],
            )
            self.assertEqual(bad["problems"]["layouts_mismatch"], ["NdmsScanSelection"])


    def test_artifact_headers_reject_executables(self):
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory) / "artifact"
            elf = bytearray(64)
            elf[:6] = b"\x7fELF\x02\x01"
            elf[18] = 183
            elf[16] = 3
            binary.write_bytes(elf)
            contract.machine_header(binary, ("aarch64", "linux"))
            elf[16] = 2
            binary.write_bytes(elf)
            with self.assertRaisesRegex(ValueError, "ELF shared object"):
                contract.machine_header(binary, ("aarch64", "linux"))

            pe = bytearray(90)
            pe[:2] = b"MZ"
            pe[60] = 64
            pe[64:70] = b"PE\x00\x00\x64\x86"
            pe[87] = 0x20
            pe[88:90] = b"\x0b\x02"
            binary.write_bytes(pe)
            contract.machine_header(binary, ("x86_64", "windows"))
            with self.assertRaisesRegex(ValueError, "library machine"):
                contract.machine_header(binary, ("aarch64", "windows"))
            pe[68:70] = (0xAA64).to_bytes(2, "little")
            binary.write_bytes(pe)
            contract.machine_header(binary, ("aarch64", "windows"))
            pe[87] = 0
            binary.write_bytes(pe)
            with self.assertRaisesRegex(ValueError, "PE DLL"):
                contract.machine_header(binary, ("x86_64", "windows"))


if __name__ == "__main__":
    unittest.main()
