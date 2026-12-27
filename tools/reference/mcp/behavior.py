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

    def declined(self, name, /, **arguments):
        value = self.call(name, **arguments)
        self.evidence[-1]["outcome"] = "refused"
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
    equal(session.track(track)["name"], "")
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


def session_launcher_settings(session):
    track = session.call("add_instrument_track", kind=6)
    filled = {"trackId": track, "scene": 0}
    empty = {"trackId": track, "scene": 1}
    equal(session.call("add_session_midi_clip", **filled), None)
    initial = session.call("get_session")
    for name, arguments, field, expected in (
        ("set_launch_quant", {"beats": 0}, "launchQuantBeats", 0),
        ("set_session_follow", {"on": False}, "followActions", False),
        ("set_session_record_length", {"beats": 6}, "recordLengthBeats", 6),
    ):
        equal(session.call(name, **arguments), None)
        equal(session.call("get_session")[field], expected)

    metadata = {"name": "Synthetic scene", "color": 6, "tempo": 132, "signature": "3/4",
                "followNextAfterBeats": 8}
    equal(session.call("set_scene", scene=0, **metadata), None)
    equal(session.call("get_session")["scenes"][0], {"index": 0, **metadata})
    equal(session.call("set_scene", scene=0, name="Renamed scene"), None)
    equal(session.call("get_session")["scenes"], [
        {"index": 0, **metadata, "name": "Renamed scene"}, *initial["scenes"][1:],
    ])

    equal(session.call("set_session_clip", **filled, launchMode="gate", quantBeats=0.5,
                       legato=True, loop=False, followA="next", chanceA=75), None)
    equal(session.call("get_session")["filledSlots"], [{
        **initial["filledSlots"][0], "launchMode": "gate", "quantBeats": 0.5,
        "legato": True, "loop": False, "a": {"action": "next", "chance": 75},
    }])
    equal(session.call("set_session_slot_stop_button", **empty, on=False), None)
    equal(session.call("get_session")["noStopButton"], [empty])
    equal(session.call("set_session_slot_take_length", **empty, mode="fixed", bars=1, beats=2), None)
    equal(session.call("get_session")["preparedSlots"], [
        {**empty, "mode": "fixed", "bars": 1, "beats": 2, "resolvedBeats": 6},
    ])
    equal(session.call("set_session_slot_landing_rule", **empty, action="scene",
                       targetScene=2, quantBeats=0.5), None)
    changed = session.call("get_session")
    equal(changed["landingRules"], [
        {**empty, "action": "scene", "targetScene": 2, "quantBeats": 0.5},
    ])
    stamp = session.stamp
    session.refuse("set_session_slot_take_length", {**empty, "mode": "unknown"},
                   "Choose global, open or fixed", stamp=stamp)
    equal(session.stamp, stamp)
    equal(session.call("get_session"), changed)
    for _ in range(9):
        equal(session.call("undo"), True)
    equal(session.call("get_session"), initial)


def saved_recording_settings(session):
    track = session.call("add_instrument_track", kind=6)
    group = session.call("add_group_track")
    session.refuse("set_track_arm", {"trackId": group, "armed": True},
                   "only audio or instrument tracks can arm", stamp=session.stamp)
    for tool, target, flag in (
        ("set_track_arm", {"trackId": track}, "armed"),
        ("set_metronome", {}, "enabled"),
    ):
        before = session.stamp
        equal(session.call(tool, **target, **{flag: True}), None)
        changed = session.stamp
        equal(changed == before, False)
        equal(session.call(tool, **target, **{flag: True}), None)
        equal(session.stamp, changed)
        equal(session.call("undo"), True)
        undone = session.stamp
        equal(session.call(tool, **target, **{flag: False}), None)
        equal(session.stamp, undone)
        equal(session.call("redo"), True)
        redone = session.stamp
        equal(session.call(tool, **target, **{flag: True}), None)
        equal(session.stamp, redone)


def session_owner_unavailable(session):
    track = session.call("add_instrument_track", kind=6)
    slot = {"trackId": track, "scene": 0}
    equal(session.call("add_session_midi_clip", **slot), None)
    equal(session.call("set_track_arm", trackId=track, armed=True), None)
    audio = {"trackId": session.tracks()[0]["id"], "scene": 0}
    reference = "ndms-sample:inventory-audio"
    before = session.call("get_session")
    transport = session.call("get_transport")
    stamp = session.stamp
    session.refuse("launch_scene", {"scene": before["sceneCount"]}, "unknown Session track or scene",
                   stamp=stamp)
    session.refuse("add_session_audio_file", {**audio, "path": "ndms-sample:unknown"},
                   "unknown approved sample reference", stamp=stamp)
    session.refuse("add_session_audio_file", {**slot, "path": reference},
                   "unknown Session track or scene", stamp=stamp)
    session.refuse("seek", {"beat": -1}, "beat must be between", stamp=stamp)
    for tool, arguments in (
        ("play", {}),
        ("seek", {"beat": 2}),
        ("stop", {}),
    ):
        session.refuse(tool, arguments, "Catalog fixture does not play audio", stamp=stamp)
        equal(session.stamp, stamp)
    for tool, arguments in (
        ("add_session_audio_file", {**audio, "path": reference}),
        ("back_to_arrangement", {"trackId": track}),
        ("cancel_scene_launch", {"scene": 0}),
        ("cancel_slot_launch", slot),
        ("capture_scene", {"at": 0}),
        ("get_session_selection", {}),
        ("launch_scene", {"scene": 0}),
        ("launch_slot", {**slot, "velocity": 0.5}),
        ("record_session_scene", {"scene": 1}),
        ("record_session_slot", {**slot, "scene": 1}),
        ("release_slot", slot),
        ("retry_take", {}),
        ("set_loop_record_mode", {"replace": True}),
        ("stop_all_session", {}),
        ("stop_scene", {"scene": 0}),
        ("stop_session_record", {}),
        ("stop_session_record_slot", {"trackId": track}),
        ("stop_slot", {"trackId": track}),
    ):
        session.refuse(tool, arguments, "unavailable in the project owner", stamp=stamp)
        equal(session.stamp, stamp)
    equal(session.call("get_session"), before)
    equal(session.call("get_transport"), transport)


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
    equal([row["id"] for row in matches[:1]], ["gain-staging"])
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


def midi_rack_editing(session):
    track = session.call("add_instrument_track", kind=6)
    index = session.call("add_midi_fx", trackId=track, kind=6)
    rack = {"trackId": track, "midiIndex": index}

    def read():
        return session.call("get_midi_rack", **rack)

    def mappings():
        return session.call("list_midi_rack_mappings", **rack)

    chain = {"chain": len(read()["chains"])}
    equal(session.call("add_midi_rack_chain", **rack, name="Lead"), chain["chain"])
    equal(session.call("set_midi_rack_chain_name", **rack, **chain, name="Upper"), None)
    equal(session.call("set_midi_rack_chain_mix", **rack, **chain, mute=True,
                       transpose=7, velScale=0.5), None)
    equal(session.call("set_midi_rack_chain_zone", **rack, **chain, keyLo="C3", keyHi="C4",
                       velLo=32, selHi=100), None)
    equal(session.call("set_midi_rack_mode", **rack, mode="select"), None)
    equal(session.call("set_midi_rack_selector", **rack, value=79), None)
    equal(session.call("set_midi_rack_output", **rack, merge=False, thru=True), None)
    state = read()
    equal([state[key] for key in ("mode", "selector", "merge", "thru")],
          ["select", 79, False, True])
    state = state["chains"][chain["chain"]]
    equal([state[key] for key in ("name", "mute", "transpose", "velScale", "keyLo", "keyHi",
                                  "velLo", "selHi")], ["Upper", True, 7, 0.5, 48, 60, 32, 100])
    session.refuse("set_midi_rack_mode", {**rack, "mode": "series"}, "parallel or select",
                   stamp=session.stamp)
    equal(read()["mode"], "select")

    equal(session.call("add_midi_rack_chain_device", **rack, **chain, kind=0), 0)
    equal(session.call("add_midi_rack_chain_device", **rack, **chain, kind=1), 1)
    equal(session.call("set_midi_rack_chain_bypass", **rack, **chain, device=0, bypassed=True), None)
    equal(session.call("add_midi_rack_mapping", **rack, **chain, macro=0, device=0, param=0), 0)
    equal(session.call("set_midi_rack_mapping", **rack, index=0, min=0.25, max=0.75,
                       curve="exp"), None)
    equal(session.call("set_midi_rack_macro", **rack, macro=0, value=0.5, name="Rate"), None)
    equal(session.call("get_midi_rack_macros", **rack)[0],
          {"index": 0, "name": "Rate", "value": 0.5, "curve": "exp", "targets": 1})
    equal(session.call("move_midi_rack_chain_device", **rack, **chain, **{"from": 0, "to": 1}), True)
    devices = read()["chains"][chain["chain"]]["devices"]
    equal([(row["kind"], row["bypassed"]) for row in devices], [(1, False), (0, True)])
    mapping = {"index": 0, "macro": 0, **chain, "device": 1, "param": 0,
               "min": 0.25, "max": 0.75, "curve": "exp"}
    equal(mappings(), [mapping])
    duplicate = session.call("duplicate_midi_rack_chain", **rack, **chain)
    equal(duplicate, chain["chain"] + 1)
    equal(mappings(), [mapping, {**mapping, "index": 1, "chain": duplicate}])
    equal(session.call("remove_midi_rack_chain", **rack, chain=duplicate), True)
    equal(mappings(), [mapping])
    equal(session.call("remove_midi_rack_mapping", **rack, index=0), True)
    equal(mappings(), [])
    equal(session.call("undo"), True)
    equal(mappings(), [mapping])
    equal(session.call("remove_midi_rack_chain_device", **rack, **chain, device=1), True)
    equal(read()["chains"][chain["chain"]]["devices"], devices[:1])
    equal(mappings(), [])
    equal(session.call("undo"), True)
    equal(read()["chains"][chain["chain"]]["devices"], devices)
    equal(mappings(), [mapping])


