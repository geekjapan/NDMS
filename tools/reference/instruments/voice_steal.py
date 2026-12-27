#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

"""Compare voice allocation beyond the configured limit in offline Nota and NDMS."""

import argparse
import ctypes as c
import hashlib
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import wave
from array import array


PINNED_COMMIT = "ea4778c2d0b1048340542d955fdaec28642636e7"
RATE = 48_000
BLOCK = 128
SETTLE_BLOCKS = 8
OBSERVE_BLOCKS = 8
TOLERANCE = 1e-6
RHYTHM_PADS = (36, 38, 39, 37, 42, 46, 45, 41)
CASES = {
    2: ("physical_synth", 8, {}),
    5: ("wavetable_synth", 16, {"mono": 0}),
    6: ("volt_synth", 16, {"mono": 0}),
    7: ("bass_synth", 16, {"mono": 0}),
    8: ("pendulum_synth", 24, {
        "balls": 1, "rate": 1, "sync": 0, "freerate": 0, "motion": 0,
        "quantize": 0, "spread": 0, "notelen": 1, "attack": 0,
        "release": 1, "detune": 0, "humanize": 0, "firstnote": 1,
    }),
    9: ("operator_synth", 12, {}),
    10: ("grain_synth", 8, {}),
    11: ("flux_synth", 16, {}),
    12: ("rhythm", 8, {}),
    13: ("monolith", 1, {}),
    14: ("pentad", 5, {"voicemode": 0, "polyphony": 0, "alloc": 0, "unison": 0}),
    15: ("consort", 16, {"truepoly": 1}),
    16: ("keys", 8, {"voices": 0, "relnoise": 0}),
    17: ("mosaic", 16, {"voicemode": 0, "polyphony": 0, "oldfade": 0, "relon": 0}),
    18: ("twin", 12, {"voices": 1}),
}


class MosaicStatus(c.Structure):
    _fields_ = [(name, c.c_int32) for name in (
        "state", "files_done", "files_total", "missing", "zones", "serial"
    )] + [(name, c.c_int64) for name in ("disk_done", "disk_total", "ram_bytes")]


def require(condition, message):
    if not condition:
        raise ValueError(message)


class Abi:
    def __init__(self, path):
        self.lib = c.CDLL(str(path), mode=c.RTLD_LOCAL)
        ptr, i32, f32, f64, string = c.c_void_p, c.c_int32, c.c_float, c.c_double, c.c_char_p
        signatures = {
            "engine_create": (ptr,),
            "engine_destroy": (None, ptr),
            "engine_version": (string,),
            "engine_set_offline_render": (i32, ptr, i32, f64),
            "engine_set_render_threads": (i32, ptr, i32),
            "engine_render_offline_at": (i32, ptr, c.POINTER(f32), i32, f64),
            "track_set_volume": (i32, ptr, i32, f32),
            "track_instrument_kind": (i32, ptr, i32),
            "track_active_voices": (i32, ptr, i32),
            "track_instrument_scope": (i32, ptr, i32, c.POINTER(f32), i32),
            "track_note_on": (i32, ptr, i32, i32, f32),
            "track_note_off": (i32, ptr, i32, i32),
            "track_rhythm_set_voice_sample": (i32, ptr, i32, i32, string),
            "track_set_grain_sample": (i32, ptr, i32, string, i32),
            "track_mosaic_set_program": (i32, ptr, i32, string, i32),
            "track_mosaic_status": (i32, ptr, i32, c.POINTER(MosaicStatus)),
            "path_root_set": (None, string, string),
            "plugin_param_count": (i32, ptr, i32, i32),
            "plugin_param_id": (string, ptr, i32, i32, i32),
            "plugin_param_set": (i32, ptr, i32, i32, i32, f32),
        }
        for name, _, _ in CASES.values():
            signatures[f"engine_add_{name}_track"] = (i32, ptr)
        for name, (result, *args) in signatures.items():
            function = getattr(self.lib, f"nota_{name}")
            function.restype = result
            function.argtypes = args
            setattr(self, name, function)


