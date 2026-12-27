# SPDX-License-Identifier: AGPL-3.0-only

import unittest

from compare import CASES, INPUT, compare, pack


class CompareTests(unittest.TestCase):
    def test_vst2_and_vst3_observations(self):
        pcm = b"".join(pack([[l * gain, r * gain] for l, r in INPUT])
                       for gain in (0.5, 0.25))
        for format_name, (plugin_id, uid) in CASES.items():
            with self.subTest(format=format_name):
                nota, rust = (uid, 0, pcm), (plugin_id, 0, pcm)
                compare(format_name, nota, rust)
                for broken, pattern in [
                    (("wrong", 0, pcm), "native IDs"),
                    ((plugin_id, 1, pcm), "latency"),
                    ((plugin_id, 0, pcm[:-4]), "PCM size"),
                    ((plugin_id, 0, bytes(4) + pcm[4:]), "block 0, frame 0, channel 0"),
                ]:
                    with self.assertRaisesRegex(ValueError, pattern):
                        compare(format_name, nota, broken)

    def test_identical_silence_does_not_pass(self):
        plugin_id, uid = CASES["VST2"]
        silence = pack([[0, 0] for _ in INPUT]) * 2
        with self.assertRaisesRegex(ValueError, "Nota: block 0"):
            compare("VST2", (uid, 0, silence), (plugin_id, 0, silence))
