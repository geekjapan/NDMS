# SPDX-License-Identifier: AGPL-3.0-only

import socket
import subprocess
import sys
import unittest

from desktop_x11 import process
from gate import NotMeasured
import idle


class IdleTest(unittest.TestCase):
    def watch(self, source, **options):
        with process(sys.executable, "-c", source) as child:
            return idle.watch(child, 0.2, 0.5, window=0.3, **options)

    def test_a_sleeping_process_passes_after_a_busy_start(self):
        report = self.watch("import time\nend = time.process_time() + 0.5\n"
                            "while time.process_time() < end: pass\ntime.sleep(60)")
        self.assertEqual((report["status"], report["settled"]), ("pass", True))

    def test_a_process_that_keeps_working_fails(self):
        report = self.watch("while True: pass", settle=0.5)
        self.assertEqual((report["status"], report["settled"]), ("fail", False))
        self.assertGreater(report["cpu"], 0.2)

    def test_a_process_that_ends_is_not_measured(self):
        with self.assertRaisesRegex(NotMeasured, "status 3"):
            self.watch("raise SystemExit(3)")

    def test_reads_the_macos_clock(self):
        self.assertAlmostEqual(idle.parse_ps("  0:00.12\n"), 0.12)
        self.assertAlmostEqual(idle.parse_ps("1:02:03.50"), 3723.5)

    @unittest.skipUnless(sys.platform == "linux", "the display run is Linux only")
    def test_the_measured_desktop_cannot_open_a_network_socket(self):
        source = ("import socket\nsocket.socket(socket.AF_UNIX).close()\n"
                  "for family in (socket.AF_INET, socket.AF_INET6):\n"
                  "    try: socket.socket(family)\n    except PermissionError: continue\n    raise SystemExit(1)")
        subprocess.run([sys.executable, "-c", source], check=True, preexec_fn=idle.local_sockets_only)
        socket.socket(socket.AF_INET).close()


if __name__ == "__main__":
    unittest.main()
