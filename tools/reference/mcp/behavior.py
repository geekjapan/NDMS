#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

"""Exercise pinned MCP operations through the real Rust catalog fixture."""

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import subprocess
import sys

from inventory import NOTA_REV, fixture, pinned_catalog, rpc


def equal(actual, expected):
    if actual != expected:
        raise ValueError(f"Expected {expected!r}, got {actual!r}")


class Session:
    def __init__(self, endpoint, evidence):
        self.endpoint = endpoint
        self.evidence = evidence
        self.stamp = None
        response = rpc(endpoint, "initialize", {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "NDMS behavior inventory", "version": "1"},
        })
        equal(response["result"]["protocolVersion"], "2025-11-25")
        self.listed = {row["name"] for row in rpc(endpoint, "tools/list")["result"]["tools"]}

    def _request(self, name, arguments, stamp):
        row = {"tool": name, "listed": name in self.listed, "outcome": "failed"}
        self.evidence.append(row)
        params = {"name": name, "arguments": arguments}
        if stamp is not None:
            params["_meta"] = {"ndms.dev/expectedStamp": stamp}
        reply = rpc(self.endpoint, "tools/call", params)
        if "error" in reply:
            error = reply["error"]
            equal(error["code"], -32602)
            self.stamp = None
            return True, error["message"], row
        result = reply["result"]
        self.stamp = result.get("_meta", {}).get("ndms.dev/projectStamp")
        contents = result["content"]
        equal(len(contents), 1)
        equal(contents[0]["type"], "text")
        return result["isError"], contents[0]["text"], row

    def call(self, name, /, **arguments):
        if name not in self.listed:
            raise ValueError(f"{name} was not advertised")
        error, content, row = self._request(name, arguments, self.stamp)
        if error is not False:
            raise ValueError(f"{name} refused: {content}")
        value = json.loads(content)
        row["outcome"] = "success"
        return value

    def refuse(self, name, arguments, reason, *, stamp=None, listed=True):
        equal(name in self.listed, listed)
        error, content, row = self._request(name, arguments, stamp)
        equal(error, True)
        if reason.casefold() not in content.casefold():
            raise ValueError(f"{name} refusal did not contain {reason!r}: {content}")
        row["outcome"] = "refused"
        row["error"] = content

    def tracks(self):
        return self.call("get_overview")["tracks"]

    def track(self, track_id):
        return next(track for track in self.tracks() if track["id"] == track_id)


def editing_history(session):
    track = session.call("add_audio_track")
    equal(session.track(track)["type"], "audio")
    args = {"trackId": track}

    def state():
        row = session.track(track)
        return {key: row[key] for key in ("name", "volume", "pan", "muted", "soloed", "colorIndex")}

    def undo(expected):
        equal(session.call("undo"), True)
        equal(state(), expected)

    def redo(expected):
        equal(session.call("redo"), True)
        equal(state(), expected)

    initial = state()
    steps = [
        ("rename_track", {"name": "Synthetic edit"}, "name", "Synthetic edit"),
        ("set_track_volume", {"volume": 0.25}, "volume", 0.25),
        ("set_track_pan", {"pan": -0.5}, "pan", -0.5),
        ("set_track_mute", {"mute": True}, "muted", True),
        ("set_track_solo", {"solo": True}, "soloed", True),
        ("set_track_color", {"colorIndex": 6}, "colorIndex", 6),
    ]
    transcript = {"add_audio_track": {"name": initial["name"]}}
    session.call("rename_track", **args, name="Synthetic start")
    initial = state()
    for name, arguments, field, value in steps:
        before = state()
        equal(session.call(name, **args, **arguments), None)
        expected = {**before, field: value}
        if name == "set_track_solo":
            expected["muted"] = False
        after = state()
        equal(after, expected)
        undo(before)
        redo(after)
        transcript[name] = {"before": before[field], "after": after[field], "undone": True,
                            "undo": before[field], "redone": True, "redo": after[field]}
        if name == "set_track_solo":
            transcript[name]["mute_after"] = after["muted"]
    for _, _, field, _ in reversed(steps):
        equal(session.call("undo"), True)
        equal(state()[field], initial[field])
    equal(state(), initial)
    equal(session.call("undo"), True)
    equal(session.call("undo"), True)
    equal(any(row["id"] == track for row in session.tracks()), False)
    equal(session.call("undo"), False)
    return transcript


