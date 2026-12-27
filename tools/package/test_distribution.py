# SPDX-License-Identifier: AGPL-3.0-only

import contextlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from check_distribution import main
from inventory import sha256
from native import text as native_text
from package import MANIFEST, TARGETS, file_inventory, file_names, layout, stage_package


class DistributionTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.repo = self.root / "repo"
        self.target = "x86_64-unknown-linux-gnu"
        self.kind, arch = TARGETS[self.target]
        self.stage = self.root / "NDMS.AppDir"
        _, self.resources = layout(self.stage, self.kind)
        self.manifest = self.resources / MANIFEST
        self.native = {"architecture": arch, "linked_libraries": ["libc.so.6"]}

        self.write("Cargo.toml", b'[workspace.package]\nversion = "1.2.3"\n')
        for name in ("cli", "desktop", "plugin-host", "script-host"):
            self.write(f"apps/{name}/Cargo.toml", b"[package]\nversion.workspace = true\n")
        for name in ("LICENSE", "AUTHORS", "Cargo.lock", "packaging/linux/AppRun",
                     "packaging/linux/io.github.geekjapan.ndms.desktop", "packaging/linux/ndms.png",
                     "crates/clip/vendor/README.md", "crates/clip/vendor/signalsmith-linear/LICENSE.txt",
                     "crates/clip/vendor/signalsmith-stretch/LICENSE.txt", "crates/mcp/resources/skills/NOTICE.md",
                     "crates/mcp/resources/skills/CC-BY-4.0.txt"):
            self.write(name, name.encode())
        self.write("packaging/cargo-notices/index.json", b"[]")
        self.write("crates/mcp/src/tools/skills/catalog.rs", b'[skill!("genre/example"), skill!("genre/missing")]')
        self.write("crates/mcp/resources/skills/genre/example.md", b"Bundled documentation fixture.")
        self.write("crates/mcp/resources/skills/genre/missing.md", b"Documentation absent from this binary.")
        self.write("crates/mcp/resources/skills/aliases.json", b'{"fixture":true}')

        def git(*args):
            subprocess.run(
                ["git", "-c", "core.hooksPath=/dev/null", *args], cwd=self.repo,
                check=True, stdout=subprocess.PIPE,
            )

        git("init", "-q", "--template=")
        git("add", ".")
        git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "Fixture")
        dep = self.root / "dep"
        (dep / "fonts").mkdir(parents=True)
        (dep / "fonts/test.ttf").write_bytes(b"Bundled font fixture")
        (dep / "LICENSE").write_text("Font license fixture")

        def cargo_text(*args, **kwargs):
            if args[0] != "cargo":
                return native_text(*args, **kwargs)
            if args[1] == "tree":
                return "fonts v1.0.0\nmissing v1.0.0"
            return json.dumps({"packages": [
                {"name": "fonts", "version": "1.0.0", "source": "registry+fixture",
                 "license": "OFL-1.1", "repository": None, "manifest_path": str(dep / "Cargo.toml")},
                {"name": "missing", "version": "1.0.0", "source": "registry+fixture",
                 "license": "MIT", "repository": None, "manifest_path": str(self.root / "missing" / "Cargo.toml")},
            ]})

        self.start_patch("inventory.text", side_effect=cargo_text)
        self.start_patch("package.inspect", return_value=self.native)
        self.start_patch("package.ROOT", self.repo)
        self.start_patch("package.CONFIG", self.repo / "packaging")
        binaries = self.root / "binaries"
        binaries.mkdir()
        for name in file_names(self.kind):
            (binaries / name).write_bytes(b"synthetic executable")
        (binaries / "ndms-desktop").write_bytes(
            b'synthetic executable | Bundled font fixture | Bundled documentation fixture. | {"fixture":true}'
        )
        stage_package(self.target, binaries, self.stage)

    def write(self, name, data):
        path = self.repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)

    def start_patch(self, *args, **kwargs):
        override = patch(*args, **kwargs)
        override.start()
        self.addCleanup(override.stop)

    def check(self, digest=None):
        stdout, stderr = io.StringIO(), io.StringIO()
        with patch.object(sys, "argv", [
            "check_distribution.py", self.target, str(self.stage),
            digest or sha256(self.manifest), str(self.repo),
        ]), contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            code = main()
        return code, stdout.getvalue(), stderr.getvalue()

    def test_reports_embedded_bytes_missing_evidence_and_local_update_target(self):
        code, stdout, stderr = self.check()
        self.assertEqual((code, stderr), (2, ""))
        report = json.loads(stdout)
        self.assertEqual(report["status"], "UNRESOLVED")
        self.assertEqual(report["manifest_sha256"], sha256(self.manifest))
        self.assertEqual(report["verified"]["cargo_dependencies"], 2)
        self.assertEqual(report["verified"]["font_assets_in_desktop"], ["fonts 1.0.0: fonts/test.ttf"])
        self.assertEqual(report["verified"]["bundled_skill_assets_in_desktop"], 2)
        self.assertEqual(report["verified"]["local_update_target"], {
            "namespace": "io.github.geekjapan.ndms", "target": self.target,
        })
        self.assertEqual(report["unresolved"]["cargo_notices_missing"], ["missing 1.0.0"])
        self.assertEqual(report["unresolved"]["bundled_skill_assets_absent_from_desktop"], ["genre/missing.md"])
        self.assertIn("published_update_destination", report["unresolved"]["distribution_evidence_missing"])

    def test_rejects_notice_with_recomputed_manifest_checksums(self):
        notice = self.resources / "notices/fonts-1.0.0/LICENSE"
        notice.write_text("Replaced license fixture")
        document = json.loads(self.manifest.read_bytes())
        document["files"] = file_inventory(self.stage, self.manifest)
        self.manifest.write_text(json.dumps(document))
        code, stdout, stderr = self.check()
        self.assertEqual((code, stdout), (1, ""))
        self.assertIn("Missing or changed notice: notices/fonts-1.0.0/LICENSE", stderr)

    def test_rejects_untrusted_manifest_digest_and_inconsistent_checkout(self):
        code, stdout, stderr = self.check("0" * 64)
        self.assertEqual((code, stdout), (1, ""))
        self.assertIn("manifest checksum differs", stderr)
        document = json.loads(self.manifest.read_bytes())
        document["source"]["checkout_commit"] = "0" * 40
        self.manifest.write_text(json.dumps(document))
        code, stdout, stderr = self.check()
        self.assertEqual((code, stdout), (1, ""))
        self.assertIn("Package source inventory differs from checkout: checkout_commit", stderr)


if __name__ == "__main__":
    unittest.main()
