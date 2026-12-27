#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

"""Compare one synthetic MIDI note for every P17 instrument through the offline ABI."""

import argparse
import ctypes as c
import os
from pathlib import Path
import re
import subprocess
import struct
import sys
import time

from bench import BLOCK, FIXTURE, RATE, REPO, digest, isolated_env, read_json, write_json
from cases import P17, TOLERANCE, prepare_preset, read_pcm


PITCH = 36
VELOCITY = 91
NOTE_ON = 2 * BLOCK
NOTE_OFF = 56 * BLOCK
FRAMES = 8 * RATE
AUDIBLE = 1e-7
FIXED_SYNTH = REPO / "crates/instruments/tests/reference/synth.bin"


class MosaicStatus(c.Structure):
    _fields_ = [(name, c.c_int32) for name in ("state", "done", "total", "missing", "zones", "serial")] + [
        (name, c.c_int64) for name in ("disk_done", "disk_total", "ram_bytes")
    ]


def require(condition, message):
    if not condition:
        raise ValueError(message)


def bind(library, name, result, *args):
    function = getattr(library, f"nota_{name}")
    function.restype = result
    function.argtypes = args
    return function


def probe(library_path, directory):
    library = c.CDLL(str(library_path))
    ptr, i32, f32, f64 = c.c_void_p, c.c_int32, c.c_float, c.c_double
    version = bind(library, "engine_version", c.c_char_p)().decode()
    create = bind(library, "engine_create", ptr)
    destroy = bind(library, "engine_destroy", None, ptr)
    render_at = bind(library, "engine_render_offline_at", i32, ptr, c.POINTER(f32), i32, f64)
    render = bind(library, "engine_render_offline", i32, ptr, c.POINTER(f32), i32)
    threads = bind(library, "engine_set_render_threads", i32, ptr, i32)
    pan_law = bind(library, "engine_set_pan_law", i32, ptr, i32, i32)
    play = bind(library, "transport_play", i32, ptr)
    tempo = bind(library, "transport_set_bpm", i32, ptr, f64)
    add_track = bind(library, "engine_add_instrument_track", i32, ptr)
    set_kind = bind(library, "track_set_builtin_instrument", i32, ptr, i32, i32)
    get_kind = bind(library, "track_instrument_kind", i32, ptr, i32)
    set_gain = bind(library, "track_set_volume", i32, ptr, i32, f32)
    set_state = bind(library, "plugin_set_state", i32, ptr, i32, i32, c.c_char_p, i32)
    set_root = bind(library, "path_root_set", None, c.c_char_p, c.c_char_p)
    mosaic_program = bind(library, "track_mosaic_set_program", i32, ptr, i32, c.c_char_p, i32)
    mosaic_status = bind(library, "track_mosaic_status", i32, ptr, i32, c.POINTER(MosaicStatus))
    note_on = bind(library, "track_note_on", i32, ptr, i32, i32, f32)
    note_off = bind(library, "track_note_off", i32, ptr, i32, i32)
    sounding = bind(library, "track_sounding_notes", i32, ptr, i32, c.POINTER(c.c_uint64))
    voices = bind(library, "track_active_voices", i32, ptr, i32)

    def render_case(slug, kind, with_note, row):
        engine = create()
        require(engine, "engine creation failed")
        try:
            block = (f32 * (BLOCK * 2))()
            require(threads(engine, 0) == 0 and pan_law(engine, 0, 0) == 0, "engine setup failed")
            require(render_at(engine, block, BLOCK, RATE) == 0, "sample rate setup failed")
            track = add_track(engine)
            require(track > 0, "instrument track creation failed")
            require(set_gain(engine, track, 0.0625 if kind == 12 else 0.25) == 0, "gain setup failed")
            require(set_kind(engine, track, kind) == 0, "instrument selection failed")
            fixture = directory.parent / "fixtures" / slug
            preset = (fixture / "plugin-states/synth.bin").read_bytes()
            if kind == 17:
                set_root(b"samples", os.fsencode(fixture))
                magic, format_version, params, length = struct.unpack_from("<4sIII", preset)
                program = preset[16:]
                require((magic, format_version, params, length) == (b"MOSC", 1, 0, len(program)),
                        "unexpected Mosaic program fixture")
                require(mosaic_program(engine, track, program, 1) == 1, "Mosaic program restore failed")
                deadline = time.monotonic() + 2
                status = MosaicStatus()
                while True:
                    require(mosaic_status(engine, track, c.byref(status)) == 1, "Mosaic status unavailable")
                    if status.state == 2:
                        break
                    require(time.monotonic() < deadline, "Mosaic sample did not load within 2 seconds")
                    time.sleep(0.001)
                row["mosaic"] = [status.done, status.total, status.missing, status.zones]
                require(row["mosaic"] == [1, 1, 0, 1], "Mosaic fixture did not load exactly one zone")

            else:
                require(set_state(engine, track, -1, preset, len(preset)) == 0, "preset restore failed")
            row["instrument_kind"] = get_kind(engine, track)
            require(tempo(engine, 120.0) == 0 and play(engine) == 0, "transport setup failed")
            bitmap = (c.c_uint64 * 2)()
            row["held_after_render"] = held = []
            row["voices_after_render"] = voice_counts = []
            with (directory / f"{slug}-{'note' if with_note else 'control'}.f32le").open("xb") as pcm:
                for frame in range(0, FRAMES, BLOCK):
                    if with_note and frame == NOTE_ON:
                        require(note_on(engine, track, PITCH, VELOCITY / 127) == 0, "note-on failed")
                    if with_note and frame == NOTE_OFF:
                        require(note_off(engine, track, PITCH) == 0, "note-off failed")
                    require(render(engine, block, BLOCK) == 0, f"offline render failed at frame {frame}")
                    pcm.write(bytes(block))
                    count = sounding(engine, track, bitmap)
                    held.append([count, *bitmap])
                    voice_counts.append(voices(engine, track))
        except ValueError as error:
            row["error"] = str(error)
        finally:
            destroy(engine)
    rows = {}
    for slug, (kind, _) in P17.items():
        rows[slug] = {"note": {}, "control": {}}
        for variant, row in rows[slug].items():
            render_case(slug, kind, variant == "note", row)
    write_json(directory / "probe.json", {"version": version, "rows": rows})


