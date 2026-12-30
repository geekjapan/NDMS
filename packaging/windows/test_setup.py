# SPDX-License-Identifier: AGPL-3.0-only
"""Exercise only locally built NDMS fixtures in a new 64-bit Wine prefix."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
WINE = "/usr/lib/wine/wine64"
sys.path.insert(0, str(ROOT / "tools/package"))

from package import build_setup


class WineTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if os.name != "posix" or not Path(WINE).is_file():
            raise unittest.SkipTest("Requires Linux with wine64")
        if not os.environ.get("DISPLAY"):
            raise unittest.SkipTest("Requires an X11 display, such as Xvfb")
        target = ROOT / "target"
        target.mkdir(exist_ok=True)
        scratch = tempfile.TemporaryDirectory(dir=target, prefix="ndms-wine-")
        cls.addClassCleanup(scratch.cleanup)
        cls.base = Path(scratch.name)
        cls.prefix = cls.base / "wine"
        cls.env = {
            "HOME": str(cls.base), "PATH": "/usr/bin:/bin",
            "WINEPREFIX": str(cls.prefix), "WINEARCH": "win64",
            "WINEDLLOVERRIDES": "mscoree,mshtml=", "WINEDEBUG": "-all",
            "DISPLAY": os.environ["DISPLAY"], "XAUTHORITY": os.environ.get("XAUTHORITY", ""),
        }
        server = "/usr/lib/wine/wineserver64"
        cls.prefix.mkdir(mode=0o700)
        cls.addClassCleanup(subprocess.run, [server, "-w"], env=cls.env, timeout=45, check=True)
        subprocess.run([server, "-p2"], env=cls.env, check=True)
        cls.wine("cmd", "/c", "echo", "NDMS")
        [cls.local] = (cls.prefix / "drive_c/users").glob("*/AppData/Local")
        cls.installed = cls.local / "Programs/NDMS"
        cls.shortcut = cls.local.parent / "Roaming/Microsoft/Windows/Start Menu/Programs/NDMS.lnk"

    @classmethod
    def wine(cls, *args, success=True):
        result = subprocess.run([WINE, *args], env=cls.env, cwd=cls.base, timeout=60)
        if (result.returncode == 0) != success:
            raise AssertionError(f"Unexpected exit {result.returncode} for {args}")

    @classmethod
    def windows_path(cls, path):
        return "C:\\" + str(path.relative_to(cls.prefix / "drive_c")).replace("/", "\\")

    @staticmethod
    def build(payload, output, version):
        if not shutil.which("makensis"):
            raise unittest.SkipTest("Requires makensis")
        build_setup(payload, output, version, output.with_suffix(".nsh"))


class Setup(WineTest):
    def test_update_and_removal_keep_the_files_of_the_user(self):
        payload = self.base / "payload"
        (payload / "licenses").mkdir(parents=True)
        (payload / "licenses/package.json").write_text("fixture")
        desktop = "ndms-desktop.exe"
        (payload / desktop).write_bytes(b"fresh")
        (payload / "licenses/dropped").write_bytes(b"fresh")
        installer = self.base / "Fresh.exe"
        self.build(payload, installer, "1.0.0")
        self.wine(installer, "/S")
        link = self.shortcut.read_bytes()
        self.assertEqual((self.installed / desktop).read_bytes(), b"fresh")
        scratch = self.installed.parent / ".ndms-update-test"
        scratch.mkdir()
        setup = scratch / "NDMS-Update.exe"
        (payload / desktop).write_bytes(b"next")
        (payload / "licenses/dropped").rename(payload / "licenses/added")
        self.build(payload, setup, "2.0.0")
        project = self.installed / "personal.ndms"
        project.write_bytes(b"save")
        (self.installed / "licenses/added").write_bytes(b"mine")
        self.wine(setup, "/S", "/NDMS-STAGE")
        staged = scratch / "NDMS"
        self.assertEqual((staged / desktop).read_bytes(), b"next")
        (staged / desktop).write_bytes(b"unknown")
        self.wine(setup, "/S", "/NDMS-STAGE", success=False)
        self.assertEqual((staged / desktop).read_bytes(), b"unknown")
        self.assertEqual(self.shortcut.read_bytes(), link)
        self.assertEqual((self.installed / desktop).read_bytes(), b"fresh")
        self.assertEqual(project.read_bytes(), b"save")

        self.wine(setup, "/S")
        self.assertEqual(self.shortcut.read_bytes(), link)
        self.assertEqual((self.installed / desktop).read_bytes(), b"next")
        self.assertFalse((self.installed / "licenses/dropped").exists())
        self.assertEqual((self.installed / "licenses/added").read_bytes(), b"fresh")
        self.assertEqual((self.installed / "licenses/added.ndms-kept").read_bytes(), b"mine")
        self.assertEqual(project.read_bytes(), b"save")
        # _?= makes Wine wait for the removal. The uninstaller then cannot delete itself.
        self.wine(self.installed / "Uninstall.exe", "/S", "_?=" + self.windows_path(self.installed))
        left = {path.relative_to(self.installed).as_posix() for path in self.installed.rglob("*") if path.is_file()}
        self.assertEqual(left - {"Uninstall.exe"}, {"personal.ndms", "licenses/added.ndms-kept"})
        self.assertFalse(self.shortcut.exists())
        self.assertEqual((staged / desktop).read_bytes(), b"unknown")


if __name__ == "__main__":
    unittest.main()
