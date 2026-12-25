# SPDX-License-Identifier: AGPL-3.0-only

import json
from pathlib import Path
import tempfile
import unittest

from inventory import sha256, supplement_notices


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
