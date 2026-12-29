# SPDX-License-Identifier: AGPL-3.0-only

import hashlib
import io
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import package


TARGET = "aarch64-apple-darwin"
APP = "NDMS.app"
BIN = "Contents/MacOS"
SEAL = "Contents/_CodeSignature/CodeResources"
MANIFEST = "Contents/Resources/package.json"
LICENSE = "Contents/Resources/LICENSE"


class MacOSImageTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.binaries = self.root / "binaries"
        self.binaries.mkdir()
        for name in package.BINARIES:
            (self.binaries / name).write_bytes(name.encode())
        for name in ("LICENSE", "AUTHORS", "Cargo.lock"):
            (self.root / name).write_text(name, encoding="utf-8")
        self.sign = []
        self.verify = []
        self.image = []
        self.sign_mutation = lambda _: None
        self.mount_mutation = lambda _: None
        self.failing_command = None
        self.native = {"minimum_macos": "12.0", "architecture": "arm64",
                       "linked_libraries": ["/usr/lib/libSystem.B.dylib"]}
        self.mounted_native = self.native
        self.start_patch("package.ROOT", self.root)
        self.start_patch("package.release_version", return_value="1.0.0")
        self.start_patch("package.source", return_value={
            "cargo_lock_sha256": self.digest(self.root / "Cargo.lock"),
        })
        self.start_patch("package.collect", return_value=[])
        self.start_patch("package.collect_notices", return_value={})
        self.start_patch("package.check_register")
        self.start_patch("package.inspect", side_effect=self.inspect)
        self.start_patch("package.command", side_effect=self.command)

    def start_patch(self, *args, **kwargs):
        mock = patch(*args, **kwargs)
        mock.start()
        self.addCleanup(mock.stop)

    @staticmethod
    def digest(path):
        return hashlib.sha256(path.read_bytes()).hexdigest()

    def inspect(self, path, target):
        self.assertEqual(target, ("macos", "arm64"))
        return self.mounted_native if "mount" in path.parts else self.native

    def command(self, tool, operation, *args):
        if tool == "/usr/bin/codesign":
            path = args[-1]
            target = (operation, path.name)
            if target == self.failing_command:
                raise subprocess.CalledProcessError(1, [tool, operation])
            if operation == "--verify":
                self.assertIn("--strict", args[:-1])
                self.assertIn("mount", path.parts)
                self.verify.append(path.name)
            else:
                self.assertEqual((operation, *args[:-1]), ("--force", "--sign", "-", "--timestamp=none"))
                self.assertIn("payload", path.parts)
                self.sign.append(path.name)
                if path.name == APP:
                    seal = path / SEAL
                    seal.parent.mkdir()
                    seal.write_bytes(b"seal")
                    desktop = path / BIN / "ndms-desktop"
                    desktop.write_bytes(desktop.read_bytes() + b" signed")
                    self.sign_mutation(path)
                else:
                    path.write_bytes(path.read_bytes() + b" signed")
        elif tool == "/usr/bin/hdiutil":
            self.image.append(operation)
            if operation == "create":
                self.payload = args[args.index("-srcfolder") + 1]
                self.assertEqual(list(self.payload.iterdir()), [self.payload / APP])
                args[-1].write_bytes(b"disk image")
            elif operation == "attach":
                mount = args[args.index("-mountpoint") + 1]
                for option in ("-readonly", "-nobrowse", "-noautoopen"):
                    self.assertIn(option, args)
                self.mounted = mount / APP
                shutil.copytree(self.payload / APP, self.mounted)
                self.mount_mutation(self.mounted)
        else:
            self.fail(f"Unexpected command {tool}")

    def build(self, output):
        with (patch("sys.argv", ["package.py", "build", TARGET, str(self.binaries), str(output)]),
              patch("sys.stdout", new=io.StringIO()), patch("sys.stderr", new=io.StringIO())):
            return package.main()

    def test_signed_app_requires_pinned_receipt_and_exact_payload(self):
        output = self.root / "release"
        app = self.root / "mount" / APP
        self.mount_mutation = lambda mounted: shutil.copytree(mounted, app)
        self.assertEqual(self.build(output), 0)
        receipt = output / "artifact.json"
        pin = (str(receipt), self.digest(receipt))
        with self.assertRaises(ValueError):
            package.verify_package(TARGET, app)
        with self.assertRaisesRegex(ValueError, "receipt"):
            package.verify_package(TARGET, app, signed_artifact=(str(receipt), "0" * 64))
        document = package.verify_package(TARGET, app, signed_artifact=pin)
        self.assertEqual(document, package.verify_package(TARGET, output / APP))
        self.assertCountEqual(self.verify, 2 * [APP, *package.BINARIES[1:]])
        with self.assertRaises(ValueError):
            package.verify_package(TARGET, output / APP, signed_artifact=pin)
        for name in (f"{BIN}/ndms", SEAL, LICENSE):
            with self.subTest(name=name):
                path = app / name
                data = path.read_bytes()
                path.write_bytes(data + b" altered")
                with self.assertRaises(ValueError):
                    package.verify_package(TARGET, app, signed_artifact=pin)
                path.write_bytes(data)
        (app / LICENSE).chmod(0o777)
        with self.assertRaises(ValueError):
            package.verify_package(TARGET, app, signed_artifact=pin)

    def test_signed_receipt_does_not_replace_the_source_inventory(self):
        output = self.root / "release"
        app = self.root / "mount" / APP
        self.mount_mutation = lambda mounted: shutil.copytree(mounted, app)
        self.assertEqual(self.build(output), 0)
        receipt = output / "artifact.json"
        report = json.loads(receipt.read_bytes())
        (app / LICENSE).write_bytes(b"different")
        report["macos_ad_hoc_signing"]["signed_files"][LICENSE] = self.digest(app / LICENSE)
        receipt.write_text(json.dumps(report))
        with self.assertRaisesRegex(ValueError, "payload"):
            package.verify_package(TARGET, app, signed_artifact=(str(receipt), self.digest(receipt)))

    def test_dmg_seals_copied_bundle_and_records_signed_hashes_outside(self):
        output = self.root / "release"
        self.assertEqual(self.build(output), 0)
        self.assertEqual(self.sign, [*package.BINARIES[1:], APP])
        self.assertCountEqual(self.verify, [APP, *package.BINARIES[1:]])
        self.assertEqual(self.image, ["create", "verify", "attach", "detach"])
        self.assertFalse(self.mounted.exists())
        stage = output / APP
        document = package.verify_package(TARGET, stage)
        report = json.loads((output / "artifact.json").read_text())
        signed = report["macos_ad_hoc_signing"]
        self.assertEqual(report["publication_status"], "LOCAL ONLY")
        self.assertEqual(signed["status"], "PASS")
        self.assertEqual(report["manifest_sha256"], self.digest(stage / MANIFEST))
        self.assertEqual(signed["pre_sign_manifest_sha256"], report["manifest_sha256"])
        self.assertEqual(signed["signed_files"], {
            **document["files"],
            MANIFEST: self.digest(stage / MANIFEST),
            SEAL: hashlib.sha256(b"seal").hexdigest(),
            **{f"{BIN}/{name}": hashlib.sha256(name.encode() + b" signed").hexdigest()
               for name in package.BINARIES},
        })
        self.assertFalse((stage / SEAL).exists())
        self.assertEqual(document["release_checks"]["signing"], "NOT RUN")
        for name in package.BINARIES:
            self.assertEqual((stage / BIN / name).read_bytes(), name.encode())

    def test_pre_sign_executable_must_match_the_stage_manifest(self):
        stage = self.root / APP
        document = package.stage_package(TARGET, self.binaries, stage)
        (stage / BIN / "ndms-plugin-host").write_bytes(b"changed")
        artifact = self.root / "output.dmg"
        with self.assertRaises(ValueError):
            package.container(TARGET, stage, artifact, None, document)
        self.assertEqual(self.sign, [])
        self.assertFalse(artifact.exists())

    def test_signing_cannot_change_resources_or_omit_the_seal(self):
        for mutation in (
            lambda app: (app / LICENSE).write_bytes(b"changed"),
            lambda app: (app / MANIFEST).write_bytes(b"changed"),
            lambda app: (app / SEAL).unlink(),
        ):
            with self.subTest(mutation=mutation):
                output = self.root / "release"
                self.sign_mutation = mutation
                self.assertEqual(self.build(output), 1)
                self.assertEqual(self.image, [])
                self.assertFalse(output.exists())

    def test_mounted_payload_must_match_signed_files_and_modes(self):
        for mutation in (
            lambda app: (app / f"{BIN}/ndms-plugin-host").write_bytes(b"altered"),
            lambda app: (app / SEAL).write_bytes(b"altered"),
            lambda app: (app / LICENSE).chmod(0o777),
            lambda app: (app / "Contents/extra").mkdir(),
        ):
            with self.subTest(mutation=mutation):
                output = self.root / "release"
                self.mount_mutation = mutation
                self.image.clear()
                self.assertEqual(self.build(output), 1)
                self.assertEqual(self.image, ["create", "verify", "attach", "detach"])
                self.assertFalse(output.exists())

    def test_mounted_native_dependencies_must_match_unsigned_inventory(self):
        self.mounted_native = {**self.native, "linked_libraries": ["/usr/lib/libobjc.A.dylib"]}
        output = self.root / "release"
        self.assertEqual(self.build(output), 1)
        self.assertEqual(self.image, ["create", "verify", "attach", "detach"])
        self.assertFalse(output.exists())

    def test_sign_and_verify_failures_abort_and_clean_up(self):
        for failing_command, image_commands in (
            (("--force", "ndms-plugin-host"), []),
            (("--force", APP), []),
            (("--verify", APP), ["create", "verify", "attach", "detach"]),
            (("--verify", "ndms-plugin-host"), ["create", "verify", "attach", "detach"]),
        ):
            with self.subTest(failure=failing_command):
                output = self.root / "release"
                self.failing_command = failing_command
                self.image.clear()
                self.assertEqual(self.build(output), 1)
                self.assertEqual(self.image, image_commands)
                self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