def instrument_rack_editing(session):
    rack = {"trackId": session.call("add_instrument_track", kind=3)}

    def read():
        return session.call("get_rack", **rack)

    def mappings():
        return session.call("list_macro_mappings", **rack)

    added = len(read()["chains"])
    equal(session.call("add_rack_chain", **rack, instrumentKind=6), added)
    chain = {**rack, "chain": added}
    equal(session.call("set_chain_name", **chain, name="Layer"), True)
    equal(session.call("set_chain_instrument", **chain, instrumentKind=2), True)
    equal(session.call("set_chain_mix", **chain, field="pan", value=-0.5), None)
    equal(session.call("set_rack_volume", **rack, value=0.75), None)
    equal(session.call("set_rack_mono", **rack, on=True), None)
    equal(session.call("set_rack_glide", **rack, value=0.25), None)
    state = read()
    equal([state[key] for key in ("volume", "mono", "glide")], [0.75, True, 0.25])
    layer = state["chains"][added]
    equal([layer[key] for key in ("name", "instrumentKind", "pan")], ["Layer", 2, -0.5])

    equal(session.call("add_macro_mapping", **chain, macro=0, deviceIndex=-2, paramIndex=0), 0)
    equal(session.call("set_mapping_range", **rack, index=0, rangeMin=0.25, rangeMax=0.75), True)
    equal(session.call("set_macro_curve", **rack, macro=0, curve="exp"), 1)
    equal(session.call("set_macro_name", **rack, macro=0, name="Layer gain"), None)
    equal(session.call("set_macro", **rack, macro=0, value=1), None)
    equal(read()["chains"][added]["gain"], 0.75)
    equal(session.call("get_macros", **rack)[0],
          {"index": 0, "name": "Layer gain", "value": 1, "curve": "exp", "targets": 1})
    mapping = {"index": 0, "macro": 0, "chain": added, "deviceIndex": -2, "paramIndex": 0,
               "rangeMin": 0.25, "rangeMax": 0.75, "curve": "exp"}
    equal(mappings(), [mapping])
    equal(session.call("duplicate_rack_chain", **chain), added + 1)
    equal(mappings(), [mapping, {**mapping, "index": 1, "chain": added + 1}])
    equal(session.call("remove_rack_chain", **rack, chain=added + 1), True)
    equal(mappings(), [mapping])
    equal(session.call("remove_macro_mapping", **rack, index=0), True)
    equal(mappings(), [])
    equal(session.call("undo"), True)
    equal(mappings(), [mapping])

    equal(session.call("add_rack_chain_midi_fx", **chain, kind=0), 0)
    equal(session.call("add_rack_chain_midi_fx", **chain, kind=1), 1)
    equal(session.call("move_rack_chain_midi_fx", **chain, **{"from": 1, "to": 0}), True)
    equal(session.call("set_rack_chain_midi_fx_bypass", **chain, index=0, bypassed=True), None)

    def effects():
        return [(row["kind"], row["bypassed"])
                for row in session.call("list_rack_chain_midi_fx", **chain)]

    equal(effects(), [(1, True), (0, False)])
    equal(session.call("remove_rack_chain_midi_fx", **chain, index=0), True)
    equal(effects(), [(0, False)])
    equal(session.call("undo"), True)
    equal(effects(), [(1, True), (0, False)])

    zone = {**chain, "keyLo": 48, "keyHi": 72, "velLo": 16, "velHi": 100}
    before = session.stamp
    equal(session.call("set_chain_zone", **zone), None)
    changed = session.stamp
    equal(changed == before, False)
    equal(session.call("set_chain_zone", **zone), None)
    equal(session.stamp, changed)
    equal(session.call("undo"), True)
    undone = session.stamp
    equal(session.call("set_chain_zone", **zone), None)
    equal(session.stamp == undone, False)

    nested = len(read()["chains"])
    equal(session.call("add_rack_chain", **rack, instrumentKind=4), nested)
    equal(read()["chains"][nested]["instrumentKind"], 4)
    equal(session.call("get_rack", **rack, nestedChain=nested)["chains"], [])
    equal(session.call("undo"), True)
    equal(len(read()["chains"]), nested)


def nested_drum_address(session):
    root = {"trackId": session.call("add_instrument_track", kind=3)}
    equal(session.call("add_rack_chain", **root, instrumentKind=6), 0)
    equal(session.call("add_rack_chain", **root, instrumentKind=4), 1)
    pads = {**root, "deviceIndex": -100001}
    equal(session.call("add_effect_rack_chain", **pads, instrumentKind=1), 0)
    equal(session.call("get_rack", **root, nestedChain=1)["chains"][0]["instrumentKind"], 1)
    equal(session.call("set_effect_rack_chain_select", **pads, value=0.75), None)
    equal(session.call("get_effect_rack", **pads)["chainSelect"], 0.75)
    equal(session.call("add_effect_rack_mapping", **pads, macro=0, chain=0,
                       targetDevice=-1, paramIndex=0), 0)
    equal(session.call("get_effect_rack_macros", **pads)[0]["targets"], 1)
    equal(session.call("get_macros", **root)[0]["targets"], 0)
    equal(session.call("undo"), True)
    equal(session.call("list_effect_rack_mappings", **pads), [])
    equal(session.call("get_rack", **root)["chains"][0]["instrumentKind"], 6)


def effect_rack_chain_source(session):
    track = session.call("add_audio_track")
    rack = {"trackId": track, "deviceIndex": session.call("add_device", trackId=track, kind=5)}
    equal(session.call("add_effect_rack_chain", **rack), 0)

    def read():
        return session.call("get_effect_rack", **rack)

    before = read()
    equal(session.call("set_effect_rack_chain_instrument", **rack, chain=0, instrumentKind=6), True)
    equal(read()["chains"][0]["instrumentKind"], 6)
    equal(session.call("set_effect_rack_chain_select", **rack, value=0.75), None)
    equal(read()["chainSelect"], 0.75)
    equal(session.call("undo"), True)
    equal(read()["chainSelect"], before["chainSelect"])
    equal(session.call("undo"), True)
    equal(read(), before)


def rhythm_patterns(session):
    args = {"trackId": session.call("add_instrument_track", kind=12)}

    def read(**options):
        return session.call("get_rhythm", **args, **options)

    equal(session.call("select_rhythm_bank", **args, bank=2), None)
    equal(session.call("select_rhythm_voice", **args, voice=1), None)
    empty = read()
    equal((empty["bank"], empty["selectedVoice"]), (2, 1))
    step = {"index": 5, "velocity": 0.502, "accent": True}
    equal(session.call("set_rhythm_step", **args, voice=1, step=5, on=True,
                       velocity=0.5, accent=True), None)
    equal(read()["voices"][1]["steps"], [step])
    kick = {"index": 3, "velocity": 0.251, "accent": False}
    equal(session.call("set_rhythm_row", **args, voice=0, onSteps=[{**kick, "velocity": 0.25}]), None)
    equal(read()["voices"][0]["steps"], [kick])
    session.refuse("set_rhythm_row", {**args, "voice": 0, "onSteps": [kick, kick]}, "unique",
                   stamp=session.stamp)
    equal(read()["voices"][0]["steps"], [kick])
    session.refuse("set_rhythm_voice_source", {**args, "voice": 0, "source": "sample"},
                   "has no sample", stamp=session.stamp)
    equal(read()["voices"][0]["source"], "synth")
    session.call("set_rhythm_pattern", **args, rows={"kick": "x...|o...|X...|...."})
    voices = read()["voices"]
    equal(voices[0]["pattern"], "x...o...X.......")
    equal(voices[1]["steps"], [step])
    equal(session.call("copy_rhythm_bank", **args, **{"from": 2, "to": 3}), "copied bank C to D")
    equal(read(bank=3)["voices"], voices)
    equal(session.call("clear_rhythm_voice", **args, voice=1), None)
    equal(read()["voices"][1]["steps"], [])
    equal(read(bank=3)["voices"], voices)
    equal(session.call("clear_rhythm_bank", **args, bank=3), None)
    equal([voice["steps"] for voice in read(bank=3)["voices"]], [[]] * 8)
    equal(session.call("undo"), True)
    equal(read(bank=3)["voices"], voices)

    session.call("set_rhythm_voice", **args, voice="kick", tune=0.25, decay=0.75)
    sound = read()["voices"][0]["sound"]
    equal((sound["tune"], sound["decay"]), (0.25, 0.75))
    session.call("set_rhythm_perform", **args, swing=0.5, humanize=0.25, bankSwitch="step")
    groove = read()
    equal((groove["swing"], groove["humanize"], groove["bankSwitch"]), (0.5, 0.25, "step"))
    equal(session.call("undo"), True)
    restored = read()
    equal([restored[key] for key in ("swing", "humanize", "bankSwitch")],
          [empty[key] for key in ("swing", "humanize", "bankSwitch")])


