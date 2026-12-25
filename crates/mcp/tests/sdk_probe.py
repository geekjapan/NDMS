# SPDX-License-Identifier: AGPL-3.0-only
"""Run with the SDK installed: python3 crates/mcp/tests/sdk_probe.py path/to/sdk_probe"""

import argparse
import asyncio
from importlib.metadata import version
import json
import math
from pathlib import Path
import re
import socket
import subprocess
import time

from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client

SAMPLES = 40
WARMUP = 5
NOTA_HEAD = "ea4778c2d0b1048340542d955fdaec28642636e7"


def tool_result(result):
    assert result.isError is False, result
    return json.loads(result.content[0].text)


def stats(samples):
    ordered = sorted(samples)
    return {
        "count": len(ordered),
        "p95_ms": round(ordered[math.ceil(0.95 * len(ordered)) - 1], 3),
        "range_ms": [round(ordered[0], 3), round(ordered[-1], 3)],
    }


async def run(endpoint, playback, approved_data):
    async with streamable_http_client(f"http://{endpoint}/") as (read, write, _):
        async with ClientSession(read, write) as client:
            protocol = (await client.initialize()).protocolVersion
            listing = await client.list_tools()
            assert len(listing.model_dump_json(exclude_none=True).encode()) <= 178_645
            tools = listing.tools
            names = {tool.name for tool in tools}
            expected = {"get_overview", "add_device", "set_device_params", "list_automation", "search_manual", "undo"}
            assert expected <= names
            assert "load_device_file" not in names
            assert all(not name.startswith("user_") for name in names)
            controls = {"play", "stop", "seek"}
            assert (controls <= names) if playback else not (controls & names)
            if playback:
                assert tool_result(await client.call_tool("seek", {"beat": 3.5})) is None
                assert tool_result(await client.call_tool("play")) is None
                transport = tool_result(await client.call_tool("get_transport"))
                assert transport["positionBeats"] == 3.5 and transport["playing"]
                assert tool_result(await client.call_tool("stop")) is None
                assert not tool_result(await client.call_tool("get_transport"))["playing"]
            data_tools = {"get_session", "search_samples", "get_sample_info", "find_similar_samples", "read_custom_device"}
            assert (data_tools <= names) if approved_data else not (data_tools & names)
            if approved_data:
                published = tool_result(await client.call_tool("search_samples", {"text": "reference"}))
                reference = published["samples"][0]["path"]
                assert reference == "ndms-sample:reference"
                info = tool_result(await client.call_tool("get_sample_info", {"path": reference}))
                assert info["durationSec"] == 2
                ranked = tool_result(await client.call_tool("find_similar_samples", {"path": reference}))
                assert [hit["path"] for hit in ranked] == ["ndms-sample:match"]
                assert (await client.call_tool("get_sample_info", {"path": "/private/unapproved.wav"})).isError
                session_view = tool_result(await client.call_tool("get_session"))
                assert session_view["filledSlots"][0]["scene"] == 0
                project = tool_result(await client.call_tool("get_overview"))
                dsp_track = project["tracks"][2]["id"]
                dsp = tool_result(await client.call_tool("read_custom_device", {"trackId": dsp_track, "deviceIndex": 0}))
                assert dsp["state"] == "untrusted" and dsp["source"].startswith("export default device")
            assert len((await client.list_resource_templates()).resourceTemplates) == 2
            resource = await client.read_resource("nota://skills/gain-staging")
            assert "Reference material" in resource.contents[0].text
            hit = tool_result(await client.call_tool("search_manual", {"query": "automation"}))
            assert hit

            overview = await client.call_tool("get_overview")
            track = tool_result(overview)["tracks"][0]["id"]
            assert tool_result(await client.call_tool("add_device", {"trackId": track, "kind": 4})) == 1
            rack = {"track": track, "chain": "audio", "index": 0}
            child = lambda chain: dict(rack, rack={"chain": chain, "kind": "audio", "slot": 0})
            layout = tool_result(await client.call_tool("get_effect_rack", {"trackId": track, "deviceIndex": 0}))
            assert len(layout["chains"]) == 2
            updated = await client.call_tool("set_device_params", {"device": child(1), "raw": [{"index": 0, "value": 5}]})
            assert tool_result(updated)["parameters"][0]["value"] == 5
            read = await client.call_tool("get_device_state", {"device": child(0), "raw": True})
            assert tool_result(read)["parameters"][0]["value"] == 0
            assert tool_result(await client.call_tool("undo")) is True
            read = await client.call_tool("get_device_state", {"device": child(1), "raw": True})
            assert tool_result(read)["parameters"][0]["value"] == 0
            device = {"track": track, "chain": "audio", "index": 1}
            describe = tool_result(await client.call_tool("describe_device", {"device": device}))
            param = next(item for item in describe["parameters"] if item["name"].startswith("Gain"))
            index = param["index"]

            list_samples, edit_samples = [], []
            for sample in range(SAMPLES + WARMUP):
                started = time.perf_counter_ns()
                listing = await client.list_tools()
                elapsed = (time.perf_counter_ns() - started) / 1e6
                assert {tool.name for tool in listing.tools} == names
                if sample >= WARMUP:
                    list_samples.append(elapsed)

                value = -3.0 if sample % 2 == 0 else 5.0
                started = time.perf_counter_ns()
                edit = await client.call_tool("set_device_params", {
                    "device": device, "raw": [{"index": index, "value": value}],
                })
                elapsed = (time.perf_counter_ns() - started) / 1e6
                assert tool_result(edit)["parameters"][index]["value"] == value
                if sample >= WARMUP:
                    edit_samples.append(elapsed)

            stamp = edit.meta["ndms.dev/projectStamp"]
            rejected = await client.call_tool("set_device_params", {
                "device": device,
                "raw": [{"index": index, "value": 3.0}, {"index": 99999, "value": 1.0}],
            })
            assert rejected.isError
            assert rejected.meta["ndms.dev/projectStamp"] == stamp
            current = tool_result(await client.call_tool("get_device_state", {"device": device, "raw": True}))
            assert current["parameters"][index]["value"] == value
            assert tool_result(await client.call_tool("undo")) is True
            reverted = tool_result(await client.call_tool("get_device_state", {"device": device, "raw": True}))
            assert reverted["parameters"][index]["value"] != value

            return {
                "mcp_sdk": version("mcp"),
                "protocol": protocol,
                "playback_enabled": playback,
                "approved_data": approved_data,
                "tools": sorted(names),
                "published_annotations": {
                    item.name: {
                        "readOnlyHint": item.annotations.readOnlyHint,
                        "destructiveHint": item.annotations.destructiveHint,
                    }
                    for item in tools if item.annotations
                },
                "tools_list": stats(list_samples),
                "set_device_params": stats(edit_samples),
                "validation": "all measured calls succeeded, invalid batch unchanged, rack sibling isolated, undo confirmed",
            }


