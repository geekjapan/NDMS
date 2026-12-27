#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

"""Compare one explicitly selected NDMS gain fixture through both DSP backends."""

import argparse
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import tempfile

CASES = {
    "VST2": ("vst2:4e444732", "4e444732"),
    "VST3": ("vst3:4e444d53544553544741494e56335431", "4dbb50c4"),
}
RATE = 48000
FRAMES = 64
INPUT = [[((5*i) % 17 - 8) / 8, ((7*i) % 29 - 14) / 16] for i in range(FRAMES)]
PCM = struct.Struct(f"<{FRAMES * 2}f")


def pack(frames):
    if len(frames) != FRAMES or any(len(frame) != 2 for frame in frames):
        raise ValueError("expected 64 stereo frames")
    return PCM.pack(*(sample for frame in frames for sample in frame))


def request(op, **args):
    payload = json.dumps({"op": op, **({"args": args} if args else {})}).encode()
    return struct.pack("<4sI", b"NDP3", len(payload)) + payload


def replies(raw):
    while raw:
        if len(raw) < 8:
            raise ValueError("truncated worker reply")
        magic, size = struct.unpack_from("<4sI", raw)
        if magic != b"NDP3" or size > 256 * 1024 or len(raw) < 8 + size:
            raise ValueError("invalid worker reply")
        yield json.loads(raw[8:8 + size])
        raw = raw[8 + size:]


def capture_worker(run, worker, plugin_id, fixture):
    operations = [
        request("open_binary", id=plugin_id, sample_rate=RATE, path=str(fixture)),
        request("set_offline", offline=True),
        request("process", input=INPUT, events=[]),
        request("set_parameter", id=0, value=0.25),
        request("process", input=INPUT, events=[]),
        request("close"),
    ]
    result = run([worker, "--worker-v3"], b"".join(operations))
    response = list(replies(result))
    if [reply["result"] for reply in response] != ["info", "done", "audio", "done", "audio", "done"]:
        raise ValueError(f"unexpected worker replies: {response!r}")
    info = response[0]["data"]
    if info["sample_rate"] != RATE or info["descriptor"]["instrument"]:
        raise ValueError("unexpected worker fixture configuration")
    return info["descriptor"]["id"], info["latency_frames"], (
        pack(response[2]["data"]) + pack(response[4]["data"])
    )


def capture_nota(run, reference, format_name, fixture):
    header, _, pcm = run([reference, format_name, fixture], pack(INPUT)).partition(b"\n")
    uid, latency = header.decode("ascii").split()
    return uid, int(latency), pcm


def compare(format_name, nota, rust):
    uid, plugin_id = nota[0], rust[0]
    if (plugin_id, uid) != CASES[format_name]:
        raise ValueError(f"unexpected native IDs: Nota {uid}, Rust {plugin_id}")
    if nota[1] != 0 or rust[1] != 0:
        raise ValueError(f"unexpected latency: Nota {nota[1]}, Rust {rust[1]}")
    expected = b"".join(pack([[left * gain, right * gain] for left, right in INPUT])
                        for gain in (0.5, 0.25))
    for label, capture in (("Nota", nota), ("Rust", rust)):
        if len(capture[2]) != len(expected):
            raise ValueError(f"{label}: unexpected PCM size {len(capture[2])}")
        for offset in range(0, len(expected), 4):
            if capture[2][offset:offset + 4] != expected[offset:offset + 4]:
                block, sample = divmod(offset // 4, FRAMES * 2)
                frame, channel = divmod(sample, 2)
                value = struct.unpack_from("<f", capture[2], offset)[0]
                want = struct.unpack_from("<f", expected, offset)[0]
                raise ValueError(f"{label}: block {block}, frame {frame}, channel {channel}: {value} != {want}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("format", choices=CASES)
    parser.add_argument("fixture", type=Path, help="trusted self-built, non-editor NDMS gain fixture")
    parser.add_argument("reference", type=Path, help="nota_backend built against pinned Nota")
    parser.add_argument("worker", type=Path, help="fresh ndms-plugin-host executable")
    args = parser.parse_args()
    fixture, reference, worker = (path.resolve(strict=True) for path in (args.fixture, args.reference, args.worker))
    binary = fixture / "Contents/MacOS/NDMSGain" if args.format == "VST3" else fixture
    fixture_hash = hashlib.sha256(binary.read_bytes()).hexdigest()

    with tempfile.TemporaryDirectory(dir=Path.cwd(), prefix="plugin-parity-") as sandbox:
        def run(command, payload):
            result = subprocess.run(command, input=payload, capture_output=True, timeout=15,
                                    cwd=sandbox, env={"HOME": sandbox, "TMPDIR": sandbox})
            if result.returncode:
                raise ValueError(f"{Path(command[0]).name} exited {result.returncode}: "
                                 f"{result.stderr.decode(errors='replace').strip()}")
            return result.stdout

        nota = capture_nota(run, reference, args.format, fixture)
        rust = capture_worker(run, worker, CASES[args.format][0], fixture)
        compare(args.format, nota, rust)

    print(json.dumps({
        "format": args.format,
        "scope": "offline-backend",
        "fixture_sha256": fixture_hash,
        "nota_uid": nota[0],
        "rust_id": rust[0],
        "sample_rate": RATE,
        "frames": 2 * FRAMES,
        "channels": 2,
        "latency_frames": rust[1],
        "pcm_sha256": hashlib.sha256(rust[2]).hexdigest(),
    }))


if __name__ == "__main__":
    main()