def rhythm_voice_effects(session):
    args = {"trackId": session.call("add_instrument_track", kind=12)}
    voice = {**args, "voice": "snare"}

    def effects():
        return session.call("get_rhythm_voice_fx", **voice)

    def macro():
        return session.call("get_rhythm_macros", **args)[0]

    equal(effects(), [])
    equal(session.call("add_rhythm_voice_fx", **voice, kind=4), 0)
    inserted = effects()
    session.call("set_rhythm_voice_fx", **voice, index=0, values={"Gain": 9}, bypassed=True)
    effect = effects()[0]
    equal((effect["params"][0]["value"], effect["bypassed"]), (9, True))
    equal(session.call("undo"), True)
    equal(effects(), inserted)
    mapping = int(session.call("map_rhythm_macro", **voice, macro=0, device=0, param="Gain",
                               rangeMin=0, rangeMax=8))
    equal(session.call("set_rhythm_macro", **args, macro=0, name="Snare gain", value=0.5),
          "Snare gain")
    mapped = macro()
    equal([(target["mapping"], target["target"]) for target in mapped["targets"]],
          [(mapping, "Utility › Gain")])
    equal(effects()[0]["params"][0]["value"], 4)
    session.refuse("remove_rhythm_voice_fx", {**voice, "index": 0}, "macro target", stamp=session.stamp)
    equal(macro(), mapped)
    equal(session.call("unmap_rhythm_macro", **args, index=mapping), 1)
    equal(macro()["targets"], [])
    saved = effects()
    equal(session.call("remove_rhythm_voice_fx", **voice, index=0), True)
    equal(effects(), [])
    equal(session.call("undo"), True)
    equal(effects(), saved)


def twin_patterns(session):
    args = {"trackId": session.call("add_instrument_track", kind=18), "pattern": 2}

    def read():
        return session.call("get_twin_pattern", **args)

    before = read()
    rows = ["C3:100:tie", "C3:90:50%", ".", "G3:80:50%"]
    equal(session.call("set_twin_pattern", **args, rows=" | ".join(rows)), "pattern 2: 4 steps")
    pattern = read()
    equal((pattern["rows"], pattern["sequencerOn"]), (rows, True))
    session.refuse("set_twin_pattern", {**args, "rows": "C3 | W9"}, "note", stamp=session.stamp)
    equal(read(), pattern)
    equal(session.call("twin_pattern_to_clip", **args, startBar=3), 0)
    equal(read()["sequencerOn"], False)
    track = args["trackId"]
    clips = session.track(track)["clips"]
    equal([clip["startBeat"] for clip in clips], [8])
    notes = session.call("get_clip_notes", trackId=track, clipIndex=0)
    equal([(note["pitch"], note["start"], note["length"]) for note in notes],
          [(48, 0, 0.375), (55, 0.75, 0.125)])
    equal(session.call("undo"), True)
    equal(read(), pattern)
    equal(session.track(track)["clips"], [])
    equal(session.call("undo"), True)
    equal(read(), before)


def twin_morph_editing(session):
    args = {"trackId": session.call("add_instrument_track", kind=18)}
    device = {"track": args["trackId"], "chain": "instrument"}

    def cutoffs():
        values = {row["id"]: row["value"]
                  for row in session.call("get_device_state", device=device, raw=True)["parameters"]}
        return [values[key] for key in ("lo.a.ldcut", "lo.b.ldcut", "up.a.ldcut", "up.b.ldcut")]

    def route(part):
        slots = session.call("get_device_state", device=device, options={"part": part})["readouts"]["routes"]
        return next((row for row in slots if row["slot"] == 9), None)

    before = cutoffs()
    equal(session.call("set_twin_morph_side", **args, side="a", values="ldcut=0.25"),
          "side A: ldcut=0.25")
    equal(cutoffs(), [0.25, *before[1:]])
    session.refuse("set_twin_morph_side", {**args, "side": "a", "values": "ldcut=0.75, missing=1"},
                   "unknown Twin side parameter", stamp=session.stamp)
    equal(cutoffs(), [0.25, *before[1:]])
    equal(session.call("set_twin_route", **args, slot=9, source="LFO 1", destination="Morph",
                       depthA=25, depthB=-50), "slot 9: LFO 1 → Morph (A 25%, B -50%)")
    equal((route("lo")["depthAPercent"], route("lo")["depthBPercent"]), (25, -50))
    session.call("copy_twin_side", **args, edit="a_to_b")
    equal(cutoffs(), [0.25, 0.25, *before[2:]])
    equal((route("lo")["depthAPercent"], route("lo")["depthBPercent"]), (25, 25))
    session.call("copy_twin_part", **args, edit="lower_to_upper")
    equal(cutoffs(), [0.25] * 4)
    equal(route("up"), route("lo"))
    equal(session.call("set_twin_route", **args, part="up", slot=9, remove=True), "slot 9: removed")
    equal(route("up"), None)
    equal(session.call("undo"), True)
    equal(route("up"), route("lo"))
    equal(session.call("undo"), True)
    equal(cutoffs(), [0.25, 0.25, *before[2:]])
    equal(route("up"), None)


def drum_kit_editing(session):
    kits = session.call("list_drum_kits")
    kompakt = next(kit for kit in kits if kit["id"] == "kompakt")
    equal((kompakt["name"], kompakt["pads"]), ("Kompakt", 16))
    rack = {"trackId": session.call("add_instrument_track", kind=4)}
    tracks = session.tracks()
    for tool, args in (
        ("add_drum_kit_track", {"kitId": "kompakt"}),
        ("add_rhythm_kit_track", {"kitId": "kompakt"}),
        ("load_drum_kit", {**rack, "kitId": "kompakt"}),
    ):
        session.refuse(tool, args, "unavailable in the project owner", stamp=session.stamp)
    equal(session.tracks(), tracks)

    def read():
        return session.call("get_rack", **rack)

    before = read()
    pad = len(before["chains"])
    equal(session.call("add_rack_chain", **rack, instrumentKind=1), pad)
    chain = {**rack, "chain": pad}
    inserted = read()
    session.refuse("set_chain_trigger_note", {**chain, "note": 128}, "between 0 and 127",
                   stamp=session.stamp)
    equal(read(), inserted)
    equal(session.call("set_chain_trigger_note", **chain, note=42), None)
    equal(read()["chains"][pad]["triggerNote"], 42)
    equal(session.call("undo"), True)
    equal(read(), inserted)
    equal(session.call("undo"), True)
    equal(read(), before)

    equal(session.call("add_rack_chain", **rack, instrumentKind=1), pad)
    for tool, args in (
        ("set_pad_tune", {**chain, "semitones": 3}),
        ("set_pad_choke", {**chain, "group": 2}),
        ("set_pad_decay", {**chain, "value": 0.5}),
        ("set_kit_swing", {**rack, "value": 0.25}),
        ("set_kit_humanize", {**rack, "value": 0.5}),
    ):
        initial = session.stamp
        equal(session.call(tool, **args), None)
        changed = session.stamp
        equal(changed == initial, False)
        equal(session.call(tool, **args), None)
        equal(session.stamp, changed)
        equal(session.call("undo"), True)
        undone = session.stamp
        equal(session.call(tool, **args), None)
        equal(session.stamp == undone, False)


def sample_instrument_roots(session):
    sampler = {"trackId": session.call("add_instrument_track", kind=1)}
    grain = {"trackId": session.call("add_instrument_track", kind=10)}
    for tool, args, root in (("set_sampler_root", sampler, 48), ("set_grain_root", grain, 52)):
        initial = session.stamp
        equal(session.call(tool, **args, rootNote=60), True)
        equal(session.stamp, initial)
        session.refuse(tool, {**args, "rootNote": 128}, "MIDI note", stamp=initial)
        equal(session.stamp, initial)
        equal(session.call(tool, **args, rootNote=root), True)
        edited = session.stamp
        equal(edited == initial, False)
        equal(session.call(tool, **args, rootNote=root), True)
        equal(session.stamp, edited)
        equal(session.call("undo"), True)
        restored = session.stamp
        equal(session.call(tool, **args, rootNote=60), True)
        equal(session.stamp, restored)
        equal(session.call("redo"), True)
        redone = session.stamp
        equal(session.call(tool, **args, rootNote=root), True)
        equal(session.stamp, redone)
    session.refuse("set_sampler_root", {**grain, "rootNote": 52}, "matching native instrument",
                   stamp=session.stamp)
    for tool, args in (("get_sampler_info", sampler), ("get_grain_info", grain)):
        session.refuse(tool, args, "unknown or disabled tool", listed=False, stamp=session.stamp)


def instrument_sidechain_editing(session):
    track = session.call("add_instrument_track", kind=11)
    source = session.call("add_instrument_track", kind=12)
    args = {"trackId": track}

    def read():
        return session.call("get_instrument_sidechain", **args)

    before = read()
    equal((before["accepts"], before["sourceTrackId"]), (True, -1))
    equal(session.call("set_instrument_sidechain", **args, sourceTrackId=source, sourcePart=1), None)
    routed = read()
    equal((routed["sourceTrackId"], routed["sourcePart"]), (source, 1))
    equal(session.call("set_instrument_sidechain", **args, sourceTrackId=-1), None)
    equal(read(), before)
    equal(session.call("undo"), True)
    equal(read(), routed)
    equal(session.call("undo"), True)
    equal(read(), before)


