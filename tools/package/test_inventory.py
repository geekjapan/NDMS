# SPDX-License-Identifier: AGPL-3.0-only

import json
import shutil
from pathlib import Path
import tempfile
import tomllib
import unittest
from unittest.mock import patch

from inventory import (
    BUNDLED, REGISTER, check_register, collect, collect_notices, dependency_files, release_version, sha256,
    supplement_notices,
)


class ReleaseVersionTest(unittest.TestCase):
    def test_workspace_version_is_used_and_invalid_versions_are_rejected(self):
        with tempfile.TemporaryDirectory() as scratch:
            repo = Path(scratch)
            manifest = repo / "Cargo.toml"
            for app in ("cli", "desktop", "plugin-host", "script-host"):
                path = repo / "apps" / app / "Cargo.toml"
                path.parent.mkdir(parents=True)
                path.write_text("[package]\nversion.workspace = true\n", encoding="utf-8")

            manifest.write_text('[workspace.package]\nversion = "2.3.4"\n', encoding="utf-8")
            self.assertEqual(release_version(repo), "2.3.4")

            for version in ("2.3.4-beta.1", "02.3.4", "1.02.3", "1.0.00", "1.0.２"):
                manifest.write_text(f'[workspace.package]\nversion = "{version}"\n', encoding="utf-8")
                with self.subTest(version=version), self.assertRaisesRegex(ValueError, "three-part numeric"):
                    release_version(repo)

            manifest.write_text('[workspace.package]\nversion = "2.3.4"\n', encoding="utf-8")
            (repo / "apps/cli/Cargo.toml").write_text('[package]\nversion = "1.0.0"\n', encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "cli must inherit the workspace version"):
                release_version(repo)


