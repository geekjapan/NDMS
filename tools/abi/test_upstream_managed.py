# SPDX-License-Identifier: AGPL-3.0-only
import unittest

from upstream_managed.run import (
    EXTENDED_SUITES,
    PROJECT_NOT_RUN,
    PROJECT_SUITES,
    SUITES,
    assertion_status,
)


class ProjectMethodsTest(unittest.TestCase):
    def test_project_additions_do_not_rerun_projected_methods_or_capture(self):
        offline = {
            case for cases in (SUITES | EXTENDED_SUITES).values() for case in cases
        }
        project = [case for cases in PROJECT_SUITES.values() for case in cases]
        self.assertEqual(len(project), len(set(project)))
        self.assertTrue(offline.isdisjoint(project))
        self.assertTrue(set(PROJECT_NOT_RUN).isdisjoint(project))
        self.assertIn("MultiInputRecordTests.Run", project)
        self.assertIn("SoundFontMosaicTests.Run", project)
        self.assertNotIn("LiveRecordTests.SessionAudioTake", project)
        self.assertNotIn("GlobalRoutingTests.Run", project)
        self.assertFalse(any(case.startswith("Program.") for case in project))

    def test_synthetic_outputs_and_read_only_route_queries_are_separate(self):
        output = PROJECT_SUITES["project_midi_outputs"]
        self.assertIn("MidiRoutingTests.ArpSessionClipToChannel5", output)
        self.assertIn("MidiRoutingTests.OutputRoleRebind", output)
        self.assertIn("MidiFanInTests.Session", output)
        self.assertIn("ExternalMidiReleaseTests.Run", output)

        self.assertIn("MidiFanInTests.HybridOwnershipHandback", output)
        self.assertEqual(
            set(PROJECT_SUITES["project_midi_overview"]),
            {"MidiRoutingTests.RoutesOverview", "MidiRoutingTests.MultipleSourceOverview"},
        )
        selected = {case for cases in PROJECT_SUITES.values() for case in cases}
        for method in (
            "MidiRoutingTests.Run",
            "MidiFanInTests.Run",
            "RemoteTests.Run",
        ):
            with self.subTest(method=method):
                self.assertNotIn(method, selected)
                self.assertIn(method, PROJECT_NOT_RUN)


class AssertionStatusTest(unittest.TestCase):
    def test_skip_reports_are_not_assertions_about_skipped_data(self):
        for label in (
            "SKIP: no device",
            " [skipped] not available",
            "session audio take: no MIDI preview (skipped — no capture device here)",
            "overload check skipped: one thread already meets the deadline",
            "assistant: embedding check skipped (no runtime)",
        ):
            with self.subTest(label=label):
                self.assertEqual(assertion_status(True, label), "not_run")
                self.assertEqual(assertion_status(False, label), "fail")

        for label in (
            "the MIDI effect and the instrument are skipped (2, 2, 0,3,4)",
            "aurora tables: a newer trailer version is skipped: parameters load, the tables stay",
            "the take says which track it skipped and why (1:InputUnavailable)",
        ):
            with self.subTest(label=label):
                self.assertEqual(assertion_status(True, label), "pass")
                self.assertEqual(assertion_status(False, label), "fail")