def return_sends(session):
    track = session.tracks()[0]["id"]
    return_track = session.call("add_return_track")
    bus = session.call("list_returns")
    equal([row["id"] for row in bus], [return_track])
    bus = bus[0]["bus"]
    equal(session.call("get_send", trackId=track, bus=bus), 0)
    equal(session.call("set_send", trackId=track, returnBus=bus, level=0.5), None)
    equal(session.call("get_send", trackId=track, bus=bus), 0.5)
    equal(session.call("undo"), True)
    equal(session.call("get_send", trackId=track, bus=bus), 0)
    equal(session.call("undo"), True)
    equal(session.call("list_returns"), [])


def move_with_return(session):
    first = session.tracks()[0]["id"]
    bus = session.call("add_return_track")
    last = session.call("add_audio_track")
    labels = {first: "first", bus: "return", last: "last"}

    def order():
        return [labels[row["id"]] for row in session.tracks()]

    before = order()
    equal(sorted(before), sorted(labels.values()))
    equal(session.call("move_track", trackId=first, toIndex=1), None)
    after = order()
    equal(after, ["last", "first", "return"])
    equal(session.call("undo"), True)
    equal(order(), before)
    return {"move_track_with_return": {"before": before, "after": after, "undo": order()}}


def group_and_order(session):
    first = session.tracks()[0]["id"]
    second = session.call("add_audio_track")
    group = session.call("add_group_track")
    equal(session.track(group)["type"], "group")
    equal(session.call("set_track_group", trackId=second, groupId=group), None)
    equal(session.track(second)["groupId"], group)
    equal(session.call("set_group_link", trackId=group, on=True), True)
    equal(session.call("get_group_link", trackId=group), True)
    equal(session.call("undo"), True)
    equal(session.call("get_group_link", trackId=group), False)
    equal(session.call("set_track_group", trackId=second, groupId=-1), None)
    equal(session.track(second)["groupId"], -1)
    equal(session.call("move_track", trackId=second, toIndex=0), None)
    equal([row["id"] for row in session.tracks()][:2], [second, first])
    equal(session.call("remove_track", trackId=second), True)
    equal([row["id"] for row in session.tracks()], [first, group])
    equal(session.call("undo"), True)
    equal([row["id"] for row in session.tracks()][:2], [second, first])


def clip_notes(session):
    track = session.call("add_instrument_track", kind=0)
    clip = session.call("add_midi_clip", trackId=track, startBeat=4, lengthBeats=4)
    args = {"trackId": track, "clipIndex": clip}
    notes = [{"pitch": 61, "start": 0.5, "length": 0.5, "velocity": 0.75}]
    equal(session.call("add_notes", **args, notes=notes), None)
    equal(session.call("get_clip_notes", **args), [{**notes[0], "articulation": 0}])
    before = session.track(track)["clips"]
    equal(session.call("move_clip", **args, newStartBeat=8), None)
    equal(session.track(track)["clips"], [{**before[0], "startBeat": 8}])
    equal(session.call("clear_notes", **args), None)
    equal(session.call("get_clip_notes", **args), [])
    equal(session.call("undo"), True)
    equal(session.call("get_clip_notes", **args), [{**notes[0], "articulation": 0}])
    equal(session.call("undo"), True)
    equal(session.track(track)["clips"], before)


def transport_and_stale_stamp(session):
    before = session.call("get_transport")
    stamp = session.stamp
    equal(session.call("set_tempo", bpm=136), None)
    after_tempo = {**before, "bpm": 136}
    equal(session.call("get_transport"), after_tempo)
    session.refuse("set_tempo", {"bpm": 142}, "stale", stamp=stamp)
    equal(session.call("get_transport"), after_tempo)
    equal(session.call("set_loop", enabled=True, startBeat=4, endBeat=12), None)
    equal(session.call("get_transport"), {
        **after_tempo, "loopEnabled": True, "loopStart": 4, "loopEnd": 12,
    })
    equal(session.call("undo"), True)
    equal(session.call("get_transport"), after_tempo)
    equal(session.call("undo"), True)
    equal(session.call("get_transport"), before)
    return {
        "set_tempo": {"before": before["bpm"], "after": after_tempo["bpm"], "undone": True, "undo": before["bpm"]},
        "set_loop": {"after": [True, 4, 12], "undone": True,
                     "undo": [before["loopEnabled"], before["loopStart"], before["loopEnd"]]},
    }


