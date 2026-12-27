#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""P14.05: compare two local Nota C ABI libraries without opening any devices.

Run with Python 3.11+ and an isolated TMPDIR:
    python3 tools/recording/loop_midi_parity.py /path/to/capture.json \
        /path/to/NDMS/libnota_engine.dylib

Build NDMS with cargo build --locked -p ndms-ffi. The fixed library must be from
Nota ea4778c2d0b1048340542d955fdaec28642636e7. Keep its native dependencies beside
it. The probe reports the version and SHA-256 of each supplied library.
"""
import argparse
import ctypes as C
import hashlib
import json
import os
from pathlib import Path
import tempfile


class Note(C.Structure):
    _fields_ = [
        ("pitch", C.c_int32),
        ("start", C.c_double),
        ("length", C.c_double),
        ("velocity", C.c_float),
        ("expr_id", C.c_int32),
        ("articulation_id", C.c_int32),
        ("muted", C.c_int32),
    ]


class Clip(C.Structure):
    _fields_ = [
        ("start", C.c_double),
        ("length", C.c_double),
        ("kind", C.c_int32),
        ("active", C.c_int32),
    ]


# At 48 kHz and 120 BPM each eighth of a beat is exactly 3,000 samples.
EIGHTH_BEAT = 3000
BASE = [
    (40, 0.25, 0.25),
    (41, 0.75, 0.50),
    (42, 1.50, 0.125),
    (43, 1.875, 0.50),
    (44, 2.50, 0.25),
]
FIRST_PASS = [(60, 1.375, 0.125), (61, 1.875, 0.125)]
CONTINUATION = [(61, 1.00, 0.125)]
SECOND_PASS = [(62, 1.25, 0.125)]


def probe(path, data_dir, replace):
    lib = C.CDLL(os.fspath(path))
    i, d, p = C.c_int32, C.c_double, C.c_void_p

    def bind(name, result, *args):
        fn = getattr(lib, "nota_" + name)
        fn.restype = result
        fn.argtypes = args
        return fn

    def expect(actual, expected, operation):
        if actual != expected:
            raise AssertionError(f"{path} {operation}: expected {expected!r}, got {actual!r}")

    expect(bind("set_data_dir", i, C.c_char_p)(os.fsencode(data_dir)), 0, "set_data_dir")
    version = bind("engine_version", C.c_char_p)().decode()
    engine = bind("engine_create", p)()
    if not engine:
        raise RuntimeError(f"{path}: engine_create failed")
    destroy = bind("engine_destroy", None, p)

    def ok(name, args=(), values=()):
        expect(bind(name, i, p, *args)(engine, *values), 0, name)

    try:
        ok("engine_set_offline_render", (i, d), (1, 48000.0))
        ok("transport_set_bpm", (d,), (120.0,))
        ok("transport_set_loop", (i, d, d), (1, 1.0, 2.0))
        ok("transport_set_loop_record_mode", (i,), (replace,))
        track = bind("engine_add_instrument_track", i, p)(engine)
        if track <= 0:
            raise AssertionError(f"{path}: could not add instrument track")
        expect(bind("track_add_midi_clip", i, p, i, d, d)(engine, track, 0, 3), 0, "add MIDI clip")
        base = (Note * len(BASE))(*(Note(pitch, start, length, 1.0) for pitch, start, length in BASE))
        get_clip = bind("track_get_clip_info", i, p, i, i, C.POINTER(Clip))
        get_count = bind("clip_note_count", i, p, i, i)
        get_notes = bind("clip_get_notes", i, p, i, i, C.POINTER(Note), i)
        ok("clip_set_notes", (i, i, C.POINTER(Note), i), (track, 0, base, len(base)))
        ok("track_set_armed", (i, i), (track, 1))
        ok("transport_seek", (d,), (1.25,))
        ok("engine_set_recording", (i,), (1,))
        expect(bind("engine_is_recording", i, p)(engine), 1, "is recording")
        expect(bind("engine_record_start_status", i, p)(engine), 0, "record start status")

        render = bind("engine_render_offline_at", i, p, C.POINTER(C.c_float), i, d)
        output = (C.c_float * 512)()

        def advance(eighths):
            frames = eighths * EIGHTH_BEAT
            while frames:
                block = min(frames, 256)
                expect(render(engine, output, block, 48000.0), 0, "offline render")
                frames -= block

        def on(pitch):
            ok("engine_note_on", (i, C.c_float), (pitch, 1.0))

        def off(pitch):
            ok("engine_note_off", (i,), (pitch,))

        def snapshot(label, expected):
            clip = Clip()
            expect(get_clip(engine, track, 1, C.byref(clip)), 0, f"{label} extra clip")
            expect(get_clip(engine, track, 0, C.byref(clip)), 1, f"{label} MIDI clip")
            expect((clip.start, clip.length, clip.kind, clip.active), (0.0, 3.0, 1, 1), label)
            count = get_count(engine, track, 0)
            if not 0 <= count <= len(BASE + FIRST_PASS + CONTINUATION + SECOND_PASS):
                raise AssertionError(f"{path} {label}: unexpected note count {count}")
            notes = (Note * count)()
            expect(get_notes(engine, track, 0, notes, count), count, f"{label} notes read")
            observed = sorted((n.pitch, n.start + clip.start, n.length, n.velocity) for n in notes)
            expect(observed, sorted((*note, 1.0) for note in expected), label)
            return observed

        result = {"before": snapshot("before", BASE)}
        advance(1)
        on(60)
        advance(1)
        off(60)
        advance(3)
        on(61)
        advance(2)  # Hold across beat 2.0, then release at beat 1.125.
        off(61)
        advance(1)
        ok("engine_poll")
        result["after_wrap"] = snapshot("after wrap", BASE + FIRST_PASS + CONTINUATION)

        on(62)
        advance(1)
        off(62)
        advance(1)
        ok("engine_poll")
        ok("engine_set_recording", (i,), (0,))
        ok("engine_poll")
        expect(bind("engine_is_recording", i, p)(engine), 0, "stop recording")
        expected = BASE + CONTINUATION + SECOND_PASS
        if not replace:
            expected += FIRST_PASS
        result["after_stop"] = snapshot("after stop", expected)
        return version, result
    finally:
        destroy(engine)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path, help="capture.json from tools/reference/capture.sh")
    parser.add_argument("ndms", type=Path)
    args = parser.parse_args()
    capture = json.loads(args.capture.read_text())
    if capture["original_commit"] != "ea4778c2d0b1048340542d955fdaec28642636e7":
        raise SystemExit("unexpected reference commit")
    report = {}
    for name, path in (("fixed", Path(capture["library"]["path"])), ("ndms", args.ndms)):
        path = path.resolve(strict=True)
        with path.open("rb") as library:
            digest = hashlib.file_digest(library, "sha256").hexdigest()
        if name == "fixed" and digest != capture["library"]["sha256"]:
            raise SystemExit("reference library does not match the capture")
        if name == "ndms" and digest == report["fixed"]["sha256"]:
            raise SystemExit("candidate and reference libraries are identical")
        modes = {}
        for mode, replace in (("overdub", 0), ("replace", 1)):
            with tempfile.TemporaryDirectory(prefix="ndms-loop-midi-") as data_dir:
                version, modes[mode] = probe(path, data_dir, replace)
        if version.endswith("-ndms") != (name == "ndms"):
            raise AssertionError(f"{path}: unexpected {name} engine version {version!r}")
        report[name] = {"version": version, "sha256": digest, "modes": modes}
    if report["fixed"]["modes"] != report["ndms"]["modes"]:
        raise AssertionError("Nota and NDMS note snapshots differ")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
