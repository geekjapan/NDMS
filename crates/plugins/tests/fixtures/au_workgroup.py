#!/usr/bin/python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Synthetic v3 worker. Each test installs a copy in its own scratch directory."""
import json
import os
import pathlib
import struct
import sys
import time

root = pathlib.Path(__file__).parent


def wait_if_slow():
    """Answer later than the shutdown grace of live playback, as on a busy machine."""
    if (root / "slow").exists():
        time.sleep(0.15)


(root / "pid").write_text(str(os.getpid()))
with (root / "events").open("a", encoding="utf-8") as events:
    while True:
        header = sys.stdin.buffer.read(8)
        if not header:
            break
        magic, length = struct.unpack("<4sI", header)
        assert magic == b"NDP3"
        request = json.loads(sys.stdin.buffer.read(length))
        op = request["op"]
        args = request.get("args")
        reply = {"result": "done"}
        if op == "open":
            reply = {"result": "info", "data": {
                "descriptor": {"id": args["id"], "name": "Synthetic", "version": 1},
                "sample_rate": args["sample_rate"], "latency_frames": 17,
                "parameter_timing": "block_start", "parameters": [],
            }}
            if not (root / "legacy").exists():
                reply["data"]["supports_au_workgroup"] = True
        elif op == "set_audio_workgroup":
            assert not (root / "legacy").exists()
            uid = args["device_uid"]
            assert list(args) == ["device_uid"]
            if not uid:
                wait_if_slow()
            print(uid or "detach", file=events, flush=True)
            while (root / ("hold" if uid else "stall")).exists():
                time.sleep(0.001)
        elif op == "process":
            if (root / "trace").exists():
                print("render", file=events, flush=True)
            reply = {"result": "audio", "data": args["input"]}
        elif op in ("close", "set_offline", "open_editor"):
            if op == "close":
                wait_if_slow()
            print(op, file=events, flush=True)
            if op == "open_editor":
                reply = {"result": "editor", "data": {"worker_pid": os.getpid(), "window_number": 42}}
        else:
            assert op == "reset"
            print(op, file=events, flush=True)
        payload = json.dumps(reply).encode()
        sys.stdout.buffer.write(struct.pack("<4sI", magic, len(payload)) + payload)
        sys.stdout.buffer.flush()
        if op == "close":
            break