def device_chains(session):
    track = session.call("add_audio_track")
    args = {"trackId": track}

    def audio():
        return [(row["builtinKind"], row["bypassed"]) for row in session.call("list_devices", **args)]

    equal(audio(), [])
    equal(session.call("add_device", **args, kind=4), 0)
    equal(session.call("add_device", **args, kind=5), 1)
    equal(audio(), [(4, False), (5, False)])
    equal(session.call("move_device", **args, fromIndex=0, toIndex=1), None)
    equal(session.call("set_device_bypass", **args, deviceIndex=0, bypassed=True), None)
    equal(audio(), [(5, True), (4, False)])
    equal(session.call("remove_device", **args, deviceIndex=0), None)
    equal(audio(), [(4, False)])
    equal(session.call("undo"), True)
    equal(audio(), [(5, True), (4, False)])
    equal(session.call("undo"), True)
    equal(audio(), [(5, False), (4, False)])
    equal(session.call("undo"), True)
    equal(audio(), [(4, False), (5, False)])


def midi_device_chain(session):
    kinds = {row["kind"]: row["name"] for row in session.call("list_midi_fx_kinds")}
    equal(kinds[0], "Nota Arp")
    equal(kinds[1], "Nota Chord")
    instruments = {row["kind"]: row["name"] for row in session.call("list_instrument_kinds")}
    equal(instruments[6], "Nota Volt")
    track = session.call("add_instrument_track", kind=6)
    args = {"trackId": track}
    equal(session.track(track)["instrumentKind"], 6)
    equal(session.call("add_midi_fx", **args, kind=0), 0)
    equal(session.call("add_midi_fx", **args, kind=1), 1)
    before = session.call("list_midi_fx", **args)
    equal([(row["kind"], row["bypassed"]) for row in before], [(0, False), (1, False)])
    equal(session.call("set_midi_fx_bypass", **args, index=1, bypassed=True), None)
    bypassed = [before[0], {**before[1], "bypassed": True}]
    equal(session.call("list_midi_fx", **args), bypassed)
    equal(session.call("remove_midi_fx", **args, index=1), None)
    equal(session.call("list_midi_fx", **args), before[:1])
    equal(session.call("undo"), True)
    equal(session.call("list_midi_fx", **args), bypassed)
    equal(session.call("set_track_instrument", **args, kind=2), True)
    equal(session.track(track)["instrumentKind"], 2)
    equal(session.call("list_midi_fx", **args), bypassed)
    equal(session.call("undo"), True)
    equal(session.track(track)["instrumentKind"], 6)


def section_moves(session):
    def section(start, name):
        return {"startBeat": start, "lengthBeats": 4, "name": name, "automatic": False}

    initial = [section(0, "Synthetic A"), section(4, "Synthetic B")]
    swapped = [section(0, "Synthetic B"), section(4, "Synthetic A")]
    equal(session.call("set_sections", sections=initial), initial)
    equal(session.call("move_section", index=0, toBoundary=2), swapped)
    duplicate = swapped + [section(8, "Synthetic A")]
    equal(session.call("duplicate_section_with_content", index=1), duplicate)
    equal(session.call("delete_section_with_content", index=2), swapped)
    equal(session.call("list_sections"), swapped)
    equal(session.call("undo"), True)
    equal(session.call("list_sections"), duplicate)
    equal(session.call("undo"), True)
    equal(session.call("list_sections"), swapped)
    equal(session.call("undo"), True)
    equal(session.call("list_sections"), initial)


def published_download_metadata(session):
    report = session.call("list_downloads", source="skills", filter="synthetic")
    equal(report["total"], 1)
    equal(len(report["items"]), 1)
    item = report["items"][0]
    equal(item["id"], "synthetic")
    equal(item["installedVersion"], "1.0.0")
    equal(item["available"], False)
    session.refuse("list_downloads", {"source": "skills", "refresh": True}, "refresh the catalog in the desktop")
    equal(session.call("list_downloads", source="skills", filter="synthetic"), report)


def bundled_reference(session):
    listing = session.call("list_skills", kind="workflow")
    if "gain-staging" not in listing["workflow"]:
        raise ValueError("The workflow list omits gain-staging")
    matches = session.call("search_skills", query="gain staging", kind="workflow")
    equal([row["id"] for row in matches], ["gain-staging"])
    skill = session.call("get_skill", id="gain-staging")
    equal(skill["id"], "gain-staging")
    equal(skill["files"], ["SKILL.md"])
    if "Reference material" not in skill["text"]:
        raise ValueError("The skill text omits its reference notice")
    session.refuse("get_skill", {"id": "synthetic-unknown-skill"}, "unknown")


def restricted_core(session):
    before = session.call("get_overview")
    session.refuse("set_track_volume", {"trackId": before["tracks"][0]["id"], "volume": 0.25},
                   "unknown or disabled tool", listed=False)
    equal(session.call("get_overview"), before)
    equal(session.call("undo"), False)


