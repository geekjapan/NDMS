# SPDX-License-Identifier: AGPL-3.0-only

from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

from cases import FRAMES, compare_p18


class PacedP18Test(unittest.TestCase):
    def test_wet_dry_cross_engine_and_rewind_controls(self):
        dry_pcm = struct.pack("<512f", 0.0, 0.0, *([0.125] * 510))
        wet_pcm = struct.pack("<f", 0.25) * 512
        with tempfile.TemporaryDirectory() as directory:
            paths = {}
            latency = {}
            for side in ("original", "rust"):
                wet = Path(directory) / f"{side}-full.f32le"
                wet.write_bytes(wet_pcm)
                wet.with_suffix(".repeat.f32le").write_bytes(struct.pack("<f", 0.5) * (FRAMES * 2))
                dry = Path(directory) / f"{side}-bypass.f32le"
                dry.write_bytes(dry_pcm)
                paths.update({f"{side}-full": wet, f"{side}-bypass": dry})
                latency.update({f"{side}-full": 2, f"{side}-bypass": 2 if side == "original" else 0})

            with patch("cases.P18_BLOCKS", 2), patch("cases.P18_WARMUP", 1):
                result = compare_p18("p18-27", paths, latency)
                self.assertEqual(result["status"], "PASS")
                self.assertEqual(result["original"]["aligned_delta_rms"], 0.125)
                self.assertEqual(result["original"]["repeat_vs_first_cycle_max_abs_delta"], 0.25)
                for side, declared in (("original", 2), ("rust", 0)):
                    self.assertEqual(result[side]["bypass_latency_frames"], declared)
                    self.assertEqual(result[side]["bypass_onset_frame"], 1)
                    self.assertEqual(result[side]["bypass_effective_latency_frames"], 0)

                for key, invalid in (("original-bypass", 0), ("rust-bypass", 2), ("rust-full", 3)):
                    with self.subTest(declaration=key):
                        result = compare_p18("p18-27", paths, {**latency, key: invalid})
                        self.assertEqual(result["status"], "FAIL")

                shifted_dry = bytes(8) + dry_pcm[:-8]
                for side in ("original", "rust"):
                    paths[f"{side}-bypass"].write_bytes(shifted_dry)
                result = compare_p18("p18-27", paths, latency)
                self.assertEqual(result["dry_max_abs_delta"], 0)
                self.assertEqual(result["original"]["bypass_effective_latency_frames"], 1)
                self.assertEqual(result["rust"]["bypass_effective_latency_frames"], 1)
                self.assertEqual(result["status"], "FAIL")

                paths["original-bypass"].write_bytes(dry_pcm)
                paths["rust-bypass"].write_bytes(dry_pcm[:-8] + bytes(8))
                result = compare_p18("p18-27", paths, latency)
                self.assertGreater(result["dry_max_abs_delta"], 1e-6)
                self.assertEqual(result["status"], "FAIL")
                paths["rust-bypass"].write_bytes(dry_pcm)

                for side in ("original", "rust"):
                    paths[f"{side}-full"].write_bytes(wet_pcm[:16] + dry_pcm[:-16])
                result = compare_p18("p18-27", paths, latency)
                self.assertEqual(result["original"]["aligned_delta_rms"], 0)
                self.assertEqual(result["status"], "FAIL")
                for side in ("original", "rust"):
                    paths[f"{side}-full"].write_bytes(wet_pcm)

                rust_repeat = paths["rust-full"].with_suffix(".repeat.f32le")
                rust_repeat.write_bytes(struct.pack("<f", 0.49) * (FRAMES * 2))
                result = compare_p18("p18-27", paths, latency)
                self.assertEqual(result["status"], "FAIL")
                self.assertGreater(result["second_cycle_max_abs_delta"], 1e-6)

                rust_repeat.write_bytes(paths["original-full"].with_suffix(".repeat.f32le").read_bytes())
                latency["rust-full"] = 0
                self.assertEqual(compare_p18("p18-27", paths, latency)["status"], "FAIL")


if __name__ == "__main__":
    unittest.main()
