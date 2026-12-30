# SPDX-License-Identifier: AGPL-3.0-only
"""Compile the desktop's Windows updater into a harmless fixture for Wine."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest

import test_setup


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def compile_fixture(output):
    triple = "x86_64-pc-windows-gnu"
    build = subprocess.run([
        "cargo", "build", "--locked", "--offline", "-p", "ndms-desktop",
        "--target", triple, "--message-format=json-render-diagnostics",
    ], cwd=test_setup.ROOT, env={"CARGO_BUILD_JOBS": "20", **os.environ},
        stdout=subprocess.PIPE, check=True)
    libs = {}
    host_deps = set()
    for record in map(json.loads, build.stdout.splitlines()):
        if record["reason"] != "compiler-artifact":
            continue
        for file in record["filenames"]:
            path = Path(file)
            if triple not in path.parts and path.parent.name == "deps":
                host_deps.add(path.parent)
            if triple in path.parts and path.suffix == ".rlib":
                if record["target"]["name"] == "windows_sys" and "@0.61.2" not in record["package_id"]:
                    continue
                libs[record["target"]["name"]] = path
    args = ["rustc", "--edition=2024", "--cfg", "test", "--target", triple, "-C", "strip=symbols",
            "-L", f"dependency={libs['serde_json'].parent}"]
    for directory in sorted(host_deps):
        args.extend(["-L", f"dependency={directory}"])
    for name in ("windows_sys", "ndms_catalog", "ndms_network", "serde_json", "serde", "semver", "tempfile", "ureq"):
        args.extend(["--extern", f"{name}={libs[name]}"])
    subprocess.run([*args, test_setup.HERE / "fixture.rs", "-o", output], check=True,
                   env={**os.environ, "CARGO_PKG_VERSION": "1.0.0"})


class Fixture(test_setup.WineTest):

    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        cls.env["NDMS_TEST_AMBIENT"] = "fixture"
        cls.fixture = cls.base / "fixture.exe"
        compile_fixture(cls.fixture)
        cls.probe = cls.base / "probe.exe"
        subprocess.run(["rustc", "--edition=2024", "--target", "x86_64-pc-windows-gnu",
                        "-O", "-C", "strip=symbols", test_setup.HERE / "probe.rs",
                        "-o", cls.probe], check=True)
        cls.desktop = cls.installed / "ndms-desktop.exe"
        cls.install()

    @classmethod
    def install(cls):
        cls.setup = cls.package("2.0.0")
        cls.wine(cls.package("1.0.0"), "/S")

    @classmethod
    def payload(cls, version, *, target="x86_64-pc-windows-msvc", bad_machine=False):
        stage = cls.base / f"stage-{version}-{target}-{bad_machine}"
        (stage / "licenses").mkdir(parents=True)
        programs = ["ndms-desktop.exe", "ndms.exe", "ndms-plugin-host.exe",
                    "ndms-plugin-scan.exe", "ndms-script-host.exe"]
        for name in programs:
            current = version == "1.0.0" and name == "ndms-desktop.exe"
            shutil.copyfile(cls.fixture if current else cls.probe, stage / name)
        if bad_machine:
            with (stage / programs[-1]).open("r+b") as stream:
                stream.seek(60)
                stream.seek(int.from_bytes(stream.read(4), "little") + 4)
                stream.write(b"\x64\xaa")
        for name in ("AUTHORS", "LICENSE", "Cargo.lock"):
            (stage / "licenses" / name).write_text("fixture " + version)
        files = {p.relative_to(stage).as_posix(): digest(p) for p in stage.rglob("*") if p.is_file()}
        doc = {
            "schema_version": 1, "target": target, "version": version,
            "dependencies": {name: {"architecture": target.split("-")[0]} for name in programs},
            "source": {"cargo_lock_sha256": files["licenses/Cargo.lock"]}, "files": files,
        }
        (stage / "licenses/package.json").write_text(json.dumps(doc))
        return stage

    @classmethod
    def package(cls, version, **options):
        stage = cls.payload(version, **options)
        installer = stage.parent / (stage.name + ".exe")
        cls.build(stage, installer, version)
        return installer


class Installed(Fixture):
    """Needs no makensis: the folder is laid out as the setup leaves it."""

    @classmethod
    def install(cls):
        shutil.copytree(cls.payload("1.0.0"), cls.installed)

    def test_only_an_ordinary_uninstaller_is_allowed_beside_the_listed_files(self):
        self.wine(self.desktop)
        uninstaller = self.installed / "Uninstall.exe"
        uninstaller.write_bytes(b"uninstaller")
        self.wine(self.desktop)
        linked = self.base / "external-uninstaller"
        linked.hardlink_to(uninstaller)
        self.wine(self.desktop, success=False)
        linked.unlink()
        uninstaller.rename(self.installed / "licenses/Uninstall.exe")
        self.wine(self.desktop, success=False)
        (self.installed / "licenses/Uninstall.exe").unlink()
        uninstaller.mkdir()
        self.wine(self.desktop, success=False)
        uninstaller.rmdir()
        self.wine(self.desktop)


class Update(Fixture):

    def stage(self, setup, *args, pin=None, success=True):
        scratch = Path(tempfile.mkdtemp(dir=self.installed.parent, prefix="fixture-"))
        candidate = scratch / "NDMS-Update.exe"
        shutil.copyfile(setup, candidate)
        windows_path = self.windows_path(candidate)
        before = set(self.installed.parent.glob(".ndms-update-*"))
        self.wine(self.desktop, windows_path, pin or digest(setup), *args, success=success and args != ("abnormal",))
        if not success or args in (("cancel",), ("discard",)):
            self.assertEqual(set(self.installed.parent.glob(".ndms-update-*")), before)
            return scratch
        return self.installed.parent / (scratch / "location").read_text()

    def test_approval_cancel_and_discard_leave_no_pending_update(self):
        self.stage(self.setup, "unapproved", success=False)
        self.stage(self.setup, "cancel")
        self.stage(self.setup, "discard")
        self.assertEqual(digest(self.desktop), digest(self.fixture))

    def test_checks_setup_before_running_and_verifies_payload(self):
        self.stage(self.probe, pin="0" * 64, success=False)
        self.assertFalse((self.installed.parent / "restarted").exists())
        self.stage(self.setup, pin="0" * 64, success=False)
        accepted = self.stage(self.setup)
        self.assertEqual((accepted / "verified").read_text(),
                         digest(accepted / "NDMS/licenses/package.json"))
        for setup in (self.package("1.9.0"), self.package("2.0.0", bad_machine=True),
                      self.package("2.0.0", target="aarch64-pc-windows-msvc")):
            scratch = self.stage(setup, success=False)
            self.assertFalse((scratch / "verified").exists())
        self.assertEqual((self.installed / "licenses/LICENSE").read_text(), "fixture 1.0.0")

    @staticmethod
    def wait(path):
        until = time.monotonic() + 40
        while not path.is_file():
            if time.monotonic() > until:
                raise TimeoutError(path)
            time.sleep(0.05)
        return path.read_text()

    def test_apply_on_exit_and_relaunch_preserve_the_original_and_arguments(self):
        link = self.shortcut.read_bytes()
        for mode in ("later", "restart"):
            scratch = self.stage(self.setup, mode)
            self.assertEqual(self.wait(scratch / "finished"), "ok")
            self.assertEqual((self.installed / "licenses/LICENSE").read_text(), "fixture 2.0.0")
            original = scratch / "previous"
            self.assertEqual((original / "licenses/LICENSE").read_text(), "fixture 1.0.0")
            self.assertEqual(digest(original / self.desktop.name), digest(self.fixture))
            self.assertEqual(self.shortcut.read_bytes(), link)
            record = self.installed.parent / "restarted"
            if mode == "restart":
                self.assertEqual(self.wait(record).splitlines(), ["--safe-graphics", "--", r"C:\作業 場所\song.ndms"])
            else:
                self.assertFalse(record.exists())
            if record.exists():
                record.rename(scratch / "restart-log")
            self.installed.rename(scratch / "tested")
            original.rename(self.installed)

    def test_failed_launch_restores_old_build_and_rejects_changed_or_occupied_staging(self):
        for mode in ("deny", "change", "collision"):
            scratch = self.stage(self.setup, mode)
            self.assertEqual(self.wait(scratch / "finished"), "failed")
            if mode == "deny":
                self.assertEqual((scratch / "launch-attempt").read_text(), "fixture 2.0.0")
            if mode == "collision":
                self.assertEqual((scratch / "previous").read_text(), "personal")
            self.assertEqual((self.installed / "licenses/LICENSE").read_text(), "fixture 1.0.0")
            self.assertEqual(digest(self.desktop), digest(self.fixture))

    def test_late_project_and_abnormal_exit_prevent_activation(self):
        project = self.installed / "personal.ndms"
        for mode in ("late-project", "abnormal"):
            scratch = self.stage(self.setup, mode)
            self.assertEqual(self.wait(scratch / "finished"), "failed")
            self.assertEqual(digest(self.desktop), digest(self.fixture))
            if mode == "late-project":
                self.assertEqual(project.read_text(), "personal")
                project.rename(scratch / "saved")

    def test_unknown_copy_extra_content_and_hardlinks_are_rejected(self):
        self.wine(self.fixture, success=False)
        self.wine(self.desktop)
        extra = self.installed / "song.ndms"
        extra.write_bytes(b"personal")
        self.wine(self.desktop, success=False)
        self.assertEqual(extra.read_bytes(), b"personal")
        extra.unlink()
        extra.mkdir()
        self.wine(self.desktop, success=False)
        extra.rmdir()
        linked = self.base / "external"
        linked.hardlink_to(self.installed / "licenses/LICENSE")
        self.wine(self.desktop, success=False)
        linked.unlink()
        self.wine(self.desktop)


if __name__ == "__main__":
    unittest.main()
