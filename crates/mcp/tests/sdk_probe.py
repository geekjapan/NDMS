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
TOOLSETS = (
    "core", "project", "arrangement", "session", "mixer", "devices", "instruments",
    "library", "plugins", "skills", "controllers", "export", "ai", "settings", "scripting",
)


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
            mixer_tools = {"get_master_meter", "get_track_meter", "list_audio_inputs",
                           "get_track_input", "get_engine_info", "get_cpu_load", "set_track_monitor"}
            gated = data_tools | mixer_tools
            assert (gated <= names) if approved_data else not (gated & names)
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
                audio_track = project["tracks"][0]["id"]
                track_args = {"trackId": audio_track}
                master = tool_result(await client.call_tool("get_master_meter"))
                assert master["peakR"] == 0.5 and master["rmsL"] == 0.125
                assert tool_result(await client.call_tool("get_track_meter", track_args)) == master
                assert tool_result(await client.call_tool("get_track_input", track_args))["available"]
                assert tool_result(await client.call_tool("get_engine_info"))["xruns"] == 2
                assert tool_result(await client.call_tool("get_cpu_load"))["dspLoad"] == 0.125
                dsp_track = project["tracks"][2]["id"]
                dsp = tool_result(await client.call_tool("read_custom_device", {"trackId": dsp_track, "deviceIndex": 0}))
                assert dsp["state"] == "untrusted" and dsp["source"].startswith("export default device")
                assert tool_result(await client.call_tool(
                    "set_track_monitor", {**track_args, "on": True},
                )) is None
                assert tool_result(await client.call_tool("get_track_monitor", track_args)) is True
                assert tool_result(await client.call_tool("undo")) is True
                assert tool_result(await client.call_tool("get_track_monitor", track_args)) is False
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

            async def call(name, args=None):
                return tool_result(await client.call_tool(name, args or {}))

            instrument = await call("add_instrument_track", {"kind": 6})
            group = await call("group_tracks", {"trackIds": [instrument, track]})
            assert (await call("get_overview"))["tracks"][0]["id"] == group
            assert await call("undo") is True
            instrument_device = {"track": instrument, "chain": "instrument"}
            control = (await call("describe_device", {"device": instrument_device}))["parameters"][0]
            assert await call("add_instrument_param_automation", {"trackId": instrument, "paramId": control["id"]}) == 0
            assert (await call("list_automation", {"trackId": instrument}))[0]["deviceIndex"] == -1
            assert await call("undo") is True

            flux = await call("add_instrument_track", {"kind": 11})
            await call("set_instrument_sidechain", {"trackId": flux, "sourceTrackId": track})
            sidechain = await call("get_instrument_sidechain", {"trackId": flux})
            assert sidechain["accepts"] and sidechain["sourceTrackId"] == track
            assert await call("undo") is True
            assert (await call("get_instrument_sidechain", {"trackId": flux}))["sourceTrackId"] == -1
            transfer = await call("move_device_to_track", {
                "trackId": track, "targetTrackId": flux, "chain": "audio", "index": 1, "copy": True,
            })
            assert transfer == {"index": 0, "sidechainCleared": False, "linksDropped": False, "sourceTrackRemoved": False}
            assert (await call("list_devices", {"trackId": flux}))[0]["builtinKind"] == 4
            assert await call("undo") is True

            for beat, pitch in [(0, 60), (1, 64)]:
                clip = await call("add_midi_clip", {"trackId": flux, "startBeat": beat, "lengthBeats": 1})
                await call("set_clip_notes", {"trackId": flux, "clipIndex": clip, "notes": [
                    {"pitch": pitch, "start": 0, "length": 0.5, "velocity": 0.75},
                ]})
            assert await call("consolidate_clips", {"trackIds": [flux], "startBeat": 0, "endBeat": 2}) == [
                {"trackId": flux, "clipIndex": 0},
            ]
            notes = await call("get_clip_notes", {"trackId": flux, "clipIndex": 0})
            assert [(note["start"], note["pitch"]) for note in notes] == [(0, 60), (1, 64)]
            assert await call("undo") is True

            assert await call("insert_scene", {"at": 0}) == 0
            await call("set_scene", {"scene": 0, "name": "SDK Test", "tempo": 123})
            await call("add_session_midi_clip", {"trackId": instrument, "scene": 0})
            await call("set_session_notes", {"trackId": instrument, "scene": 0, "notes": [
                {"pitch": 60, "start": 0, "length": 1, "velocity": 0.5},
            ]})
            await call("set_session_clip", {"trackId": instrument, "scene": 0, "launchMode": "gate"})
            assert await call("duplicate_scene", {"scene": 0}) == 1
            assert await call("move_scene", {"from": 1, "to": 2}) is True
            assert (await call("get_session_notes", {"trackId": instrument, "scene": 2}))[0]["pitch"] == 60
            assert await call("delete_scene", {"scene": 2}) is True
            assert await call("undo") is True

            rack_args = {"trackId": track, "deviceIndex": 0}
            assert await call("add_effect_rack_chain", rack_args) == 2
            assert await call("add_effect_rack_mapping", {
                **rack_args, "macro": 0, "chain": 0, "targetDevice": -3, "paramIndex": 0,
            }) == 0
            await call("set_effect_rack_macro", {**rack_args, "macro": 0, "value": 0.625})
            assert (await call("get_effect_rack_macros", rack_args))[0]["value"] == 0.625
            midi_rack = await call("add_midi_fx", {"trackId": instrument, "kind": 6})
            chain_args = {"trackId": instrument, "midiIndex": midi_rack, "chain": 0}
            assert await call("add_midi_rack_chain_device", {**chain_args, "kind": 0}) == 0
            await call("set_midi_rack_chain_bypass", {**chain_args, "device": 0, "bypassed": True})
            midi_state = await call("get_midi_rack", {"trackId": instrument, "midiIndex": midi_rack})
            assert midi_state["chains"][0]["devices"][0]["bypassed"]
            assert await call("remove_midi_rack_chain_device", {**chain_args, "device": 0}) is True
            assert await call("undo") is True

            await call("set_sections", {"sections": [
                {"startBeat": 0, "lengthBeats": 4, "name": "SDK Intro"},
                {"startBeat": 4, "lengthBeats": 4, "name": "SDK Verse"},
            ]})
            await call("add_midi_clip", {"trackId": instrument, "startBeat": 0, "lengthBeats": 4})
            assert (await call("move_section", {"index": 0, "toBoundary": 2}))[1]["name"] == "SDK Intro"
            assert len(await call("duplicate_section_with_content", {"index": 1})) == 3
            assert len(await call("delete_section_with_content", {"index": 1})) == 2
            assert await call("undo") is True

            rhythm = await call("add_instrument_track", {"kind": 12})
            rhythm_args = {"trackId": rhythm}
            original = await client.call_tool("get_rhythm", rhythm_args)
            stamp = original.meta["ndms.dev/projectStamp"]
            expected = {"ndms.dev/expectedStamp": stamp}
            bad = await client.call_tool("set_rhythm_pattern", {**rhythm_args, "rows": {
                "kick": "x...|x...|x...|x...", "snare": "invalid",
            }}, meta=expected)
            assert bad.isError and bad.meta["ndms.dev/projectStamp"] == stamp
            await call("set_rhythm_pattern", {**rhythm_args, "rows": {"kick": "x...|o...|X...|...."}})
            readback = await call("get_rhythm", rhythm_args)
            assert readback["voices"][0]["pattern"] == "x...o...X......."
            assert readback["playingStep"] == -1
            stale = await client.call_tool("select_rhythm_bank", {**rhythm_args, "bank": 1}, meta=expected)
            assert stale.isError
            assert await call("undo") is True
            assert await call("get_rhythm", rhythm_args) == tool_result(original)

            rhythm_fx = {**rhythm_args, "voice": "kick"}
            assert await call("add_rhythm_voice_fx", {**rhythm_fx, "kind": 4}) == 0
            mapping = await call("map_rhythm_macro", {
                **rhythm_fx, "macro": 0, "device": 0, "param": "Gain", "rangeMin": 0, "rangeMax": 8,
            })
            assert await call("set_rhythm_macro", {**rhythm_args, "macro": 0, "name": "Punch", "value": 0.5}) == "Punch"
            macros = await call("get_rhythm_macros", rhythm_args)
            assert macros[0]["targets"][0]["target"] == "Utility › Gain"
            assert (await call("get_rhythm_voice_fx", rhythm_fx))[0]["params"][0]["value"] == 4
            assert (await client.call_tool("remove_rhythm_voice_fx", {**rhythm_fx, "index": 0})).isError
            assert await call("unmap_rhythm_macro", {**rhythm_args, "index": int(mapping)}) == 1

            twin = await call("add_instrument_track", {"kind": 18})
            twin_args = {"trackId": twin, "pattern": 2}
            assert await call("set_twin_pattern", {**twin_args, "rows": "C3:100:tie | C3:90:50% | ."}) == "pattern 2: 3 steps"
            assert (await call("get_twin_pattern", twin_args))["rows"] == ["C3:100:tie", "C3:90:50%", "."]
            twin_device = {"track": twin, "chain": "instrument"}
            await call("set_device_params", {"device": twin_device, "raw": [{"id": "lo.morph", "value": 0.25}]})
            twin_state = await call("get_device_state", {"device": twin_device, "options": {"part": "lo"}})
            assert twin_state["readouts"]["morphPercent"] == 25
            assert await call("twin_pattern_to_clip", {**twin_args, "startBar": 2}) == 0
            assert len(await call("get_clip_notes", {"trackId": twin, "clipIndex": 0})) == 1
            assert await call("undo") is True
            assert (await call("get_twin_pattern", twin_args))["sequencerOn"] is True

            sampler = await call("add_instrument_track", {"kind": 1})
            grain = await call("add_instrument_track", {"kind": 10})
            assert await call("set_sampler_root", {"trackId": sampler, "rootNote": 48}) is True
            assert await call("set_grain_root", {"trackId": grain, "rootNote": 52}) is True
            assert (await client.call_tool("set_sampler_root", {"trackId": grain, "rootNote": 52})).isError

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
                "validation": "all measured calls succeeded, invalid batch unchanged, rack sibling isolated, grouping, scene and section edits, stable instrument automation, Flux key, device transfer, MIDI consolidation, rack mapping, Rhythm patterns, insert effects and macros, Twin patterns, Sampler and Grain roots, undo confirmed",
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


