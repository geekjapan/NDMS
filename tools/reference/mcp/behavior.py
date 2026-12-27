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
