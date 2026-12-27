# SPDX-License-Identifier: AGPL-3.0-only

import hashlib
import sys
import tempfile
import unittest
from pathlib import Path

import portable_groups


class PortableGroupTests(unittest.TestCase):
    def test_loader_rejects_attempt_without_init_and_wrong_library(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            library = root / "libnota_engine.so"
            library.touch()
            alias = root / "managed" / library.name
            alias.parent.mkdir()
            alias.symlink_to(library)
            other = root / "wrong" / library.name
            other.parent.mkdir()
            other.touch()
            log = root / "loader.err"
            attempt = f"    123:\t  trying file={library}\n"
            log.write_text(attempt)
            with self.assertRaises(ValueError):
                portable_groups.verify_loader(log, library)
            loaded = f"    123:\tcalling init: {alias}\n"
            log.write_text(attempt + loaded)
            self.assertEqual(portable_groups.verify_loader(log, library), [str(alias)])
            log.write_text(loaded + f"    321:\tcalling init: {other}\n")
            with self.assertRaises(ValueError):
                portable_groups.verify_loader(log, library)

    def test_failed_process_preserves_diagnostics_without_accepting_calls(self):
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            program = 'import sys; print("call nota_create"); print("fatal", file=sys.stderr); sys.exit(7)'
            with self.assertRaisesRegex(ValueError, "exited 7"):
                portable_groups.run_group_client(
                    [sys.executable, "-c", program],
                    folder, "dotnet", folder / "libnota_engine.so", {}, 10,
                )
            self.assertEqual((folder / "dotnet.out").read_text(), "call nota_create\n")
            self.assertIn("fatal", (folder / "dotnet.err").read_text())

    def test_validation_does_not_commit_unexported_or_unsupported_calls(self):
        symbols, clients, observed = {}, {}, {}
        exports = {"nota_create": "T"}
        functions = {"nota_create": {}, "nota_later": {}}
        with self.assertRaises(ValueError):
            portable_groups.record_receipts(
                symbols, clients, observed, {"dotnet": ({"nota_later"}, set(), {})},
                functions, {}, exports,
            )
        self.assertEqual((symbols, clients), ({}, {}))
        portable_groups.record_receipts(
            symbols, clients, observed, {"dotnet": ({"nota_create"}, {"nota_later"}, {})},
            functions, {}, exports,
        )
        self.assertEqual(symbols, {"nota_create": "pass", "nota_later": "unsupported"})
        self.assertEqual(clients, {"dotnet": {"nota_create"}})

    def test_prepared_probe_rejects_changed_artifact(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            prepared_bin = root / "prepared" / "group" / "bin"
            prepared_bin.mkdir(parents=True)
            source = root / "Probe.cs"
            source.touch()
            empty_sha = hashlib.sha256(b"").hexdigest()
            for filename in portable_groups.MANAGED_FILES:
                (prepared_bin / filename).touch()
            (prepared_bin / "Probe.dll").write_bytes(b"unexpected")
            manifest = {
                "groups": {"group": {"source_sha256": empty_sha, "files": dict.fromkeys(
                    portable_groups.MANAGED_FILES, empty_sha,
                )}},
                "original_managed_sha256": empty_sha,
            }
            with self.assertRaisesRegex(ValueError, "digest differs: Probe.dll"):
                portable_groups.stage_managed(
                    root / "prepared", manifest, "group", source, root, root / "libnota_engine.so",
                )


if __name__ == "__main__":
    unittest.main()
