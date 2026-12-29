# SPDX-License-Identifier: AGPL-3.0-only

import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import gate


class JudgeTest(unittest.TestCase):
    def test_each_scenario_fails_only_above_its_limit(self):
        for limit, allowed, refused in ((gate.INSTRUCTION_LIMIT, 1_010_000, 1_010_001),
                                        (gate.TIME_LIMIT, 1_150_000, 1_150_001)):
            self.assertEqual(gate.judge([1_000_000], [allowed], limit)["status"], "pass")
            self.assertEqual(gate.judge([1_000_000], [refused], limit)["status"], "fail")
            self.assertEqual(gate.judge([1_000_000], [500_000], limit)["status"], "pass")
        # Slower repeats are noise from other processes. The fastest one is compared.
        self.assertEqual(gate.judge([100, 900], [101, 5000], gate.TIME_LIMIT)["status"], "pass")

    def test_an_unmeasured_check_is_never_a_pass(self):
        good, bad, missing = ({"status": status} for status in ("pass", "fail", "not_run"))
        self.assertEqual(gate.judge([], [5], gate.INSTRUCTION_LIMIT)["status"], "not_run")
        self.assertEqual(gate.verdict([]), "not_run")
        self.assertEqual(gate.verdict([{"instructions": good, "time": good}]), "pass")
        self.assertEqual(gate.verdict([{"instructions": missing, "time": good}]), "not_run")
        self.assertEqual(gate.verdict([{"instructions": missing, "time": good},
                                       {"instructions": missing, "time": bad}]), "fail")


@unittest.skipIf(sys.platform == "win32", "the fake programs are shell scripts")
class MeasureTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)

    def program(self, side, body):
        path = self.root / side / "scenarios"
        path.parent.mkdir(exist_ok=True)
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o700)
        return path

    def test_a_timing_suspect_is_measured_again_on_both_sides(self):
        log = self.root / "log"
        # The head starts slow and then settles at the speed of the base.
        head = (f'echo head >> {log}\n[ "$(grep -c head {log})" -gt 4 ] && echo 100 || echo 200')
        programs = {"base": self.program("base", f"echo base >> {log}\necho 100"),
                    "head": self.program("head", head)}
        rows = gate.measure(programs, ["mix-1"], lambda *_: 7, 2, 1)
        self.assertEqual(rows[0]["time"]["status"], "pass")
        sides = log.read_text().split()
        self.assertEqual(sides.count("head"), gate.ROUNDS + gate.SUSPECT_ROUNDS)
        self.assertEqual(sides.count("base"), sides.count("head"))

        always = {**programs, "head": self.program("head", "echo 200")}
        self.assertEqual(gate.measure(always, ["mix-1"], None, 2, 1)[0]["time"]["status"], "fail")

    def test_without_a_counter_the_command_exits_with_not_run(self):
        program = self.program("head", 'case "$1" in list) echo effect-base ;; time) echo 100 ;; *) exit 1 ;; esac')

        def fake_build(root, work, side, jobs):
            return program

        output = io.StringIO()
        with (patch.object(gate, "build", fake_build), patch("shutil.which", return_value=None),
              patch("sys.stdout", output),
              patch("sys.argv", ["gate.py", "--base", "HEAD", "--report", str(self.root)])):
            self.assertEqual(gate.main(), 2)
        report = json.loads((self.root / "report.json").read_text())
        self.assertEqual(report["scenarios"][0]["time"]["status"], "pass")
        self.assertEqual(report["scenarios"][0]["instructions"]["status"], "not_run")
        self.assertIn("Valgrind is not installed", output.getvalue())

    def test_valgrind_counts_only_the_measured_region(self):
        tool = self.root / "valgrind"
        tool.write_text('#!/bin/sh\nfor a in "$@"; do case "$a" in --callgrind-out-file=*) out="${a#*=}" ;; esac; done\n'
                        'case "$*" in *--collect-atstart=no*--toggle-collect=ndms_perf_region*"count mix-1 64") ;; *) exit 1 ;; esac\n'
                        'printf "events: Ir\\nsummary: 9\\ntotals: 4321\\n" > "$out"\n')
        tool.chmod(0o700)
        self.assertEqual(gate.count_with_valgrind(tool, self.root / "scenarios", "mix-1", 64), 4321)


@unittest.skipUnless(sys.platform == "linux", "single-stepping needs Linux")
class StepTest(unittest.TestCase):
    def test_counts_exactly_the_instructions_between_the_stops(self):
        with tempfile.TemporaryDirectory() as scratch:
            step, probe = Path(scratch) / "step", Path(scratch) / "probe"
            source = Path(scratch) / "probe.c"
            source.write_text('#include <signal.h>\n#include <stdlib.h>\nint main(int n, char **a) {\n'
                              '  (void)n; volatile long i = atol(a[1]);\n  raise(SIGSTOP);\n'
                              '  while (i) i = i - 1;\n  raise(SIGSTOP);\n  return 0;\n}\n')
            subprocess.run(["cc", "-O2", str(gate.SOURCES / "step.c"), "-o", str(step)], check=True)
            subprocess.run(["cc", "-O2", str(source), "-o", str(probe)], check=True)
            counts = [int(gate.output([step, probe, turns])) for turns in (100, 100, 200, 300)]
            self.assertEqual(counts[0], counts[1])
            per_turn = (counts[2] - counts[1]) / 100
            self.assertGreaterEqual(per_turn, 3)
            self.assertEqual(counts[3] - counts[2], counts[2] - counts[1])


if __name__ == "__main__":
    unittest.main()
