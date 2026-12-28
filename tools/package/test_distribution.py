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
from inventory import collect_notices, sha256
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
                     "crates/mcp/resources/skills/CC-BY-4.0.txt", "apps/desktop/fonts/OFL.txt",
                     "apps/desktop/fonts/Geist-Regular.ttf", "apps/desktop/fonts/GeistMono-Regular.ttf",
                     "apps/desktop/fonts/GeistMono-SemiBold.ttf", "apps/desktop/fonts/Geist-Medium.ttf"):
            self.write(name, name.encode())
        self.write("packaging/cargo-notices/index.json", b"[]")
        self.write("crates/mcp/src/tools/skills/catalog.rs", b'[skill!("genre/example"), skill!("genre/missing")]')
        self.write("crates/mcp/resources/skills/genre/example.md", b"Bundled documentation fixture.\n")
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
            b'apps/desktop/fonts/Geist-Medium.ttf | '
            b'apps/desktop/fonts/Geist-Regular.ttf | apps/desktop/fonts/GeistMono-Regular.ttf | '
            b'synthetic executable | Bundled font fixture | Bundled documentation fixture.\n | {"fixture":true}'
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
        self.assertEqual(report["verified"]["font_assets_in_desktop"], [
            "apps/desktop/fonts/Geist-Medium.ttf",
            "apps/desktop/fonts/Geist-Regular.ttf", "apps/desktop/fonts/GeistMono-Regular.ttf",
            "fonts 1.0.0: fonts/test.ttf",
        ])
        self.assertEqual(report["unresolved"]["font_candidates_absent_from_desktop"],
                         ["apps/desktop/fonts/GeistMono-SemiBold.ttf"])
        self.assertEqual(report["verified"]["bundled_skill_assets_in_desktop"], 2)
        self.assertEqual(report["verified"]["local_update_target"], {
            "namespace": "io.github.geekjapan.ndms", "target": self.target,
        })
        self.assertEqual(report["unresolved"]["cargo_notices_missing"], ["missing 1.0.0"])
        self.assertEqual(report["unresolved"]["bundled_skill_assets_absent_from_desktop"], ["genre/missing.md"])
        self.assertIn("published_update_destination", report["unresolved"]["distribution_evidence_missing"])

    def test_legacy_checkout_does_not_need_new_fonts_but_current_inventory_cannot_drop_them(self):
        document = json.loads(self.manifest.read_bytes())
        for name in ("bundled_desktop_fonts", "bundled_font_notices"):
            del document[name]
        self.manifest.write_text(json.dumps(document))
        self.assertEqual(self.check()[0], 1)

        (self.repo / "apps/desktop/fonts").rename(self.root / "held-fonts")
        subprocess.run(["git", "-c", "core.hooksPath=/dev/null", "-c", "user.name=Fixture",
                        "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgSign=false",
                        "commit", "-qam", "Legacy checkout"], cwd=self.repo, check=True)
        self.stage = self.root / "legacy" / "NDMS.AppDir"
        _, self.resources = layout(self.stage, self.kind)
        self.manifest = self.resources / MANIFEST
        with patch("package.collect_notices", side_effect=lambda repo, out:
                   collect_notices(repo, out, include_desktop_fonts=False)):
            stage_package(self.target, self.root / "binaries", self.stage)
        code, stdout, stderr = self.check()
        self.assertEqual((code, stderr), (2, ""))
        self.assertEqual(json.loads(stdout)["verified"]["font_assets_in_desktop"], ["fonts 1.0.0: fonts/test.ttf"])

    def build_source_stage(self):
        import os
        from native import command
        from source_build import compile_source

        def build(*args, **kwargs):
            if args[:2] != ("cargo", "build"):
                return command(*args, **kwargs)
            # Exercise real Git export and staging, with fixture executables for the foreign target.
            self.assertEqual((kwargs["cwd"] / "Cargo.lock").read_bytes(), b"Cargo.lock")
            self.assertFalse((kwargs["cwd"] / "ignored-local-data").exists())
            self.assertIn("--offline", args)
            self.assertIn("--locked", args)
            self.assertEqual(Path(args[-1]), work / "target")
            self.assertEqual(kwargs["env"]["RUSTC"], str(compiler))
            self.assertEqual(kwargs["env"]["CARGO_BUILD_BUILD_DIR"], str(work / "target"))
            binaries = Path(args[-1]) / self.target / "release"
            binaries.mkdir(parents=True)
            for name in file_names(self.kind):
                (binaries / name).write_bytes((self.root / "binaries" / name).read_bytes())

        compiler = Path(sys.executable).absolute()
        def version(tool, *args, **kwargs):
            return "rustc fixture" if tool == str(compiler) else native_text(tool, *args, **kwargs)

        work = self.root / "assembly"
        work.mkdir()
        self.write("ignored-local-data", b"do not distribute")
        with (
            patch("source_build.command", side_effect=build),
            patch("source_build.text", side_effect=version),
            patch.dict(os.environ, {"CARGO_TARGET_DIR": str(self.root / "target"), "RUSTC": str(compiler)}),
        ):
            binaries, archive, record = compile_source(self.repo, self.target, work, file_names(self.kind))
        self.stage = self.root / "source-stage" / "NDMS.AppDir"
        _, self.resources = layout(self.stage, self.kind)
        self.manifest = self.resources / MANIFEST
        stage_package(self.target, binaries, self.stage, source_build=(archive, record))

    def test_archive_and_local_build_are_checked_separately_from_publication(self):
        self.build_source_stage()
        code, stdout, stderr = self.check()
        self.assertEqual((code, stderr), (2, ""))
        report = json.loads(stdout)
        self.assertEqual(report["unresolved"]["distribution_evidence_missing"],
                         ["published_update_destination", "corresponding_source_delivery"])
        self.assertNotIn("unclassified_resources", report["unresolved"])
        build = report["source_checkout"]["binary_build_source"]
        self.assertEqual(build["rustc"], "rustc fixture")
        self.assertGreater(build["source_files"], 10)
        self.assertEqual(set(build["executables"]), set(file_names(self.kind)))
        desktop = layout(self.stage, self.kind)[0] / "ndms-desktop"
        desktop.write_bytes(b"different build")
        document = json.loads(self.manifest.read_bytes())
        document["files"] = file_inventory(self.stage, self.manifest)
        self.manifest.write_text(json.dumps(document))
        code, _, stderr = self.check()
        self.assertEqual(code, 1)
        self.assertIn("differs from the recorded local Cargo build", stderr)

    def test_archived_skills_are_verified_before_checkout_newline_conversion(self):
        subprocess.run(["git", "config", "--local", "core.autocrlf", "true"], cwd=self.repo, check=True)
        path = "crates/mcp/resources/skills/genre/example.md"
        self.write(path, b"Bundled documentation fixture.\r\n")
        subprocess.run(["git", "add", "--", path], cwd=self.repo, check=True)
        self.build_source_stage()
        code, stdout, stderr = self.check()
        self.assertEqual((code, stderr), (2, ""))
        self.assertEqual(json.loads(stdout)["unresolved"]["bundled_skill_assets_absent_from_desktop"],
                         ["genre/missing.md"])

    def test_rejects_archive_of_other_revision_even_with_updated_manifest_hashes(self):
        import tarfile
        from source_build import ARCHIVE
        self.build_source_stage()
        archive = self.resources / ARCHIVE
        with tarfile.open(archive, "w:gz") as changed:
            item = tarfile.TarInfo("Cargo.lock")
            item.size = len(b"Cargo.lock")
            changed.addfile(item, io.BytesIO(b"cargo.lock"))
        document = json.loads(self.manifest.read_bytes())
        document["source"]["binary_build_source"]["archive_sha256"] = sha256(archive)
        document["files"] = file_inventory(self.stage, self.manifest)
        self.manifest.write_text(json.dumps(document))
        code, _, stderr = self.check()
        self.assertEqual(code, 1)
        self.assertIn("Source entry differs from Git: Cargo.lock", stderr)

    def test_dirty_checkout_cannot_claim_a_source_build(self):
        self.write("Cargo.lock", b"working copy changed")
        with self.assertRaisesRegex(ValueError, "Commit local source changes"):
            self.build_source_stage()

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
