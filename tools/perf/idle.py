#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Check that the desktop uses almost no CPU while a stopped project is open.

Exit status 0 is a pass and 1 a failure. 2 means that the check could not run.
Linux uses a private Xvfb without network access. macOS and Windows use the current desktop.
"""

import argparse
import ctypes as c
import json
import os
from pathlib import Path
import platform
import shutil
import socket
import subprocess
import sys
import tempfile
import time

from desktop_x11 import display, process
from gate import NotMeasured

# A stopped project used no measurable CPU on Linux. This catches a view that repaints several times a second.
LIMIT = 0.05
SECONDS = 10
SETTLE = 60


def cpu_seconds(pid):
    """User and system time that one live process has used."""
    if sys.platform == "linux":
        fields = Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()
        return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    if sys.platform == "win32":
        kernel = c.WinDLL("kernel32", use_last_error=True)
        kernel.OpenProcess.restype = c.c_void_p
        handle = c.c_void_p(kernel.OpenProcess(0x1000, False, pid))
        times = [c.c_uint64() for _ in range(4)]
        try:
            if not kernel.GetProcessTimes(handle, *map(c.byref, times)):
                raise c.WinError(c.get_last_error())
        finally:
            kernel.CloseHandle(handle)
        return (times[2].value + times[3].value) / 1e7
    text = subprocess.check_output(["ps", "-o", "time=", "-p", str(pid)], text=True, timeout=5)
    return parse_ps(text)


def parse_ps(text):
    """macOS prints minutes and seconds with hundredths, such as 1:02.50."""
    seconds = 0.0
    for part in text.strip().replace("-", ":").split(":"):
        seconds = seconds * 60 + float(part)
    return seconds


def local_sockets_only():
    """Refuse every new socket but Unix ones, in this process and its children."""
    numbers = {"x86_64": 41, "aarch64": 198}
    # Load the call number, compare it, load the family, compare it, then allow or refuse.
    rules = ((0x20, 0, 0, 0), (0x15, 0, 2, numbers[platform.machine()]), (0x20, 0, 0, 16),
             (0x15, 0, 1, socket.AF_UNIX), (0x06, 0, 0, 0x7FFF0000), (0x06, 0, 0, 0x00050001))

    class Rule(c.Structure):
        _fields_ = [("code", c.c_uint16), ("yes", c.c_uint8), ("no", c.c_uint8), ("value", c.c_uint32)]

    class Program(c.Structure):
        _fields_ = [("length", c.c_uint16), ("rules", c.POINTER(Rule))]

    program = Program(len(rules), (Rule * len(rules))(*(Rule(*rule) for rule in rules)))
    prctl = c.CDLL(None, use_errno=True).prctl
    prctl.argtypes = [c.c_int, c.c_ulong, c.c_void_p, c.c_ulong, c.c_ulong]
    if prctl(38, 1, None, 0, 0) or prctl(22, 2, c.addressof(program), 0, 0):
        raise OSError(c.get_errno(), "Could not refuse network sockets")
    try:
        socket.socket(socket.AF_INET).close()
    except PermissionError:
        return
    raise RuntimeError("Network sockets are still allowed")


def share(child, duration):
    before, started = cpu_seconds(child.pid), time.monotonic()
    time.sleep(duration)
    if child.poll() is not None:
        raise NotMeasured(f"The desktop ended with status {child.returncode}")
    return (cpu_seconds(child.pid) - before) / (time.monotonic() - started)


def watch(child, limit, seconds, settle=SETTLE, window=1.0):
    """Wait for one quiet window, then measure. A process that never settles fails."""
    started = time.monotonic()
    while (use := share(child, window)) > limit:
        if time.monotonic() - started > settle:
            return {"status": "fail", "cpu": use, "limit": limit, "settled": False}
    # The time used so far shows that the desktop really started and drew something.
    before = cpu_seconds(child.pid)
    use = share(child, seconds)
    return {"status": "fail" if use > limit else "pass", "cpu": use, "limit": limit, "settled": True,
            "seconds": seconds, "startup_cpu_seconds": before}


def run(binary, limit, seconds):
    with tempfile.TemporaryDirectory(prefix="ndms-idle-", ignore_cleanup_errors=True) as scratch:
        home = Path(scratch)
        project = home / "Idle.nota"
        project.mkdir()
        (project / "project.json").write_text(json.dumps({
            "formatVersion": 39, "transport": {"bpm": 120},
            "tracks": [{"type": 0, "name": f"Channel {i}", "volume": 0.75} for i in range(1, 33)],
        }))
        command = [str(binary), str(project)]
        quiet = {"stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}
        if sys.platform != "linux":
            env = {**os.environ, "HOME": str(home), "NDMS_DESKTOP_STATE_DIR": str(home / "state"),
                   "NDMS_NO_AUDIO_DEVICE": "1", "NDMS_NO_MIDI_DEVICE": "1"}
            with process(*command, env=env, **quiet) as child:
                return watch(child, limit, seconds)
        missing = [tool for tool in ("Xvfb", "openbox", "xauth", "xdotool", "xprop") if not shutil.which(tool)]
        if missing:
            raise NotMeasured(f"Install {', '.join(missing)}")
        with display(home), process(*command, preexec_fn=local_sockets_only, **quiet) as child:
            shown = subprocess.run(["xdotool", "search", "--sync", "--onlyvisible", "--name", "^NDMS.*Idle$"],
                                   capture_output=True, timeout=SETTLE)
            if shown.returncode:
                raise NotMeasured("The desktop did not open its window")
            # Close the release notes of a first launch, as they cover the project.
            if (opened := watch(child, limit, 0.5))["settled"]:
                subprocess.run(["xdotool", "key", "Escape"], check=True, timeout=5)
                return watch(child, limit, seconds)
            return opened


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("desktop", type=Path, help="release build of ndms-desktop")
    parser.add_argument("--limit", type=float, default=LIMIT, help="largest share of one core")
    parser.add_argument("--seconds", type=float, default=SECONDS)
    args = parser.parse_args()
    try:
        report = run(args.desktop.resolve(strict=True), args.limit, args.seconds)
    except (NotMeasured, OSError, subprocess.SubprocessError) as error:
        report = {"status": "not_run", "reason": str(error)}
    print(json.dumps(report, indent=2))
    return {"pass": 0, "fail": 1}.get(report["status"], 2)


if __name__ == "__main__":
    raise SystemExit(main())
