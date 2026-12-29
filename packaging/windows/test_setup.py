# SPDX-License-Identifier: AGPL-3.0-only
"""Exercise only locally built NDMS fixtures in a new 64-bit Wine prefix."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
WINE = "/usr/lib/wine/wine64"


class WineTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if os.name != "posix" or not Path(WINE).is_file():
            raise unittest.SkipTest("Requires Linux with wine64 and makensis")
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

    @staticmethod
    def build(payload, output, version):
        subprocess.run([
            "makensis", "-V2", f"-DVERSION={version}", f"-DOUTPUT={output}",
            f"-DSTAGE={payload}", HERE / "ndms.nsi",
        ], check=True)


class Setup(WineTest):
    def test_install_and_silent_staging_do_not_replace_existing_files(self):
        payload = self.base / "payload"
        (payload / "licenses").mkdir(parents=True)
        (payload / "licenses/package.json").write_text("fixture")
        desktop = "ndms-desktop.exe"
        (payload / desktop).write_bytes(b"fresh")
        installer = self.base / "Fresh.exe"
        self.build(payload, installer, "1.0.0")
        self.wine(installer, "/S")
        link = self.shortcut.read_bytes()
        self.assertEqual((self.installed / desktop).read_bytes(), b"fresh")
        scratch = self.installed.parent / ".ndms-update-test"
        scratch.mkdir()
        setup = scratch / "NDMS-Update.exe"
        (payload / desktop).write_bytes(b"next")
        self.build(payload, setup, "2.0.0")
        project = self.installed / "personal.ndms"
        project.write_bytes(b"save")
        self.wine(setup, "/S", success=False)
        self.wine(setup, "/S", "/NDMS-STAGE")
        staged = scratch / "NDMS"
        self.assertEqual((staged / desktop).read_bytes(), b"next")
        (staged / desktop).write_bytes(b"unknown")
        self.wine(setup, "/S", "/NDMS-STAGE", success=False)
        self.assertEqual((staged / desktop).read_bytes(), b"unknown")
        self.assertEqual(self.shortcut.read_bytes(), link)
        self.assertEqual((self.installed / desktop).read_bytes(), b"fresh")
        self.assertEqual(project.read_bytes(), b"save")


if __name__ == "__main__":
    unittest.main()
