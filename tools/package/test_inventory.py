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
    def test_native_and_skill_notices_are_part_of_the_package(self):
        root = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory() as out:
            files = collect_notices(root, Path(out))
            self.assertEqual(len(files["vendored_native_notices"]), 3)
            self.assertEqual(
                files["bundled_skill_notices"],
                ["notices/skills/NOTICE.md", "notices/skills/CC-BY-4.0.txt"],
            )
            for path in files["bundled_skill_notices"]:
                original = root / "crates/mcp/resources/skills" / Path(path).name
                self.assertEqual(sha256(Path(out) / path), sha256(original))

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
