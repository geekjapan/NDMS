// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

Require(args.Length == 1 && Directory.Exists(args[0]));
using var engine = new Engine();
var first = engine.Tracks.AddInstrument();
var second = engine.Tracks.AddInstrument();
engine.SetOfflineRender(true, 48000);
var samples = new float[512];

engine.Midi.NoteOn(69, 0.75f);
Require(Render(engine, samples) == 0);
engine.Midi.NoteOff(69);
Require(Render(engine, samples) == 0);
engine.Preview.SetAuditionTrack(second);
engine.Midi.NoteOn(69, 0.75f);
engine.Midi.SendController(1, 0.5f);
Require(Render(engine, samples) > 1e-3f);
Require(Math.Abs(engine.Midi.GetDeliveredController(second.Id, 1) - 0.5f) < 0.0041f);
Require(float.IsNaN(engine.Midi.GetDeliveredController(first.Id, 1)));
Require(engine.Transport.PositionBeats == 0);
engine.Midi.NoteOff(69, 0.5f);
Ended(engine, samples);
engine.Midi.NoteOn(69, 0.75f);
Require(Render(engine, samples) > 1e-3f);
engine.Midi.NoteOff(69);
Ended(engine, samples);
engine.Preview.SetAuditionTrack(null);
engine.Midi.NoteOn(first, 69, 0.75f);
engine.Midi.SendTrackCc(first.Id, 74, 51, 16);
engine.Midi.SendController(first, 128, -0.25f);
Require(Render(engine, samples) > 1e-3f);
Require(float.IsNaN(engine.Midi.GetDeliveredController(first.Id, 74)));
Require(Math.Abs(engine.Midi.GetDeliveredController(first.Id, 128) + 0.25f) < 1e-6f);
engine.Midi.NoteOff(first, 69, 0.5f);
Ended(engine, samples);
engine.Midi.NoteOn(first, 70, 0.75f);
Require(Render(engine, samples) > 1e-3f);
engine.Midi.NoteOff(first, 70);
Ended(engine, samples);

var baseline = PitchMotion(false, false);
Require(Math.Abs(PitchMotion(true, false) - baseline) > 0.01f);
Require(Math.Abs(PitchMotion(true, true) - baseline) > 0.01f);

Console.WriteLine("call nota_engine_note_on");
Console.WriteLine("call nota_engine_note_off");
Console.WriteLine("call nota_engine_note_off_velocity");
Console.WriteLine("call nota_track_note_on");
Console.WriteLine("call nota_track_note_off");
Console.WriteLine("call nota_track_note_off_velocity");
Console.WriteLine("call nota_engine_note_expression");
Console.WriteLine("call nota_track_note_expression");
Console.WriteLine("call nota_engine_controller");
Console.WriteLine("call nota_track_controller");
Console.WriteLine("call nota_track_cc");
Console.WriteLine("call nota_track_delivered_controller");
Console.WriteLine("call nota_engine_set_audition_track");

static float Render(Engine engine, float[] samples)
{
    engine.RenderOffline(samples);
    Require(samples.All(float.IsFinite));
    return samples.Max(Math.Abs);
}

static void Ended(Engine engine, float[] samples)
{
    float peak = 0;
    for (int block = 0; block < 256; block++)
        peak = Render(engine, samples);
    Require(peak < 1e-5);
}

static float PitchMotion(bool bend, bool targeted)
{
    using var engine = new Engine();
    var track = engine.Tracks.AddInstrument();
    engine.SetOfflineRender(true, 48000);
    engine.Preview.SetAuditionTrack(track);
    engine.Midi.NoteOn(track, 69, 0.75f);
    if (bend)
    {
        if (targeted)
            engine.Midi.SendExpression(track, 69, ExpressionDimension.Bend, 12.0f);
        else
            engine.Midi.SendExpression(69, ExpressionDimension.Bend, 12.0f);
    }
    var samples = new float[512];
    Require(Render(engine, samples) > 1e-3f);
    float motion = 0;
    for (int index = 2; index < samples.Length; index += 2)
        motion += Math.Abs(samples[index] - samples[index - 2]);
    return motion;
}

static void Require(bool result)
{
    if (!result)
        throw new InvalidOperationException("Live MIDI assertion failed");
}
