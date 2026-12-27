# SPDX-License-Identifier: AGPL-3.0-only

import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest

import groups
import smoke
import wine_report as wine


class WineReportTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.run = Path(scratch.name).resolve()
        self.digest = "a" * 64

    def test_failed_probe_rejects_batch_even_with_other_side_success(self):
        statuses = self.run / "status.tsv"
        rows = {("runtime", "c"): None, ("runtime", "dotnet"): None}
        statuses.write_text("runtime\tc\t133\nruntime\tdotnet\t0\n")
        with self.assertRaisesRegex(ValueError, "runtime/c=133"):
            wine.statuses(statuses, rows)
        statuses.write_text("runtime\tdotnet\t0\n")
        with self.assertRaisesRegex(ValueError, "missing: runtime/c"):
            wine.statuses(statuses, rows)
        statuses.write_text("runtime\tc\t0\nruntime\tdotnet\t0\nruntime\tdotnet\t0\n")
        with self.assertRaisesRegex(ValueError, "duplicate status"):
            wine.statuses(statuses, rows)

    def test_cli_fails_without_publishing_success_for_an_incomplete_batch(self):
        (self.run / "status.tsv").write_text("runtime\tc\t133\nruntime\tdotnet\t133\n")
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = wine.main([
                "--source", str(self.run),
                "--run", str(self.run),
                "--run-sha256", self.digest,
                "--library-sha256", self.digest,
            ])
        self.assertEqual(code, 1)
        self.assertEqual(out.getvalue(), "")
        self.assertIn("runtime/c=133", err.getvalue())

    def test_seal_rejects_receipt_from_another_run(self):
        receipt = self.run / "probe.out"
        receipt.write_text("call nota_engine_create\n")
        manifest = self.run / "run.sha256"
        original = f"{smoke.sha256(receipt)}  probe.out\n"
        manifest.write_text(original)
        entries = wine.checksums(manifest, {"probe.out"})
        wine.verify_bundle(self.run, entries)
        receipt.write_text("call nota_engine_destroy\n")
        with self.assertRaisesRegex(ValueError, "differs from sealed batch"):
            wine.verify_bundle(self.run, entries)
        manifest.write_text(original * 2)
        with self.assertRaisesRegex(ValueError, "duplicate checksum"):
            wine.checksums(manifest, {"probe.out"})

    def test_loader_rejects_same_name_loaded_outside_staged_directory(self):
        trace = self.run / "core.c.err"
        prefix = '0160:trace:loaddll:build_module Loaded L"'
        smoke_path = r"C:\\ndms\\bin\\smoke.exe"
        library_path = r"C:\\ndms\\bin\\nota_engine.dll"
        good = f'{prefix}{smoke_path}" at 0000000140000000: native\n'
        good += f'{prefix}{library_path}" at 00006FFFF2A00000: native\n'
        trace.write_text(good)
        with self.assertRaisesRegex(ValueError, "C main completion"):
            wine.verify_loader(trace, "core", "c", "smoke.exe")
        good += "probe main returned 0\n"
        trace.write_text(good)
        self.assertEqual(
            wine.verify_loader(trace, "core", "c", "smoke.exe"),
            [r"c:\ndms\bin\nota_engine.dll", r"c:\ndms\bin\smoke.exe"],
        )
        trace.write_text(good + f'{prefix}Z:\\\\foreign\\\\nota_engine.dll" at 00006FFFF2A00000: native\n')
        with self.assertRaisesRegex(ValueError, "unexpected Wine loader paths"):
            wine.verify_loader(trace, "core", "c", "smoke.exe")

    def test_managed_source_and_staged_engine_match_manifest(self):
        source = groups.HERE / "Client.cs"
        rows = {("core", "dotnet"): source}
        files = {name: "b" * 64 for name in wine.portable.MANAGED_FILES}
        manifest = {
            "original_commit": wine.contract.PIN,
            "original_managed_sha256": files["Nota.Engine.dll"],
            "project_sha256": smoke.sha256(groups.HERE / "Client.csproj"),
            "groups": {"core": {"source_sha256": smoke.sha256(source), "files": files}},
        }
        path = self.run / "prepared.json"
        path.write_text(json.dumps(manifest))
        paths = {f"core/{name}": digest for name, digest in files.items()}
        paths["bin/nota_engine.dll"] = self.digest
        paths["core/nota_engine.dll"] = self.digest
        staged = self.run / "managed.sha256"
        staged.write_text("".join(f"{digest}  {name}\n" for name, digest in paths.items()))
        self.assertEqual(wine.managed_manifest(self.run, rows, self.digest), files["Nota.Engine.dll"])
        with self.assertRaisesRegex(ValueError, "staged managed files differ"):
            wine.managed_manifest(self.run, rows, "c" * 64)
        manifest["groups"]["core"]["source_sha256"] = self.digest
        path.write_text(json.dumps(manifest))
        with self.assertRaisesRegex(ValueError, "differs from the managed probe source"):
            wine.managed_manifest(self.run, rows, self.digest)

    def test_c_layout_rejects_incorrect_offset(self):
        layouts = {"NotaTrackInfo": {"size": 36, "align": 4, "fields": {"volume": 24}}}
        _, _, observed = groups.parse_receipts(
            "call nota_engine_get_track_info\nlayout NotaTrackInfo 36 4 volume=28\n", "c",
        )
        with self.assertRaisesRegex(ValueError, "layout receipt differs"):
            groups.validate_receipts({}, {}, observed, {}, layouts, {})


if __name__ == "__main__":
    unittest.main()