def compare_catalog(reference, names, annotations):
    head = subprocess.check_output(["git", "-C", reference, "rev-parse", "HEAD"], text=True).strip()
    if head != NOTA_HEAD:
        raise ValueError(f"Expected pinned Nota {NOTA_HEAD}, got {head}")
    source_dir = Path(reference, "src/managed/Nota.Mcp/Tools")
    pattern = re.compile(r'McpServerTool\(Name\s*=\s*"([^"]+)"\),\s*ToolSafety\(Safety\.(Read|Change|Destroy)\)')
    declared = {}
    by_class = {}
    published = set(names)
    for source in sorted(source_dir.glob("*.cs")):
        declarations = dict(pattern.findall(source.read_text()))
        if not declarations:
            continue
        declared.update(declarations)
        class_names = set(declarations)
        by_class[source.stem] = {
            "matched": sorted(class_names & published),
            "absent": sorted(class_names - published),
        }
    if len(declared) != 339:
        raise ValueError(f"Expected 339 explicit pinned tool declarations, got {len(declared)}")
    original = set(declared)
    safety_gaps = {}
    for name in sorted(original & published):
        safety = declared[name]
        expected = {"readOnlyHint": safety == "Read", "destructiveHint": safety == "Destroy"}
        if annotations.get(name) != expected:
            safety_gaps[name] = {"nota": expected, "ndms": annotations.get(name)}
    return {
        "nota_head": head,
        "explicit_nota_names": len(original),
        "matching_names": sorted(published & original),
        "ndms_extensions": sorted(published - original),
        "remaining_nota_names": len(original - published),
        "matches_by_nota_class": by_class,
        "annotation_gaps": safety_gaps,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    parser.add_argument("nota", nargs="?")
    parser.add_argument("--playback", action="store_true")
    parser.add_argument("--approved-data", action="store_true")
    args = parser.parse_args()
    command = [args.binary]
    if args.playback:
        command.append("--playback")
    if args.approved_data:
        command.append("--approved-data")
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as server:
        endpoint = server.stdout.readline().strip()
        assert endpoint.startswith("127.0.0.1:")
        try:
            outcome = asyncio.run(asyncio.wait_for(run(endpoint, args.playback, args.approved_data), timeout=30))
        finally:
            server.stdin.write("q")
            server.stdin.flush()
            assert server.wait(timeout=5) == 0
    host, port = endpoint.split(":")
    with socket.socket() as connection:
        connection.settimeout(2)
        assert connection.connect_ex((host, int(port))) != 0
    outcome["listener_closed"] = True
    if args.nota:
        outcome["catalog"] = compare_catalog(args.nota, outcome["tools"], outcome["published_annotations"])
    print(json.dumps(outcome, indent=2))


if __name__ == "__main__":
    main()
