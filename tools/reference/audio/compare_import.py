#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

"""Compare device-free audio import against a captured build of pinned Nota."""

import argparse
import ctypes as c
import hashlib
import json
import math
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import wave


PINNED_COMMIT = "ea4778c2d0b1048340542d955fdaec28642636e7"
FRAMES = 10001
BPM = 120.0
START_BEAT = 0.5
CASES = ((44100, 1), (48000, 2))
FORMATS = {"wav": None, "flac": "flac", "mp3": "libmp3lame"}
MARKERS = (((700, 24576), (7900, -19661)), ((3800, -24576), (9050, 19661)))


class ImportInfo(c.Structure):
    _fields_ = [
        ("channels", c.c_int32), ("rate", c.c_double), ("total", c.c_int64),
        ("decoded", c.c_int64), ("done", c.c_int32),
    ]


class ClipInfo(c.Structure):
    _fields_ = [
        ("start", c.c_double), ("beats", c.c_double), ("kind", c.c_int32),
        ("active", c.c_int32),
    ]


class AudioClipInfo(c.Structure):
    _fields_ = [
        ("start", c.c_double), ("offset", c.c_double), ("frames", c.c_int64),
        ("gain", c.c_float), ("sample_id", c.c_int64), ("pitch", c.c_float),
        ("warp_enabled", c.c_int32), ("warp_mode", c.c_int32),
        ("warp_beats", c.c_double), ("warp_start", c.c_double),
        ("warp_end", c.c_double), ("reversed", c.c_int32),
    ]


class SampleInfo(c.Structure):
    _fields_ = [("channels", c.c_int32), ("frames", c.c_int64), ("rate", c.c_double)]


def require(condition, message):
    if not condition:
        raise ValueError(message)


def fixture(directory, rate, channels):
    base = directory / f"{rate}-{channels}"
    wav = base.with_suffix(".wav")
    pcm = bytearray(FRAMES * channels * 2)
    for channel, markers in enumerate(MARKERS[:channels]):
        for index, amplitude in markers:
            struct.pack_into("<h", pcm, (index * channels + channel) * 2, amplitude)
    with wave.open(str(wav), "wb") as file:
        file.setparams((channels, 2, rate, FRAMES, "NONE", "not compressed"))
        file.writeframes(pcm)
    for extension, codec in FORMATS.items():
        if codec:
            options = ["-b:a", "128k", "-write_xing", "1"] if extension == "mp3" else []
            subprocess.run(
                ["ffmpeg", "-v", "error", "-nostdin", "-i", wav, "-map_metadata", "-1",
                 "-c:a", codec, *options, base.with_suffix(f".{extension}")],
                check=True, timeout=30,
            )


def bind(library, name, result, *args):
    function = getattr(library, f"nota_{name}")
    function.restype = result
    function.argtypes = args
    return function


def measure(library, path):
    ptr, i32, i64, f64 = c.c_void_p, c.c_int32, c.c_int64, c.c_double
    create = bind(library, "engine_create", ptr)
    destroy = bind(library, "engine_destroy", None, ptr)
    set_bpm = bind(library, "transport_set_bpm", i32, ptr, f64)
    add_track = bind(library, "engine_add_audio_track", i32, ptr)
    open_job = bind(library, "audio_import_open", ptr, c.c_char_p)
    step = bind(library, "audio_import_step", i32, ptr, i64)
    import_info = bind(library, "audio_import_info", i32, ptr, c.POINTER(ImportInfo))
    close_job = bind(library, "audio_import_close", None, ptr)
    place = bind(library, "track_add_imported_clip", i32, ptr, i32, ptr, f64)
    clip_info = bind(library, "track_get_clip_info", i32, ptr, i32, i32, c.POINTER(ClipInfo))
    audio_info = bind(library, "track_get_audio_clip_info", i32, ptr, i32, i32, c.POINTER(AudioClipInfo))
    sample_info = bind(library, "sample_get_info", i32, ptr, i64, c.POINTER(SampleInfo))
    read = bind(library, "sample_read", i64, ptr, i64, c.POINTER(c.c_float), i64)
    engine = create()
    require(engine, "engine creation failed")
    try:
        require(set_bpm(engine, BPM) == 0, "setting tempo failed")
        track = add_track(engine)
        require(track > 0, "adding audio track failed")
        job = open_job(os.fsencode(path))
        require(job, "opening audio import failed")
        try:
            for _ in range(64):
                status = step(job, 1024)
                require(status in (0, 1), f"import step returned {status}")
                if status == 0:
                    break
            else:
                raise ValueError("import did not complete within 64 steps")
            imported = ImportInfo()
            require(import_info(job, c.byref(imported)) == 0, "reading import info failed")
            clip = place(engine, track, job, START_BEAT)
            require(clip == 0, f"placing first audio clip returned {clip}")
        finally:
            close_job(job)

        timing, audio, sample = ClipInfo(), AudioClipInfo(), SampleInfo()
        require(clip_info(engine, track, clip, c.byref(timing)) == 1, "reading clip timing failed")
        require(audio_info(engine, track, clip, c.byref(audio)) == 1, "reading audio clip info failed")
        require(sample_info(engine, audio.sample_id, c.byref(sample)) == 1, "reading sample info failed")
        count = read(engine, audio.sample_id, None, 0)
        require(0 < count == sample.frames * sample.channels <= 2 * (FRAMES + 2304),
                f"unexpected sample size {count}")
        pcm = (c.c_float * count)(*([float("nan")] * count))
        require(read(engine, audio.sample_id, pcm, count) == count, "reading sample failed")
        require(all(math.isfinite(value) for value in pcm), "non-finite or unwritten PCM")
        return {
            "import": [imported.channels, imported.rate, imported.total, imported.decoded, imported.done],
            "sample": [sample.channels, sample.rate, sample.frames],
            "clip": [timing.start, timing.beats, timing.kind, timing.active, audio.offset, audio.warp_enabled],
            "pcm": list(pcm),
        }
    finally:
        destroy(engine)