def sample_asset_approval(session):
    sampler = session.call("add_instrument_track", kind=1)
    grain = session.call("add_instrument_track", kind=10)
    rhythm = session.call("add_instrument_track", kind=12)
    rack = session.call("add_instrument_track", kind=3)
    chain = session.call("add_rack_chain", trackId=rack, instrumentKind=1)
    sample = {"path": "ndms-sample:inventory-audio"}
    before = session.tracks()
    stamp = session.stamp
    for tool, args in (
        ("add_sampler_track", {}),
        ("add_grain_track", {}),
        ("load_sampler_sample", {"trackId": sampler}),
        ("load_grain_sample", {"trackId": grain}),
        ("load_chain_sample", {"trackId": rack, "chain": chain}),
        ("load_rhythm_voice_sample", {"trackId": rhythm, "voice": 0}),
    ):
        session.refuse(tool, {**args, **sample}, "unavailable in the project owner", stamp=stamp)
        equal(session.stamp, stamp)
    for tool, track in (("get_sampler_info", sampler), ("get_grain_info", grain)):
        session.refuse(tool, {"trackId": track}, "metadata is not approved", stamp=stamp)
    equal(session.tracks(), before)


def assigned_sample_readback(session):
    path = "ndms-sample:fixture-c4"
    for add, load, info, kind, name in (
        ("add_sampler_track", "load_sampler_sample", "get_sampler_info", 1, "Sample 1"),
        ("add_grain_track", "load_grain_sample", "get_grain_info", 10, ""),
    ):
        track = session.call(add, path=path, rootNote=48)
        equal(session.track(track)["instrumentKind"], kind)
        created = session.call(info, trackId=track)
        equal({field: created[field] for field in ("hasSample", "rootNote", "channels", "frames",
                                                   "sampleRate", "name")},
              {"hasSample": True, "rootNote": 48, "channels": 1, "frames": 12000,
               "sampleRate": 48000, "name": name})
        equal(session.call(load, trackId=track, path=path, rootNote=55), True)
        reloaded = session.call(info, trackId=track)
        equal(reloaded["rootNote"], 55)
        equal(reloaded["frames"], 12000)
        equal(session.call("undo"), True)
        equal(session.call(info, trackId=track), created)
        equal(session.call("redo"), True)
        equal(session.call(info, trackId=track), reloaded)


def sample_routing_and_session_audio(session):
    path = "ndms-sample:fixture-c4"
    track = session.tracks()[0]["id"]
    slot = {"trackId": track, "scene": 0}
    before = session.call("get_session")["filledSlots"]
    equal(session.call("add_session_audio_file", **slot, path=path), True)
    filled, = session.call("get_session")["filledSlots"]
    equal((filled["trackId"], filled["scene"], filled["state"], filled["lengthBeats"]),
          (track, 0, "filled", 0.5))
    equal(session.call("undo"), True)
    equal(session.call("get_session")["filledSlots"], before)
    equal(session.call("redo"), True)
    equal(session.call("get_session")["filledSlots"], [filled])

    rhythm = session.call("add_instrument_track", kind=12)

    def voice():
        return session.call("get_rhythm", trackId=rhythm)["voices"][0]

    before = voice()
    equal(session.call("load_rhythm_voice_sample", trackId=rhythm, voice=0, path=path), True)
    loaded = voice()
    equal((loaded["hasSample"], loaded["source"]), (True, "sample"))
    session.call("set_rhythm_voice_source", trackId=rhythm, voice=0, source="synth")
    equal((voice()["hasSample"], voice()["source"]), (True, "synth"))
    session.call("set_rhythm_voice_source", trackId=rhythm, voice=0, source="sample")
    equal(voice(), loaded)
    for _ in range(3):
        equal(session.call("undo"), True)
    equal(voice(), before)

    chamber = session.call("add_device", trackId=track, kind=20)
    rack = session.call("add_instrument_track", kind=3)
    chain = session.call("add_rack_chain", trackId=rack, instrumentKind=1)
    for tool, target in (
        ("load_device_file", {"trackId": track, "deviceIndex": chamber}),
        ("load_chain_sample", {"trackId": rack, "chain": chain}),
    ):
        stamp = session.stamp
        equal(session.call(tool, **target, path=path), True)
        equal(session.stamp == stamp, False)
        equal(session.call("undo"), True)
        equal(session.call("redo"), True)


def local_mosaic_assets(session):
    path = "ndms-sample:fixture-c4"
    match, = session.call("find_similar_samples", path=path, count=1)
    equal((match["path"], match["name"]), ("ndms-sample:fixture-d4", "Sample 2"))
    before = session.tracks()
    shown = session.call("create_multisample", folder="published-samples", octave="C4", dryRun=True)
    equal((shown["trackId"], shown["octaveShift"], shown["presets"]), (-1, 0, []))
    mapped, = shown["instruments"]
    equal((mapped["name"], [row["note"] for row in mapped["rows"]]), ("fixture", ["C4", "D4"]))
    equal(session.tracks(), before)

    track = session.call("load_mosaic_preset", name="Init")
    equal(session.track(track)["instrumentKind"], 17)
    zone = session.call("set_mosaic_zone", trackId=track, zone=-1, sampleFile=path, root="C4")
    equal(zone, "1 root")
    equal(session.call("set_mosaic_zone", trackId=track, zone=0, remove=True), "no zones")
    equal(session.call("undo"), True)
    equal(session.call("set_mosaic_zone", trackId=track, zone=0, gainDb=-6), "1 root")

    report = session.call("import_sfz", path="ndms-mosaic:catalog-sfz")
    equal((report["regions"], report["imported"], report["missing"]), (1, 1, 0))
    equal(session.track(report["trackId"])["instrumentKind"], 17)
    equal(session.call("undo"), True)
    equal(report["trackId"] in {row["id"] for row in session.tracks()}, False)

    report = session.call("import_sf2", path="ndms-mosaic:catalog-sf2", preset="0:5")
    equal((report["preset"], report["imported"], report["samples"]),
          ("000:005 Synthetic", 1, 1))
    equal(session.track(report["trackId"])["instrumentKind"], 17)
    equal(session.call("undo"), True)
    equal(report["trackId"] in {row["id"] for row in session.tracks()}, False)


def restored_plugin_state(session):
    args = {"trackId": session.tracks()[0]["id"], "deviceIndex": 1}
    published = session.call("get_plugin_state", **args)
    equal(published, "cHVibGlzaGVkIHN0YXRl")
    equal(session.call("undo"), True)
    original = session.call("get_plugin_state", **args)
    equal(original, "b3JpZ2luYWwgc3RhdGU=")
    equal(session.call("set_plugin_state", **args, base64State=published), None)
    equal(session.call("get_plugin_state", **args), published)
    equal(session.call("undo"), True)
    equal(session.call("get_plugin_state", **args), original)


def applied_user_preset(session):
    preset, = session.call("list_user_presets")
    equal((preset["displayName"], preset["type"]), ("Fixture Utility", "builtin-effect"))
    track = session.tracks()[0]["id"]
    before = session.call("list_devices", trackId=track)
    equal(session.call("apply_user_preset", path=preset["path"], targetTrackId=track), "")
    applied = session.call("list_devices", trackId=track)
    equal([row["builtinKind"] for row in applied], [*[row["builtinKind"] for row in before], 4])
    state = session.call("get_device_state", device={"track": track, "chain": "audio",
                                                   "index": len(before)}, raw=True)
    equal(state["parameters"][0]["value"], 3)
    equal(session.call("undo"), True)
    equal(session.call("list_devices", trackId=track), before)
    equal(session.call("redo"), True)
    equal(session.call("list_devices", trackId=track), applied)


def offline_transport(session):
    def read():
        result = session.call("get_transport")
        return result["playing"], result["positionBeats"]

    equal(read(), (False, 0))
    session.call("seek", beat=2)
    equal(read(), (False, 2))
    session.call("play")
    equal(read(), (True, 2))
    session.call("stop")
    equal(read(), (False, 2))


def offline_session_launches(session):
    track = session.call("add_instrument_track", kind=6)
    slot = {"trackId": track, "scene": 0}
    equal(session.call("add_session_midi_clip", **slot), None)
    equal(session.call("set_session_clip", **slot, launchMode="gate"), None)

    def state():
        result = session.call("get_session")
        return result["filledSlots"][0]["state"]

    equal(state(), "filled")
    equal(session.call("launch_slot", **slot, velocity=0.5), None)
    equal(state(), "queued")
    equal(session.call("cancel_slot_launch", **slot), True)
    equal(state(), "filled")
    equal(session.call("launch_scene", scene=0), None)
    equal(state(), "queued")
    equal(session.call("cancel_scene_launch", scene=0), True)
    equal(state(), "filled")
    equal(session.call("set_launch_quant", beats=0), None)

    for tool, arguments in (
        ("release_slot", slot),
        ("stop_slot", {"trackId": track}),
        ("stop_scene", {"scene": 0}),
        ("stop_all_session", {}),
        ("back_to_arrangement", {"trackId": track}),
    ):
        equal(session.call("launch_slot", **slot, velocity=0.5), None)
        equal(state(), "playing")
        equal(session.call(tool, **arguments), None)
        equal(state(), "filled")

    equal(session.call("launch_slot", **slot), None)
    equal(state(), "playing")
    equal(session.call("capture_scene", at=0), 0)
    captured = session.call("get_session")
    equal([(row["trackId"], row["scene"]) for row in captured["filledSlots"]],
          [(track, 0), (track, 1)])
    equal(session.call("undo"), True)
    equal([(row["trackId"], row["scene"]) for row in session.call("get_session")["filledSlots"]],
          [(track, 0)])


