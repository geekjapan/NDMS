# SPDX-License-Identifier: AGPL-3.0-only

from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

from check_project import verify_pcm
from native import inspect


class PackageProbeTest(unittest.TestCase):
    def test_minimum_macos_is_from_the_macos_load_command(self):
        for command, expected in (
            ("LC_VERSION_MIN_MACOSX\n cmdsize 16\n version 10.12\n sdk 27.2", "10.12"),
            ("LC_BUILD_VERSION\n cmdsize 32\n platform 1\n minos 11.0\n sdk 27.2", "11.0"),
            ("LC_BUILD_VERSION\n cmdsize 32\n platform MACOS\n minos 12.3.1", "12.3.1"),
            ("LC_BUILD_VERSION\n cmdsize 32\n platform 2\n minos 15.0", None),
            ("LC_VERSION_MIN_IPHONEOS\n cmdsize 16\n version 11.0", None),
            ("LC_SOURCE_VERSION\n cmdsize 16\n version 0.0", None),
        ):
            build = f"Load command 9\n cmd {command}\nLoad command 10\n cmd LC_SOURCE_VERSION\n version 18.6\n"
            output = ["x86_64\n", " /usr/lib/libSystem.B.dylib (compatibility version 1.0.0)\n", build]
            with self.subTest(command=command), patch("native.sys.platform", "darwin"), \
                    patch("native.text", side_effect=output):
                result = inspect(Path("ndms"), ("macos", "x86_64"))
                self.assertEqual(result["minimum_macos"], expected)

    def test_each_sample_must_be_finite_and_match_the_reference(self):
        reference = struct.pack("<ff", 0.125, -0.25)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "render.f32le"
            path.write_bytes(reference)
            self.assertEqual(verify_pcm(path, reference), 0)
            for data in (b"", reference[:4], reference * 2, struct.pack("<ff", 0.125, 0),
                         struct.pack("<ff", float("nan"), -0.25), struct.pack("<ff", 0.125, float("inf"))):
                path.write_bytes(data)
                with self.assertRaises(ValueError):
                    verify_pcm(path, reference)
