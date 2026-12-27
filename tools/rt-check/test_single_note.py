# SPDX-License-Identifier: AGPL-3.0-only

from copy import deepcopy
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

import single_note


class SingleNoteTest(unittest.TestCase):
    def test_note_release_tail_and_idle_control(self):
        active = [1, 1 << single_note.PITCH, 0]
        silence = [0, 0, 0]
        probes = {"note": {"instrument_kind": 2, "held_after_render": [silence, active, silence, silence],
                           "voices_after_render": [0, 1, 1, 0]},
                  "control": {"instrument_kind": 2, "held_after_render": [silence] * 4,
                              "voices_after_render": [0] * 4}}
        with tempfile.TemporaryDirectory() as directory, patch.multiple(
            single_note, FRAMES=8, BLOCK=2, NOTE_ON=2, NOTE_OFF=4
        ):
            directory = Path(directory)
            note = directory / "physical-note.f32le"
            control = directory / "physical-control.f32le"
            note.write_bytes(struct.pack("<16f", *([0.1] * 4 + [0.2] * 6 + [0.1] * 6)))
            control.write_bytes(struct.pack("<16f", *([0.1] * 16)))
            result = deepcopy(probes)
            single_note.assess(result, directory, "physical", 2)
            self.assertEqual(result["status"], "PASS")
            self.assertEqual(result["note"]["first_released_block"], 4)
            self.assertEqual(result["last_release_tail_frame"], 4)

            result = deepcopy(probes)
            result["note"]["held_after_render"][2] = active
            single_note.assess(result, directory, "physical", 2)
            self.assertEqual(result["status"], "FAIL")
            self.assertEqual(result["note"]["held_mismatches"], {"4": active})

            result = deepcopy(probes)
            note.write_bytes(control.read_bytes())
            single_note.assess(result, directory, "physical", 2)
            self.assertEqual(result["status"], "FAIL")
            self.assertEqual(result["held_response_peak"], 0)


    def test_flux_requires_voice_retirement_at_the_control_floor(self):
        inactive = [0, 0, 0]
        active = [1, 1 << single_note.PITCH, 0]
        probes = {"note": {"instrument_kind": 11, "held_after_render": [inactive, active, inactive, inactive],
                           "voices_after_render": [0, 1, 1, 0]},
                  "control": {"instrument_kind": 11, "held_after_render": [inactive] * 4,
                              "voices_after_render": [0] * 4}}
        with tempfile.TemporaryDirectory() as directory, patch.multiple(
            single_note, FRAMES=8, BLOCK=2, NOTE_ON=2, NOTE_OFF=4
        ):
            directory = Path(directory)
            (directory / "flux-note.f32le").write_bytes(
                struct.pack("<16f", *([0.001] * 4 + [0.2] * 8 + [-0.001] * 4)))
            (directory / "flux-control.f32le").write_bytes(struct.pack("<16f", *([0.001] * 16)))
            result = deepcopy(probes)
            single_note.assess(result, directory, "flux", 11)
            self.assertEqual(result["status"], "PASS")
            self.assertEqual(result["last_response_frame_in_capture"], 7)
            self.assertIsNone(result["last_release_tail_frame"])

            result = deepcopy(probes)
            result["note"]["voices_after_render"][-1] = 1
            single_note.assess(result, directory, "flux", 11)
            self.assertEqual(result["status"], "FAIL")


if __name__ == "__main__":
    unittest.main()