async def run_host_requests(endpoint):
    async with streamable_http_client(f"http://{endpoint}/") as (read, write, _):
        async with ClientSession(read, write) as client:
            protocol = (await client.initialize()).protocolVersion
            tools = (await client.list_tools()).tools
            names = {tool.name for tool in tools}
            required = {
                "launch_scene", "cancel_scene_launch", "launch_slot", "cancel_slot_launch",
                "stop_slot", "stop_scene", "stop_all_session", "release_slot", "back_to_arrangement", "export_master",
                "export_stems", "list_downloads", "install_downloads", "remove_downloads",
                "add_sampler_track", "load_sampler_sample", "get_sampler_info", "add_grain_track",
                "load_grain_sample", "get_grain_info", "load_chain_sample", "load_device_file",
                    "list_system_fonts", "preview_file", "stop_preview",
            }
            assert required <= names

            async def call(name, args=None):
                return tool_result(await client.call_tool(name, args or {}))

            project = await call("get_overview")
            track = project["tracks"][0]["id"]
            slot = {"trackId": track, "scene": 0}
            assert await call("launch_scene", {"scene": 0}) is None
            assert await call("cancel_scene_launch", {"scene": 1}) is False
            assert await call("cancel_scene_launch", {"scene": 0}) is True
            assert await call("launch_slot", {**slot, "velocity": 0.5}) is None
            assert await call("cancel_slot_launch", {"trackId": track, "scene": 1}) is False
            assert await call("cancel_slot_launch", slot) is True
            assert await call("launch_slot", slot) is None
            async def wait_for_slot(should_play):
                for _ in range(180):
                    view = await call("get_session")
                    if bool(view["playing"]) == should_play:
                        if should_play:
                            assert view["playing"][0]["playingScene"] == 0
                        return
                    await asyncio.sleep(0.01)
                raise AssertionError(f"Real renderer never showed playing={should_play}")

            await wait_for_slot(True)
            assert await call("stop_scene", {"scene": 0}) is None
            await wait_for_slot(False)
            assert await call("launch_slot", {**slot, "velocity": 0.25}) is None
            await wait_for_slot(True)
            assert await call("stop_all_session") is None
            await wait_for_slot(False)
            assert await call("launch_slot", slot) is None
            await wait_for_slot(True)
            assert await call("release_slot", slot) is None
            assert await call("back_to_arrangement", {"trackId": track}) is None
            await wait_for_slot(False)

            for path in ("../absolute.wav", "/private/unapproved.wav", "https://unsafe.invalid/x"):
                assert (await client.call_tool("export_master", {"path": path, "totalBeats": 0.25})).isError
            assert await call("export_master", {"path": "Approved mix.wav", "totalBeats": 0.25}) == "synthetic-mix"
            assert await call("export_stems", {"folder": "Approved stems", "totalBeats": 0.25}) == 1
            rejected = await client.call_tool("export_master", {"path": "Denied.wav", "totalBeats": 0.25})
            assert rejected.isError and "declined" in rejected.content[0].text

            catalog = await call("list_downloads", {"source": "skills", "filter": "synthetic"})
            assert catalog["items"][0]["installedVersion"] == "1.2.2"
            assert (await client.call_tool("list_downloads", {"source": "skills", "refresh": True})).isError
            assert (await client.call_tool("install_downloads", {"source": "skills", "ids": ["unknown"]})).isError
            download = {"source": "skills", "ids": ["synthetic-package"]}
            for name in ("install_downloads", "remove_downloads"):
                denied = await client.call_tool(name, download)
                assert denied.isError and "declined" in denied.content[0].text
            samples = await call("search_samples", {})
            references = {sample["name"]: sample["path"] for sample in samples["samples"]}
            path = references["Sample 1"]
            chamber_track = await call("add_audio_track")
            chamber = await call("add_device", {"trackId": chamber_track, "kind": 20})
            for invalid in ["/tmp/external.wav", "https://example.invalid/asset.wav", references["Sample 2"]]:
                assert (await client.call_tool("load_device_file", {
                    "trackId": chamber_track, "deviceIndex": chamber, "path": invalid
                })).isError
            assert await call("load_device_file", {
                "trackId": chamber_track, "deviceIndex": chamber, "path": path
            }) is True
            assert await call("list_system_fonts") == ["Synthetic Font"]
            for invalid in ["/tmp/external.wav", "https://example.invalid/asset.wav", references["Sample 2"]]:
                rejected = await client.call_tool("preview_file", {"path": invalid})
                assert rejected.isError and "approved sample reference" in rejected.content[0].text
            for name, args in [("preview_file", {"path": path}), ("stop_preview", {})]:
                denied = await client.call_tool(name, args)
                assert denied.isError and "declined" in denied.content[0].text
            for invalid in ["/tmp/external.wav", "https://example.invalid/asset.wav", references["Sample 2"]]:
                assert (await client.call_tool("add_sampler_track", {"path": invalid})).isError
            assert (await client.call_tool("add_sampler_track", {"path": path, "rootNote": 61})).isError
            track = await call("add_sampler_track", {"path": path, "rootNote": 48})
            saved = await call("get_sampler_info", {"trackId": track})
            assert saved == {
                "hasSample": True, "sampleId": saved["sampleId"], "rootNote": 48,
                "loop": False, "channels": 1, "frames": 256, "sampleRate": 48000,
                "name": "Sample 1",
            } and saved["sampleId"] > 0
            assert await call("undo") is True
            assert await call("redo") is True
            assert await call("get_sampler_info", {"trackId": track}) == saved
            assert await call("load_sampler_sample", {"trackId": track, "path": path, "rootNote": 52}) is True
            assert (await call("get_sampler_info", {"trackId": track}))["rootNote"] == 52
            grain = await call("add_grain_track", {"path": path, "rootNote": 56})
            assert await call("load_grain_sample", {"trackId": grain, "path": path, "rootNote": 60}) is True
            grain_info = await call("get_grain_info", {"trackId": grain})
            assert grain_info["sampleId"] == saved["sampleId"] and grain_info["rootNote"] == 60
            assert (await client.call_tool("load_sampler_sample", {"trackId": grain, "path": path})).isError
            rack = await call("add_instrument_track", {"kind": 3})
            chains = await call("get_rack", {"trackId": rack})
            chain = len(chains["chains"])
            await call("add_rack_chain", {"trackId": rack, "instrumentKind": 1})
            assert await call("load_chain_sample", {"trackId": rack, "chain": chain, "path": path}) is True


            return {
                "mcp_sdk": version("mcp"),
                "protocol": protocol,
                "tools": sorted(names),
                "host_tools": sorted(required),
                "published_annotations": {
                    tool.name: {
                        "readOnlyHint": tool.annotations.readOnlyHint,
                        "destructiveHint": tool.annotations.destructiveHint,
                    }
                    for tool in tools if tool.annotations
                },
                "validation": "real Session launch with velocity, cancel, stop scene/all, return to Arrangement; real WAV mix and stems; no download installed; invalid path/unknown ids denied; approved Sampler, Grain, rack and Chamber sample assignment",
            }


