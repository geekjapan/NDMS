# SPDX-License-Identifier: AGPL-3.0-only

from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

from native import glibc_symbols, inspect, text
from package import BINARIES


@unittest.skipUnless(sys.platform == "linux" and shutil.which("clang") and shutil.which("readelf"),
                     "requires Clang and GNU readelf")
class LinuxBinaryTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        host = next(line[6:] for line in text("rustc", "-vV").splitlines() if line.startswith("host: "))
        cls.linker = Path(text("rustc", "--print", "sysroot").strip()) / "lib/rustlib" / host / "bin/rust-lld"
        if not cls.linker.is_file():
            raise unittest.SkipTest("requires rust-lld")

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        (self.root / "lib.c").write_text("int probe(void) { return 0; }")
        (self.root / "app.c").write_text('const char decoy[] = "GLIBC_9.99";\n'
                                         "extern int probe(void); int _start(void) { return probe(); }")

    def executable(self, arch, symbol, *, loader=None):
        def run(*args):
            subprocess.run(args, cwd=self.root, check=True)

        if not loader:
            loader = "/lib/ld-linux-aarch64.so.1" if arch == "aarch64" else "/lib64/ld-linux-x86-64.so.2"
        (self.root / "map").write_text(f"{symbol} {{ global: probe; }};")
        run("clang", "-target", f"{arch}-linux-gnu", "-fPIC", "-c", "lib.c", "app.c")
        run(self.linker, "-flavor", "gnu", "-shared", "-soname", "libc.so.6", "--version-script=map",
            "lib.o", "-o", "libc.so")
        run(self.linker, "-flavor", "gnu", f"--dynamic-linker={loader}", "-o", "probe", "app.o", "libc.so")
        return self.root / "probe"

    def test_each_cpu_checks_version_needs_and_all_sibling_executables(self):
        for arch in ("x86_64", "aarch64"):
            with self.subTest(arch=arch):
                target = ("linux", arch)
                deps = dict.fromkeys(BINARIES, inspect(self.executable(arch, "GLIBC_2.9"), target))
                deps["ndms"] = inspect(self.executable(arch, "GLIBC_2.28"), target)
                self.assertEqual(glibc_symbols(deps)["status"], "PASS")
                for required in ("GLIBC_2.29", "GLIBC_2.28.1", "GLIBC_PRIVATE", "GLIBC_ABI_DT_RELR", "OTHER_2.28"):
                    deps["ndms-plugin-scan"] = inspect(self.executable(arch, required), target)
                    result = glibc_symbols(deps)
                    self.assertEqual(result["status"], "FAIL", required)
                    self.assertEqual(list(result["issues"]), ["ndms-plugin-scan"])

    def test_rejects_wrong_cpu_and_foreign_interpreter(self):
        with self.assertRaises(ValueError):
            inspect(self.executable("aarch64", "GLIBC_2.17"), ("linux", "x86_64"))
        with self.assertRaises(ValueError):
            inspect(self.executable("x86_64", "GLIBC_2.28", loader="/unavailable/ld.so"), ("linux", "x86_64"))


if __name__ == "__main__":
    unittest.main()