def offline_export(session):
    tracks = session.tracks()
    stamp = session.stamp
    equal(session.call("export_master", path="Requested.wav", totalBeats=0.25, bitDepth="pcm24"),
          "fixture-master.wav")
    equal(session.call("export_stems", folder="Requested stems", totalBeats=0.25), len(tracks))
    equal(session.stamp, stamp)
    equal(session.tracks(), tracks)


def offline_device_action(session):
    track = session.call("add_instrument_track", kind=6)
    arp = session.call("add_midi_fx", trackId=track, kind=0)
    device = {"track": track, "chain": "midi", "index": arp}
    state = session.call("run_device_action", device=device, action="restart")
    equal((state["identity"]["kind"], state["identity"]["profile"], state["live"]),
          (0, "nota-arp", False))


def built_in_kits(session):
    tracks = session.tracks()
    drum = session.call("add_drum_kit_track", kitId="kompakt")
    equal((drum["pads"], drum["warning"]), (16, ""))
    drum_rack = session.call("get_rack", trackId=drum["trackId"])
    equal(len(drum_rack["chains"]), 16)
    equal(session.call("undo"), True)
    equal(session.tracks(), tracks)

    rhythm = session.call("add_rhythm_kit_track", kitId="kompakt")
    equal((rhythm["pads"], rhythm["warning"]), (8, ""))
    voices = session.call("get_rhythm", trackId=rhythm["trackId"])["voices"]
    equal([(voice["hasSample"], voice["source"]) for voice in voices], [(True, "sample")] * 8)

    existing = session.call("add_instrument_track", kind=4)
    before = session.call("get_rack", trackId=existing)
    equal(session.call("load_drum_kit", trackId=existing, kitId="kompakt"),
          {"trackId": existing, "pads": 16, "warning": ""})
    after = session.call("get_rack", trackId=existing)
    equal(len(after["chains"]), 16)
    equal(session.call("undo"), True)
    equal(session.call("get_rack", trackId=existing), before)
    equal(session.call("redo"), True)
    equal(session.call("get_rack", trackId=existing), after)


def mosaic_group_editing(session):
    presets = session.call("list_mosaic_presets")
    equal(next(preset for preset in presets if preset["name"] == "Init"),
          {"name": "Init", "kind": "factory", "folder": ""})
    args = {"trackId": session.call("add_instrument_track", kind=17)}
    equal(session.call("set_mosaic_group", **args, group=-1, name="Layer"), "no zones")
    before = session.stamp
    equal(session.call("set_mosaic_group", **args, group=0, gainDb=-6), "no zones")
    changed = session.stamp
    equal(changed == before, False)
    equal(session.call("set_mosaic_group", **args, group=0, gainDb=-6), "no zones")
    equal(session.stamp, changed)
    equal(session.call("undo"), True)
    equal(session.call("undo"), True)
    session.refuse("set_mosaic_group", {**args, "group": 0, "gainDb": -6},
                   "unknown Mosaic group", stamp=session.stamp)
    session.refuse("set_mosaic_zone", {**args, "zone": 0, "gainDb": -6},
                   "unknown Mosaic zone", stamp=session.stamp)
    stamp = session.stamp
    for tool, arguments in (
        ("load_mosaic_preset", {**args, "name": "Init"}),
        ("import_sf2", {"path": "ndms-mosaic:catalog-sf2"}),
        ("import_sfz", {"path": "ndms-mosaic:catalog-sfz"}),
    ):
        session.refuse(tool, arguments, "unavailable in the project owner", stamp=stamp)
        equal(session.stamp, stamp)


def appearance_catalog(session):
    themes = session.call("list_themes")
    equal([(theme["id"], theme["source"]) for theme in themes["themes"]],
          [("ndms-studio", "built-in"), ("ndms-classic", "built-in")])
    equal((themes["worn"], themes["choice"]["look"], themes["tryOn"]),
          ("ndms-studio", "new", False))
    equal(session.call("list_system_fonts"), ["Synthetic Font"])

    tokens = session.call("get_theme_catalogue")["tokens"]
    equal(next(token["translucent"] for token in tokens if token["name"] == "BgApp"), False)
    studio = json.loads(session.call("get_theme", id="ndms-studio"))
    classic = json.loads(session.call("get_theme", id="ndms-studio", look="classic"))
    equal((studio["id"], studio["colors"]["BgApp"]), ("ndms-studio", "#65758A"))
    equal((classic["id"], classic["colors"]["BgApp"]), ("ndms-studio", "#6A6251"))
    session.refuse("get_theme", {"id": "synthetic-missing"}, "Unknown built-in theme ID")
    theme = json.dumps(studio)
    invalid = session.call("validate_theme", theme="[]")
    equal((invalid["valid"], invalid["problems"][0]["rule"]), (False, "JSON"))
    equal(session.call("validate_theme", theme=theme)["valid"], True)
    equal(session.declined("try_on_theme", theme="[]")["wearing"], False)
    equal(session.declined("preview_theme", theme="[]")["rendered"], [])
    overwrite = session.declined("save_theme", theme=theme, overwrite=True)
    equal((overwrite["validation"]["valid"], overwrite["saved"], overwrite["file"]), (True, False, None))

    session.refuse("set_look", {"look": "synthetic-missing"}, "Look must be new or classic")
    session.refuse("apply_theme", {"id": "synthetic-missing"}, "Unknown built-in theme ID")
    for tool, args in (
        ("set_look", {"look": "classic"}),
        ("apply_theme", {"id": "ndms-classic"}),
        ("try_on_theme", {"theme": theme}),
        ("revert_try_on", {}),
        ("save_theme", {"theme": theme}),
        ("preview_theme", {"theme": theme, "surfaces": ["overview"]}),
    ):
        session.refuse(tool, args, "unavailable in the project owner")
    equal(session.call("list_themes"), themes)


def catalog_presets(session):
    kinds = {entry["name"]: entry["kind"] for entry in session.call("list_device_kinds")}
    equal(kinds["Utility"], 4)
    equal(28 in kinds.values(), False)
    equal(session.call("list_user_presets"), [])
    track = session.tracks()[0]["id"]
    before = session.call("list_devices", trackId=track)
    equal(session.declined("apply_user_preset", path="preset-0-0", targetTrackId=track),
          "Unknown approved preset reference.")
    equal(session.call("list_devices", trackId=track), before)
    equal(session.call("add_device", trackId=track, kind=4), 1)
    args = {"trackId": track, "deviceIndex": 1}
    session.refuse("save_preset", {**args, "displayName": ""}, "Invalid preset displayName")
    session.refuse("save_preset", {**args, "displayName": "Synthetic Utility"},
                   "unavailable in the project owner")
    equal(session.call("list_user_presets"), [])


def custom_dsp_and_script_drafts(session):
    library = session.call("list_dsp_library")
    mix = next(entry for entry in library if entry["name"] == "mix")
    equal((mix["family"], mix["args"], mix["outputs"]), ("math", ["a", "b", "amount"], 1))
    blocks = session.call("list_patch_blocks")
    gain = next(block for block in blocks if block["type"] == "audio.gain")
    equal((gain["inputs"], gain["outputs"]), (["in: audio", "amount: control = 1"], ["out: audio"]))

    patch = json.dumps({
        "format": "nota.patch", "formatVersion": 1, "kind": "audioEffect",
        "blocks": [{"id": "input", "type": "audio.in"}, {"id": "gain", "type": "audio.gain"},
                   {"id": "output", "type": "audio.out"}],
        "wires": [{"from": "input.out", "to": "gain.in"},
                  {"from": "gain.out", "to": "output.in"}],
    })
    equal(session.call("check_dsp", source=patch), [])
    dsp = "export default device({process(l, r) { return [l, r]; }});"
    equal(session.call("check_dsp", source=dsp), [])
    diagnostics = session.call("check_dsp", source=patch.replace("gain.in", "gain.amount"))
    equal("input.out → gain.amount" in diagnostics[0], True)

    track = session.tracks()[0]["id"]
    args = {"trackId": track, "deviceIndex": 0}
    device = {"trackId": track, "deviceIndex": 0, "source": None, "draft": None,
              "state": "untrusted", "params": []}
    equal(session.call("read_custom_device", **args), device)
    session.refuse("draft_custom_device", {**args, "source": ""}, "source must contain")
    session.refuse("draft_custom_device", {**args, "source": patch, "request": "Synthetic gain"},
                   "unavailable in the project owner")
    equal(session.call("read_custom_device", **args), device)

    script_id = "5c88e6e8-fd2c-49c6-b5a5-3a0a87eeb769"
    items = session.call("list_user_tools")
    equal([(item["id"], item["slug"], item["can"], item["hasDraft"]) for item in items],
          [(script_id, "inventory_fixture", "read", False)])
    script = session.call("read_user_tool", id=script_id.upper())
    equal((script["id"], script["source"], script["draftSource"]),
          (script_id, "tool({name:'Inventory fixture', run(){ return 1; }});", None))
    equal(json.loads(script["declarationJson"])["can"], "read")
    session.refuse("read_user_tool", {"id": "00000000-0000-0000-0000-000000000000"},
                   "No approved user tool source for this id")
    session.refuse("draft_user_tool", {"source": script["source"], "id": "synthetic-id"},
                   "id must be a script item UUID")
    session.refuse("draft_user_tool", {"source": script["source"], "id": script_id},
                   "unavailable in the project owner")
    session.refuse("draft_tool_patch", {"patch": ""}, "patch must contain")
    tool_patch = json.dumps({
        "format": "nota.patch", "formatVersion": 1, "kind": "tool",
        "blocks": [{"id": "run", "type": "event.run"}], "wires": [],
    })
    session.refuse("draft_tool_patch", {"patch": tool_patch}, "unavailable in the project owner")
    equal(session.call("read_user_tool"), script)


