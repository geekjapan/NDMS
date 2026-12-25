# SPDX-License-Identifier: AGPL-3.0-only

import copy
import math
import struct
import wave


CASES = ("p09", "p11", "p13")
FRAMES = 8192
TRACKS = 32
RETURNS = 4
VOICES = 16
VELOCITY_PARAMS = [1, 90 / 126, 0, 0, 2, 1, 0, 0, 0]
TOLERANCE = 1e-6


def prepare(case, work, fixed_synth, manifest):
    bundle = work / "source.nota"
    if case == "p11":
        return prepare_mix(bundle, manifest)
    state = bundle / "plugin-states"
    state.mkdir()
    (state / "synth.bin").write_bytes(fixed_synth.read_bytes())
    # The fractional-frame offset keeps the shared note-off on the same sample after beat conversion.
    notes = [
        {"pitch": 48 + index, "start": (257 + index) / 24_000,
         "length": (6912.000001 - index) / 24_000, "velocity": 1}
        for index in range(VOICES)
    ]
    return [
        {"type": 1, "volume": 0.25, "instrument": {"kind": 0, "state": "plugin-states/synth.bin"},
         "midiEffects": [{"kind": 4, "params": VELOCITY_PARAMS}],
         "midiClips": [{"startBeat": 0, "lengthBeats": FRAMES / 24_000, "notes": notes}]}
    ]


def source_frame(track, frame):
    # A distinct pair of markers for all sources precedes overlapping, broadband PCM.
    if frame < 640 or frame >= 7680:
        return (4096, -2048) if frame == 512 + 4 * track + 1 else (0, 0)
    sign = -1 if (frame // (track + 3)) % 2 else 1
    return sign * (64 + track), sign * (48 - track)


def prepare_mix(bundle, manifest):
    tracks = []
    for index in range(TRACKS):
        track = copy.deepcopy(manifest["tracks"][0])
        track["volume"] = 0.25
        track["sends"] = [0.375 if bus == index % RETURNS else 0 for bus in range(RETURNS)]
        sample = f"samples/p11-{index:02}.wav"
        track["audioClips"][0]["sample"] = sample
        with wave.open(str(bundle / sample), "wb") as output:
            output.setparams((2, 2, 48_000, FRAMES, "NONE", "not compressed"))
            output.writeframes(b"".join(
                struct.pack("<hh", *source_frame(index, frame)) for frame in range(FRAMES)
            ))
        tracks.append(track)
    tracks.extend(
        {"type": 2, "returnIndex": bus, "volume": (bus + 1) / 4} for bus in range(RETURNS)
    )
    return tracks


def read_pcm(path):
    data = path.read_bytes()
    if len(data) != FRAMES * 2 * 4:
        raise ValueError(f"{path}: PCM capture length differs")
    samples = [sample for (sample,) in struct.iter_unpack("<f", data)]
    if not all(math.isfinite(sample) and abs(sample) < 1 for sample in samples):
        raise ValueError(f"{path}: PCM is nonfinite or clips")
    if max(map(abs, samples)) <= 1e-4:
        raise ValueError(f"{path}: PCM is silent")
    return samples


def verify_mix(samples):
    maximum = 0.0
    for frame in range(FRAMES):
        expected = [0.0, 0.0]
        for track in range(TRACKS):
            gain = 0.25 / math.sqrt(2) * (1 + 0.375 * (track % RETURNS + 1) / (4 * math.sqrt(2)))
            for channel, sample in enumerate(source_frame(track, frame)):
                expected[channel] += sample / 32768 * gain
        maximum = max(maximum, *(abs(samples[2 * frame + ch] - expected[ch]) for ch in range(2)))
    if maximum > TOLERANCE:
        raise ValueError(f"P11 analytical dry + fed return PCM differs by {maximum}")
    for track in range(TRACKS):
        frame = 512 + 4 * track + 1
        left_input = source_frame(track, frame)[0] / 32768
        dry = left_input * 0.25 / math.sqrt(2)
        expected_wet = dry * 0.375 * (track % RETURNS + 1) / (4 * math.sqrt(2))
        if abs(samples[2 * frame] - dry - expected_wet) > TOLERANCE:
            raise ValueError(f"P11 track {track} marker did not reach return {track % RETURNS}")
    return {"tracks_with_verified_wet_marker": TRACKS, "returns_with_verified_wet_signal": RETURNS,
            "analytical_pcm_max_abs_delta": maximum}


def verify_synth(samples, bypass):
    frames = list(zip(samples[::2], samples[1::2]))
    onset = next(i for i, stereo in enumerate(frames) if max(map(abs, stereo)) > 1e-7)
    end = max(i for i, stereo in enumerate(frames) if max(map(abs, stereo)) > 1e-7)
    if not (onset == 257 and 7169 <= end < FRAMES - 128):
        raise ValueError(f"P13 unexpected Synth onset/release frames: {onset}, {end}")
    if any(max(map(abs, samples[i:i + 256])) <= 1e-5
           for i in range(3 * 256, 56 * 256, 256)):
        raise ValueError("P13 missing sustained Synth output")
    delta = max(abs(a - b) for a, b in zip(samples, bypass))
    if delta < 1e-3:
        raise ValueError("P13 Velocity bypass did not change Synth output")
    return {"onset_frame": onset, "last_audible_frame": end,
            "bypass_pcm_max_abs_delta": delta}


def compare_capture(case, reference, rust, original_bypass=None, rust_bypass=None,
                    original_fewer=None, rust_fewer=None):
    original_pcm = read_pcm(reference)
    rust_pcm = read_pcm(rust)
    if case == "p11":
        evidence = {"original": verify_mix(original_pcm), "rust": verify_mix(rust_pcm)}
    else:
        evidence = {
            "original": verify_synth(original_pcm, read_pcm(original_bypass)),
            "rust": verify_synth(rust_pcm, read_pcm(rust_bypass)),
        }
        for side, full, fewer_path in (
            ("original", original_pcm, original_fewer), ("rust", rust_pcm, rust_fewer)
        ):
            fewer = read_pcm(fewer_path)
            delta = max(abs(a - b) for a, b in zip(full[2 * 272:2 * 7169], fewer[2 * 272:2 * 7169]))
            if delta < 1e-3:
                raise ValueError(f"P13 {side} sixteenth voice did not change sustained output")
            evidence[side]["sixteenth_voice_pcm_max_abs_delta"] = delta
    maximum = max(abs(a - b) for a, b in zip(original_pcm, rust_pcm))
    if maximum > TOLERANCE:
        raise ValueError(f"{case} original vs Rust callback PCM differs by {maximum}")
    return {**evidence, "max_abs_delta": maximum, "tolerance": TOLERANCE,
            "nonzero_samples_per_block": [
                sum(sample != 0 for sample in original_pcm[i:i + 256])
                for i in range(0, FRAMES * 2, 256)
            ]}
