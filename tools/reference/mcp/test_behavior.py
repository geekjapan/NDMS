# SPDX-License-Identifier: AGPL-3.0-only

import unittest

from behavior import (
    ADDITIONAL_PINNED_EDITS,
    ARRANGEMENT_AND_SESSION_PINNED_EDITS,
    NOTA_REV,
    ORIGINAL_PINNED_EDITS,
    compare_pinned_editing,
)


def transcript(names, **editing):
    return {
        "nota_revision": NOTA_REV,
        "native_sha256": "0" * 64,
        "editing": {**dict.fromkeys(names, {}), **editing},
    }


class PinnedEditingTests(unittest.TestCase):
    def test_accepts_the_original_ten_tool_transcript(self):
        pinned = transcript(ORIGINAL_PINNED_EDITS, add_audio_track={"name": ""})
        ndms = {**pinned["editing"], "add_audio_track": {"name": "Audio"}, "add_notes": {}}

        report = compare_pinned_editing(pinned, ndms)

        self.assertEqual(report["status"], "fail")
        self.assertEqual(len(report["matches"]), 9)
        self.assertEqual(report["differences"], {
            "add_audio_track": {"pinned": {"name": ""}, "ndms": {"name": "Audio"}},
        })

    def test_reports_changes_in_edit_history_and_missing_readback(self):
        names = ORIGINAL_PINNED_EDITS | ADDITIONAL_PINNED_EDITS
        expected_notes = {"undo": [{"pitch": 61}], "redo": [{"pitch": 61}, {"pitch": 67}]}
        pinned = transcript(names, add_notes=expected_notes, get_clip_controllers=[])
        ndms = dict(pinned["editing"])
        self.assertEqual(compare_pinned_editing(pinned, ndms)["status"], "pass")

        changed_notes = {**expected_notes, "redo": [{"pitch": 61}]}
        ndms["add_notes"] = changed_notes
        del ndms["get_clip_controllers"]
        report = compare_pinned_editing(pinned, ndms)

        self.assertEqual(report["status"], "fail")
        self.assertEqual(len(report["matches"]), 21)
        self.assertEqual(report["differences"], {
            "add_notes": {"pinned": expected_notes, "ndms": changed_notes},
            "get_clip_controllers": {"pinned": [], "ndms": None},
        })

    def test_rejects_partial_expanded_reference(self):
        pinned = transcript(ORIGINAL_PINNED_EDITS | ADDITIONAL_PINNED_EDITS)
        del pinned["editing"]["add_audio_track"]

        with self.assertRaises(ValueError):
            compare_pinned_editing(pinned, pinned["editing"])

    def test_compares_section_content_and_scene_metadata_after_redo(self):
        names = ORIGINAL_PINNED_EDITS | ADDITIONAL_PINNED_EDITS | ARRANGEMENT_AND_SESSION_PINNED_EDITS
        section = {"redo": {"clips": [{"startBeat": 9, "notes": [{"pitch": 61}]}]}}
        scene = {"redo": {"scenes": [{"index": 3, "name": "Synthetic scene"}]}}
        pinned = transcript(names, duplicate_section_with_content=section, move_scene=scene)
        ndms = dict(pinned["editing"])
        self.assertEqual(compare_pinned_editing(pinned, ndms)["matches"], sorted(names))

        ndms["duplicate_section_with_content"] = {"redo": {"clips": []}}
        ndms["move_scene"] = {"redo": {"scenes": [{"index": 1, "name": "Synthetic scene"}]}}
        report = compare_pinned_editing(pinned, ndms)
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["differences"], {
            "duplicate_section_with_content": {
                "pinned": section, "ndms": ndms["duplicate_section_with_content"],
            },
            "move_scene": {"pinned": scene, "ndms": ndms["move_scene"]},
        })

    def test_rejects_partial_arrangement_and_session_reference(self):
        names = ORIGINAL_PINNED_EDITS | ADDITIONAL_PINNED_EDITS | ARRANGEMENT_AND_SESSION_PINNED_EDITS
        pinned = transcript(names - {"clear_session_slot"})

        with self.assertRaises(ValueError):
            compare_pinned_editing(pinned, pinned["editing"])

    def test_reports_rack_device_undo_difference_with_the_full_reference(self):
        names = (ORIGINAL_PINNED_EDITS | ADDITIONAL_PINNED_EDITS
                 | ARRANGEMENT_AND_SESSION_PINNED_EDITS | {"set_device_params"})
        before = [0.5, 0.25, 0.5, 0.25]
        after = [0.75, 0.125, 0.5, 0.25]
        pinned_edit = {"rejected": True, "history": {
            "before": before, "after": after, "undone": False,
            "undo": after, "redone": False, "redo": after,
        }}
        ndms_edit = {"rejected": True, "history": {
            "before": before, "after": after, "undone": True,
            "undo": before, "redone": True, "redo": after,
        }}
        pinned = transcript(names, set_device_params=pinned_edit)
        ndms = {**pinned["editing"], "set_device_params": ndms_edit}

        report = compare_pinned_editing(pinned, ndms)

        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["matches"], sorted(names - {"set_device_params"}))
        self.assertEqual(report["differences"], {
            "set_device_params": {"pinned": pinned_edit, "ndms": ndms_edit},
        })

    def test_marks_comparison_without_reference_not_run(self):
        self.assertEqual(compare_pinned_editing(None, {})["status"], "not_run")