def instrument_parameters(session):
    track = session.call("add_instrument_track", kind=16)
    device = {"track": track, "chain": "instrument", "index": -1}

    def state():
        return session.call("get_device_state", device=device, raw=True)

    description = session.call("describe_device", device=device, offset=1, limit=2)
    equal(description["identity"]["kind"], 16)
    equal([parameter["id"] for parameter in description["parameters"]], ["hard", "velhard"])
    before = state()
    equal(before["identity"]["family"], "instrument")
    equal(before["live"], False)
    hard = before["parameters"][1]
    noise = before["parameters"][3]
    equal((hard["id"], hard["value"], noise["id"], noise["value"]), ("hard", 0.5, "noise", 0.25))

    stale = session.stamp
    edits = [{"id": "hard", "value": 0.75}, {"index": 3, "value": 0.125}]
    changed = session.call("set_device_params", device=device, raw=edits)
    after = state()
    equal(after["parameters"], changed["parameters"])
    parameters = before["parameters"].copy()
    parameters[1] = {**hard, "value": 0.75}
    parameters[3] = {**noise, "value": 0.125}
    equal(after, {**before, "parameters": parameters})

    current = session.stamp
    session.refuse("set_device_params", {"device": device, "raw": [
        {"id": "hard", "value": 0.25}, {"id": "noise", "value": 1.5},
    ]}, "raw[1].value", stamp=current)
    equal(state(), after)
    equal(session.stamp, current)
    session.refuse("set_device_params", {"device": device, "raw": [
        {"id": "hard", "value": 0.25},
    ]}, "stale", stamp=stale)
    equal(state(), after)
    equal(session.stamp, current)
    equal(session.call("undo"), True)
    equal(state(), before)
    equal(session.call("redo"), True)
    equal(state(), after)


def audio_mixer_routing(session):
    source = session.tracks()[0]
    track = session.call("add_audio_track")
    args = {"trackId": track}

    def inputs():
        return session.call("get_input_channels", **args), session.call("get_record_input", **args)

    initial = inputs()
    equal(session.call("set_input_channels", **args, channels=2), None)
    equal(inputs(), (2, initial[1]))
    equal(session.call("set_track_input", **args, first=3, width=2), None)
    equal(inputs(), (-1, initial[1]))
    session.refuse("set_track_input", {**args, "first": 2, "width": 2}, "odd-numbered")
    equal(inputs(), (-1, initial[1]))
    equal(session.call("set_record_input", **args, source=source["id"]), None)
    equal(inputs(), (-1, source["id"]))
    equal(session.call("get_track_monitor", **args), False)
    equal(session.call("set_track_monitor", **args, on=True), None)
    equal(session.call("get_track_monitor", **args), True)
    equal(session.call("undo"), True)
    equal(session.call("get_track_monitor", **args), False)
    equal(inputs(), (-1, source["id"]))
    equal(session.call("undo"), True)
    equal(inputs(), (-1, initial[1]))
    equal(session.call("undo"), True)
    equal(inputs(), (2, initial[1]))

    sidechain = {"trackId": track, "deviceIndex": session.call("add_device", **args, kind=1)}
    before = session.call("get_device_sidechain", **sidechain)
    equal(before["accepts"], True)
    sources = session.call("list_sidechain_sources")
    offered = next(row for row in sources["sources"] if row["trackId"] == source["id"])
    equal((offered["name"], offered["routeInUse"]), (source["name"], False))
    equal(session.call("set_device_sidechain", **sidechain, sourceTrackId=source["id"]), None)
    equal(session.call("get_device_sidechain", **sidechain),
          {**before, "sourceTrackId": source["id"], "sourceName": source["name"]})
    equal(session.call("undo"), True)
    equal(session.call("get_device_sidechain", **sidechain), before)


