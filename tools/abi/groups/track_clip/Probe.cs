// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("Clip ABI behavior differed");
}

static void Receipt(string name) => Console.WriteLine("call " + name);

using var engine = new Engine();
var track = engine.Tracks.AddInstrument();
var clips = track.Clips;
Check(clips.TryAddMidi(0.25, 2.0, out int index) && index == 0);
Receipt("nota_track_add_midi_clip");

int expression = engine.Midi.CreateNoteExpression([new(1, 0.25f, 0.5f), new(0, 0.1f, -0.3f)]);
Check(expression > 0);
Receipt("nota_note_expr_create");
var points = engine.Midi.GetNoteExpression(expression);
Check(points.Length == 2 && points[0].Dimension == 0 && points[1].Value == 0.5f);
Receipt("nota_note_expr_points");
MidiNote note = new(60, -0.125, 0.25, 0.7f, expression, 2, false);
clips.SetNotes(index, [note]);
Check(clips.GetNotes(index) is [var loaded] && loaded == note);
Receipt("nota_clip_set_notes");
Receipt("nota_clip_note_count");
Receipt("nota_clip_get_notes");
clips.SetNotes(index, [note with { Pitch = 62, IsMuted = true }], live: true);
Check(clips.GetNotes(index) is [var live] && live.Pitch == 62 && live.IsMuted && live.ExpressionId == expression);
Receipt("nota_clip_set_notes_live");

AutomationPoint[] contour = [new(0.5, 0.7f, 0.2f), new(0, 0.3f)];
clips.SetMidiEnvelope(index, MidiEnvelopeKind.Velocity, contour);
Check(clips.GetMidiEnvelope(index, MidiEnvelopeKind.Velocity) is [var a, var b]
    && a == contour[1] && b == contour[0]);
Receipt("nota_midi_clip_env_set");
Receipt("nota_midi_clip_env_get");

clips.SetMidiController(index, 74, contour);
Check(clips.GetMidiController(index, 74) is [var c, var d] && c == contour[1] && d == contour[0]);
Receipt("nota_midi_clip_ctl_set");
Receipt("nota_midi_clip_ctl_get");

var session = engine.Session;
int scene = session.InsertScene(0);
Check(scene == 0);
session.AddMidiClip(track, scene, 2);
session.SetController(track, scene, 74, contour);
Check(session.GetControllers(track, scene) is [74]);
Check(session.GetController(track, scene, 74) is [var x, var y] && x == contour[1] && y == contour[0]);
Receipt("nota_session_ctl_set");
Receipt("nota_session_ctl_list");
Receipt("nota_session_ctl_get");

engine.Tracks.SplitFades = false;
Check(!engine.Tracks.SplitFades);
Receipt("nota_engine_set_split_fades");
Receipt("nota_engine_split_fades");
engine.Tracks.AutomationLock = true;
Check(engine.Tracks.AutomationLock);
Receipt("nota_engine_set_automation_lock");
Receipt("nota_engine_automation_lock");