def controller_catalog(session):
    port = "Synthetic controller"
    session.refuse("set_controller", {"portUid": ""}, "Invalid controller identifier")
    session.refuse("step_controller_device", {"direction": 0}, "direction must be 1 or -1")
    session.refuse("controller_inject", {"portName": port, "bytes": "B0 07"},
                   "Use complete MIDI note or CC messages in hex")
    session.refuse("set_midi_mapping_range", {"index": 0, "rangeMin": -1, "rangeMax": 1, "invert": False},
                   "Mapping range must be within 0..1")
    for tool, args in (
        ("list_controllers", {}),
        ("list_controller_profiles", {}),
        ("reload_controller_profiles", {}),
        ("get_controller_focus", {"portUid": port}),
        ("set_controller", {"portUid": port, "profileId": "none", "enabled": False}),
        ("step_controller_device", {"portUid": port, "direction": 1}),
        ("controller_inject", {"portName": port, "bytes": "B0 07 7F"}),
        ("controller_sent", {"portName": port}),
        ("get_midi_activity", {}),
        ("clear_midi_activity", {}),
        ("get_midi_mappings", {}),
        ("set_midi_learn", {"armed": False}),
        ("remove_midi_mapping", {"index": 0}),
        ("clear_midi_mappings", {}),
        ("set_midi_mapping_range", {"index": 0, "rangeMin": 0.25, "rangeMax": 0.75, "invert": False}),
        ("list_midi_devices", {}),
        ("set_midi_device_enabled", {"uid": port, "enabled": False}),
    ):
        session.refuse(tool, args, "unavailable in the project owner")


def project_key_settings(session):
    equal(session.call("get_project_key"), None)
    equal(session.call("set_project_key", key="F# minor"), "F#m")
    equal(session.call("get_project_key"), "F#m")
    equal(session.call("set_project_key", key=None), None)
    equal(session.call("get_project_key"), None)
    equal(session.call("undo"), True)
    equal(session.call("get_project_key"), "F#m")
    equal(session.call("redo"), True)
    equal(session.call("get_project_key"), None)


def master_mixer_history(session):
    for tool, args, reason in (
        ("set_master_volume", {"volume": 1.25}, "volume must be between 0 and 1"),
        ("set_master_pan", {"pan": -1.25}, "master pan must be between -1 and 1"),
    ):
        session.refuse(tool, args, reason, stamp=session.stamp)
    equal(session.call("undo"), False)
    equal(session.call("set_master_volume", volume=0.625), None)
    equal(session.call("set_master_pan", pan=-0.375), None)
    for tool in ("undo", "redo"):
        equal(session.call(tool), True)
        equal(session.call(tool), True)
        equal(session.call(tool), False)


def time_signature_and_take_length(session):
    track = session.tracks()[0]["id"]
    equal(session.call("set_session_slot_take_length", trackId=track, scene=0,
                       mode="fixed", bars=2, beats=1), None)

    def resolved_length():
        return session.call("get_session")["preparedSlots"][0]["resolvedBeats"]

    equal(resolved_length(), 9)
    equal(session.call("set_time_signature", numerator=3, denominator=4), None)
    equal(resolved_length(), 7)
    equal(session.call("undo"), True)
    equal(resolved_length(), 9)
    equal(session.call("redo"), True)
    equal(resolved_length(), 7)


def piano_fold_settings(session):
    track = session.call("add_instrument_track", kind=6)
    args = {"trackId": track}
    equal(session.call("get_piano_fold", **args), False)
    equal(session.call("set_piano_fold", **args, on=True), None)
    equal(session.call("get_piano_fold", **args), True)
    equal(session.call("set_piano_fold", **args, on=False), None)
    equal(session.call("get_piano_fold", **args), False)
    equal(session.call("undo"), True)
    equal(track in [row["id"] for row in session.tracks()], False)


def group_tracks_round_trip(session):
    first = session.tracks()[0]["id"]
    second = session.call("add_audio_track")
    parent = session.call("add_group_track")
    group = session.call("group_tracks", trackIds=[second, first])
    equal(session.track(group)["type"], "group")
    equal([session.track(track)["groupId"] for track in (first, second)], [group, group])
    equal(session.call("set_track_group", trackId=group, groupId=parent), None)
    grouped = session.tracks()
    equal(session.call("ungroup", groupId=group), None)
    equal({row["id"] for row in session.tracks()}, {parent, first, second})
    equal([session.track(track)["groupId"] for track in (first, second)], [parent, parent])
    equal(session.call("undo"), True)
    equal(session.tracks(), grouped)


def midi_clip_placement(session):
    track = session.call("add_instrument_track", kind=6)
    first = session.call("add_midi_clip", trackId=track, startBeat=2, lengthBeats=2)
    second = session.call("add_midi_clip", trackId=track, startBeat=6, lengthBeats=2)
    note = {"pitch": 60, "start": 0.5, "length": 0.5, "velocity": 0.75}
    for index, pitch in ((first, 60), (second, 67)):
        equal(session.call("add_notes", trackId=track, clipIndex=index,
                           notes=[{**note, "pitch": pitch}]), None)
    before = session.track(track)["clips"]
    equal(session.call("trim_clip", trackId=track, clipIndex=second,
                       newStartBeat=6.25, newLengthBeats=1.5), None)
    trimmed = [before[0], {**before[1], "startBeat": 6.25, "lengthBeats": 1.5}]
    equal(session.track(track)["clips"], trimmed)
    equal(session.call("get_clip_notes", trackId=track, clipIndex=second),
          [{**note, "pitch": 67, "start": 0.25, "articulation": 0}])
    equal(session.call("consolidate_clips", trackIds=[track], startBeat=2, endBeat=8),
          [{"trackId": track, "clipIndex": 0}])
    equal(session.track(track)["clips"], [{**before[0], "lengthBeats": 6}])
    equal(session.call("get_clip_notes", trackId=track, clipIndex=0), [
        {**note, "articulation": 0}, {**note, "pitch": 67, "start": 4.5, "articulation": 0},
    ])
    equal(session.call("undo"), True)
    equal(session.track(track)["clips"], trimmed)
    equal(session.call("undo"), True)
    equal(session.track(track)["clips"], before)


def project_version_requests(session):
    history = session.call("list_versions")
    equal(history, {
        "projectPath": None, "historyEnabled": True, "unsavedChanges": False,
        "versions": [{"id": "fixture-1", "parent": None, "savedAt": "2026-01-01T00:00:00Z",
                      "label": None, "note": None, "starred": False, "current": True,
                      "canOpen": True, "changes": None}],
    })
    version = history["versions"][0]["id"]
    session.refuse("switch_version", {"versionId": "missing"}, "unknown published version")
    for tool, args in (
        ("save_version", {"note": "Synthetic version"}),
        ("switch_version", {"versionId": version, "discardUnsavedChanges": False}),
        ("annotate_version", {"versionId": version, "label": "Synthetic take", "starred": True}),
    ):
        session.refuse(tool, args, "unavailable in the project owner", stamp=session.stamp)
    equal(session.call("list_versions"), history)


def published_sample_metadata(session):
    sample = {"path": "ndms-sample:inventory-audio", "name": "Sample 1", "kind": "unknown",
              "bpm": 0, "key": None, "durationSec": 1, "bpmSource": "unknown"}
    equal(session.call("search_samples", text="sAmPlE 1", limit=1),
          {"samples": [sample], "stillAnalysing": 0})
    equal(session.call("search_samples", text="synthetic-missing"),
          {"samples": [], "stillAnalysing": 0})
    equal(session.call("get_sample_info", path=sample["path"]), sample)
    session.refuse("get_sample_info", {"path": "ndms-sample:missing"}, "unknown approved sample")
    session.refuse("find_similar_samples", {"path": sample["path"], "count": 1}, "no timbre profile")


