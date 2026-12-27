# SPDX-License-Identifier: AGPL-3.0-only

import copy
import json
import math
import struct
import wave


P17 = {
    "p17-physical": (2, "physical/default.bin"),
    "p17-aurora": (5, "aurora/factory.bin"),
    "p17-volt": (6, "reference/volt.bin"),
    "p17-bass": (7, "reference/bass.bin"),
    "p17-pendulum": (8, "pendulum/default.bin"),
    "p17-operator": (9, "../src/operator/reference/operator0.bin"),
    "p17-grain": (10, "grain/legacy-params.bin"),
    "p17-flux": (11, "flux/factory.bin"),
    "p17-rhythm": (12, "rhythm/rhythm.bin"),
    "p17-monolith": (13, "synth_devices/monolith.bin"),
    "p17-pentad": (14, "../src/pentad/reference/pentad0.bin"),
    "p17-consort": (15, "synth_devices/consort.bin"),
    "p17-keys": (16, "synth_devices/keys.bin"),
    "p17-mosaic": (17, "synthetic MOSC v1"),
    "p17-twin": (18, "twin/twin.bin"),
}
P18 = {f"p18-{kind:02}": kind for kind in range(31) if kind not in (4, 5, 28)}
CASES = ("p09", "p11", "p12", "p13", "p18-utility", *P18, "p25", *P17)
ORDERED = P17.keys() | P18.keys()
P18_WARMUP = 512
P18_DRY_ONSET_FRAME = 1
P18_BEATS = 14
P18_LOOP_DURATION_BEATS = 1216
P18_BLOCKS = P18_BEATS * 24_000 // 128
FRAMES = 8192
TRACKS = 32
RETURNS = 4
VOICES = 16
RHYTHM_PADS = (36, 38, 39, 37, 42, 46, 45, 41)
VELOCITY_PARAMS = [1, 90 / 126, 0, 0, 2, 1, 0, 0, 0]
TOLERANCE = 1e-6