def midi_routes(session):
    track = session.call("add_instrument_track", kind=19)
    name = "Synthetic MIDI follower"
    session.call("rename_track", trackId=track, name=name)
    args = {"trackId": track}

    def inputs():
        return session.call("get_track_midi_input", **args)

    def output():
        return session.call("get_external_midi", **args)

    def roles():
        return session.call("list_midi_output_roles")

    before = inputs()
    equal(before, {"uid": None, "channel": 0, "connected": True, "inputs": [], "selectedInput": None})
    equal(session.call("set_track_midi_input", **args, channel=7), None)
    equal(inputs(), {**before, "channel": 7})
    session.refuse("set_track_midi_input", {**args, "uid": "unapproved"}, "unapproved",
                   stamp=session.stamp)
    equal(inputs(), {**before, "channel": 7})
    equal(session.call("undo"), True)
    equal(inputs(), before)

    ports = session.call("list_midi_outputs")
    equal(len(ports), 1)
    port = ports[0]
    equal(session.call("set_external_midi", **args, outputUid=port["uid"], channel="4"), None)
    direct = {"outputUid": port["uid"], "outputName": port["name"], "role": None,
              "channel": "4", "availability": "available", "dropped": None}
    equal(output(), direct)
    equal(roles(), [])
    role = session.call("create_midi_output_role", name="Synthetic destination")
    unbound = {"id": role, "name": "Synthetic destination", "outputUid": None, "outputName": None,
               "availability": "unbound", "usedBy": []}
    equal(roles(), [unbound])
    equal(session.call("rebind_midi_output_role", role=role, outputUid=port["uid"]), [])
    bound = {**unbound, "outputUid": port["uid"], "outputName": port["name"], "availability": "available"}
    equal(roles(), [bound])
    equal(session.call("set_external_midi_role", **args, role=role), None)
    equal(output(), {**direct, "outputUid": None, "role": bound["name"]})
    equal(roles(), [{**bound, "usedBy": [name]}])
    routes = session.call("get_midi_routes", destination=port["uid"])
    equal([row["trackId"] for row in routes], [track])
    equal(routes[0]["destination"], {"key": f"role:{role}", "name": bound["name"],
                                     "detail": "4", "availability": "available"})
    session.refuse("delete_midi_output_role", {"role": role}, "follows", stamp=session.stamp)
    equal(session.call("rename_midi_output_role", role=role, name="Synthetic renamed"), None)
    equal(output()["role"], "Synthetic renamed")
    equal(session.call("undo"), True)
    equal(output()["role"], bound["name"])
    equal(session.call("set_external_midi", **args, outputUid=port["uid"], channel="4"), None)
    equal(roles(), [bound])
    equal(session.call("delete_midi_output_role", role=role), None)
    equal(roles(), [])
    equal(session.call("undo"), True)
    equal(roles(), [bound])
    equal(output(), direct)


def session_scene_notes(session):
    track = session.call("add_instrument_track", kind=6)
    args = {"trackId": track, "scene": 0}
    source = {"srcTrackId": track, "srcScene": 0, "dstTrackId": track, "dstScene": 1}
    note = {"pitch": 63, "start": 0.5, "length": 0.5, "velocity": 0.75}

    def notes(scene):
        return session.call("get_session_notes", trackId=track, scene=scene)

    equal(session.call("insert_scene", at=0), 0)
    equal(session.call("add_session_midi_clip", **args, lengthBeats=4), None)
    equal(session.call("set_session_notes", **args, notes=[note]), None)
    expected = [{**note, "articulation": 0}]
    equal(notes(0), expected)
    equal(session.call("set_session_slot_length", **args, lengthBeats=6), None)
    equal(session.call("copy_session_slot", **source), True)
    equal(notes(1), expected)
    session.refuse("copy_session_slot", source, "occupied", stamp=session.stamp)
    equal(notes(1), expected)
    equal(session.call("duplicate_scene", scene=0), 1)
    equal((notes(0), notes(1), notes(2), notes(3)), (expected, expected, expected, []))
    equal(session.call("move_scene", **{"from": 1, "to": 3}), True)
    equal((notes(0), notes(1), notes(2), notes(3)), (expected, expected, [], expected))
    equal(session.call("delete_scene", scene=3), True)
    equal(notes(3), [])
    equal(session.call("undo"), True)
    equal(notes(3), expected)
    equal(session.call("clear_session_slot", trackId=track, scene=3), True)
    equal(notes(3), [])
    before = session.stamp
    equal(session.call("clear_session_slot", trackId=track, scene=3), False)
    equal(session.stamp, before)
    equal(session.call("undo"), True)
    equal(notes(3), expected)

    clip = session.call("session_slot_to_arrangement", **args, startBeat=8)
    equal(clip, 0)
    row = session.track(track)["clips"][clip]
    equal((row["startBeat"], row["lengthBeats"]), (8, 6))
    equal(session.call("get_clip_notes", trackId=track, clipIndex=clip), expected)
    equal(session.call("arrangement_clip_to_session", trackId=track, clipIndex=clip, scene=2), True)
    equal(notes(2), expected)
    equal(session.call("undo"), True)
    equal(notes(2), [])
    equal(notes(0), expected)


