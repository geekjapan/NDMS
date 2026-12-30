#!/usr/bin/python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Synthetic NDP3 AU gain host for Linux. Never loads native code."""
import json
import os
from pathlib import Path
import plistlib
import struct
import sys

root = Path(__file__).parent
gain = 0.5
identity = "au:aufx:GAIN:Demo"
descriptor = {"id": identity, "instrument": False, "name": "Gain", "version": 1,
              "vendor": "Demo", "category": "Effect"}
editor = None
while header := sys.stdin.buffer.read(8):
    magic, size = struct.unpack("<4sI", header)
    assert magic == b"NDP3"
    request = json.loads(sys.stdin.buffer.read(size))
    op = request["op"]
    args = request.get("args")
    reply = {"result": "done"}
    if op == "list_registered":
        listed = json.loads((root / "registry.json").read_text())
        reply = {"result": "registered", "data": listed[args["skip"]:][:256]}
    elif op in ("probe_registered", "open_registered"):
        with open(root / "opened", "a") as log:
            log.write(op + "\n")
        listed = json.loads((root / "registry.json").read_text())
        unit = args["unit"]
        found = [entry["descriptor"] for entry in listed
                 if entry["descriptor"]["id"] == unit["id"]
                 and entry["descriptor"]["version"] == unit["version"]
                 and (entry["source"] == "extension") == unit["extension"]]
        if found:
            found[0]["sidechain"] = "stereo"
            reply = {"result": "info", "data": {
                "descriptor": found[0], "instrument": False,
                "sample_rate": args.get("sample_rate", 48000), "latency_frames": 0,
                "parameter_timing": "block_start", "parameters": [],
            }}
        else:
            reply = {"result": "rejected", "data": "no longer listed"}
    elif op in ("scan_binary", "probe_binary", "open_binary"):
        bundle = Path(args["path"])
        assert bundle.parent != root and bundle.name == "Gain.component"
        assert (bundle / "fixture").read_text() == identity
        if op == "scan_binary":
            assert args["format"] == "au"
            reply = {"result": "catalog", "data": [descriptor]}
        elif args["id"] != identity:
            reply = {"result": "rejected", "data": "not in bundle"}
        else:
            reply = {"result": "info", "data": {
                "descriptor": descriptor, "instrument": False,
                "sample_rate": args.get("sample_rate", 48000), "latency_frames": 17,
                "parameter_timing": "block_start", "supports_au_workgroup": True,
                "parameters": [{"id": 7, "name": "Gain", "min": 0, "max": 1, "default": 0.5}],
            }}
        if (root / "wrong-role").exists():
            if op == "scan_binary":
                descriptor["instrument"] = True
            elif op == "probe_binary":
                reply["data"]["instrument"] = True
            else:
                descriptor["instrument"] = True
    elif op == "set_parameter":
        assert args["id"] == 7
        gain = args["value"]
    elif op == "get_parameter":
        assert args["id"] == 7
        reply = {"result": "parameter", "data": gain}
    elif op == "save_state":
        state = plistlib.dumps({"gain": gain}, fmt=plistlib.FMT_BINARY)
        reply = {"result": "state", "data": {"id": identity, "bytes": list(state)}}
    elif op == "restore_state":
        assert args["id"] == identity
        gain = plistlib.loads(bytes(args["bytes"]))["gain"]
    elif op == "process":
        assert len(args["input"]) == 64
        for event in args["events"]:
            assert event["id"] == 7 and event["frame_offset"] == 0
            gain = event["value"]
        key = args.get("sidechain") or [[0, 0]] * 64
        reply = {"result": "audio", "data": [
            [x * gain + left, y * gain + right]
            for (x, y), (left, right) in zip(args["input"], key)]}
    elif op in ("open_editor", "editor_status"):
        if op == "open_editor":
            editor = {"worker_pid": os.getpid(), "window_number": 42}
        reply = {"result": "editor", "data": editor}
    elif op == "close_editor":
        editor = None
    else:
        assert op in ("set_offline", "close")
    payload = json.dumps(reply).encode()
    sys.stdout.buffer.write(struct.pack("<4sI", magic, len(payload)) + payload)
    sys.stdout.buffer.flush()
    if op in ("scan_binary", "probe_binary", "list_registered", "probe_registered", "close"):
        break