def prepare(case, work, fixed_synth, manifest):
    bundle = work / "source.nota"
    if case == "p11":
        return prepare_mix(bundle, manifest)
    if case in P18:
        return prepare_p18(bundle, P18[case])
    if case in {"p18-utility", "p25"}:
        track = prepare_mix_track(bundle, manifest, 0)
        track["sends"] = [0, 0, 0, 0]
        if case == "p18-utility":
            track["devices"] = [{
                "builtinKind": 4, "params": [0, 0, 100, 0, 120, 0, 0, 1, 0, 0, 0, 0, 0, -14, 0, 0, -1, 0],
            }]
        else:
            reference = fixed_synth.parents[4] / "tools/abi/groups/custom/scope_gain.ncdp"
            (bundle / "scope_gain.ncdp").write_bytes(reference.read_bytes())
            track["devices"] = [{"builtinKind": 28}]
        return [track]
    kind, source = P17.get(case, (0, "reference/synth.bin"))
    prepare_preset(bundle, fixed_synth, kind, source)
    if case in P17:
        (bundle / "instrument-kind").write_text(str(kind))
    if case == "p12":
        manifest["session"]["launchQuant"] = 0
        manifest["session"]["follow"] = False
        notes = [
            {"pitch": 57 + index * 12, "start": (255.000001 + index) / 24_000,
             "length": 6656 / 24_000, "velocity": 91 / 127}
            for index in range(2)
        ]
        assignment = bundle / "assignment.nota"
        assignment.mkdir()
        dense = [
            {"pitch": 48 + index % 64, "start": (1 + index // 8) / 24_000,
             "length": 63 / 24_000, "velocity": 91 / 127}
            for index in range(512)
        ]
        (assignment / "project.json").write_text(json.dumps({
            "formatVersion": 39, "sceneCount": 1, "transport": {"bpm": 120},
            "session": {"launchQuant": 0, "follow": False},
            "tracks": [{"type": 1, "sessionSlots": [
                {"scene": 0, "loop": False, "lengthBeats": 1024 / 24_000, "notes": dense}
            ]}],
        }) + "\n")
        return [{
            "type": 1, "volume": 0.25, "instrument": {"kind": 0, "state": "plugin-states/synth.bin"},
            "sessionSlots": [{"scene": 0, "loop": True, "lengthBeats": FRAMES / 24_000,
                              "notes": notes}],
        }]
    count = VOICES if case == "p13" else 8
    # The fractional-frame offset keeps the shared note-off on the same sample after beat conversion.
    notes = [
        {"pitch": RHYTHM_PADS[index] if kind == 12 else 48 + index, "start": (257 + index) / 24_000,
         "length": (6912.000001 - index) / 24_000, "velocity": 1}
        for index in range(count)
    ]
    if case in P17:
        for note in notes:
            note["velocity"] = 91 / 127
    return [
        {"type": 1, "volume": 0.0625 if kind == 12 else 0.25,
         "instrument": {"kind": kind, "state": "plugin-states/synth.bin"},
         "midiEffects": [{"kind": 4, "params": VELOCITY_PARAMS}] if case == "p13" else [],
         "midiClips": [{"startBeat": 0, "lengthBeats": FRAMES / 24_000, "notes": notes}]}
    ]


def prepare_preset(bundle, fixed_synth, kind, source, mosaic_range=(48, 55)):
    state = bundle / "plugin-states"
    state.mkdir()
    if kind == 17:
        low, high = mosaic_range
        text = (f"mosaic 1\nfile samples:oracle.wav\n"
                f"zone f=0 root={low} klo={low} khi={high} lm=1 ls=512 le=1536\n").encode()
        preset = struct.pack("<4sIII", b"MOSC", 1, 0, len(text)) + text
        with wave.open(str(bundle / "oracle.wav"), "wb") as output:
            output.setparams((2, 2, 48_000, 2048, "NONE", "not compressed"))
            output.writeframes(b"".join(
                struct.pack("<hh", (i % 13 - 6) * 512, (i % 17 - 8) * 512) for i in range(2048)
            ))
    else:
        preset = (fixed_synth.parent.parent / source).read_bytes()
    (state / "synth.bin").write_bytes(preset)


def source_frame(track, frame):
    # A distinct pair of markers for all sources precedes overlapping, broadband PCM.
    if frame < 640 or frame >= 7680:
        return (4096, -2048) if frame == 512 + 4 * track + 1 else (0, 0)
    sign = -1 if (frame // (track + 3)) % 2 else 1
    return sign * (64 + track), sign * (48 - track)


def prepare_mix_track(bundle, manifest, index):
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
    return track


def prepare_mix(bundle, manifest):
    tracks = [prepare_mix_track(bundle, manifest, index) for index in range(TRACKS)]
    tracks.extend(
        {"type": 2, "returnIndex": bus, "volume": (bus + 1) / 4} for bus in range(RETURNS)
    )
    return tracks


def prepare_p18(bundle, kind):
    frames = P18_BLOCKS * 128
    size = frames * 8
    header = struct.pack("<4sI4s4sIHHIIHH4sI", b"RIFF", 36 + size, b"WAVE", b"fmt ",
                         16, 3, 2, 48_000, 48_000 * 8, 8, 32, b"data", size)
    seed = 0x79F5A63D
    pcm = bytearray(size)
    for frame in range(frames):
        time = frame / 48_000
        phase = math.tau * 220 * time
        tone = 0.45 * math.sin(phase) + 0.1 * math.sin(2 * phase)
        envelope = 0.67 + 0.32 * math.sin(math.tau * 2.7 * time)
        for channel in range(2):
            seed = (seed * 1_664_525 + 1_013_904_223) & 0xFFFFFFFF
            noise = (seed >> 16) / 32768 - 1
            sample = (tone * (1 if channel == 0 else 0.75) + 0.16 * noise) * envelope
            struct.pack_into("<f", pcm, (frame * 2 + channel) * 4, sample)
    (bundle / "samples/p18.wav").write_bytes(header + pcm)
    device = {"builtinKind": kind}
    if kind == 29:
        device.update(sidechainSource=0, sidechainTapPre=True)
    return [{"type": 0, "volume": 0.25, "devices": [device],
             "audioClips": [{"sample": "samples/p18.wav", "startBeat": 0,
                             "loop": {"begin": 0, "end": P18_BEATS, "offset": 0,
                                      "duration": P18_LOOP_DURATION_BEATS}}]}]


def rms(samples):
    total = 0.0
    count = 0
    for sample in samples:
        total += sample * sample
        count += 1
    return math.sqrt(total / count)


def compare_p18(case, pcm, latency):
    frames = P18_BLOCKS * 128
    wet = {side: read_pcm(pcm[f"{side}-full"], frames) for side in ("original", "rust")}
    dry = {side: read_pcm(pcm[f"{side}-bypass"], frames) for side in wet}
    repeat = {side: read_pcm(pcm[f"{side}-full"].with_suffix(".repeat.f32le")) for side in wet}
    analyzer = P18[case] == 22
    measured = P18_WARMUP * 128 * 2
    evidence = {}
    for side in wet:
        wet_latency = latency[f"{side}-full"]
        bypass_latency = latency[f"{side}-bypass"]
        delay = wet_latency * 2
        # Nota sums configured device delays. Rust reports effective Main delay.
        expected_bypass_latency = wet_latency if side == "original" else 0
        dry_onset = next(index // 2 for index, sample in enumerate(dry[side]) if sample != 0)
        dry_latency = dry_onset - P18_DRY_ONSET_FRAME
        wet_latency_ok = 0 <= delay <= measured
        latency_ok = wet_latency_ok and bypass_latency == expected_bypass_latency and dry_latency == 0
        result = {"latency_frames": wet_latency, "bypass_latency_frames": bypass_latency,
                  "bypass_onset_frame": dry_onset, "bypass_effective_latency_frames": dry_latency,
                  "latency_status": "PASS" if latency_ok else "FAIL",
                  "repeat_vs_first_cycle_max_abs_delta": max(
                      abs(a - b) for a, b in zip(wet[side], repeat[side]))}
        if wet_latency_ok:
            aligned = dry[side][measured - delay:len(dry[side]) - delay]
            active = wet[side][measured:]
            result["wet_rms"] = rms(active)
            result["dry_rms"] = rms(aligned)
            result["aligned_delta_rms"] = rms(a - b for a, b in zip(active, aligned))
            responds = (delay == 0 and wet[side] == dry[side] if analyzer else
                        result["aligned_delta_rms"] > 1e-5)
            result["status"] = ("PASS" if latency_ok and responds and result["wet_rms"] > 1e-3
                                and result["dry_rms"] > 1e-3 else "FAIL")
        else:
            result["status"] = "FAIL"
        evidence[side] = result
    deltas = {
        "wet_max_abs_delta": max(abs(a - b) for a, b in zip(wet["original"], wet["rust"])),
        "dry_max_abs_delta": max(abs(a - b) for a, b in zip(dry["original"], dry["rust"])),
        "second_cycle_max_abs_delta": max(abs(a - b) for a, b in zip(repeat["original"], repeat["rust"])),
    }
    lens_ok = True
    if analyzer:
        lens = {side: read_pcm(pcm[f"{side}-full"].with_suffix(".lens.f32le"), 256) for side in wet}
        deltas["lens_max_abs_delta"] = max(abs(a - b) for a, b in zip(lens["original"], lens["rust"]))
        for side in lens:
            evidence[side]["lens_rms"] = rms(lens[side])
        lens_ok = all(side["lens_rms"] > 1e-3 for side in evidence.values())
    passed = (all(delta <= TOLERANCE for delta in deltas.values())
              and all(side["status"] == "PASS" for side in evidence.values())
              and latency["original-full"] == latency["rust-full"] and lens_ok)
    return {**evidence, **deltas, "status": "PASS" if passed else "FAIL",
            "tolerance": TOLERANCE, "cycle_blocks": P18_BLOCKS, "activity_warmup_blocks": P18_WARMUP,
            "builtin_kind": P18[case]}


def read_pcm(path, frames=FRAMES, *, allow_silence=False):
    data = path.read_bytes()
    if len(data) != frames * 2 * 4:
        raise ValueError(f"{path}: PCM capture length differs")
    samples = [sample for (sample,) in struct.iter_unpack("<f", data)]
    if not all(math.isfinite(sample) and abs(sample) < 1 for sample in samples):
        raise ValueError(f"{path}: PCM is nonfinite or clips")
    if not allow_silence and max(map(abs, samples)) <= 1e-4:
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
    elif case == "p13":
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
    elif case == "p12":
        evidence = {}
        for side, full, fewer_path in (
            ("original", original_pcm, original_fewer), ("rust", rust_pcm, rust_fewer)
        ):
            fewer = read_pcm(fewer_path)
            onset = next(i // 2 for i, sample in enumerate(full) if abs(sample) > 1e-7)
            second = next((i // 2 for i, (a, b) in enumerate(zip(full, fewer)) if abs(a - b) > 1e-7), -1)
            if (onset, second) != (255, 256):
                raise ValueError(f"P12 {side} Session boundary onsets differ: {onset}, {second}")
            if any(abs(sample) > 1e-7 for sample in full[-256:]):
                raise ValueError(f"P12 {side} Session note did not release")
            evidence[side] = {"first_note_frame": onset, "second_note_frame": second}
    elif case in {"p18-utility", "p25"}:
        evidence = {}
        scale = (-1, 1) if case == "p18-utility" else (2, 2)
        for side, full, control in (
            ("original", original_pcm, original_bypass), ("rust", rust_pcm, rust_bypass)
        ):
            dry = read_pcm(control)
            delta = max(abs(a - b * scale[i % 2]) for i, (a, b) in enumerate(zip(full, dry)))
            change = max(abs(a - b) for a, b in zip(full, dry))
            if delta > TOLERANCE or change < 1e-4:
                raise ValueError(f"{case} {side} wet/dry relation differs by {delta}, activity {change}")
            evidence[side] = {"analytical_pcm_max_abs_delta": delta, "bypass_pcm_max_abs_delta": change}
    else:
        evidence = {"instrument_kind": P17[case][0], "preset": P17[case][1], "notes": 8}
        for side, full, fewer_path in (
            ("original", original_pcm, original_fewer), ("rust", rust_pcm, rust_fewer)
        ):
            fewer = read_pcm(fewer_path)
            delta = max(abs(a - b) for a, b in zip(full[2 * 264:2 * 7169], fewer[2 * 264:2 * 7169]))
            if delta <= 1e-4:
                raise ValueError(f"{case} {side} eighth note did not change sustained output")
            evidence[side] = {"eighth_note_pcm_max_abs_delta": delta}
        repeats = {side: read_pcm(path.with_suffix(".repeat.f32le"))
                   for side, path in (("original", reference), ("rust", rust))}
        repeat_deltas = {side: max(abs(a - b) for a, b in zip(original_pcm, repeated))
                         for side, repeated in repeats.items()}
        second_delta = max(abs(a - b) for a, b in zip(repeats["original"], repeats["rust"]))
        evidence["repeated_cycle"] = {
            "status": "PASS" if max(repeat_deltas.values()) <= TOLERANCE else "FAIL",
            "max_abs_delta_vs_first_original_cycle": repeat_deltas,
            "cross_engine_status": "PASS" if second_delta <= TOLERANCE else "FAIL",
            "max_abs_delta_between_second_cycles": second_delta,
        }
    maximum = max(abs(a - b) for a, b in zip(original_pcm, rust_pcm))
    if maximum > TOLERANCE:
        raise ValueError(f"{case} original vs Rust callback PCM differs by {maximum}")
    return {**evidence, "max_abs_delta": maximum, "tolerance": TOLERANCE,
            "nonzero_samples_per_block": [
                sum(sample != 0 for sample in original_pcm[i:i + 256])
                for i in range(0, FRAMES * 2, 256)
            ]}
