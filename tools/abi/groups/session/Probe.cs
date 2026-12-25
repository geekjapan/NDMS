// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

Require(args.Length == 1);
Engine.SetDataDirectory(args[0]);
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

using var capture = new Engine();
capture.SetOfflineRender(true, 48_000);
capture.Diagnostics.SetTestInputDevice(2);
var recorder = capture.Recorder;
var recordSession = capture.Session;
recordSession.SetLaunchQuantization(0);
var left = capture.Tracks.AddAudio();
var right = capture.Tracks.AddAudio();
Require(left.SetInput(0, 1) && right.SetInput(1, 1));
Require(recordSession.RecordScene(0) == 0);
left.SetArmed(true);
Require(recordSession.RecordScene(0) == left.Id);
Require(recordSession.TryGetRecordTarget(out int target, out int row, out double elapsed));
Require(target == left.Id && row == 0 && elapsed == 0);
recorder.RecordSlot(right, 1);
Require(recordSession.GetSlotState(left, 0) == SlotState.Recording);
Require(recordSession.GetSlotState(right, 1) == SlotState.Recording);
var input = Enumerable.Range(0, 2048).Select(i => i % 2 == 0 ? 0.375f : -0.25f).ToArray();
recorder.RunInputBlockTest(input, 1024, 2);
capture.Poll();
capture.RenderOffline(new float[2], 48_000);
recordSession.StopRecordingSlot(left);
Require(recordSession.TryGetRecordTarget(out target, out row, out elapsed));
Require(target == right.Id && row == 1 && elapsed > 0);
Require(recordSession.TryGetAudioSlot(left, 0, out var leftTake));
Require(capture.Audio.TryGetSampleInfo(leftTake.SampleId, out var leftSample) && leftSample.Frames == 1024);
recorder.StopSessionRecording();
Require(!recordSession.TryGetRecordTarget(out _, out _, out _));
Require(recordSession.TryGetAudioSlot(right, 1, out var rightTake));
Require(capture.Audio.TryGetSampleInfo(rightTake.SampleId, out var rightSample) && rightSample.Frames == 1024);
Require(recordSession.RunSessionAudioRecordSelfTest());
recordSession.LaunchSlot(left, 0);
var buffer = new float[256];
capture.RenderOffline(buffer, 48_000);
Require(recordSession.GetSlotPosition(left) > 0);
recordSession.ReturnTrackToArrangement(left);
capture.RenderOffline(buffer, 48_000);
Require(recordSession.GetSlotState(left, 0) == SlotState.Filled);
recordSession.LaunchSlot(left, 0);
capture.RenderOffline(buffer, 48_000);
Require(recordSession.GetSlotState(left, 0) == SlotState.Playing);
recordSession.StopAll();
capture.RenderOffline(buffer, 48_000);
Require(recordSession.GetSlotState(left, 0) == SlotState.Filled);
Require(recordSession.IsArrangementActive);
foreach (var symbol in new[] {
    "nota_session_record_scene", "nota_session_record_target", "nota_session_record_slot",
    "nota_session_stop_record_slot", "nota_session_stop_record", "nota_session_audio_record_selftest",
    "nota_session_slot_position", "nota_session_track_back_to_arrangement", "nota_session_stop_all",
    "nota_arrangement_active"
})
    Console.WriteLine($"call {symbol}");

using var tempoEngine = new Engine();
tempoEngine.SetOfflineRender(true, 48_000);
var tempoSession = tempoEngine.Session;
var tempoTrack = tempoEngine.Tracks.AddInstrument();
tempoSession.AddMidiClip(tempoTrack, 1, 4);
tempoSession.SetLaunchQuantization(0);
tempoSession.SetSceneProps(1, new SceneProperties(0, 137, 0, 0, 0, 0));
tempoSession.LaunchScene(1);
tempoEngine.RenderOffline(buffer, 48_000);
tempoEngine.Poll();
Require(tempoSession.TakeSceneTempoChange(out var bpm, out var numerator, out var denominator));
Require(bpm == 137 && numerator == 0 && denominator == 0);
Require(!tempoSession.TakeSceneTempoChange(out _, out _, out _));
Console.WriteLine("call nota_session_take_scene_tempo");

using var midiEngine = new Engine();
midiEngine.SetOfflineRender(true, 48_000);
midiEngine.Session.SetLaunchQuantization(0);
var midiTrack = midiEngine.Tracks.AddInstrument();
midiEngine.Recorder.RecordSlot(midiTrack, 2);
midiEngine.RenderOffline(buffer, 1, 48_000);
midiEngine.Midi.NoteOn(53, 0.75f);
midiEngine.RenderOffline(new float[2048], 48_000);
midiEngine.Midi.NoteOff(53);
midiEngine.RenderOffline(buffer, 1, 48_000);
midiEngine.Poll();
midiEngine.Recorder.StopSessionRecording();
var midiTake = midiEngine.Session.GetNotes(midiTrack, 2);
Require(midiTake.Length == 1 && midiTake[0].Pitch == 53);
Require(!midiEngine.Session.IsArrangementActive);

static void Require(bool value)
{
    if (!value) throw new InvalidOperationException("Session ABI assertion failed");
}
