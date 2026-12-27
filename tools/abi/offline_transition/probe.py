#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Exercise the offline and device callback ABI on one library in one process."""

import argparse
import ctypes as c
import json
import math
import tempfile
from pathlib import Path

FRAMES = 4
SAMPLES = 2 * FRAMES
OK, INVALID_ARG, ALREADY_RUNNING = 0, 2, 4
MARKER = 0.25


def exercise(lib, null_drivers):
    def bind(name, result, *arguments):
        fn = getattr(lib, "nota_" + name)
        fn.restype, fn.argtypes = result, arguments
        return fn

    handle, status, rate, pcm = c.c_void_p, c.c_int32, c.c_double, c.POINTER(c.c_float)
    create = bind("engine_create", handle)
    destroy = bind("engine_destroy", None, handle)
    data_dir = bind("set_data_dir", status, c.c_char_p)
    set_mode = bind("engine_set_offline_render", status, handle, status, rate)
    set_bpm = bind("transport_set_bpm", status, handle, rate)
    seek = bind("transport_seek", status, handle, rate)
    play = bind("transport_play", status, handle)
    pause = bind("transport_stop", status, handle)
    playing = bind("transport_is_playing", status, handle)
    running = bind("engine_is_running", status, handle)
    device_rate = bind("engine_sample_rate", rate, handle)
    beat = bind("transport_position_beats", rate, handle)
    offline = bind("engine_render_offline", status, handle, pcm, status)
    offline_at = bind("engine_render_offline_at", status, handle, pcm, status, rate)
    device = bind("engine_render_device_block", status, handle, pcm, status)
    device_cue = bind("engine_render_device_block_cue", status, handle, pcm, pcm, status)
    start = bind("engine_start", status, handle)
    if null_drivers is not None:
        install = null_drivers.install_null_drivers
        install.argtypes, install.restype = (handle,), status
        if install(c.cast(start, handle)) != 1:
            raise RuntimeError("Null drivers could not be registered on this Nota engine")

    with tempfile.TemporaryDirectory(prefix="ndms-offline-") as config:
        assert data_dir(config.encode()) == OK
        engine = create()
        assert engine
        main = (c.c_float * (SAMPLES + 1))()
        cue = (c.c_float * (SAMPLES + 1))()

        def check(label, call, result, main_written=False, cue_written=False):
            main[:] = cue[:] = [MARKER] * (SAMPLES + 1)
            actual = call()
            assert actual == result, (label, actual, result)
            for output, written in ((main, main_written), (cue, cue_written)):
                assert output[:SAMPLES] == [0.0 if written else MARKER] * SAMPLES, label
                assert output[SAMPLES] == MARKER, label
            print(json.dumps({
                "case": label,
                "result": actual,
                "main_written": SAMPLES if main_written else 0,
                "cue_written": SAMPLES if cue_written else 0,
                "playing": playing(engine),
                "backend_running": running(engine),
                "backend_rate": device_rate(engine),
                "beat": beat(engine),
            }))

        def check_position(frames, sample_rate):
            target = 2 * frames / sample_rate
            actual = beat(engine)
            assert math.isclose(actual, target, rel_tol=0, abs_tol=1e-12), (actual, target)

        try:
            assert set_bpm(engine, 120.0) == seek(engine, 0.0) == play(engine) == OK
            check("offline default", lambda: offline(engine, main, FRAMES), OK, True)
            assert playing(engine) == 1 and running(engine) == 0
            check_position(FRAMES, 44_100)
            check("select render rate", lambda: set_mode(engine, 1, 48_000), OK)
            check_position(FRAMES, 44_100)
            check("keep current rate", lambda: set_mode(engine, 0, -0.0), OK)
            check_position(FRAMES, 44_100)
            check("offline current", lambda: offline(engine, main, FRAMES), OK, True)
            check_position(2 * FRAMES, 48_000)
            check("offline explicit", lambda: offline_at(engine, main, FRAMES, 96_000), OK, True)
            check_position(3 * FRAMES, 96_000)
            check("device simulation", lambda: device(engine, main, FRAMES), OK, True)
            check("device cue simulation", lambda: device_cue(engine, main, cue, FRAMES), OK, True, True)
            check_position(5 * FRAMES, 96_000)

            before = beat(engine)
            for invalid in (-1.0, math.nan, math.inf, -math.inf):
                check(f"switch rate {invalid}", lambda: set_mode(engine, 1, invalid), INVALID_ARG)
            for invalid in (-1.0, 0.0, -math.inf):
                check(f"render rate {invalid}", lambda: offline_at(engine, main, FRAMES, invalid), INVALID_ARG)
            check("null switch handle", lambda: set_mode(None, 1, 48_000), INVALID_ARG)
            check("null output", lambda: offline(engine, None, FRAMES), INVALID_ARG)
            check("null engine", lambda: offline_at(None, main, FRAMES, 48_000), INVALID_ARG)
            check("zero frames", lambda: offline(engine, main, 0), INVALID_ARG)
            check("negative device frames", lambda: device(engine, main, -1), INVALID_ARG)
            check("null device main", lambda: device_cue(engine, None, cue, FRAMES), INVALID_ARG)
            assert beat(engine) == before and playing(engine) == 1

            if null_drivers is not None:
                stop = bind("engine_stop", status, handle)
                silent = bind("audio_silent_fallback", status, handle)
                assert start(engine) == OK
                assert running(engine) == 1 and playing(engine) == 1 and silent(engine) == 1
                check("active switch", lambda: set_mode(engine, 1, 48_000), ALREADY_RUNNING)
                for rate in (-0.0, 0.0, 0.5, 48_000.5, 2**32):
                    check(f"active switch {rate}", lambda: set_mode(engine, 1, rate), ALREADY_RUNNING)
                for invalid in (-1.0, math.nan, math.inf, -math.inf):
                    check(f"active switch invalid {invalid}", lambda: set_mode(engine, 1, invalid), INVALID_ARG)
                check("active offline", lambda: offline(engine, main, FRAMES), OK, True)
                check("active device", lambda: device(engine, main, FRAMES), ALREADY_RUNNING)
                check("active device cue", lambda: device_cue(engine, main, cue, FRAMES), ALREADY_RUNNING)
                active_rate = device_rate(engine)
                assert beat(engine) == before and stop(engine) == OK and running(engine) == 0
                check("offline after active control", lambda: offline(engine, main, FRAMES), OK, True)
                check_position(6 * FRAMES, active_rate)

                # The header requires stopping before the explicit call. Isolate its side effects.
                before = beat(engine)
                assert start(engine) == OK and running(engine) == 1 and silent(engine) == 1
                check("active offline explicit", lambda: offline_at(engine, main, FRAMES, 96_000), OK, True)
                check("active explicit invalid rate", lambda: offline_at(engine, main, FRAMES, 0), INVALID_ARG)
                assert beat(engine) == before and stop(engine) == OK and running(engine) == 0
                check("offline after stop", lambda: offline(engine, main, FRAMES), OK, True)
                check_position(7 * FRAMES, 96_000)

                assert pause(engine) == set_mode(engine, 1, 96_000) == seek(engine, 1.0) == OK
                check("paused before restart", lambda: offline(engine, main, FRAMES), OK, True)
                check_position(48_000, 96_000)
                assert start(engine) == OK and running(engine) == 1 and silent(engine) == 1
                restarted_rate = device_rate(engine)
                assert stop(engine) == OK and running(engine) == 0 and playing(engine) == 0
                check("paused after restart", lambda: offline(engine, main, FRAMES), OK, True)
                check_position(48_000, restarted_rate)

                assert set_mode(engine, 1, 96_000) == seek(engine, 1.0) == OK
                assert start(engine) == OK and running(engine) == 1 and silent(engine) == 1
                assert stop(engine) == OK and running(engine) == 0 and playing(engine) == 0
                check("paused seek across restart", lambda: offline(engine, main, FRAMES), OK, True)
                check_position(restarted_rate / 2, restarted_rate)
                assert play(engine) == OK

            assert set_mode(engine, 1, 96_000) == seek(engine, 0.0) == OK
            check("NaN render rate", lambda: offline_at(engine, main, FRAMES, math.nan), OK, True)
            check_position(FRAMES, 96_000)
            check("implicit after NaN", lambda: offline(engine, main, FRAMES), OK, True)
            check_position(2 * FRAMES, 96_000)

            for fractional in (48_000.5, 0.5):
                assert set_mode(engine, 1, 48_000) == seek(engine, 0.0) == OK
                before = beat(engine)
                check(f"fractional switch {fractional}", lambda: set_mode(engine, 1, fractional), OK)
                assert beat(engine) == before
                check(f"implicit after switch {fractional}", lambda: offline(engine, main, FRAMES), OK, True)
                check_position(FRAMES, fractional)
                assert set_mode(engine, 1, 48_000) == seek(engine, 0.0) == OK
                check(f"fractional render {fractional}", lambda: offline_at(engine, main, FRAMES, fractional), OK, True)
                check_position(FRAMES, fractional)
            check("NaN after fractional render", lambda: offline_at(engine, main, FRAMES, math.nan), OK, True)
            check_position(2 * FRAMES, 0.5)

            before = beat(engine)
            assert seek(engine, 1.0) == pause(engine) == set_mode(engine, 1, 48_000.5) == OK
            assert playing(engine) == 1 and beat(engine) == before
            check("stop after pending seek", lambda: offline(engine, main, FRAMES), OK, True)
            assert playing(engine) == 0 and beat(engine) == 1.0
            assert seek(engine, 4.0) == play(engine) == OK
            assert playing(engine) == 0 and beat(engine) == 1.0
            check("play after pending seek", lambda: offline(engine, main, FRAMES), OK, True)
            assert playing(engine) == 1
            check_position(96_001 + FRAMES, 48_000.5)
        finally:
            destroy(engine)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("library", type=Path)
    parser.add_argument("--native", action="store_true")
    parser.add_argument("--null-drivers", type=Path)
    args = parser.parse_args()
    if args.null_drivers and not args.native:
        parser.error("--null-drivers requires the pinned native library")
    library = c.CDLL(str(args.library.resolve(strict=True)))
    drivers = c.CDLL(str(args.null_drivers.resolve(strict=True))) if args.null_drivers else None
    exercise(library, drivers)


if __name__ == "__main__":
    main()