async def discover(endpoint):
    async with streamable_http_client(f"http://{endpoint}/") as (read, write, _):
        async with ClientSession(read, write) as client:
            await client.initialize()
            return {tool.name for tool in (await client.list_tools()).tools}


def run_server(command, callback):
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as server:
        endpoint = server.stdout.readline().strip()
        assert endpoint.startswith("127.0.0.1:")
        try:
            outcome = asyncio.run(asyncio.wait_for(callback(endpoint), timeout=30))
        finally:
            server.stdin.write("q")
            server.stdin.flush()
            assert server.wait(timeout=5) == 0
    host, port = endpoint.split(":")
    with socket.socket() as connection:
        connection.settimeout(2)
        assert connection.connect_ex((host, int(port))) != 0
    return outcome


def toolset_matrix(binary, playback, all_names, pinned):
    base = [binary, "--playback"] if playback else [binary]
    core = run_server(base + ["--toolsets", "core"], discover)
    known = set(pinned)
    matrix = {}
    for group in TOOLSETS:
        observed = core if group == "core" else run_server(base + ["--toolsets", group], discover)
        assert core <= observed <= all_names
        exclusive = observed if group == "core" else observed - core
        matrix[group] = {
            "selected_count": len(observed),
            "tools_excluding_implicit_core": sorted(exclusive),
            "matching_nota_names": sorted(exclusive & known),
        }
    return matrix


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    parser.add_argument("nota", nargs="?")
    parser.add_argument("--playback", action="store_true")
    parser.add_argument("--approved-data", action="store_true")
    parser.add_argument("--catalog-matrix", action="store_true")
    parser.add_argument("--host-requests", action="store_true")
    args = parser.parse_args()
    command = [args.binary]
    if args.playback:
        command.append("--playback")
    if args.approved_data:
        command.append("--approved-data")
    if args.host_requests and (args.playback or args.approved_data or args.catalog_matrix):
        parser.error("--host-requests uses the separate host_sdk_probe example without other switches")
    callback = run_host_requests if args.host_requests else lambda endpoint: run(endpoint, args.playback, args.approved_data)
    outcome = run_server(command, callback)
    outcome["listener_closed"] = True
    if args.nota:
        outcome["catalog"] = compare_catalog(args.nota, outcome["tools"], outcome["published_annotations"])
    if args.catalog_matrix:
        matches = outcome.get("catalog", {}).get("matching_names", [])
        outcome["toolsets_without_data_publication"] = toolset_matrix(
            args.binary, args.playback, set(outcome["tools"]), matches,
        )
    print(json.dumps(outcome, indent=2))


if __name__ == "__main__":
    main()
