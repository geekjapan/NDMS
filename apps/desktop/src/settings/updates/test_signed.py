# SPDX-License-Identifier: AGPL-3.0-only

from pathlib import Path
import shutil
import subprocess
import sys
import unittest
from unittest.mock import patch

TOOLS = Path(__file__).resolve().parents[5] / "tools/package"
sys.path.insert(0, str(TOOLS))
import package
import test_macos_image as images
from managed import signed_bundle


class SignedUpdate(unittest.TestCase):
    def setUp(self):
        # The distribution fixture emulates the platform commands entirely in memory.
        fixture = images.MacOSImageTest()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        old = fixture.root / "current" / images.APP
        fixture.mount_mutation = lambda mounted: shutil.copytree(mounted, old)
        release = fixture.root / "release"
        self.assertEqual(fixture.build(release), 0)
        self.work = fixture.root / "update"
        self.work.mkdir()
        self.receipt = self.work / "artifact.json"
        shutil.copyfile(release / "artifact.json", self.receipt)
        self.digest = package.sha256(self.receipt)
        self.disk = self.work / "update.dmg"
        shutil.copyfile(release / package.artifact_name(images.TARGET, "1.0.0"), self.disk)
        self.source = old
        self.commands = []
        self.reject = None
        self.patch = patch("package.command", side_effect=self.command)
        self.patch.start()
        self.addCleanup(self.patch.stop)

    def command(self, tool, operation, *args, **kwargs):
        self.commands.append(operation)
        if tool == "/usr/bin/hdiutil":
            if operation == "attach":
                self.assertTrue({"-readonly", "-nobrowse", "-noautoopen"}.issubset(args))
                mount = args[args.index("-mountpoint") + 1]
                shutil.copytree(self.source, mount / images.APP)
        elif tool == "/usr/bin/codesign" and operation == "--verify":
            self.assertIn("--strict", args)
            if args[-1].name == self.reject:
                raise subprocess.CalledProcessError(1, [tool, operation])
        else:
            self.fail("Unexpected system command")

    def prepare(self):
        return signed_bundle("unpack", images.TARGET, "1.0.0", self.digest, self.disk)

    def test_reject_changed_disk_or_untrusted_receipt_before_mount(self):
        data = self.disk.read_bytes()
        self.disk.write_bytes(b"changed")
        with self.assertRaises(ValueError):
            self.prepare()
        self.disk.write_bytes(data)
        self.receipt.write_bytes(b"changed")
        with self.assertRaises(ValueError):
            self.prepare()
        self.assertEqual(self.commands, [])

    def test_verify_bundle_and_helpers_again_before_handoff(self):
        self.prepare()
        self.assertIn("detach", self.commands)
        self.assertEqual(self.commands.count("--verify"), 5)
        stage = self.work / images.APP
        self.reject = "ndms-plugin-host"
        with self.assertRaises(subprocess.CalledProcessError):
            signed_bundle("apply", images.TARGET, "1.0.0", self.digest, stage)
        self.reject = None
        (stage / images.LICENSE).write_bytes(b"modified")
        with self.assertRaises(ValueError):
            signed_bundle("apply", images.TARGET, "1.0.0", self.digest, stage)

    def test_wrong_release_cannot_be_approved(self):
        with self.assertRaises(ValueError):
            signed_bundle("unpack", images.TARGET, "1.1.0", self.digest, self.disk)
        self.assertNotIn("attach", self.commands)
