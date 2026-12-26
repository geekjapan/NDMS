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
        self.assertNotIn("LiveRecordTests.SessionAudioTake", project)
        self.assertNotIn("GlobalRoutingTests.Run", project)
        self.assertFalse(any(case.startswith("Program.") for case in project))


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