def midi_clip_editing(session):
    track = session.call("add_instrument_track", kind=6)
    clip = session.call("add_midi_clip", trackId=track, startBeat=0, lengthBeats=8)
    args = {"trackId": track, "clipIndex": clip}

    def controllers():
        return session.call("get_clip_controllers", **args)

    note = {"pitch": 61, "start": 1, "length": 0.5, "velocity": 0.75, "articulation": 0}
    equal(session.call("set_clip_notes", **args, notes=[note]), None)
    equal(session.call("get_clip_notes", **args), [note])
    equal(controllers(), [])
    points = [{"beat": 0, "value": 0.25}, {"beat": 3, "value": 0.5}]
    equal(session.call("set_clip_controller", **args, ctl="mod_wheel", points=points[::-1]), None)
    after = controllers()
    equal(len(after), 1)
    equal(after[0]["points"], points)
    current = session.stamp
    session.refuse("set_clip_controller", {**args, "ctl": "1", "points": [
        {"beat": 0, "value": 0.75}, {"beat": 3, "value": 1.5},
    ]}, "invalid", stamp=current)
    equal(controllers(), after)
    equal(session.stamp, current)
    equal(session.call("undo"), True)
    equal(controllers(), [])
    equal(session.call("get_clip_notes", **args), [note])
    equal(session.call("undo"), True)
    equal(session.call("get_clip_notes", **args), [])


def automation_lanes(session):
    track = session.call("add_instrument_track", kind=16)
    args = {"trackId": track}

    def lanes():
        return session.call("list_automation", **args)

    equal(lanes(), [])
    lane = session.call("add_automation_lane", **args, target="midi_cc", ctl="Expression")
    equal(lane, 0)
    stamp = session.stamp
    equal(session.call("add_automation_lane", **args, target="midi_cc", ctl="Expression"), lane)
    equal(session.stamp, stamp)
    equal(session.call("add_instrument_param_automation", **args, paramId="hard"), 1)
    equal([(row["target"], row["deviceIndex"], row["paramIndex"]) for row in lanes()],
          [("midi_cc", -1, 11), ("device_param", -1, 1)])
    address = {**args, "laneIndex": lane}

    def points():
        return session.call("get_automation_points", **address)

    equal(points(), [])
    before = session.stamp
    expected = [{"beat": 0, "value": 0.25, "curve": 0}, {"beat": 2, "value": 0.75, "curve": 0.5}]
    equal(session.call("set_automation_points", **address, points=expected[::-1]), None)
    equal(points(), expected)
    equal(lanes()[0]["pointCount"], 2)
    session.refuse("set_automation_points", {**address, "points": [expected[0]]},
                   "stale", stamp=before)
    session.refuse("set_automation_points", {**address, "points": [expected[0], {**expected[1], "beat": 0}]},
                   "unique", stamp=session.stamp)
    equal(points(), expected)
    saved = lanes()
    equal(session.call("remove_automation_lane", **address), None)
    equal(lanes(), [{**saved[1], "index": 0}])
    equal(session.call("undo"), True)
    equal(lanes(), saved)
    equal(points(), expected)
    equal(session.call("undo"), True)
    equal(points(), [])
    equal(lanes()[0]["pointCount"], 0)


def published_project_readbacks(session):
    audio = session.tracks()[0]["id"]
    silence = {"peakL": 0, "peakR": 0, "rmsL": 0, "rmsR": 0}
    equal(session.call("get_master_meter"), silence)
    equal(session.call("get_track_meter", trackId=audio), silence)
    equal(session.call("list_audio_inputs"), [])
    equal(session.call("get_track_input", trackId=audio), {"first": 1, "width": 2, "available": False})
    equal(session.call("get_cpu_load"), {"dspLoad": 0, "processCpu": None, "logicalCpus": 1})
    grid = session.call("get_session")
    equal(grid["sceneCount"], 8)
    equal([row["index"] for row in grid["scenes"]], list(range(8)))
    equal(grid["filledSlots"], [])
    equal(grid["playing"], [])
    equal(session.call("get_engine_info"), {"sampleRate": 48000, "xruns": 0, "sceneCount": 8})


