// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

Require(args.Length == 1);
using var engine = new Engine();
var session = engine.Session;

// Same ordering as ProjectStore: row count and row metadata precede track slots.
Require(session.SceneCount == 8);
Require(session.AddScene() == 8 && session.SceneCount == 9);
session.SetLaunchQuantization(0.5);
Require(session.LaunchQuantizationBeats == 0.5);
session.FollowEnabled = false;
Require(!session.FollowEnabled);
session.RecordLengthBeats = 16;
Require(session.RecordLengthBeats == 16);
session.SetSceneName(8, "さくらの場面");
Require(session.GetSceneName(8) == "さくらの場面");
var scene = new SceneProperties(5, 130, 7, 8, 1, 12);
session.SetSceneProps(8, scene);
Require(session.TryGetSceneProps(8, out var loadedScene) && loadedScene == scene);

var track = engine.Tracks.AddInstrument();
session.AddMidiClip(track, 8, 3);
Require(session.GetSlotLength(track, 8) == 3);
var first = new MidiNote(61, 0.5, 1.25, 0.75f);
session.SetNotes(track, 8, [first]);
Require(session.GetNotes(track, 8).SequenceEqual(new[] { first }));
session.SetClipName(track, 8, "合成テイク");
Require(session.GetClipName(track, 8) == "合成テイク");
Require(session.TryGetClipProps(track, 8, out var props));
props = props with { Color = 4, QuantBeats = 0.25, Legato = true, FollowBypass = true };
Require(session.SetClipProps(track, 8, props));
Require(session.TryGetClipProps(track, 8, out var loadedProps) && loadedProps == props);
session.SetSlotStopButton(track, 7, false);
Require(!session.GetSlotStopButton(track, 7));

foreach (var symbol in new[] {
    "nota_session_scene_count", "nota_session_add_scene",
    "nota_session_set_launch_quant", "nota_session_get_launch_quant",
    "nota_session_set_follow", "nota_session_get_follow",
    "nota_session_set_record_length", "nota_session_get_record_length",
    "nota_session_set_scene_name", "nota_session_get_scene_name",
    "nota_session_set_scene_props", "nota_session_get_scene_props",
    "nota_session_add_midi_clip", "nota_session_slot_length",
    "nota_session_set_notes", "nota_session_note_count", "nota_session_get_notes",
    "nota_session_set_clip_name", "nota_session_get_clip_name",
    "nota_session_get_clip_props", "nota_session_set_clip_props",
    "nota_session_set_slot_stop_button", "nota_session_get_slot_stop_button"
})
    Console.WriteLine($"call {symbol}");

static void Require(bool value)
{
    if (!value) throw new InvalidOperationException("Session ABI assertion failed");
}
