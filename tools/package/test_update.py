# SPDX-License-Identifier: AGPL-3.0-only

import json
import sqlite3
import subprocess
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from package import BUNDLE_ID, MANIFEST, file_inventory, file_names, layout, sha256
from update import activate, initialize, rollback, stage, status

TARGET = "x86_64-unknown-linux-gnu"


class LocalUpdateTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name)
        self.root = self.scratch / "sandbox"
        inspection = patch("package.inspect", return_value={"architecture": "x86_64"})
        inspection.start()
        self.addCleanup(inspection.stop)
        self.old, self.old_digest = self.package("1.0.0")
        self.new, self.new_digest = self.package("1.1.0")
        initialize(self.root, TARGET, self.old, self.old_digest)
        self.namespace = self.root / BUNDLE_ID
        self.data = {
            self.root / "ndms-settings.json": b'{"audioDevice":"fixture"}',
            self.root / "session.ndms": b"fixture project",
            self.root / "Nota" / "settings.json": b"fixture Nota preferences",
        }
        for file, content in self.data.items():
            file.parent.mkdir(exist_ok=True)
            file.write_bytes(content)
        self.addCleanup(lambda: self.assertEqual(
            {file: file.read_bytes() for file in self.data}, self.data,
        ))

    def package(self, release):
        root = self.scratch / release / "NDMS.AppDir"
        binaries, resources = layout(root, "linux")
        binaries.mkdir(parents=True)
        resources.mkdir(parents=True)
        for name in file_names("linux"):
            (binaries / name).write_text(release)
            (binaries / name).chmod(0o755)
        for name in ("LICENSE", "AUTHORS", "Cargo.lock"):
            (resources / name).write_text("fixture")
        for name in (".DirIcon", f"{BUNDLE_ID}.desktop", "ndms.png", "AppRun"):
            (root / name).write_text("fixture")
        (root / "AppRun").chmod(0o755)
        manifest = resources / MANIFEST
        manifest.write_text(json.dumps({
            "schema_version": 1,
            "target": TARGET,
            "version": release,
            "dependencies": {name: {"architecture": "x86_64"} for name in file_names("linux")},
            "source": {"cargo_lock_sha256": sha256(resources / "Cargo.lock")},
            "files": file_inventory(root, manifest),
        }))
        return root, sha256(manifest)

    def active(self):
        return status(self.root)["active"]

    def test_noncanonical_version_cannot_be_staged(self):
        source, digest = self.package("2.01.0")
        with self.assertRaises(ValueError):
            stage(self.root, source, digest)
        self.assertIsNone(status(self.root)["pending"])

    def test_inconsistent_state_cannot_replace_active_version(self):
        stage(self.root, self.new, self.new_digest)
        database = sqlite3.connect(self.namespace / "state.sqlite3")
        self.addCleanup(database.close)
        with database:
            database.execute("UPDATE state SET pending = active")
        with self.assertRaisesRegex(ValueError, "newer"):
            activate(self.root, after_exit=True)
        self.assertEqual(self.active(), "1.0.0")
        with database:
            database.execute("DELETE FROM releases")
        with self.assertRaisesRegex(ValueError, "release"):
            status(self.root)
        with database:
            database.execute("DELETE FROM state")
        with self.assertRaisesRegex(ValueError, "state"):
            status(self.root)

    def test_stage_and_apply_only_after_exit(self):
        self.assertEqual(stage(self.root, self.new, self.new_digest), "1.1.0")
        self.assertEqual(self.active(), "1.0.0")
        self.assertEqual(status(self.root)["pending"], "1.1.0")
        with self.assertRaisesRegex(ValueError, "exit"):
            activate(self.root, after_exit=False)
        self.assertEqual(self.active(), "1.0.0")
        result = activate(self.root, after_exit=True)
        self.assertEqual(result, {"active": "1.1.0", "versions_checked": False})
        self.assertEqual(self.active(), "1.1.0")
        self.assertEqual(rollback(self.root), "1.0.0")
        self.assertEqual(self.active(), "1.0.0")

    def test_rejects_bad_hash_and_rollback_on_corrupt_pending(self):
        with self.assertRaisesRegex(ValueError, "manifest checksum"):
            stage(self.root, self.new, self.old_digest)
        (self.new / "usr/bin/ndms").write_text("modified before staging")
        with self.assertRaisesRegex(ValueError, "checksum inventory"):
            stage(self.root, self.new, self.new_digest)
        (self.new / "usr/bin/ndms").write_text("1.1.0")
        stage(self.root, self.new, self.new_digest)
        (self.namespace / "versions" / self.new_digest / "NDMS.AppDir/usr/bin/ndms").write_text("modified")
        with self.assertRaisesRegex(ValueError, "checksum inventory"):
            activate(self.root, after_exit=True)
        self.assertEqual(self.active(), "1.0.0")

    def test_version_check_failure_keeps_previous_until_retry(self):
        stage(self.root, self.new, self.new_digest)
        with patch("update.smoke_versions", side_effect=OSError("cannot start")):
            with self.assertRaisesRegex(OSError, "cannot start"):
                activate(self.root, after_exit=True, check_versions=True)
        self.assertEqual(self.active(), "1.0.0")
        self.assertEqual(status(self.root)["pending"], "1.1.0")
        with patch("update.smoke_versions") as smoke:
            result = activate(self.root, after_exit=True, check_versions=True)
        smoke.assert_called_once_with(TARGET, self.namespace / "versions" / self.new_digest / "NDMS.AppDir",
                                      {"version": "1.1.0"})
        self.assertEqual(result, {"active": "1.1.0", "versions_checked": True})
        self.assertEqual(self.active(), "1.1.0")

    def test_initialization_inside_source_cannot_recursively_copy_itself(self):
        root = self.old / "update"
        with self.assertRaisesRegex(ValueError, "outside"):
            initialize(root, TARGET, self.old, self.old_digest)
        self.assertFalse(root.exists())

    def test_failed_initialization_can_retry_with_the_same_root(self):
        root = self.scratch / "retry"
        with self.assertRaisesRegex(ValueError, "checksum"):
            initialize(root, TARGET, self.new, self.old_digest)
        self.assertFalse(root.exists())
        self.assertEqual(initialize(root, TARGET, self.old, self.old_digest), "1.0.0")

    def test_staging_inside_the_source_is_rejected_before_copy(self):
        nested = self.new / "update"
        initialize(nested, TARGET, self.old, self.old_digest)
        with patch("update.shutil.copytree", side_effect=AssertionError("recursive copy")):
            with self.assertRaisesRegex(ValueError, "outside"):
                stage(nested, self.new, self.new_digest)
        self.assertEqual(status(nested)["active"], "1.0.0")

    def test_version_timeout_leaves_a_retryable_pending_release(self):
        stage(self.root, self.new, self.new_digest)
        with patch("package.sys.platform", "linux"), patch("package.platform.machine", return_value="x86_64"), \
             patch("package.text", side_effect=subprocess.TimeoutExpired("ndms-desktop", 10)) as run:
            with self.assertRaises(subprocess.TimeoutExpired):
                activate(self.root, after_exit=True, check_versions=True)
            self.assertEqual(run.call_args.kwargs["timeout"], 10)
        self.assertEqual(status(self.root), {
            "target": TARGET, "active": "1.0.0", "pending": "1.1.0", "previous": None,
        })

    def test_rejects_link_wrong_identity_and_non_increasing_release(self):
        sibling = self.new.with_name("Nota.AppDir")
        self.new.rename(sibling)
        with self.assertRaisesRegex(ValueError, "NDMS.AppDir"):
            stage(self.root, sibling, self.new_digest)
        sibling.rename(self.new)
        link = self.new / "outside"
        link.symlink_to(self.root / "ndms-settings.json")
        with self.assertRaisesRegex(ValueError, "ordinary files and directories"):
            stage(self.root, self.new, self.new_digest)
        with self.assertRaisesRegex(ValueError, "newer"):
            stage(self.root, self.old, self.old_digest)
        with self.assertRaises(FileExistsError):
            initialize(self.root, TARGET, self.old, self.old_digest)
        self.assertEqual(self.active(), "1.0.0")


if __name__ == "__main__":
    unittest.main()