def setup(api, engine, kind, sample):
    name, _, settings = CASES[kind]
    ok = 0
    require(api.engine_set_offline_render(engine, 1, RATE) == ok, "offline mode")
    require(api.engine_set_render_threads(engine, 1) == ok, "render threads")
    track = getattr(api, f"engine_add_{name}_track")(engine)
    require(track > 0 and api.track_instrument_kind(engine, track) == kind, "instrument identity")
    require(api.track_set_volume(engine, track, 0.25) == ok, "track volume")
    parameters = {
        api.plugin_param_id(engine, track, -1, index): index
        for index in range(api.plugin_param_count(engine, track, -1))
    }
    for parameter, value in settings.items():
        index = parameters.get(parameter.encode())
        require(index is not None, f"missing parameter {parameter}")
        require(api.plugin_param_set(engine, track, -1, index, value) == ok, parameter)
    if kind == 10:
        require(api.track_set_grain_sample(engine, track, os.fsencode(sample), 48) == 1, "Grain sample")
    if kind == 12:
        for pad in range(len(RHYTHM_PADS)):
            require(api.track_rhythm_set_voice_sample(engine, track, pad, os.fsencode(sample)) == 1,
                    f"Rhythm sample for pad {pad}")
    if kind == 17:
        api.path_root_set(b"samples", os.fsencode(sample.parent))
        program = b"mosaic 1\nfile samples:voice-steal.wav\nzone f=0 root=48 klo=0 khi=127 lm=1 ls=512 le=4096\n"
        require(api.track_mosaic_set_program(engine, track, program, 1) == 1, "Mosaic program")
        status = MosaicStatus()
        deadline = time.monotonic() + 5
        while True:
            require(api.track_mosaic_status(engine, track, c.byref(status)) == 1, "Mosaic status")
            if status.state == 2:
                break
            require(time.monotonic() < deadline, "Mosaic load timed out")
            time.sleep(0.01)
        require((status.files_done, status.missing, status.zones) == (1, 0, 1), "Mosaic sample")
    return track


def render(api, engine, frames, blocks):
    pcm = array("f")
    for _ in range(blocks):
        require(api.engine_render_offline_at(engine, frames, BLOCK, RATE) == 0, "offline render")
        pcm.extend(frames)
    require(all(map(math.isfinite, pcm)), "non-finite PCM")
    return pcm


def replay(api, kind, sample, notes, release=None, *, velocity=91 / 127, settle=SETTLE_BLOCKS):
    engine = api.engine_create()
    require(engine, "engine creation")
    try:
        track = setup(api, engine, kind, sample)
        frames = (c.c_float * (BLOCK * 2))()
        render(api, engine, frames, 1)
        for pitch in notes:
            if pitch is not None:
                require(api.track_note_on(engine, track, pitch, velocity) == 0, f"note-on {pitch}")
            render(api, engine, frames, 1)
        render(api, engine, frames, settle)
        count = api.track_active_voices(engine, track)
        scope = (c.c_float * 160)()
        written = api.track_instrument_scope(engine, track, scope, len(scope))
        if release is not None:
            require(api.track_note_off(engine, track, release) == 0, f"note-off {release}")
        return count, scope[:written], render(api, engine, frames, OBSERVE_BLOCKS)
    finally:
        api.engine_destroy(engine)


def max_delta(left, right):
    return max(abs(a - b) for a, b in zip(left, right, strict=True))


def rhythm(api, sample):
    base = (*RHYTHM_PADS, None)
    count, scope, control = replay(api, 12, sample, base, settle=0)
    _, repeat_scope, repeat = replay(api, 12, sample, base, settle=0)
    unmapped_count, unmapped_scope, unmapped = replay(api, 12, sample, (*RHYTHM_PADS, 0), settle=0)
    retriggered = (*RHYTHM_PADS, RHYTHM_PADS[0])
    retrigger_count, retrigger_scope, retrigger = replay(api, 12, sample, retriggered, settle=0)
    positions = scope[13:21]
    retrigger_positions = retrigger_scope[13:21]
    require(count == unmapped_count == retrigger_count == 8, "Rhythm active pads")
    require(len(positions) == 8 and all(position > 0 for position in positions), "Rhythm playheads")
    require(positions == repeat_scope[13:21] and control == repeat, "Rhythm repeat")
    require(positions == unmapped_scope[13:21] and control == unmapped, "Rhythm unmapped MIDI")
    require(retrigger_positions[0] < positions[0] and retrigger_positions[1:] == positions[1:],
            "Rhythm retrigger did not reset only the selected pad")
    delta = max_delta(control, retrigger)
    require(delta > TOLERANCE, "Rhythm retrigger did not change PCM")
    return {"active_pads": list(RHYTHM_PADS), "retrigger_pad": RHYTHM_PADS[0],
            "playheads": positions, "retrigger_playheads": retrigger_positions,
            "retrigger_max_abs_delta": delta}


