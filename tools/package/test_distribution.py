# SPDX-License-Identifier: AGPL-3.0-only

import contextlib
import io
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

from check_distribution import main
from inventory import REGISTER, build_register, check_register, collect_notices, sha256
from native import text as native_text
from package import MANIFEST, STAGE_NAMES, TARGETS, file_inventory, file_names, layout, stage_package
from source_crates import CRATES_IO

UPSTREAM_COMMIT = "1" * 40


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

        self.write("Cargo.toml", b'[workspace]\nmembers = ["apps/*"]\nresolver = "3"\n'
                   b'[workspace.package]\nversion = "1.2.3"\n')
        lock = ["version = 4"]
        for name in ("cli", "desktop", "plugin-host", "script-host"):
            manifest = f'[package]\nname = "ndms-{name}"\nversion.workspace = true\nedition = "2024"\n'
            locked = f'[[package]]\nname = "ndms-{name}"\nversion = "1.2.3"'
            if name == "desktop":
                manifest += '[dependencies]\nfonts = "=1.0.0"\n[build-dependencies]\nmissing = "=1.0.0"\n'
                locked += '\ndependencies = ["fonts", "missing"]'
            self.write(f"apps/{name}/Cargo.toml", manifest.encode())
            self.write(f"apps/{name}/src/lib.rs", b"")
            lock.append(locked)
        self.cargo_home = self.root / "cargo-home"
        for name, entries in (
            ("fonts", {"LICENSE": b"Font license fixture", "fonts/test.ttf": b"Bundled font fixture"}),
            ("missing", {".cargo_vcs_info.json": json.dumps({
                "git": {"sha1": UPSTREAM_COMMIT}, "path_in_vcs": "",
            }).encode()}),
        ):
            checksum = self.cache_crate(name, entries)
            if name == "missing":
                self.missing_checksum = checksum
            lock.append(f'[[package]]\nname = "{name}"\nversion = "1.0.0"\nsource = "{CRATES_IO}"\n'
                        f'checksum = "{checksum}"')
        self.lock = ("\n\n".join(lock) + "\n").encode()
        self.write("Cargo.lock", self.lock)
        for name in ("LICENSE", "AUTHORS", "packaging/linux/AppRun",
                     "packaging/linux/io.github.geekjapan.ndms.desktop", "packaging/linux/ndms.png",
                     "crates/clip/vendor/README.md", "crates/clip/vendor/signalsmith-linear/LICENSE.txt",
                     "crates/clip/vendor/signalsmith-stretch/LICENSE.txt", "crates/mcp/resources/skills/NOTICE.md",
                     "crates/mcp/resources/skills/CC-BY-4.0.txt", "apps/desktop/fonts/OFL.txt",
                     "apps/desktop/fonts/Geist-Regular.ttf", "apps/desktop/fonts/GeistMono-Regular.ttf",
                     "apps/desktop/fonts/GeistMono-SemiBold.ttf", "apps/desktop/fonts/Geist-Medium.ttf"):
            self.write(name, name.encode())
        self.write("packaging/linux/AppRun", b"#!/bin/sh\nexit 0\n")
        self.write("packaging/cargo-notices/index.json", b"[]")
        self.write("packaging/rust-library/NOTICE.txt", b"Rust library fixture")
        self.write("packaging/macos/Info.plist", plistlib.dumps({
            "CFBundleExecutable": "ndms-desktop",
            "CFBundleIdentifier": "io.github.geekjapan.ndms",
            "CFBundlePackageType": "APPL",
            "NSMicrophoneUsageDescription": "Fixture",
        }))
        self.write("crates/mcp/src/tools/skills/catalog.rs", b'[skill!("genre/example"), skill!("genre/missing")]')
        self.write("crates/mcp/resources/skills/genre/example.md", b"Bundled documentation fixture.\n")
        self.write("crates/mcp/resources/skills/genre/missing.md", b"Documentation absent from this binary.")
        self.write("crates/mcp/resources/skills/aliases.json", b'{"fixture":true}')

        def git(*args):
            subprocess.run(
                ["git", "-c", "core.hooksPath=/dev/null", *args], cwd=self.repo,
                check=True, stdout=subprocess.PIPE,
            )

        dep = self.root / "dep"
        (dep / "fonts").mkdir(parents=True)
        (dep / "fonts/test.ttf").write_bytes(b"Bundled font fixture")
        (dep / "LICENSE").write_text("Font license fixture")

        def cargo_text(*args, **kwargs):
            if args[0] != "cargo" or "--config" in args:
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
        # The fixture describes its crates differently in Cargo metadata and in the archived sources,
        # so only the register test compares them.
        self.start_patch("package.check_register")
        git("init", "-q", "--template=")
        git("add", ".")
        git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "Fixture")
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

    def cache_crate(self, name, entries):
        base = f"{name}-1.0.0"
        crate = self.cargo_home / "registry/cache/index.crates.io-fixture" / f"{base}.crate"
        crate.parent.mkdir(parents=True, exist_ok=True)
        manifest = f'[package]\nname = "{name}"\nversion = "1.0.0"\nedition = "2024"\n'
        if name == "missing":
            manifest += 'repository = "https://github.com/fixture/missing"\n'
        with tarfile.open(crate, "w:gz") as archive:
            for relative, data in {"Cargo.toml": manifest.encode(), "src/lib.rs": b"", **entries}.items():
                item = tarfile.TarInfo(f"{base}/{relative}")
                item.size = len(data)
                archive.addfile(item, io.BytesIO(data))
        return sha256(crate)

    def write(self, name, data):
        path = self.repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)

    def start_patch(self, *args, **kwargs):
        override = patch(*args, **kwargs)
        override.start()
        self.addCleanup(override.stop)

    def check(self, digest=None, *, tag=None, all_targets=False):
        stdout, stderr = io.StringIO(), io.StringIO()
        with patch.object(sys, "argv", [
            "check_distribution.py", self.target, str(self.stage),
            digest or sha256(self.manifest), str(self.repo),
            *(("--check-local", tag) if tag is not None else ()),
            *(("--all-targets",) if all_targets else ()),
        ]), contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            code = main()
        return code, stdout.getvalue(), stderr.getvalue()

    def test_the_macos_bundle_lists_the_languages_ndms_shows(self):
        # Nota.App/MacSystemLanguage.cs 3-11: macOS keeps English for a language that is not listed.
        source = Path(__file__).parents[2] / "packaging/macos/Info.plist"
        plist = plistlib.loads(source.read_bytes())
        self.assertLessEqual({"en", "fr", "ja", "ru"}, set(plist["CFBundleLocalizations"]))

    def test_local_check_rejects_prebuilt_and_incomplete_source_packages(self):
        code, stdout, stderr = self.check(tag="v1.2.3")
        self.assertEqual(code, 1, stderr)
        self.assertIn("binary_build_source", json.loads(stdout)["local_check"]["issues"])
        self.build_source_stage()
        code, stdout, stderr = self.check(tag="v1.2.3")
        self.assertEqual(code, 1, stderr)
        issues = json.loads(stdout)["local_check"]["issues"]
        self.assertNotIn("binary_build_source", issues)
        self.assertIn("cargo_notices_missing", issues)
        self.assertIn("font_candidates_absent_from_desktop", issues)
        self.assertIn("bundled_skill_assets_absent_from_desktop", issues)
        self.assertIn("docs/release-notes/1.2.3.ja.md", issues)

    def prepare_local_release(self):
        notes = {"CHANGELOG.md": b"Change history",
                 "docs/release-notes/1.2.3.en.md": b"English release notes",
                 "docs/release-notes/1.2.3.ja.md": b"Japanese release notes"}
        for name, data in notes.items():
            self.write(name, data)
        self.write("packaging/linux/io.github.geekjapan.ndms.desktop",
                   b"[Desktop Entry]\nType=Application\nName=NDMS\nExec=ndms-desktop\nIcon=ndms\n"
                   b"StartupWMClass=ndms.desktop\nTerminal=false\n")
        checksum = self.cache_crate("missing", {"LICENSE": b"Fixture license"})
        self.lock = self.lock.replace(self.missing_checksum.encode(), checksum.encode())
        self.write("Cargo.lock", self.lock)
        subprocess.run(["git", "add", "."], cwd=self.repo, check=True)
        subprocess.run(["git", "-c", f"core.hooksPath={os.devnull}", "-c", "user.name=Fixture",
                        "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgSign=false",
                        "commit", "-qm", "Complete release"], cwd=self.repo, check=True)
        with (self.root / "binaries/ndms-desktop").open("ab") as desktop:
            desktop.write(b' | '.join([
                *notes.values(), b"Documentation absent from this binary.", b"ndms.desktop",
                b"apps/desktop/fonts/GeistMono-SemiBold.ttf",
                b"https://api.github.com/repos/geekjapan/NDMS/releases/latest",
                b"https://github.com/geekjapan/NDMS/releases/tag/",
            ]))

    def test_local_check_separates_packaged_bytes_from_publication(self):
        self.prepare_local_release()
        self.build_source_stage()
        for invalid in ("1.2.3", "v1.2.4", "v1.2.3-rc"):
            with self.subTest(invalid=invalid):
                self.assertEqual(self.check(tag=invalid)[0], 1)
        code, stdout, stderr = self.check(tag="v1.2.3")
        self.assertEqual(code, 0, stderr)
        report = json.loads(stdout)
        self.assertEqual(report["local_check"]["status"], "PASS")
        hashes = report["local_check"]["release_documents_sha256"]
        self.assertEqual(hashes["docs/release-notes/1.2.3.ja.md"], sha256(self.repo / "docs/release-notes/1.2.3.ja.md"))
        self.assertEqual(report["status"], "UNRESOLVED")
        self.assertIn("published_update_destination", report["unresolved"]["distribution_evidence_missing"])
        self.assertIn("cargo_notices_requiring_review", report["unresolved"])
        self.assertEqual(self.check()[0], 2)

    def test_local_check_detects_missing_embedded_documents_and_update_address(self):
        self.prepare_local_release()
        desktop = self.root / "binaries/ndms-desktop"
        desktop.write_bytes(desktop.read_bytes().replace(b"Japanese release notes", b"")
                            .replace(b"/releases/latest", b"/other"))
        self.build_source_stage()
        code, stdout, stderr = self.check(tag="v1.2.3")
        self.assertEqual(code, 1, stderr)
        issues = json.loads(stdout)["local_check"]["issues"]
        self.assertIn("docs/release-notes/1.2.3.ja.md", issues)
        self.assertIn("update_api", issues)

    def test_cross_target_summary_uses_locked_sources_without_the_cache(self):
        self.prepare_local_release()
        self.build_source_stage()
        with patch.dict(os.environ, {"CARGO_HOME": str(self.root / "unavailable-cache")}):
            code, stdout, stderr = self.check(tag="v1.2.3", all_targets=True)
        self.assertEqual(code, 0, stderr)
        targets = json.loads(stdout)["source_targets"]
        self.assertEqual(set(targets), set(TARGETS))
        for value in targets.values():
            self.assertEqual(value["cargo_dependencies"], 2)
            self.assertEqual(value["cargo_notices_missing"], [])
        self.assertEqual(targets["x86_64-pc-windows-msvc"]["artifact"],
                         "NDMS-1.2.3-x86_64-pc-windows-msvc-Setup.exe")
        self.assertEqual(targets["aarch64-apple-darwin"]["artifact"], "NDMS-1.2.3-aarch64-apple-darwin.dmg")
        self.assertEqual(targets[self.target]["artifact"], "NDMS-1.2.3-x86_64-unknown-linux-gnu.AppImage")

    def test_cross_target_reports_uncovered_notice(self):
        self.build_source_stage()
        code, stdout, stderr = self.check(tag="v1.2.3", all_targets=True)
        self.assertEqual(code, 1, stderr)
        report = json.loads(stdout)
        self.assertIn("source_targets", report["local_check"]["issues"])
        self.assertEqual(report["source_targets"]["aarch64-pc-windows-msvc"]["cargo_notices_missing"],
                         ["missing 1.0.0"])

    def test_uncatalogued_skill_cannot_disappear_from_the_check(self):
        self.write("crates/mcp/resources/skills/plugin/new.md", b"Not listed in the desktop catalog.")
        stage = self.root / "orphan" / self.stage.name
        stage_package(self.target, self.root / "binaries", stage)
        self.stage = stage
        self.manifest = layout(stage, self.kind)[1] / MANIFEST
        code, _, stderr = self.check(tag="v1.2.3")
        self.assertEqual(code, 1)
        self.assertIn("plugin/new.md", stderr)

    def test_a_package_cannot_ship_other_notices_than_help_shows(self):
        register = build_register(self.repo, [self.target])
        self.assertEqual([row["name"] for row in register["components"] if "version" in row], ["fonts", "missing"])

        def package_with(document):
            self.write(REGISTER, json.dumps(document).encode())
            shutil.rmtree(self.stage)
            with patch("package.check_register", check_register):
                stage_package(self.target, self.root / "binaries", self.stage)

        package_with(register)
        for stale in ({**register, "components": register["components"][:-1]},
                      {**register, "texts": dict.fromkeys(register["texts"], "Another license")}):
            with self.assertRaisesRegex(ValueError, "--register"):
                package_with(stale)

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
        self.assertEqual(report["notice_inventory"]["cargo"], [
            {"name": "fonts", "version": "1.0.0", "origin": {"source": "registry+fixture"},
             "review_status": "REQUIRED",
             "notices_sha256": {"notices/fonts-1.0.0/LICENSE": sha256(self.resources / "notices/fonts-1.0.0/LICENSE")}},
            {"name": "missing", "version": "1.0.0", "origin": {"source": "registry+fixture"},
             "review_status": "MISSING", "notices_sha256": {}},
        ])
        self.assertEqual(report["notice_inventory"]["other_sha256"]["notices/geist/OFL.txt"],
                         sha256(self.resources / "notices/geist/OFL.txt"))
        self.assertEqual(report["notice_inventory"]["other_sha256"]["LICENSE"], sha256(self.resources / "LICENSE"))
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
        from native import command
        from source_build import compile_source

        def build(*args, **kwargs):
            if args[:2] != ("cargo", "build"):
                return command(*args, **kwargs)
            # Exercise real Git export and staging, with fixture executables for the foreign target.
            self.assertEqual((kwargs["cwd"] / "Cargo.lock").read_bytes(), self.lock)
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
            patch.dict(os.environ, {"CARGO_HOME": str(self.cargo_home),
                                    "CARGO_TARGET_DIR": str(self.root / "target"), "RUSTC": str(compiler)}),
        ):
            binaries, archive, record = compile_source(self.repo, self.target, work, file_names(self.kind))
        self.stage = self.root / "source-stage" / "NDMS.AppDir"
        _, self.resources = layout(self.stage, self.kind)
        self.manifest = self.resources / MANIFEST
        stage_package(self.target, binaries, self.stage, source_build=(archive, record))

    def test_linux_launch_assets_must_match_source_with_regenerated_manifest(self):
        for from_source in (False, True):
            if from_source:
                self.build_source_stage()
            code, stdout, stderr = self.check()
            self.assertEqual((code, stderr), (2, ""))
            self.assertEqual(json.loads(stdout)["status"], "UNRESOLVED")
            for name in ("AppRun", "io.github.geekjapan.ndms.desktop", "ndms.png", ".DirIcon"):
                with self.subTest(from_source=from_source, asset=name):
                    asset = self.stage / name
                    original = asset.read_bytes()
                    asset.write_bytes(original + b"changed fixture")
                    document = json.loads(self.manifest.read_bytes())
                    document["files"] = file_inventory(self.stage, self.manifest)
                    self.manifest.write_text(json.dumps(document))
                    code, stdout, stderr = self.check()
                    self.assertEqual((code, stdout), (1, ""))
                    self.assertIn(f"Linux launch asset differs from source: {name}", stderr)
                    asset.write_bytes(original)

    def test_linux_legacy_stage_with_dirty_checkout_stays_unresolved(self):
        launcher = b"#!/bin/sh\nexit 1\n"
        self.write("packaging/linux/AppRun", launcher)
        self.stage = self.root / "dirty" / self.stage.name
        _, self.resources = layout(self.stage, self.kind)
        self.manifest = self.resources / MANIFEST
        stage_package(self.target, self.root / "binaries", self.stage)
        self.assertEqual((self.stage / "AppRun").read_bytes(), launcher)
        code, stdout, stderr = self.check()
        self.assertEqual((code, stderr), (2, ""))
        report = json.loads(stdout)
        self.assertEqual(report["status"], "UNRESOLVED")
        self.assertIn("clean_source_checkout", report["unresolved"]["distribution_evidence_missing"])
        self.assertIn("binary_build_source", report["unresolved"]["distribution_evidence_missing"])

    def test_verified_linux_stage_copies_archived_launcher_before_checkout_conversion(self):
        subprocess.run(["git", "config", "--local", "core.autocrlf", "true"], cwd=self.repo, check=True)
        launcher = "packaging/linux/AppRun"
        self.write(launcher, b"#!/bin/sh\r\nexit 0\r\n")
        subprocess.run(["git", "add", "--", launcher], cwd=self.repo, check=True)
        self.build_source_stage()
        self.assertEqual((self.stage / "AppRun").read_bytes(), b"#!/bin/sh\nexit 0\n")
        code, stdout, stderr = self.check()
        self.assertEqual((code, stderr), (2, ""))
        self.assertEqual(json.loads(stdout)["status"], "UNRESOLVED")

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

    def test_archived_cargo_notices_and_vcs_supplement_ignore_ambient_source(self):
        upstream = f"fixture/missing/{UPSTREAM_COMMIT}/LICENSE"
        self.write(f"packaging/cargo-notices/{upstream}", b"Upstream notice")
        self.write("packaging/cargo-notices/index.json", json.dumps([{
            "repository": "fixture/missing", "commit": UPSTREAM_COMMIT,
            "packages": [{"name": "missing", "version": "1.0.0", "manifest": "Cargo.toml"}],
            "files": {"LICENSE": sha256(self.repo / "packaging/cargo-notices" / upstream)},
        }]).encode())
        subprocess.run(["git", "add", "--", "packaging/cargo-notices"], cwd=self.repo, check=True)
        subprocess.run(["git", "-c", f"core.hooksPath={os.devnull}", "-c", "user.name=Fixture",
                        "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgSign=false",
                        "commit", "-qm", "Pinned notice"], cwd=self.repo, check=True)
        ambient_notice = self.root / "dep/LICENSE"
        ambient_notice.write_bytes(b"Registry cache notice differs")
        self.build_source_stage()
        bundled_license = self.resources / "notices/fonts-1.0.0/LICENSE"
        upstream_license = self.resources / "notices/cargo-upstream" / upstream
        self.assertEqual(bundled_license.read_bytes(), b"Font license fixture")
        self.assertEqual(upstream_license.read_bytes(), b"Upstream notice")
        ambient_notice.unlink()
        with patch.dict(os.environ, {"CARGO_HOME": str(self.root / "unavailable-cache")}):
            code, stdout, stderr = self.check()
        self.assertEqual((code, stderr), (2, ""))
        report = json.loads(stdout)
        self.assertEqual(report["verified"]["cargo_dependencies"], 2)
        self.assertEqual(report["unresolved"]["cargo_notices_requiring_review"],
                         ["fonts 1.0.0", "missing 1.0.0"])

    def test_legacy_git_only_archive_uses_checkout_inventory(self):
        from source_build import LEGACY_METHOD, cargo_args
        binaries = self.root / "binaries"
        archive = self.root / "legacy-source.tar.gz"
        with archive.open("wb") as output:
            subprocess.run(["git", "archive", "--format=tar.gz", "HEAD"], cwd=self.repo,
                           stdout=output, check=True)
        with tarfile.open(archive) as source_archive:
            source_files = sum(item.isfile() for item in source_archive)
        record = {
            "method": LEGACY_METHOD, "command": cargo_args(self.target, bundled=False),
            "commit": native_text("git", "rev-parse", "HEAD", cwd=self.repo).strip(),
            "source_files": source_files, "archive_sha256": sha256(archive),
            "rustc": "rustc fixture", "cargo": "cargo fixture",
            "executables": {name: sha256(binaries / name) for name in file_names(self.kind)},
        }
        self.stage = self.root / "legacy-source" / self.stage.name
        _, self.resources = layout(self.stage, self.kind)
        self.manifest = self.resources / MANIFEST
        stage_package(self.target, binaries, self.stage, source_build=(archive, record))
        code, stdout, stderr = self.check()
        self.assertEqual((code, stderr), (2, ""))
        report = json.loads(stdout)
        self.assertEqual(report["source_checkout"]["binary_build_source"]["method"], LEGACY_METHOD)
        self.assertEqual(report["unresolved"]["cargo_notices_missing"], ["missing 1.0.0"])
        self.assertEqual(report["notice_inventory"]["cargo"], [
            {"name": "fonts", "version": "1.0.0", "origin": {"source": "registry+fixture"},
             "review_status": "REQUIRED",
             "notices_sha256": {"notices/fonts-1.0.0/LICENSE": sha256(self.resources / "notices/fonts-1.0.0/LICENSE")}},
            {"name": "missing", "version": "1.0.0", "origin": {"source": "registry+fixture"},
             "review_status": "MISSING", "notices_sha256": {}},
        ])
        self.assertEqual(report["notice_inventory"]["other_sha256"]["notices/geist/OFL.txt"],
                         sha256(self.resources / "notices/geist/OFL.txt"))
        self.assertEqual(report["notice_inventory"]["other_sha256"]["LICENSE"], sha256(self.resources / "LICENSE"))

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
        from source_build import ARCHIVE
        self.build_source_stage()
        archive = self.resources / ARCHIVE
        with tarfile.open(archive, "w:gz") as changed:
            item = tarfile.TarInfo("Cargo.lock")
            item.size = len(self.lock)
            changed.addfile(item, io.BytesIO(self.lock.replace(b"version", b"Version", 1)))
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

    def test_release_notes_are_build_inputs(self):
        self.write("docs/release-notes/1.2.3.ja.md", b"uncommitted desktop text")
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

    def test_empty_files_and_inferred_rust_sources_do_not_count_as_notices(self):
        dep = self.root / "missing"
        (dep / "src").mkdir(parents=True)
        (dep / "src/copying.rs").write_text("pub fn copy() {}")
        (dep / "LICENSE").write_bytes(b" \n\t")
        self.stage = self.root / "invalid-notices" / self.stage.name
        _, self.resources = layout(self.stage, self.kind)
        self.manifest = self.resources / MANIFEST
        stage_package(self.target, self.root / "binaries", self.stage)

        code, stdout, stderr = self.check()
        self.assertEqual((code, stderr), (2, ""))
        unresolved = json.loads(stdout)["unresolved"]
        self.assertEqual(unresolved["cargo_notices_missing"], ["missing 1.0.0"])
        self.assertEqual(unresolved["cargo_notices_requiring_review"], ["fonts 1.0.0"])
        self.assertEqual(unresolved["notice_content_issues"], {
            "notices/missing-1.0.0/LICENSE": "empty_notice",
            "notices/missing-1.0.0/src/copying.rs": "inferred_rust_source",
        })

    def test_reports_unclassified_files_in_every_stage_layout(self):
        for target, added in (
            ("aarch64-apple-darwin", "Contents/Frameworks/extra.dylib"),
            ("x86_64-pc-windows-msvc", "extra.dll"),
            ("x86_64-unknown-linux-gnu", "usr/lib/extra.so"),
        ):
            with self.subTest(target=target):
                self.target = target
                kind, arch = TARGETS[target]
                self.stage = self.root / target / STAGE_NAMES[kind]
                _, self.resources = layout(self.stage, kind)
                self.manifest = self.resources / MANIFEST
                binaries = self.root / ("fixture-" + kind)
                binaries.mkdir()
                for name in file_names(kind):
                    (binaries / name).write_bytes(b"synthetic executable")
                native = {"architecture": arch, "linked_libraries": ["system"],
                          "minimum_macos": "11.0"}
                with patch("package.inspect", return_value=native):
                    stage_package(target, binaries, self.stage)
                    if kind == "macos":
                        signature = self.stage / "Contents/_CodeSignature/CodeResources"
                        signature.parent.mkdir()
                        signature.write_bytes(b"synthetic signature metadata")
                    document = json.loads(self.manifest.read_bytes())
                    document["files"] = file_inventory(self.stage, self.manifest)
                    self.manifest.write_text(json.dumps(document))
                    code, stdout, stderr = self.check()
                    self.assertEqual((code, stderr), (2, ""))
                    self.assertNotIn("unclassified_resources", json.loads(stdout)["unresolved"])

                    extra = self.stage / added
                    extra.parent.mkdir(parents=True, exist_ok=True)
                    extra.write_bytes(b"synthetic library")
                    document["files"] = file_inventory(self.stage, self.manifest)
                    self.manifest.write_text(json.dumps(document))
                    code, stdout, stderr = self.check()
                self.assertEqual((code, stderr), (2, ""))
                self.assertEqual(json.loads(stdout)["unresolved"]["unclassified_resources"], [added])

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