def assess(row, directory, slug, kind):
    note, control = row["note"], row["control"]
    if "error" in note or "error" in control:
        return None
    active = [1, 1 << PITCH, 0]
    silent = [0, 0, 0]
    for variant, sample in row.items():
        held = sample.pop("held_after_render")
        expected = [active if variant == "note" and NOTE_ON <= frame < NOTE_OFF else silent
                    for frame in range(0, FRAMES, BLOCK)]
        sample["held_mismatches"] = {str(i * BLOCK): value for i, value in enumerate(held) if value != expected[i]}
        sample["held_blocks"] = len(held)
        active_blocks = [i * BLOCK for i, value in enumerate(held) if value == active]
        sample["first_held_block"] = active_blocks[0] if active_blocks else None
        sample["first_released_block"] = next((i * BLOCK for i, value in enumerate(held)
                                               if active_blocks and i * BLOCK > active_blocks[0] and value == silent),
                                              None)
        counts = sample.pop("voices_after_render")
        sample["peak_active_voices"] = max(counts)
        sample["last_active_voice_block"] = next((i * BLOCK for i in reversed(range(len(counts))) if counts[i] > 0),
                                                 None)
        sample["active_voices_at_capture_end"] = counts[-1]
        sample["pcm_sha256"] = digest(directory / f"{slug}-{variant}.f32le")
    try:
        pcm = read_pcm(directory / f"{slug}-note.f32le", FRAMES)
        idle = read_pcm(directory / f"{slug}-control.f32le", FRAMES, allow_silence=True)
    except ValueError as error:
        row["error"] = str(error)
        return None
    response = [n - c for n, c in zip(pcm, idle)]
    onset, end = None, None
    for i, sample in enumerate(response):
        if abs(sample) > AUDIBLE:
            if onset is None:
                onset = i // 2
            end = i // 2
    tail_fits = end is not None and end < FRAMES - BLOCK
    row.update(first_response_frame=onset, last_response_frame_in_capture=end,
               last_release_tail_frame=end if tail_fits and end >= NOTE_OFF else None,
               held_response_peak=max(map(abs, response[2 * NOTE_ON:2 * NOTE_OFF])),
               note_peak=max(map(abs, pcm)), control_peak=max(map(abs, idle)))
    gate_matches = all(s["instrument_kind"] == kind and s["held_blocks"] == FRAMES // BLOCK
                       and not s["held_mismatches"] for s in (note, control))
    if kind == 11:
        # Flux's oscillator noise continues after the voice retires, at the no-note floor.
        terminal_peak = max(map(abs, pcm[-2 * BLOCK:]))
        last_voice = note["last_active_voice_block"]
        tail_fits = (note["peak_active_voices"] == 1 and note["active_voices_at_capture_end"] == 0
                     and control["peak_active_voices"] == 0 and last_voice >= NOTE_OFF
                     and terminal_peak <= row["control_peak"] + TOLERANCE)
        row["capture_end_note_peak"] = terminal_peak
        row["tail_status"] = "VOICE_RETIRED_AT_CONTROL_NOISE_FLOOR" if tail_fits else "FAIL"
    else:
        row["tail_status"] = "RESPONSE_BELOW_THRESHOLD_IN_FINAL_BLOCK" if tail_fits else "FAIL"
    row["status"] = "PASS" if (gate_matches and onset is not None and NOTE_ON <= onset < NOTE_OFF
                               and tail_fits and row["held_response_peak"] > 1e-4) else "FAIL"
    return pcm, idle, response


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path, help="capture.json from tools/reference/capture.sh")
    parser.add_argument("rust", type=Path, help="Rust libnota_engine.dylib")
    parser.add_argument("rust_hashes", type=Path, help="SHA-256 manifest from the Rust build")
    parser.add_argument("rust_tree", type=Path, help="build receipt containing the Rust source Git tree ID")
    parser.add_argument("work", type=Path, help="existing empty output directory outside the checkout")
    args = parser.parse_args()
    require(sys.byteorder == "little", "expected little-endian PCM")
    capture = read_json(args.capture)
    commit = read_json(FIXTURE / "reference.json")["original_commit"]
    require(capture["original_commit"] == commit, "capture does not use the pinned Nota commit")
    original = Path(capture["library"]["path"])
    rust = args.rust.resolve(strict=True)
    require(original.is_absolute(), "capture library path must be absolute")
    expected_rust = [match[1] for line in args.rust_hashes.read_text().splitlines()
                     if (match := re.fullmatch(r"([0-9a-f]{64})\s+\*?(.*)", line)) and match[2] == rust.name]
    tree = args.rust_tree.read_text().strip()
    require(re.fullmatch(r"[0-9a-f]{40}", tree), "Rust source tree receipt must contain a Git tree ID")
    hashes = {side: digest(path) for side, path in (("original", original), ("rust", rust))}
    require(hashes["original"] == capture["library"]["sha256"], "Nota library SHA-256 mismatch")
    require([hashes["rust"]] == expected_rust, "Rust library SHA-256 mismatch or ambiguous manifest")
    require(hashes["original"] != hashes["rust"], "both libraries have the same SHA-256")
    work = args.work.resolve(strict=True)
    require(work.is_dir() and not any(work.iterdir()) and not work.is_relative_to(REPO),
            "work must be an empty directory outside the checkout")

    rows = {}
    for slug, (kind, source) in P17.items():
        fixture = work / "fixtures" / slug
        fixture.mkdir(parents=True)
        prepare_preset(fixture, FIXED_SYNTH, kind, source, mosaic_range=(PITCH, PITCH))
        rows[slug] = {"kind": kind, "preset": source, "fixture_sha256": {
            str(path.relative_to(fixture)): digest(path) for path in sorted(fixture.rglob("*")) if path.is_file()
        }}

    sources = {}
    for side, library in (("original", original), ("rust", rust)):
        directory = work / side
        directory.mkdir()
        data = directory / "nota-data"
        data.mkdir()
        env = isolated_env()
        env["NOTA_DATA_DIR"] = str(data)
        with (directory / "probe.log").open("xb") as log:
            subprocess.run([sys.executable, "-B", str(Path(__file__).resolve()), "--probe", library, directory],
                           cwd=directory,
                           env=env, stdout=log, stderr=subprocess.STDOUT, check=True, timeout=45)
        result = read_json(directory / "probe.json")
        version = result["version"]
        require(version == capture["library"]["version"] if side == "original" else version.endswith("-ndms"),
                f"unexpected {side} version {version}")
        sources[side] = {"library_path": str(library), "sha256": hashes[side], "version": version}
        for slug, row in rows.items():
            row[side] = result["rows"][slug]
    sources["original"].update(commit=commit, capture_sha256=digest(args.capture))
    sources["rust"].update(build_receipt_tree=tree, hashes_sha256=digest(args.rust_hashes),
                           tree_receipt_sha256=digest(args.rust_tree))

    for slug, row in rows.items():
        original_pcm, rust_pcm = (assess(row[side], work / side, slug, row["kind"]) for side in sources)
        passed = False
        if original_pcm is not None and rust_pcm is not None:
            row["pcm_max_abs_delta"] = {name: max(abs(a - b) for a, b in zip(original, rust))
                                        for name, original, rust in zip(("note", "control", "response"),
                                                                        original_pcm, rust_pcm)}
            row["response_timing_matches"] = all(row["original"][key] == row["rust"][key]
                                                 for key in ("first_response_frame", "last_response_frame_in_capture"))
            if row["kind"] == 11:
                row["response_timing_matches"] &= (
                    row["original"]["note"]["last_active_voice_block"] == row["rust"]["note"]["last_active_voice_block"]
                )
            passed = (all(row[side]["status"] == "PASS" for side in sources)
                      and max(row["pcm_max_abs_delta"].values()) <= TOLERANCE and row["response_timing_matches"])
        row["status"] = "PASS" if passed else "FAIL"
    passed = all(row["status"] == "PASS" for row in rows.values())
    write_json(work / "single-note.json", {
        "status": "PASS" if passed else "FAIL", "sources": sources, "sample_rate_hz": RATE,
        "frames": FRAMES, "block_frames": BLOCK, "audible_threshold": AUDIBLE, "tolerance": TOLERANCE,
        "input": {"pitch": PITCH, "velocity": VELOCITY, "note_on_frame": NOTE_ON, "note_off_frame": NOTE_OFF},
        "instruments": rows,
    })
    print(f"{sum(row['status'] == 'PASS' for row in rows.values())}/{len(rows)} PASS: {work / 'single-note.json'}")
    return 0 if passed else 1


if __name__ == "__main__":
    try:
        if len(sys.argv) == 4 and sys.argv[1] == "--probe":
            probe(Path(sys.argv[2]), Path(sys.argv[3]))
        else:
            sys.exit(main())
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