def probe(library, output):
    library = c.CDLL(str(library))
    version = bind(library, "engine_version", c.c_char_p)().decode()
    set_data_dir = bind(library, "set_data_dir", c.c_int32, c.c_char_p)
    require(set_data_dir(os.fsencode(output.with_suffix(".data"))) == 0, "isolating engine data failed")
    results = {}
    for rate, channels in CASES:
        for extension in FORMATS:
            name = f"{rate}-{channels}.{extension}"
            try:
                results[name] = measure(library, Path.cwd() / name)
            except ValueError as error:
                results[name] = {"error": str(error)}
    output.write_text(json.dumps({"version": version, "cases": results}))


def marker_positions(pcm, channels):
    return [
        [
            max(range(channel, len(pcm), channels),
                key=lambda index: math.copysign(1, amplitude) * pcm[index]) // channels
            for _, amplitude in markers
        ]
        for channel, markers in enumerate(MARKERS[:channels])
    ]


def compare(reference, rust):
    for rate, channels in CASES:
        expected_positions = [[index for index, _ in markers] for markers in MARKERS[:channels]]
        for extension in FORMATS:
            name = f"{rate}-{channels}.{extension}"
            ref, actual = reference[name], rust[name]
            require("error" not in ref, f"{name}: Nota: {ref.get('error')}")
            require("error" not in actual, f"{name}: Rust: {actual.get('error')}")
            expected_beats = FRAMES / rate * BPM / 60
            positions = [marker_positions(run["pcm"], channels) for run in (ref, actual)]
            print(f"{name}: Nota source={ref['sample']} beats={ref['clip'][1]:.12g} markers={positions[0]}; "
                  f"Rust source={actual['sample']} beats={actual['clip'][1]:.12g} markers={positions[1]}",
                  flush=True)
            for run, peaks in zip((ref, actual), positions, strict=True):
                require(run["import"] == [channels, rate, FRAMES, FRAMES, 1], f"{name}: import metadata")
                require(run["sample"] == [channels, rate, FRAMES], f"{name}: sample metadata")
                start, beats, kind, active, offset, warp = run["clip"]
                require((start, kind, active, offset, warp) == (START_BEAT, 0, 1, 0, 0)
                        and math.isclose(beats, expected_beats, rel_tol=0, abs_tol=1e-12),
                        f"{name}: timeline geometry {run['clip']}")
                require(peaks == expected_positions, f"{name}: marker timing {peaks}")
                for channel, markers in enumerate(MARKERS[:channels]):
                    for index, amplitude in markers:
                        value = run["pcm"][index * channels + channel]
                        require(math.copysign(1, amplitude) * value > 0.2,
                                f"{name}: marker polarity or level at channel {channel}, frame {index}")
            if extension == "mp3":
                deviation = max(abs(a - b) for a, b in zip(ref["pcm"], actual["pcm"], strict=True))
                print(f"  max MP3 PCM delta={deviation:.9g}", flush=True)
            else:
                expected = [0.0] * (FRAMES * channels)
                for channel, markers in enumerate(MARKERS[:channels]):
                    for index, amplitude in markers:
                        expected[index * channels + channel] = amplitude / 32768.0
                require(ref["pcm"] == actual["pcm"] == expected, f"{name}: lossless PCM mismatch")


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path, help="capture.json from tools/reference/capture.sh")
    parser.add_argument("rust", type=Path, help="Rust libnota_engine dylib or shared object")
    args = parser.parse_args()
    capture = json.loads(args.capture.read_text())
    require(capture["original_commit"] == PINNED_COMMIT, "capture has the wrong reference commit")
    ref_path = Path(capture["library"]["path"]).resolve(strict=True)
    rust_path = args.rust.resolve(strict=True)
    ref_sha = sha256(ref_path)
    rust_sha = sha256(rust_path)
    require(ref_sha == capture["library"]["sha256"], "reference library SHA-256 mismatch")
    require(ref_sha != rust_sha, "both libraries have the same SHA-256")
    print(f"Nota {PINNED_COMMIT} SHA-256={ref_sha}\nRust SHA-256={rust_sha}", flush=True)
    print(subprocess.check_output(["ffmpeg", "-version"], text=True, timeout=10).splitlines()[0], flush=True)
    with tempfile.TemporaryDirectory(prefix="ndms-audio-import-") as tmp:
        directory = Path(tmp)
        for rate, channels in CASES:
            fixture(directory, rate, channels)
        results = []
        for role, library in (("reference", ref_path), ("rust", rust_path)):
            output = directory / f"{role}.json"
            subprocess.run(
                [sys.executable, str(Path(__file__).resolve()), "--probe", str(library), str(output)],
                cwd=directory, check=True, timeout=60,
            )
            results.append(json.loads(output.read_text()))
        reference, rust = results
        require(reference["version"] == capture["library"]["version"], "loaded Nota version mismatch")
        require(rust["version"].endswith("-ndms"), "loaded Rust version mismatch")
        print(f"Loaded Nota {reference['version']} and Rust {rust['version']}", flush=True)
        compare(reference["cases"], rust["cases"])
    print("PASS: P15.01 headless import and timeline parity")


if __name__ == "__main__":
    try:
        if len(sys.argv) == 4 and sys.argv[1] == "--probe":
            probe(Path(sys.argv[2]), Path(sys.argv[3]))
        else:
            main()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise SystemExit(str(error))
