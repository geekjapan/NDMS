# SPDX-License-Identifier: AGPL-3.0-only

import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from inventory import collect, collect_notices, release_version, sha256, supplement_notices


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

            manifest.write_text('[workspace.package]\nversion = "2.3.4-beta.1"\n', encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "Expected a three-part numeric release version"):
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
        self.store = root / "store"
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