def host_file_and_device_requests(session):
    track = session.tracks()[0]["id"]
    chamber = session.call("add_device", trackId=track, kind=22)
    rhythm = session.call("add_instrument_track", kind=12)
    arpeggiator = session.call("add_midi_fx", trackId=rhythm, kind=0)
    sample = "ndms-sample:inventory-audio"
    before = session.call("get_overview")
    session.refuse("preview_file", {"path": "ndms-sample:missing"}, "unknown approved sample")
    for tool, args in (
        ("export_master", {"path": "Synthetic.wav", "totalBeats": 4, "bitDepth": "pcm24"}),
        ("export_stems", {"folder": "Synthetic stems", "totalBeats": 4}),
        ("preview_file", {"path": sample}),
        ("stop_preview", {}),
        ("load_device_file", {"trackId": track, "deviceIndex": chamber, "path": sample}),
        ("create_multisample", {"folder": "published-samples", "dryRun": True}),
        ("scan_sample_packs", {}),
        ("run_device_action",
         {"device": {"track": rhythm, "chain": "midi", "index": arpeggiator}, "action": "restart"}),
        ("audition_rhythm_voice", {"trackId": rhythm, "voice": "0", "velocity": 0.5}),
    ):
        session.refuse(tool, args, "unavailable in the project owner", stamp=session.stamp)
    equal(session.call("get_overview"), before)


def download_requests(session):
    args = {"source": "skills", "filter": "synthetic"}
    before = session.call("list_downloads", **args)
    item = before["items"][0]
    equal((item["id"], item["available"], item["installedVersion"]), ("synthetic", False, "1.0.0"))
    ids = {"source": "skills", "ids": ["synthetic"]}
    session.refuse("install_downloads", ids, "choose distinct applicable ids")
    session.refuse("remove_downloads", ids, "unavailable in the project owner", stamp=session.stamp)
    equal(session.call("list_downloads", **args), before)


def synthetic_plugin_metadata(session):
    catalog = {entry["description"].split(" | ")[0]: entry for entry in session.call("list_plugins")}
    equal(set(catalog), {"Fixture instrument", "Fixture effect"})
    instrument, effect = catalog["Fixture instrument"], catalog["Fixture effect"]
    for entry in (instrument, effect):
        equal(session.call("find_plugin", identifier=entry["id"]), entry["index"])
    equal(session.call("find_plugin", identifier="synthetic-missing"), -1)

    track = session.tracks()[0]["id"]
    before = session.tracks()
    equal(session.declined("add_plugin_instrument", catalogIndex=effect["index"]), 0)
    equal(session.declined("add_plugin_effect", trackId=track, catalogIndex=instrument["index"]), -1)
    equal(session.tracks(), before)

    hosted = session.call("add_plugin_instrument", catalogIndex=instrument["index"])
    equal(session.track(hosted)["name"], "Fixture instrument")
    equal(session.track(hosted)["instrumentOff"], True)
    slot = session.call("add_plugin_effect", trackId=track, catalogIndex=effect["index"])
    devices = session.call("list_devices", trackId=track)
    equal(devices[slot]["bypassed"], True)
    equal(devices[slot]["builtinKind"], -1)

    replacement = session.call("add_instrument_track", kind=6)
    equal(session.track(replacement)["instrumentKind"], 6)
    equal(session.call("set_track_instrument_plugin", trackId=replacement,
                       catalogIndex=instrument["index"]), None)
    equal((session.track(replacement)["instrumentKind"], session.track(replacement)["instrumentOff"]),
          (-1, True))
    equal(session.call("undo"), True)
    equal(session.track(replacement)["instrumentKind"], 6)

    args = {"trackId": track, "deviceIndex": slot}
    equal(session.call("get_plugin_state", **args), "")
    session.refuse("set_plugin_state", {**args, "base64State": "AA=="},
                   "recently shared state from the same device", stamp=session.stamp)
    for tool in ("open_plugin_editor", "close_plugin_editor"):
        session.refuse(tool, args, "unavailable in the project owner", stamp=session.stamp)
    equal(session.call("get_plugin_state", **args), "")


def automation_publication(session):
    track = session.tracks()[0]["id"]
    master = {"trackId": 0}
    equal(session.call("list_automation", trackId=track), [])
    equal(session.call("reenable_automation", trackId=track), 0)
    equal(session.call("list_automation", trackId=track), [])
    equal(session.call("list_automation", **master), [])
    address = {**master, "deviceIndex": 0}
    equal(session.declined("add_plugin_param_automation", **address, paramId="unknown"), -1)
    equal(session.call("add_plugin_param_automation", **address, paramId="vst2-p41"), 0)
    lane, = session.call("list_automation", **master)
    equal((lane["target"], lane["deviceIndex"], lane["pointCount"], lane["overridden"]),
          ("plugin_param", 0, 0, False))
    equal(session.call("undo"), True)
    equal(session.call("list_automation", **master), [])


def disabled_model_catalog(session):
    session.refuse("list_ai_models", {}, "unknown or disabled tool", listed=False)
    for tool in ("convert_audio_to_midi", "separate_stems"):
        session.refuse(tool, {"trackId": 1, "clipIndex": 0}, "unknown or disabled tool", listed=False)


def approved_model_catalog(session):
    if "list_ai_models" not in session.listed:
        disabled_model_catalog(session)
        return
    models = session.call("list_ai_models")
    equal([row["id"] for row in models], ["htdemucs", "basic-pitch"])
    for tool in ("convert_audio_to_midi", "separate_stems"):
        session.refuse(tool, {"trackId": 1, "clipIndex": 0}, "unavailable in the project owner")


def observe_edit(session, edit, read):
    before = read()
    edit()
    after = read()
    undone = session.call("undo")
    undo = read()
    redone = session.call("redo")
    return {"before": before, "after": after, "undone": undone, "undo": undo,
            "redone": redone, "redo": read()}


def pinned_midi_editing(session):
    track = session.call("add_instrument_track", kind=6)
    instrument = session.track(track)
    clip = session.call("add_midi_clip", trackId=track, startBeat=4, lengthBeats=4)
    args = {"trackId": track, "clipIndex": clip}

    def notes():
        return session.call("get_clip_notes", **args)

    def controllers():
        return session.call("get_clip_controllers", **args)

    def clip_and_notes():
        row = next(row for row in session.track(track)["clips"] if row["index"] == clip)
        return {"clip": {key: row[key] for key in ("index", "startBeat", "lengthBeats", "isMidi", "name")},
                "notes": notes()}

    transcript = {
        "add_instrument_track": {key: instrument[key] for key in ("type", "instrumentKind")},
        "add_midi_clip": {"clipIndex": clip, "after": clip_and_notes()},
    }
    equal(session.call("add_notes", **args,
                       notes=[{"pitch": 61, "start": 0.5, "length": 0.5, "velocity": 0.75}]), None)
    transcript["add_notes"] = observe_edit(session, lambda: equal(session.call(
        "add_notes", **args, notes=[{"pitch": 67, "start": 1.5, "length": 0.25, "velocity": 0.5}]), None), notes)
    transcript["get_clip_notes"] = notes()
    transcript["move_clip"] = observe_edit(session, lambda: equal(session.call(
        "move_clip", **args, newStartBeat=8), None), clip_and_notes)
    transcript["trim_clip"] = observe_edit(session, lambda: equal(session.call(
        "trim_clip", **args, newStartBeat=8.25, newLengthBeats=3.5), None), clip_and_notes)
    transcript["set_clip_controller"] = observe_edit(session, lambda: equal(session.call(
        "set_clip_controller", **args, ctl="mod_wheel",
        points=[{"beat": 0, "value": 0.25}, {"beat": 3, "value": 0.5}]), None), controllers)
    transcript["get_clip_controllers"] = controllers()
    return transcript


def pinned_track_editing(session):
    first, = session.tracks()
    second = session.call("add_audio_track")
    labels = {first["id"]: "first", second: "second"}

    def order():
        return [labels[row["id"]] for row in session.tracks()]

    move = observe_edit(session, lambda: equal(session.call("move_track", trackId=second, toIndex=0), None), order)
    group = session.call("add_group_track")

    def member():
        return session.track(second)["groupId"] == group

    membership = observe_edit(session, lambda: equal(session.call(
        "set_track_group", trackId=second, groupId=group), None), member)
    args = {"trackId": group}

    def linked():
        return session.call("get_group_link", **args)

    changed = None

    def link_group():
        nonlocal changed
        changed = session.call("set_group_link", **args, on=True)

    link = observe_edit(session, link_group, linked)
    return {
        "move_track": move,
        "add_group_track": {"type": session.track(group)["type"]},
        "set_track_group": membership,
        "set_group_link": {"changed": changed, "history": link},
        "get_group_link": linked(),
    }


def pinned_section_editing(session):
    track = session.call("add_instrument_track", kind=6)
    for start in (1, 5):
        clip = session.call("add_midi_clip", trackId=track, startBeat=start, lengthBeats=2)
        session.call("add_notes", trackId=track, clipIndex=clip, notes=[
            {"pitch": 60 + start, "start": 0.5, "length": 0.5, "velocity": 0.75},
        ])

    def read():
        clips = session.track(track)["clips"]
        return {"sections": session.call("list_sections"), "clips": [
            {"startBeat": row["startBeat"], "lengthBeats": row["lengthBeats"],
             "notes": session.call("get_clip_notes", trackId=track, clipIndex=row["index"])}
            for row in sorted(clips, key=lambda row: row["startBeat"])
        ]}

    return {
        "set_sections": observe_edit(session, lambda: session.call("set_sections", sections=[
            {"startBeat": 0, "lengthBeats": 4, "name": "Synthetic A"},
            {"startBeat": 4, "lengthBeats": 4, "name": "", "automatic": True},
        ]), read),
        "move_section": observe_edit(session, lambda: session.call(
            "move_section", index=0, toBoundary=2), read),
        "duplicate_section_with_content": observe_edit(session, lambda: session.call(
            "duplicate_section_with_content", index=1), read),
        "delete_section_with_content": observe_edit(session, lambda: session.call(
            "delete_section_with_content", index=1), read),
    }