def pendulum(api, sample):
    engine = api.engine_create()
    require(engine, "engine creation")
    try:
        track = setup(api, engine, 8, sample)
        frames = (c.c_float * (BLOCK * 2))()
        render(api, engine, frames, 1)
        for pitch in range(48, 64):
            require(api.track_note_on(engine, track, pitch, 91 / 127) == 0, f"note-on {pitch}")
        counts = []
        pcm = array("f")
        for _ in range(20):
            pcm.extend(render(api, engine, frames, 1))
            counts.append(api.track_active_voices(engine, track))
        return {"active_voices": counts, "pcm": pcm.tolist()}
    finally:
        api.engine_destroy(engine)


def measure(api, kind, sample, *, velocity=91 / 127):
    _, limit, _ = CASES[kind]
    if kind == 8:
        control = pendulum(api, sample)
        require(control == pendulum(api, sample), "Pendulum repeat")
        require(control["active_voices"] == [16] + [limit] * 19, "Pendulum did not saturate")
        require(any(abs(value) > TOLERANCE for value in control["pcm"]), "Pendulum silent PCM")
        return control
    if kind == 12:
        return rhythm(api, sample)
    stages = []
    for extra in range(4):
        notes = list(range(48, 48 + limit + extra))
        count, scope, control = replay(api, kind, sample, notes, velocity=velocity)
        repeat_count, repeat_scope, repeat = replay(api, kind, sample, notes, velocity=velocity)
        require(count == repeat_count and control == repeat, f"non-deterministic control at +{extra}")
        require(any(abs(value) > TOLERANCE for value in control), f"silent control at +{extra}")
        if kind == 17:
            require(scope[1] == limit and scope[128:136] == repeat_scope[128:136], "Mosaic scope")
            survivors = [pitch for pitch in notes if int(scope[128 + pitch // 16]) & (1 << (pitch % 16))]
            evidence = {"scope_keys": scope[128:136]}
        else:
            deltas = {
                pitch: max_delta(control, replay(api, kind, sample, notes, pitch, velocity=velocity)[2])
                for pitch in notes
            }
            require(all(delta == 0 or delta > TOLERANCE for delta in deltas.values()),
                    f"ambiguous note-off response at +{extra}")
            survivors = [pitch for pitch, delta in deltas.items() if delta > TOLERANCE]
            evidence = {"note_off_max_abs_delta": deltas}
        require(count == (-1 if kind in (7, 9) else limit), f"unexpected active count at +{extra}: {count}")
        require(len(survivors) == limit and notes[-1] in survivors, f"unexpected survivors at +{extra}: {survivors}")
        evicted = sorted(set(stages[-1]["survivors"]) - set(survivors)) if stages else []
        require(len(evicted) == bool(extra), f"incorrect eviction count at +{extra}: {evicted}")
        stages.append({"active_voices": count, "survivors": survivors, "evicted": evicted, **evidence})
    return {"stages": stages}


def sample_fixture(path):
    signal = array("h", (
        round(8000 * math.sin(2 * math.pi * frame / 117) + 2000 * math.sin(2 * math.pi * frame / 53))
        for frame in range(RATE)
    ))
    if sys.byteorder != "little":
        signal.byteswap()
    with wave.open(str(path), "wb") as wav:
        wav.setparams((1, 2, RATE, len(signal), "NONE", "not compressed"))
        wav.writeframes(signal.tobytes())


def worker(path, directory, kinds):
    directory.mkdir()
    os.environ["NOTA_DATA_DIR"] = str(directory)
    sample = directory / "voice-steal.wav"
    sample_fixture(sample)
    abi = Abi(path)
    result = {}
    for kind in kinds:
        try:
            result[kind] = measure(abi, kind, sample)
            if kind == 17:
                normalized = measure(abi, kind, sample, velocity=0.72)
                quiet = replay(abi, kind, sample, [60], velocity=0.7175)[2]
                loud = replay(abi, kind, sample, [60], velocity=0.72)[2]
                normalized["same_midi_byte_pcm_delta"] = max_delta(quiet, loud)
                result[kind]["normalized_live"] = normalized
        except ValueError as error:
            result[kind] = {"status": "FAIL", "detail": str(error)}
    print(json.dumps({"version": abi.engine_version().decode(), "cases": result}))


def compare(kind, original, rust):
    if original.get("status") == "FAIL" or rust.get("status") == "FAIL":
        return {"status": "FAIL", "detail": "One or both engine probes failed"}
    if kind == 8:
        # One full 2,400-frame ball cycle fits inside the 2,560-frame probe. Each of
        # six balls traverses sixteen keys in each direction. No 72,000-frame gate can expire.
        delta = max_delta(original.pop("pcm"), rust.pop("pcm"))
        return {"status": "PASS" if delta <= TOLERANCE else "FAIL", "max_abs_pcm_delta": delta}
    if kind == 12:
        same = (original["active_pads"], original["retrigger_pad"]) == (
            rust["active_pads"], rust["retrigger_pad"])
        return {"status": "PASS" if same else "FAIL"}
    mismatched_stages = [
        index for index, (a, b) in enumerate(zip(original["stages"], rust["stages"], strict=True))
        if (a["survivors"], a["evicted"]) != (b["survivors"], b["evicted"])
    ]
    return {"status": "FAIL" if mismatched_stages else "PASS", "mismatched_stages": mismatched_stages}

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path, help="Pinned Nota capture.json")
    parser.add_argument("rust_library", type=Path)
    parser.add_argument("--kind", action="append", type=int, choices=CASES)
    args = parser.parse_args()
    capture = json.loads(args.capture.read_text())
    require(capture["original_commit"] == PINNED_COMMIT, "unexpected original commit")
    library = Path(capture["library"]["path"])
    require(hashlib.sha256(library.read_bytes()).hexdigest() == capture["library"]["sha256"],
            "original library SHA-256 mismatch")
    kinds = args.kind or CASES
    with tempfile.TemporaryDirectory(prefix="ndms-voice-steal-") as tmp:
        receipts = {}
        for name, path in (("original", library), ("rust", args.rust_library.resolve())):
            run = subprocess.run(
                [sys.executable, __file__, "--worker", str(path), str(Path(tmp) / name),
                 *map(str, kinds)],
                capture_output=True, text=True, check=True, timeout=120,
            )
            receipts[name] = json.loads(run.stdout)
            receipts[name]["sha256"] = hashlib.sha256(path.read_bytes()).hexdigest()
    comparisons = {}
    for kind in kinds:
        original, rust = (receipts[name]["cases"][str(kind)] for name in ("original", "rust"))
        result = compare(kind, original, rust)
        if kind == 17 and "normalized_live" in original and "normalized_live" in rust:
            normalized_original, normalized_rust = original["normalized_live"], rust["normalized_live"]
            normalized = compare(kind, normalized_original, normalized_rust)
            deltas = [entry["same_midi_byte_pcm_delta"] for entry in (normalized_original, normalized_rust)]
            if min(deltas) <= TOLERANCE or abs(deltas[0] - deltas[1]) > TOLERANCE:
                normalized["status"] = "FAIL"
                normalized["detail"] = "Two normalized velocities mapped to MIDI byte 91 must remain distinct"
            result["normalized_live"] = normalized
        comparisons[kind] = result
    print(json.dumps({"comparisons": comparisons, **receipts}, indent=2))
    return int(any(result["status"] != "PASS"
                   or result.get("normalized_live", {"status": "PASS"})["status"] != "PASS"
                   for result in comparisons.values()))


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "--worker":
        worker(Path(sys.argv[2]), Path(sys.argv[3]), list(map(int, sys.argv[4:])))
    else:
        sys.exit(main())
