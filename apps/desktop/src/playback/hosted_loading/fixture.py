#!/usr/bin/python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Isolated playback fixture. VST2 42 scales the input and 43 plays a MIDI gate."""
import json
import pathlib
import struct
import sys
import time

root = pathlib.Path(__file__).parent
level = 0.5
gate = False
with (root / "events").open("a") as events:
    while header := sys.stdin.buffer.read(8):
        magic, size = struct.unpack("<4sI", header)
        assert magic == b"NDP3"
        request = json.loads(sys.stdin.buffer.read(size))
        op = request["op"]
        args = request.get("args")
        reply = {"result": "done"}
        if op == "open_binary":
            instrument = args["id"] == "vst2:0000002b"
            print("open", args["id"], args["sample_rate"], file=events, flush=True)
            while (root / "hold").exists():
                time.sleep(0.001)
            if (root / "fail").exists():
                sys.exit(1)
            reply = {"result": "info", "data": {
                "descriptor": {"id": args["id"], "name": "Gate", "version": 1,
                               "instrument": instrument},
                "sample_rate": args["sample_rate"], "latency_frames": 0,
                "instrument": instrument, "parameter_timing": "block_start", "parameters": []
            }}
        elif op == "restore_state":
            level = args["bytes"][0] / 256
            print("restore", level, file=events, flush=True)
        elif op == "process":
            frames = []
            for index, frame in enumerate(args["input"]):
                for event in args.get("midi", []):
                    if event["frame_offset"] == index:
                        gate = event["data"][0] & 0xf0 == 0x90 and event["data"][2] != 0
                if instrument:
                    frame = [float(gate)] * 2
                frames.append([value * level for value in frame])
            reply = {"result": "audio", "data": frames}
        elif op == "reset":
            gate = False
        elif op == "close":
            print("close", file=events, flush=True)
        else:
            assert op == "set_offline"
        data = json.dumps(reply).encode()
        sys.stdout.buffer.write(struct.pack("<4sI", magic, len(data)) + data)
        sys.stdout.buffer.flush()
        if op == "close":
            break