def grouped_effects(session):
    track = session.call("add_audio_track")
    target = session.call("add_audio_track")

    def devices(track_id):
        return [row["builtinKind"] for row in session.call("list_devices", trackId=track_id)]

    equal(session.call("add_device", trackId=track, kind=4), 0)
    equal(session.call("add_device", trackId=track, kind=1), 1)
    equal(session.call("move_device_to_track", trackId=track, chain="audio", index=1,
                       targetTrackId=target, copy=True),
          {"index": 0, "linksDropped": False, "sidechainCleared": False, "sourceTrackRemoved": False})
    equal((devices(track), devices(target)), ([4, 1], [1]))
    equal(session.call("undo"), True)
    equal((devices(track), devices(target)), ([4, 1], []))

    equal(session.call("group_devices", trackId=track, fxFirst=0, fxCount=2),
          {"rackType": "audio", "index": 0})
    equal(devices(track), [5])
    rack = {"trackId": track, "deviceIndex": 0}

    def settings():
        return session.call("get_effect_rack", **rack)

    equal([row["deviceCount"] for row in settings()["chains"]], [2])
    equal(session.call("set_effect_rack_mode", **rack, mode=1), None)
    equal(settings()["modeName"], "series")
    equal(session.call("set_effect_rack_drywet", **rack, value=0.75), None)
    equal(settings()["dryWet"], 0.75)
    equal(session.call("set_effect_rack_volume", **rack, value=0.5), None)
    equal(settings()["volume"], 0.5)
    equal(session.call("set_effect_rack_chain_mix", **rack, chain=0, field="pan", value=-0.25), None)
    equal(settings()["chains"][0]["pan"], -0.25)

    def mappings():
        return session.call("list_effect_rack_mappings", **rack)

    def macro():
        return session.call("get_effect_rack_macros", **rack)[0]

    equal(mappings(), [])
    equal(session.call("add_effect_rack_mapping", **rack, macro=0, chain=0, targetDevice=0,
                       paramIndex=0, rangeMin=0.25, rangeMax=0.75), 0)
    mapping = {"index": 0, "macro": 0, "chain": 0, "deviceIndex": 0, "paramIndex": 0,
               "rangeMin": 0.25, "rangeMax": 0.75, "curve": "lin"}
    equal(mappings(), [mapping])
    equal(session.call("set_effect_rack_macro", **rack, macro=0, value=0.5), None)
    equal((macro()["targets"], macro()["value"]), (1, 0.5))
    equal(session.call("duplicate_effect_rack_chain", **rack, chain=0), 1)
    equal([row["deviceCount"] for row in settings()["chains"]], [2, 2])
    equal(mappings(), [mapping, {**mapping, "index": 1, "chain": 1}])
    equal(session.call("remove_effect_rack_mapping", **rack, index=0), True)
    equal(mappings(), [{**mapping, "chain": 1}])
    equal(session.call("remove_effect_rack_chain", **rack, chain=1), True)
    equal([row["deviceCount"] for row in settings()["chains"]], [2])
    equal(mappings(), [])
    equal(session.call("add_effect_rack_chain", **rack), 1)
    equal([row["deviceCount"] for row in settings()["chains"]], [2, 0])
    equal(session.call("undo"), True)
    equal([row["deviceCount"] for row in settings()["chains"]], [2])
    result = session.call("ungroup_rack", trackId=track, chain="audio")
    equal(result["restored"], 2)
    equal(devices(track), [4, 1])
    equal(session.call("undo"), True)
    equal(devices(track), [5])
    equal(settings()["chains"][0]["pan"], -0.25)


def factory_preset_editing(session):
    warm = "synth/Warm Pad"
    glass = "synth/Glass Pad"
    found = [row for row in session.call("list_factory_presets") if row["id"] == warm]
    equal(found, [{"id": warm, "displayName": "Warm Pad", "isInstrument": True, "builtinKind": 0,
                   "isMidiEffect": False, "category": "Pads"}])
    tracks = {row["id"] for row in session.tracks()}
    equal(session.call("apply_factory_preset", id=warm, targetTrackId=0), "")
    created = [row for row in session.tracks() if row["id"] not in tracks]
    equal([(row["type"], row["instrumentKind"]) for row in created], [("instrument", 0)])
    track = created[0]["id"]
    args = {"trackId": track, "deviceIndex": -1}

    def preset():
        return session.call("read_preset_state", **args)

    def parameters():
        return session.call("get_device_state", device={"track": track, "chain": "instrument"},
                            raw=True)["parameters"]

    before = preset()
    warm_parameters = parameters()
    equal(session.call("apply_factory_preset_in_place", **args, id=glass), "")
    selected = {"id": glass, "name": "Glass Pad", "modified": False}
    equal(preset(), selected)
    glass_parameters = parameters()
    equal(glass_parameters == warm_parameters, False)
    equal(session.call("undo"), True)
    equal(preset(), before)
    equal(parameters(), warm_parameters)
    equal(session.call("redo"), True)
    equal(preset(), selected)
    equal(parameters(), glass_parameters)


