# SPDX-License-Identifier: AGPL-3.0-only
import unittest

from upstream_managed.run import assertion_status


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
            "the take says which track it skipped and why (1:InputUnavailable)",
        ):
            with self.subTest(label=label):
                self.assertEqual(assertion_status(True, label), "pass")
                self.assertEqual(assertion_status(False, label), "fail")
