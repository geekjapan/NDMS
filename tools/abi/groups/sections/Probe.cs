// SPDX-License-Identifier: AGPL-3.0-only

using System.Text;
using Nota.Engine;

Check(args.Length == 1);
var path = Path.Combine(args[0], "sections-managed.wav");
using (var file = new BinaryWriter(File.Create(path)))
{
    file.Write(Encoding.ASCII.GetBytes("RIFF"));
    file.Write(36 + 2048 * 4);
    file.Write(Encoding.ASCII.GetBytes("WAVEfmt "));
    file.Write(16);
    file.Write((ushort)1);
    file.Write((ushort)2);
    file.Write(48000);
    file.Write(192000);
    file.Write((ushort)4);
    file.Write((ushort)16);
    file.Write(Encoding.ASCII.GetBytes("data"));
    file.Write(2048 * 4);
    for (int i = 0; i < 2048; ++i)
    {
        file.Write((short)(i == 128 ? 16384 : i == 1152 ? -8192 : 0));
        file.Write((short)0);
    }
}

using var engine = new Engine();
var transport = engine.Transport;
var source = engine.Tracks.AddAudio();
var clips = source.Clips;
Check(clips.AddAudio(path, 0.25, 0, 1024, 1) == 0);
Check(clips.AddAudio(path, 1.25, 1024, 1024, 1) == 1);
ArrangementSection[] sections = [new(0, 1, "Verse"), new(1, 1, "Bridge")];
transport.SetSections(sections, checkpoint: false);

void Impulse(double beat, int sign)
{
    transport.Seek(beat);
    transport.Play();
    var buffer = new float[1024];
    engine.RenderOffline(buffer, 48000);
    transport.Stop();
    var peak = buffer.Where((_, i) => i % 2 == 0).MaxBy(Math.Abs);
    Check(sign > 0 ? peak > 0.1f : sign < 0 ? peak < -0.1f : Math.Abs(peak) < 1e-6f);
}

Impulse(0.25, 1);
Impulse(1.25, -1);
Check(!transport.MoveSection(0, 1) && !transport.MoveSection(0, 3));
Check(transport.MoveSection(0, 2));
Check(transport.GetSections().SequenceEqual([new(0, 1, "Bridge"), new(1, 1, "Verse")]));
Impulse(0.25, -1);
Impulse(1.25, 1);
Check(engine.History.Undo() && transport.GetSections().SequenceEqual(sections));
Call("nota_section_move");

Check(!transport.DuplicateSectionWithContent(-1));
Check(transport.DuplicateSectionWithContent(0));
Check(transport.GetSections().SequenceEqual([new(0, 1, "Verse"), new(1, 1, "Verse"), new(2, 1, "Bridge")]));
Impulse(1.25, 1);
Impulse(2.25, -1);
Check(engine.History.Undo() && transport.GetSections().SequenceEqual(sections));
Call("nota_section_duplicate_with_content");

Check(!transport.DeleteSectionWithContent(2));
Check(transport.DeleteSectionWithContent(0));
Check(transport.GetSections().SequenceEqual([new(0, 1, "Bridge")]));
Impulse(0.25, -1);
Impulse(1.25, 0);
Check(engine.History.Undo() && transport.GetSections().SequenceEqual(sections));
Call("nota_section_delete_with_content");

Check(!engine.Tracks.InsertTime(0, 0, false));
Check(!engine.Tracks.InsertTime(0.5, 1, true));
Check(!engine.Tracks.InsertTime(10, 1, false));
Check(engine.Tracks.InsertTime(1, 1, false));
Check(transport.GetSections().SequenceEqual(sections));
Impulse(1.25, 0);
Impulse(2.25, -1);
Check(engine.History.Undo());
Check(engine.Tracks.InsertTime(1, 1, true));
Check(transport.GetSections().SequenceEqual(sections));
Impulse(1.25, 1);
Impulse(2.25, -1);
Check(engine.History.Undo());
Impulse(1.25, -1);
var spanning = engine.Tracks.AddAudio();
Check(spanning.Clips.AddAudio(path, 9.0, 0, 2048, 1) == 0);
var cut = 9.0 + 1024.0 / 24000.0;
Check(engine.Tracks.InsertTime(cut, 0.25, false));
Check(spanning.Clips.TryGetAudioClipInfo(0, out var left) && left.LengthFrames == 1024);
Check(spanning.Clips.TryGetAudioClipInfo(1, out var right) && right.LengthFrames == 1024 &&
    Math.Abs(right.SourceOffsetFrames - 1024.0) < 1e-6 &&
    Math.Abs(right.StartBeat - cut - 0.25) < 1e-9);
Impulse(9.0, 1);
Impulse(cut, 0);
Impulse(cut + 0.25, -1);
Check(engine.History.Undo() && !spanning.Clips.TryGetAudioClipInfo(1, out _));
Call("nota_arrangement_insert_time");

var dest = engine.Tracks.AddAudio();
Check(dest.Clips.AddAudio(path, 4.01, 0, 1024, 1) == 0);
Check(engine.Session.AddAudioClip(source, 1, path, 1, 0, 1024, 1));
Check(engine.Session.AddAudioClip(source, 3, path, 1, 1024, 1024, 1));
ClipRef[] picks = [new(source.Id, 3), new(source.Id, 1), new(source.Id, 3), new(source.Id, 2)];
Check(engine.Tracks.SessionSlotsToArrangement(picks, 4, dest.Id) == 2);
var landing = 4.01 + 1024.0 / 24000.0;
Check(dest.Clips.TryGetAudioClipInfo(1, out var first) && first.SourceOffsetFrames == 0 &&
    Math.Abs(first.StartBeat - landing) < 1e-9);
Check(dest.Clips.TryGetAudioClipInfo(2, out var second) && second.SourceOffsetFrames == 1024 &&
    Math.Abs(second.StartBeat - landing - 1024.0 / 24000.0) < 1e-9);
Impulse(landing, 1);
Impulse(landing + 1024.0 / 24000.0, -1);
Check(engine.Tracks.GetLastPlacedClips().SequenceEqual([new(dest.Id, 1), new(dest.Id, 2)]));
Check(engine.History.Undo() && !dest.Clips.TryGetAudioClipInfo(1, out _));
var midi = engine.Tracks.AddInstrument();
Check(engine.Tracks.SessionSlotsToArrangement(picks, 0, midi.Id) == 0);
Check(engine.Tracks.GetLastPlacedClips().Length == 0);

engine.Session.AddMidiClip(midi, 2, 2.0);
Check(engine.Tracks.SessionSlotsToArrangement([new(midi.Id, 2)], 7) == 1);
Check(midi.Clips.TryGetSnapshot(0, out var midiClip) && midiClip.StartBeat == 7 && midiClip.LengthBeats == 2);
Call("nota_session_slots_to_arrangement");

static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("Section editing or rendered PCM differed");
}

static void Call(string symbol) => Console.WriteLine("call " + symbol);