def pinned_note_replacement(session):
    track = session.call("add_instrument_track", kind=6)
    clip = session.call("add_midi_clip", trackId=track, startBeat=4, lengthBeats=4)
    args = {"trackId": track, "clipIndex": clip}
    session.call("add_notes", **args, notes=[
        {"pitch": 61, "start": 0.5, "length": 0.5, "velocity": 0.75},
    ])

    def notes():
        return session.call("get_clip_notes", **args)

    return {
        "set_clip_notes": observe_edit(session, lambda: session.call("set_clip_notes", **args, notes=[
            {"pitch": 65, "start": 1.5, "length": 0.25, "velocity": 0.5},
            {"pitch": 67, "start": 2.0, "length": 0.75, "velocity": 0.25},
        ]), notes),
        "clear_notes": observe_edit(session, lambda: session.call("clear_notes", **args), notes),
    }


def pinned_session_editing(session):
    track = session.call("add_instrument_track", kind=6)
    args = {"trackId": track, "scene": 0}
    session.call("insert_scene", at=0)
    session.call("add_session_midi_clip", **args, lengthBeats=4)

    def notes():
        return session.call("get_session_notes", **args)

    def read():
        snapshot = session.call("get_session")
        return {
            "sceneCount": snapshot["sceneCount"],
            "scenes": [{key: row[key] for key in ("index", "name", "color")}
                       for row in snapshot["scenes"]],
            "slots": [
                {**{key: row[key] for key in ("scene", "name", "color", "lengthBeats",
                                              "launchMode", "legato", "loop", "velocityAmount")},
                 "notes": session.call("get_session_notes", trackId=track, scene=row["scene"])}
                for row in snapshot["filledSlots"] if row["trackId"] == track
            ],
        }

    return {
        "set_session_notes": observe_edit(session, lambda: session.call(
            "set_session_notes", **args, notes=[
                {"pitch": 63, "start": 0.5, "length": 0.5, "velocity": 0.75},
            ]), notes),
        "set_session_clip": observe_edit(session, lambda: session.call(
            "set_session_clip", **args, name="Synthetic slot", color=6, launchMode="gate",
            legato=True, loop=False, velocityAmount=0.5), read),
        "set_scene": observe_edit(session, lambda: session.call(
            "set_scene", scene=0, name="Synthetic scene", color=3), read),
        "duplicate_scene": observe_edit(session, lambda: session.call("duplicate_scene", scene=0), read),
        "move_scene": observe_edit(session, lambda: session.call("move_scene", **{"from": 1, "to": 3}), read),
        "delete_scene": observe_edit(session, lambda: session.call("delete_scene", scene=3), read),
        "copy_session_slot": observe_edit(session, lambda: session.call(
            "copy_session_slot", srcTrackId=track, srcScene=0, dstTrackId=track, dstScene=2), read),
        "clear_session_slot": observe_edit(session, lambda: session.call(
            "clear_session_slot", trackId=track, scene=2), read),
    }


def pinned_rack_device_editing(session):
    track = session.call("add_instrument_track", kind=3)
    equal(session.call("add_rack_chain", trackId=track, instrumentKind=16), 0)
    equal(session.call("add_rack_chain", trackId=track, instrumentKind=16), 1)
    target, sibling = [
        {"track": track, "chain": "instrument", "rack": {"chain": chain, "kind": "instrument"}}
        for chain in range(2)
    ]

    def parameters(device):
        return session.call("get_device_state", device=device, raw=True)["parameters"]

    original = parameters(target)
    other = parameters(sibling)
    stamp = session.stamp
    session.refuse("set_device_params", {"device": target, "raw": [
        {"index": 1, "value": 0.25}, {"index": 3, "value": 1.5},
    ]}, "raw[1].value", stamp=stamp)
    equal(parameters(target), original)
    equal(session.stamp, stamp)

    def read():
        current = parameters(target)
        untouched = parameters(sibling)
        equal(untouched, other)
        return [current[1]["value"], current[3]["value"], untouched[1]["value"], untouched[3]["value"]]

    history = observe_edit(session, lambda: session.call("set_device_params", device=target, raw=[
        {"index": 1, "value": 0.75}, {"index": 3, "value": 0.125},
    ]), read)
    before = [0.5, 0.25, 0.5, 0.25]
    after = [0.75, 0.125, 0.5, 0.25]
    equal(history, {"before": before, "after": after, "undone": True, "undo": before,
                    "redone": True, "redo": after})
    return {"set_device_params": {"rejected": True, "history": history}}


CASES = (
    (editing_history, "all", "baseline"),
    (session_launcher_settings, "all", "approved"),
    (saved_recording_settings, "all", "baseline"),
    (session_owner_unavailable, "all", "approved"),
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
    (midi_rack_editing, "all", "baseline"),
    (instrument_rack_editing, "all", "baseline"),
    (nested_drum_address, "all", "baseline"),
    (effect_rack_chain_source, "all", "baseline"),
    (rhythm_patterns, "all", "baseline"),
    (rhythm_voice_effects, "all", "baseline"),
    (twin_patterns, "all", "baseline"),
    (twin_morph_editing, "all", "baseline"),
    (drum_kit_editing, "all", "approved"),
    (sample_instrument_roots, "all", "baseline"),
    (instrument_sidechain_editing, "all", "baseline"),
    (sample_asset_approval, "all", "approved"),
    (assigned_sample_readback, "all", "synthetic-assets"),
    (sample_routing_and_session_audio, "all", "synthetic-assets"),
    (local_mosaic_assets, "all", "synthetic-assets"),
    (applied_user_preset, "all", "synthetic-assets"),
    (restored_plugin_state, "all", "synthetic-assets"),
    (built_in_kits, "all", "synthetic-assets"),
    (offline_transport, "core", "offline-render"),
    (offline_session_launches, "core,session,mixer,instruments", "offline-render"),
    (offline_export, "core,export", "offline-render"),
    (offline_device_action, "core,mixer,devices,instruments", "offline-render"),
    (mosaic_group_editing, "all", "approved"),
    (appearance_catalog, "all", "approved"),
    (catalog_presets, "all", "approved"),
    (custom_dsp_and_script_drafts, "all", "approved"),
    (controller_catalog, "all", "approved"),
    (restricted_core, "core", "baseline"),
    (project_key_settings, "all", "baseline"),
    (master_mixer_history, "all", "baseline"),
    (time_signature_and_take_length, "all", "approved"),
    (piano_fold_settings, "all", "baseline"),
    (group_tracks_round_trip, "all", "baseline"),
    (midi_clip_placement, "all", "baseline"),
    (project_version_requests, "all", "approved"),
    (published_sample_metadata, "all", "approved"),
    (host_file_and_device_requests, "all", "approved"),
    (download_requests, "all", "approved"),
    (synthetic_plugin_metadata, "all", "approved"),
    (automation_publication, "all", "approved"),
    (disabled_model_catalog, "all", "baseline"),
    (approved_model_catalog, "all", "approved"),
    (pinned_midi_editing, "all", "baseline"),
    (pinned_track_editing, "all", "baseline"),
    (pinned_section_editing, "all", "baseline"),
    (pinned_note_replacement, "all", "baseline"),
    (pinned_session_editing, "all", "approved"),
    (pinned_rack_device_editing, "all", "baseline"),
)


ORIGINAL_PINNED_EDITS = {
    "add_audio_track", "rename_track", "set_track_volume", "set_track_pan", "set_track_mute",
    "set_track_solo", "set_track_color", "set_tempo", "set_loop", "move_track_with_return",
}
ADDITIONAL_PINNED_EDITS = {
    "add_instrument_track", "add_midi_clip", "add_notes", "get_clip_notes", "move_clip", "trim_clip",
    "set_clip_controller", "get_clip_controllers", "move_track", "add_group_track", "set_track_group",
    "set_group_link", "get_group_link",
}

ARRANGEMENT_AND_SESSION_PINNED_EDITS = {
    "set_sections", "move_section", "duplicate_section_with_content", "delete_section_with_content",
    "set_clip_notes", "clear_notes", "set_session_notes", "set_session_clip", "set_scene",
    "duplicate_scene", "move_scene", "delete_scene", "copy_session_slot", "clear_session_slot",
}


def compare_pinned_editing(reference, ndms):
    if reference is None:
        return {"status": "not_run", "reason": "No pinned editing transcript supplied"}
    equal(reference["nota_revision"], NOTA_REV)
    editing = reference["editing"]
    coverage = set(editing)
    previous_coverage = ORIGINAL_PINNED_EDITS | ADDITIONAL_PINNED_EDITS
    arrangement_coverage = previous_coverage | ARRANGEMENT_AND_SESSION_PINNED_EDITS
    if coverage not in (ORIGINAL_PINNED_EDITS, previous_coverage, arrangement_coverage):
        equal(coverage, arrangement_coverage | {"set_device_params"})
    differences = {name: {"pinned": expected, "ndms": ndms.get(name)}
                   for name, expected in editing.items()
                   if name not in ndms or ndms[name] != expected}
    return {"status": "fail" if differences else "pass",
            "native_sha256": reference["native_sha256"],
            "matches": sorted(coverage - differences.keys()),
            "differences": differences}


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
    differential = compare_pinned_editing(reference, reference_values)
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
