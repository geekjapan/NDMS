#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Time a track click through to the corresponding mixer pixels in a fresh Xvfb."""

import argparse
import ctypes as c
import hashlib
import json
import os
import secrets
import select
import statistics
import subprocess
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path


@contextmanager
def process(*command, **options):
    with subprocess.Popen(command, **options) as child:
        try:
            yield child
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    child.kill()


@contextmanager
def display(home):
    # Never adopt a user's display, settings, session bus, audio server or sound card.
    os.environ.clear()
    os.environ.update(
        PATH=os.defpath, HOME=str(home), XAUTHORITY=str(home / ".Xauthority"),
        XDG_RUNTIME_DIR=str(home), NDMS_DESKTOP_STATE_DIR=str(home / "state"),
        LANG="C.UTF-8", LIBGL_ALWAYS_SOFTWARE="1", GALLIUM_DRIVER="llvmpipe",
        NDMS_NO_AUDIO_DEVICE="1", NDMS_NO_MIDI_DEVICE="1", PULSE_SERVER="unix:/tmp/no-pulse",
        DBUS_SESSION_BUS_ADDRESS="unix:path=/tmp/no-bus",
    )
    auth = Path(os.environ["XAUTHORITY"])
    auth.touch(mode=0o600)
    cookie = secrets.token_hex(16)

    def authorize(number):
        subprocess.run(["xauth", "-q"], input=f"add :{number} . {cookie}\n",
                       text=True, check=True, timeout=5)

    authorize(0)
    with process("Xvfb", "-screen", "0", "1520x1000x24", "-nolisten", "tcp",
                 "-auth", str(auth), "-noreset", "-displayfd", "1",
                 stdout=subprocess.PIPE) as server:
        if not select.select([server.stdout], [], [], 10)[0]:
            raise TimeoutError("Xvfb did not start")
        number = int(server.stdout.readline())
        authorize(number)
        os.environ["DISPLAY"] = f":{number}"
        with process("openbox", stdout=subprocess.DEVNULL) as wm:
            deadline = time.monotonic() + 10
            while b"window id" not in subprocess.run(["xprop", "-root", "_NET_SUPPORTING_WM_CHECK"],
                                                     capture_output=True, timeout=2).stdout:
                if wm.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("Openbox did not start")
                time.sleep(0.05)
            yield


def bind(library, name, result, *args):
    fn = getattr(library, name)
    fn.restype = result
    fn.argtypes = args
    return fn


def measure(binary, project):
    x11 = c.CDLL("libX11.so.6")
    xtest = c.CDLL("libXtst.so.6")
    ptr, word, int32, uint = c.c_void_p, c.c_ulong, c.c_int, c.c_uint
    connection = bind(x11, "XOpenDisplay", ptr, c.c_char_p)(None)
    if not connection:
        raise RuntimeError("Cannot open private X display")
    root = bind(x11, "XDefaultRootWindow", word, ptr)(connection)
    capture = bind(x11, "XGetImage", ptr, ptr, word, int32, int32, uint, uint, word, int32)
    pixel = bind(x11, "XGetPixel", word, ptr, int32, int32)
    destroy = bind(x11, "XDestroyImage", int32, ptr)
    flush = bind(x11, "XFlush", int32, ptr)
    button = bind(xtest, "XTestFakeButtonEvent", int32, ptr, uint, int32, word)
    move = bind(xtest, "XTestFakeMotionEvent", int32, ptr, int32, int32, int32, word)

    # The mixer mirror is separate from the hovered arrangement button.
    off, on = 0x282C31, 0x443628

    def matches(color):
        image = capture(connection, root, 111, 889, 4, 9, 0xFFFFFF, 2)
        if not image:
            raise RuntimeError("XGetImage failed")
        try:
            return pixel(image, 0, 0) == color and pixel(image, 3, 8) == color
        finally:
            destroy(image)

    def click():
        for state in (1, 0):
            if not button(connection, 1, state, 0):
                raise RuntimeError("XTest click failed")
        flush(connection)

    def point(x, y):
        if not move(connection, 0, x, y, 0):
            raise RuntimeError("XTest move failed")
        flush(connection)

    def wait_for(color):
        deadline = time.perf_counter_ns() + 5_000_000_000
        while not matches(color):
            if child.poll() is not None or time.perf_counter_ns() > deadline:
                raise RuntimeError(f"Expected mixer pixels {color:06x}; check layout and scale")
            time.sleep(0.001)
        return time.perf_counter_ns()

    elapsed = []
    start = time.perf_counter_ns()
    with process(str(binary), str(project), stdout=subprocess.DEVNULL) as child:
        ready = wait_for(off)
        point(242, 392)
        time.sleep(0.018)
        for sample in range(100):
            expected = on if sample % 2 == 0 else off
            if matches(expected):
                raise RuntimeError("Mixer changed before input")
            before = time.perf_counter_ns()
            click()
            after = wait_for(expected)
            if not sample:
                first = after
            elapsed.append((after - before) / 1e6)
            time.sleep(0.088)

        if not matches(off):
            raise RuntimeError("Mismatch after the final release")
        subprocess.run(["wmctrl", "-c", ":ACTIVE:"], check=True, timeout=5)
        time.sleep(0.45)
        if child.poll() is None:
            point(680, 538)  # Discard only the edits in our own temporary project.
            time.sleep(0.05)
            click()
        if child.wait(timeout=5):
            raise RuntimeError("Unexpected desktop exit")
    bind(x11, "XCloseDisplay", int32, ptr)(connection)
    return {
        "first_draw_ms": (ready - start) / 1e6,
        "first_edit_ms": (first - start) / 1e6,
        "median_ms": statistics.median(elapsed),
        "p95_ms": sorted(elapsed)[94],
        "max_ms": max(elapsed),
        "samples_ms": elapsed,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("desktop", type=Path)
    binary = parser.parse_args().desktop.resolve(strict=True)
    if Path("/dev/snd").exists() or Path("/dev/dsp").exists():
        parser.error("Run in an isolated Linux environment without audio devices")
    with tempfile.TemporaryDirectory() as temp:
        home = Path(temp)
        project = home / "Blank 100.nota"
        project.mkdir()
        manifest = project / "project.json"
        source = json.dumps({
            "formatVersion": 39,
            "uid": "43445566-7788-4000-b111-102030405060",
            "transport": {"bpm": 120},
            "tracks": [
                {"type": 0, "name": f"Channel {i:03}", "volume": 0.75,
                 "pan": 0, "audioClips": []} for i in range(1, 101)
            ],
        }).encode()
        manifest.write_bytes(source)
        with display(home):
            report = measure(binary, project)
        if manifest.read_bytes() != source:
            raise RuntimeError("Source changed after discard")
    with binary.open("rb") as file:
        report["desktop_sha256"] = hashlib.file_digest(file, "sha256").hexdigest()
    report["source_sha256"] = hashlib.sha256(source).hexdigest()
    report["within_absolute_limits"] = report["p95_ms"] <= 50 and report["first_edit_ms"] <= 3000
    print(json.dumps(report, indent=2))
    if not report["within_absolute_limits"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