class LocalDependencyTest(unittest.TestCase):
    def test_native_font_and_skill_notices_are_part_of_the_package(self):
        root = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory() as out:
            files = collect_notices(root, Path(out))
            self.assertEqual(len(files["vendored_native_notices"]), 3)
            self.assertEqual(files["bundled_font_notices"], ["notices/geist/OFL.txt"])
            self.assertEqual(sha256(Path(out) / "notices/geist/OFL.txt"),
                             sha256(root / "apps/desktop/fonts/OFL.txt"))
            self.assertEqual(files["bundled_desktop_fonts"], {
                "apps/desktop/fonts/Geist-Medium.ttf": "0090e004725f6f64b841715b4167920580f883fcf9b67fc6d744089103fec101",
                "apps/desktop/fonts/Geist-Regular.ttf": "5c8968eafb98a4c4f47033daf29e38e284a6f2a82eb017d171ab040fe7c4b615",
                "apps/desktop/fonts/GeistMono-Regular.ttf": "42d8ad2e610238e64e8abfcde3037c63f7850a73928742b7ab7229d897bcb155",
                "apps/desktop/fonts/GeistMono-SemiBold.ttf": "8b6e127117b03046495b40d4227de66bf5f81f7fe2f4546ee578e89738052314",
            })
            self.assertEqual(
                files["bundled_skill_notices"],
                ["notices/skills/NOTICE.md", "notices/skills/CC-BY-4.0.txt"],
            )
            for path in files["bundled_skill_notices"]:
                original = root / "crates/mcp/resources/skills" / Path(path).name
                self.assertEqual(sha256(Path(out) / path), sha256(original))

    def test_help_register_lists_the_notices_of_this_checkout(self):
        root = Path(__file__).resolve().parents[2]
        target = "x86_64-unknown-linux-gnu"
        with tempfile.TemporaryDirectory() as out:
            resources = Path(out)
            dependencies = collect(root, target, resources)
            check_register(root, target, resources, dependencies, collect_notices(root, resources))
        register = json.loads((root / REGISTER).read_bytes())
        self.assertGreater(len(dependencies), 300)
        self.assertEqual([row["name"] for row in register["components"] if "version" not in row],
                         [name for name, _, _ in BUNDLED])
        for row in register["components"]:
            self.assertTrue(row["license"] and row["notices"], row["name"])
            self.assertTrue(all(register["texts"][key] for _, key in row["notices"]), row["name"])

    def test_cross_target_keeps_only_resolved_host_build_dependencies(self):
        root = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory() as out:
            crate = Path(out) / "host-tool"
            crate.mkdir()
            (crate / "LICENSE").write_text("test notice")
            tool = {
                "name": "host-tool", "version": "1.0.0", "source": "registry",
                "license": "MIT", "license_file": None, "repository": None,
                "manifest_path": str(crate / "Cargo.toml"),
            }
            empty = json.dumps({"packages": []})
            tree = "host-tool v1.0.0"
            all_packages = json.dumps({"packages": [tool, {**tool, "name": "other-platform"}]})
            with patch("inventory.text", side_effect=[empty, tree, all_packages]):
                [record] = collect(root, "aarch64-pc-windows-msvc", Path(out))
                self.assertEqual(record["name"], "host-tool")
            with patch("inventory.text", side_effect=[empty, tree, empty]):
                with self.assertRaisesRegex(ValueError, "Missing Cargo package metadata"):
                    collect(root, "aarch64-pc-windows-msvc", Path(out))

    def test_declared_license_text_is_pinned_and_distinct_from_upstream_notices(self):
        root = Path(__file__).resolve().parents[2]
        lock = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf-8"))
        missing = {
            "block": "MIT", "malloc_buf": "MIT", "hexf-parse": "CC0-1.0",
            **{name: "MIT OR Apache-2.0" for name in
               ("gpu-alloc", "gpu-alloc-types", "gpu-descriptor", "gpu-descriptor-types")},
        }
        with tempfile.TemporaryDirectory() as out:
            repo = Path(out) / "repo"
            store = repo / "packaging/cargo-notices"
            shutil.copytree(root / "packaging/cargo-notices", store)
            shutil.copyfile(root / "Cargo.lock", repo / "Cargo.lock")
            packages = [
                {**p, "license": missing[p["name"]], "repository": None, "authors": ["Author <test@example.org>"],
                 "manifest_path": str(Path(out) / p["name"] / "Cargo.toml")}
                for p in lock["package"] if p["name"] in missing
            ]

            def inventory():
                metadata = json.dumps({"packages": packages})
                tree = "\n".join(f"{p['name']} v{p['version']}" for p in packages)
                with patch("inventory.text", side_effect=[metadata, tree]):
                    return collect(repo, "x86_64-unknown-linux-gnu", Path(out))

            records = inventory()
            self.assertEqual({r["name"] for r in records}, set(missing))
            for record in records:
                self.assertNotIn("upstream_notice_source", record)
                self.assertEqual(record["declared_license_source"]["authors"], ["Author"])
                self.assertIn("REVIEW", record["notice_review"])
                [notice] = record["notices"]
                text = (Path(out) / notice).read_text(encoding="utf-8")
                self.assertIn(missing[record["name"]].split(" OR ")[-1], notice)
                self.assertIn({"MIT": "Permission is hereby granted", "Apache-2.0": "Grant of Patent License",
                               "CC0-1.0": "CC0 1.0 Universal"}[record["declared_license_source"]["text"]], text)
            packages[0]["license"] = "different"
            lock_path = repo / "Cargo.lock"
            lock_path.write_text(lock_path.read_text().replace(packages[1]["checksum"], "0" * 64))
            self.assertFalse(any(r["notices"] for r in inventory()[:2]))
            (store / "declared/LICENSE-CC0-1.0.txt").write_text("changed")
            with self.assertRaisesRegex(ValueError, "Invalid declared license"):
                inventory()

    def test_gpu_credits_keep_the_full_license_alongside_the_upstream_notice(self):
        root = Path(__file__).resolve().parents[2]
        revision = "61020bdcb4eb04fca6bbf748aeb9570e859236e0"
        with tempfile.TemporaryDirectory() as out:
            crate = Path(out) / "crate"
            crate.mkdir()
            (crate / ".cargo_vcs_info.json").write_text(json.dumps({
                "git": {"sha1": revision}, "path_in_vcs": "gpu-alloc",
            }))
            package = {
                "name": "gpu-alloc", "version": "0.6.2", "license": "MIT OR Apache-2.0",
                "authors": ["Zakarum"], "repository": "https://github.com/zakarumych/gpu-alloc",
                "source": "registry+https://github.com/rust-lang/crates.io-index",
                "manifest_path": str(crate / "Cargo.toml"),
            }
            with patch("inventory.text", side_effect=[json.dumps({"packages": [package]}), "gpu-alloc v0.6.2"]):
                [record] = collect(root, "x86_64-unknown-linux-gnu", Path(out))
            self.assertEqual(record["upstream_notice_source"]["commit"], revision)
            texts = {Path(p).name: (Path(out) / p).read_text(encoding="utf-8") for p in record["notices"]}
            self.assertIn("The gpu-alloc Project Developers", texts["COPYING"])
            self.assertIn("Copyright", texts["MIT"])
            self.assertIn("Copyright", texts["APACHE"])
            self.assertIn("Grant of Patent License", texts["LICENSE-Apache-2.0.txt"])

    def test_only_the_pinned_local_dispatch_uses_the_ndms_notice(self):
        root = Path(__file__).resolve().parents[2]
        manifest = "crates/dispatch-main/Cargo.toml"
        package = {
            "name": "dispatch", "version": "0.2.0+ndms.1", "source": None,
            "license": "AGPL-3.0-only", "repository": None, "manifest_path": str(root / manifest),
        }
        with tempfile.TemporaryDirectory() as out:
            def inventory():
                metadata = json.dumps({"packages": [package]})
                with patch("inventory.text", side_effect=[metadata, f"dispatch v{package['version']}"]):
                    [record] = collect(root, "aarch64-apple-darwin", Path(out))
                    return record

            local = inventory()
            self.assertEqual(local["local_manifest"], manifest)
            [copied] = local["notices"]
            self.assertEqual(sha256(Path(out) / copied), sha256((root / manifest).with_name("NOTICE")))
            package["manifest_path"] = str(Path(out) / "other/Cargo.toml")
            with self.assertRaisesRegex(ValueError, "Unexpected local dispatch"):
                inventory()
            package.update(version="0.2.0", source="registry+https://github.com/rust-lang/crates.io-index")
            external = inventory()
            self.assertNotIn("local_manifest", external)
            self.assertEqual(external["notices"], [])
            self.assertEqual(external["notice_review"], "NO NOTICE FILE IN CARGO SOURCE")

    def test_cargo_declared_license_can_have_an_unconventional_filename(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            crate = root / "crate"
            crate.mkdir()
            (crate / "copying.rs").write_text("Declared license fixture")
            (crate / "license.rs").write_text("pub fn run() {}")
            package = {
                "name": "fixture", "version": "1.0.0", "license": None, "repository": None,
                "source": "registry+fixture", "manifest_path": str(crate / "Cargo.toml"),
                "license_file": "copying.rs",
            }
            inferred_rust_sources = set()
            record = dependency_files(package, root / "resources", inferred_rust_sources=inferred_rust_sources)
            self.assertIn("notices/fixture-1.0.0/copying.rs", record["notices"])
            self.assertEqual(inferred_rust_sources, {"notices/fixture-1.0.0/license.rs"})

    def test_windows_arm_host_carries_upstream_licenses(self):
        root = Path(__file__).resolve().parents[2]
        name = "plughost-formats-winarm"
        crate = root / "crates/vendor" / name
        package = {
            "name": name,
            "version": "0.6.2",
            "source": None,
            "license": "MIT OR Apache-2.0",
            "repository": "https://github.com/emulette/plughost",
            "manifest_path": str(crate / "Cargo.toml"),
        }
        metadata = json.dumps({"packages": [package]})
        with tempfile.TemporaryDirectory() as out, patch(
            "inventory.text", side_effect=[metadata, f"{name} v0.6.2"]
        ):
            [record] = collect(root, "aarch64-pc-windows-msvc", Path(out))
            copied = {Path(p).name: sha256(Path(out) / p) for p in record["notices"]}
            self.assertEqual(copied, {
                file: sha256(crate / file) for file in ("LICENSE-APACHE", "LICENSE-MIT")
            })


class SupplementNoticesTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        root = Path(scratch.name)
        self.repo = root
        self.store = root / "packaging/cargo-notices"
        self.resources = root / "resources"
        crate = root / "crate"
        crate.mkdir()
        self.vcs_path = crate / ".cargo_vcs_info.json"
        self.revision = "a" * 40
        self.vcs_path.write_text(json.dumps({"git": {"sha1": self.revision}}))
        self.package = {
            "source": "registry+https://github.com/rust-lang/crates.io-index",
            "repository": "https://github.com/owner/example.git",
            "manifest_path": str(crate / "Cargo.toml"),
        }
        self.notice = self.store / "owner/example" / self.revision / "LICENSES/MIT.txt"
        self.notice.parent.mkdir(parents=True)
        self.notice.write_text("License fixture")
        self.group = {
            "repository": "owner/example",
            "commit": self.revision,
            "files": {"LICENSES/MIT.txt": sha256(self.notice)},
        }

    def copy(self):
        return supplement_notices(
            self.package, self.group, {"manifest": "example/Cargo.toml"}, self.store, self.resources,
        )

    def test_copies_exact_notice_with_source(self):
        result = self.copy()
        self.assertEqual((self.resources / result["notices"][0]).read_bytes(), self.notice.read_bytes())
        self.assertEqual(result["upstream_notice_source"]["commit"], self.revision)

    def test_pinned_notice_replaces_name_matched_source_file(self):
        self.vcs_path.write_text(json.dumps({
            "git": {"sha1": self.revision}, "path_in_vcs": "example",
        }))
        (self.vcs_path.parent / "copying.rs").write_text("pub trait Copying {}")
        self.package.update(name="fixture", version="1.0.0", license="MIT")
        self.group["packages"] = [
            {"manifest": "example/Cargo.toml", "name": "fixture", "version": "1.0.0"},
        ]
        (self.store / "index.json").write_text(json.dumps([self.group]))

        with patch("inventory.text", side_effect=[json.dumps({"packages": [self.package]}), "fixture v1.0.0"]):
            [record] = collect(self.repo, "aarch64-apple-darwin", self.resources)
        [notice] = record["notices"]
        self.assertEqual((self.resources / notice).read_bytes(), b"License fixture")
        self.assertEqual(record["upstream_notice_source"]["cargo_manifest"], "example/Cargo.toml")
        self.assertFalse((self.resources / "notices/fixture-1.0.0/copying.rs").exists())

    def test_skips_mismatched_vcs_path_even_at_exact_revision(self):
        self.vcs_path.write_text(json.dumps({
            "git": {"sha1": self.revision}, "path_in_vcs": "other",
        }))
        self.assertEqual(self.copy(), {})
        self.assertFalse(self.resources.exists())

    def test_skips_mismatched_revision(self):
        self.vcs_path.write_text(json.dumps({"git": {"sha1": "b" * 40}}))
        self.assertEqual(self.copy(), {})
        self.assertFalse(self.resources.exists())

    def test_rejects_changed_notice(self):
        self.notice.write_text("Different fixture")
        with self.assertRaisesRegex(ValueError, "checksum changed"):
            self.copy()
        self.assertFalse(self.resources.exists())


if __name__ == "__main__":
    unittest.main()