CASES = (
    (editing_history, "all", "baseline"),
    (return_sends, "all", "baseline"),
    (move_with_return, "all", "baseline"),
    (group_and_order, "all", "baseline"),
    (clip_notes, "all", "baseline"),
    (transport_and_stale_stamp, "all", "baseline"),
    (bundled_reference, "all", "baseline"),
    (device_chains, "all", "baseline"),
    (midi_device_chain, "all", "baseline"),
    (section_moves, "all", "baseline"),
    (published_download_metadata, "all", "approved"),
    (instrument_parameters, "all", "baseline"),
    (audio_mixer_routing, "all", "approved"),
    (midi_routes, "all", "approved"),
    (session_scene_notes, "all", "baseline"),
    (midi_clip_editing, "all", "baseline"),
    (automation_lanes, "all", "baseline"),
    (published_project_readbacks, "all", "approved"),
    (grouped_effects, "all", "baseline"),
    (factory_preset_editing, "all", "baseline"),
    (restricted_core, "core", "baseline"),
)


def run(binary, declarations, reference):
    cases = {}
    outcomes = {name: [] for name in sorted(declarations)}
    reference_values = {}
    with fixture(binary, "all", "approved") as endpoint:
        catalog = Session(endpoint, [])
    for check, selection, mode in CASES:
        calls = []
        result = {"status": "pass", "selection": selection, "mode": mode, "calls": calls}
        try:
            with fixture(binary, selection, mode) as endpoint:
                transcript = check(Session(endpoint, calls))
            if transcript is not None:
                reference_values.update(transcript)
        except (KeyError, IndexError, StopIteration, TypeError, ValueError, OSError,
                subprocess.TimeoutExpired) as error:
            result.update(status="fail", error=str(error) or type(error).__name__)
        cases[check.__name__] = result
        for call in calls:
            if call["tool"] in declarations:
                outcomes[call["tool"]].append({
                    "case": check.__name__, "case_status": result["status"],
                    "outcome": call["outcome"],
                })
    per_tool = {}
    for name, evidence in outcomes.items():
        passed = {row["outcome"] for row in evidence if row["case_status"] == "pass"}
        status = ("success" if "success" in passed else "refused" if "refused" in passed
                  else "failed_case" if evidence else "not_run")
        per_tool[name] = {"status": status, "listed_approved": name in catalog.listed, "evidence": evidence}
    differential = {"status": "not_run", "reason": "No pinned editing transcript supplied"}
    if reference is not None:
        equal(reference["nota_revision"], NOTA_REV)
        equal(set(reference["editing"]), {
            "add_audio_track", "rename_track", "set_track_volume", "set_track_pan", "set_track_mute",
            "set_track_solo", "set_track_color", "set_tempo", "set_loop", "move_track_with_return",
        })
        differences = {name: {"pinned": expected, "ndms": reference_values.get(name)}
                       for name, expected in reference["editing"].items()
                       if reference_values.get(name) != expected}
        differential = {"status": "fail" if differences else "pass",
                        "native_sha256": reference["native_sha256"],
                        "matches": sorted(reference["editing"].keys() - differences.keys()),
                        "differences": differences}
    with binary.open("rb") as artifact:
        probe_sha256 = hashlib.file_digest(artifact, "sha256").hexdigest()
    return {
        "nota_revision": NOTA_REV, "catalog_probe_sha256": probe_sha256,
        "pinned_tools": len(declarations),
        "tool_counts": dict(Counter(row["status"] for row in per_tool.values())),
        "call_counts": dict(Counter(call["outcome"] for case in cases.values()
                                    for call in case["calls"])),
        "approved_discovery_count": len(catalog.listed & declarations.keys()),
        "cases": cases, "tools": per_tool, "ndms_editing": reference_values, "differential": differential,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("nota", type=Path, help="checkout at the pinned Nota revision")
    parser.add_argument("catalog_probe", type=Path, help="locally built Rust catalog fixture")
    parser.add_argument("--pinned-editing", type=Path, help="pinned_catalog editing output")
    args = parser.parse_args()
    _, declarations, _ = pinned_catalog(args.nota)
    reference = json.loads(args.pinned_editing.read_text()) if args.pinned_editing else None
    report = run(args.catalog_probe.resolve(), declarations, reference)
    json.dump(report, sys.stdout, indent=2, ensure_ascii=False)
    print()
    return int(report["differential"]["status"] == "fail" or
               any(case["status"] == "fail" for case in report["cases"].values()))


if __name__ == "__main__":
    sys.exit(main())
