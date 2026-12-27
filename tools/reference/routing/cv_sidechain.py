# SPDX-License-Identifier: AGPL-3.0-only
"""Check the P11.09 PCM windows measured on Nota ea4778c2d0b1048340542d955fdaec28642636e7.

Run in separate processes against the pinned Nota and current Rust libraries:
    python3 cv_sidechain.py /path/to/libnota_engine.dylib
"""

import argparse
import ctypes as C
import hashlib
import json
import math
from pathlib import Path
import struct
import tempfile
import wave

RATE = 48000
FRAMES = 640
KEY_START, KEY_END = 96, 416
NOTA_CV_START, NOTA_CV_END = 176, 624
PCM_EPSILON = 1e-6


def write_wav(path, samples):
    with wave.open(str(path), "wb") as wav:
        wav.setparams((2, 2, RATE, 0, "NONE", "not compressed"))
        wav.writeframes(b"".join(struct.pack("<hh", *frame) for frame in samples))


def render(lib, root, block, key_kind, pre=True):
    engine = lib.nota_engine_create
    engine.argtypes = ()
    engine.restype = C.c_void_p
    handle = engine()
    assert handle

    def call(name, *signature):
        fn = getattr(lib, "nota_" + name)
        fn.argtypes = (C.c_void_p, *signature)
        return lambda *args: fn(handle, *args)

    i, f = C.c_int32, C.c_float
    try:
        assert call("engine_set_offline_render", i, C.c_double)(1, RATE) == 0
        add_track = call("engine_add_audio_track")
        compressor, utility, key = add_track(), add_track(), add_track()
        assert 0 < compressor < utility < key
        # Main stereo PCM separates the Utility's left and compressor's right outputs.
        add_clip = call("track_add_audio_clip", i, C.c_char_p, C.c_double)
        for track, asset in (
            (compressor, "right"), (utility, "left"),
            (key, "silent" if key_kind == "silent" else "key"),
        ):
            assert add_clip(track, bytes(root / (asset + ".wav")), 0) == 0
        assert call("track_set_main_output", i, i)(key, -1) == 0
        assert call("track_main_output", i)(key) == -1
        muted = int(key_kind == "muted")
        assert call("track_set_mute", i, i)(key, muted) == 0
        if key_kind == "fader_zero":
            assert call("track_set_volume", i, f)(key, 0) == 0

        add_device = call("track_add_builtin_device", i, i)
        assert add_device(compressor, 1) == 0
        assert add_device(utility, 4) == 0
        set_param = call("device_set_param", i, i, i, f)
        for param, value in enumerate((-24, 8, 0.1, 20, 0, 0, 100, 1)):
            assert set_param(compressor, 0, param, value) == 0
        assert call("routing_set_sidechain", i, i, i, i, i, i, i, i, f, f)(
            compressor, -1, -1, 1, 0, key, -1, int(pre), 0, 1
        ) == 0

        follower = call("track_add_modulator", i, i)(key, 1)
        assert follower >= 0
        assert call("track_modulator_kind", i, i)(key, follower) == 1
        for field in (6, 7):
            assert call("track_modulator_set", i, i, i, f)(key, follower, field, 0.1) == 0
        link = call("track_add_cv_link_to", i, i, i, i, i)(key, follower, utility, 0, 7)
        assert link >= 0
        assert call("track_set_cv_link_mode", i, i, i)(key, link, 0) == 0
        assert call("track_set_cv_link_depth", i, i, f)(key, link, 1) == 0
        assert call("track_set_cv_link_base", i, i, f)(key, link, 0.4) == 0

        assert call("transport_play")() == 0
        samples = (f * (2 * block))()
        offline = call("engine_render_offline_at", C.POINTER(f), i, C.c_double)
        pcm = []
        for offset in range(0, FRAMES, block):
            count = min(block, FRAMES - offset)
            assert offline(samples, count, RATE) == 0
            pcm.extend(zip(samples[: 2 * count : 2], samples[1 : 2 * count : 2]))
        assert all(math.isfinite(sample) for pair in pcm for sample in pair)
        return list(zip(*pcm))
    finally:
        destroy = call("engine_destroy")
        lib.nota_engine_destroy.restype = None
        destroy()


def changed(wet, dry):
    return [frame for frame, (a, b) in enumerate(zip(wet, dry)) if abs(a - b) > PCM_EPSILON]


def main():
    if not __debug__:
        raise RuntimeError("Run this probe with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("library", type=Path)
    args = parser.parse_args()
    path = args.library.resolve(strict=True)
    lib = C.CDLL(str(path))
    lib.nota_engine_version.argtypes = ()
    lib.nota_engine_version.restype = C.c_char_p
    with path.open("rb") as stream:
        sha256 = hashlib.file_digest(stream, "sha256").hexdigest()
    print(json.dumps({
        "library": str(path),
        "sha256": sha256,
        "version": lib.nota_engine_version().decode(),
    }), flush=True)

    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        write_wav(root / "right.wav", [(0, 1638)] * FRAMES)
        write_wav(root / "left.wav", [(1638, 0)] * FRAMES)
        write_wav(root / "silent.wav", [(0, 0)] * FRAMES)
        write_wav(root / "key.wav", [
            (26214, 26214) if KEY_START <= frame < KEY_END else (0, 0)
            for frame in range(FRAMES)
        ])
        for block in (64, 128):
            cv, compressor = render(lib, root, block, "active")
            dry_cv, dry_compressor = render(lib, root, block, "silent")
            muted_cv, muted_compressor = render(lib, root, block, "muted")
            post_cv, post_compressor = render(lib, root, block, "muted", pre=False)
            zero_cv, zero_compressor = render(lib, root, block, "fader_zero")
            cv_frames = changed(cv, dry_cv)
            compressor_frames = changed(compressor, dry_compressor)
            result = {
                "block": block, "key": [KEY_START, KEY_END],
                "compressor_first_change": next(iter(compressor_frames), None),
                "cv_first_change": next(iter(cv_frames), None),
                "cv_last_change": cv_frames[-1] if cv_frames else None,
                "muted_cv_changes": len(changed(muted_cv, dry_cv)),
                "muted_pre_compressor_changes": len(changed(muted_compressor, compressor)),
                "muted_post_compressor_changes": len(changed(post_compressor, dry_compressor)),
                "muted_post_cv_changes": len(changed(post_cv, dry_cv)),
                "zero_fader_cv_changes": len(changed(zero_cv, dry_cv)),
                "zero_fader_pre_compressor_changes": len(changed(zero_compressor, compressor)),
                "compressor_127": compressor[127], "dry_compressor_127": dry_compressor[127],
                "cv_200": cv[200], "dry_cv_200": dry_cv[200],
            }
            print(json.dumps(result), flush=True)
            assert result["compressor_first_change"] == KEY_START, result
            assert 0 < compressor[127] < dry_compressor[127] / 2, result
            assert dry_cv[200] > PCM_EPSILON and cv[200] < -PCM_EPSILON, result
            assert cv_frames == list(range(NOTA_CV_START, NOTA_CV_END)), result
            assert not result["muted_cv_changes"], result
            assert not result["muted_pre_compressor_changes"], result
            assert not result["muted_post_compressor_changes"], result
            assert not result["muted_post_cv_changes"], result
            assert not result["zero_fader_cv_changes"], result
            assert not result["zero_fader_pre_compressor_changes"], result


if __name__ == "__main__":
    main()
