// SPDX-License-Identifier: AGPL-3.0-only

using System.Text;
using Nota.Engine;

const int Rate = 48000, Source = 6000, Bounce = 24000;
Require(args.Length == 1);
Import(args[0]);
Consolidate(args[0]);
Warped(args[0]);
Console.WriteLine("call nota_clips_consolidate_range");

static void Import(string directory)
{
    var original = Path.Combine(directory, "import.wav");
    var moved = Path.Combine(directory, "import-moved.wav");
    Fixture(original);
    using var e = NewEngine();
    var track = e.Tracks.AddAudio();
    var job = AudioImport.Open(original) ?? throw new InvalidOperationException("Open fixture");
    using (job)
    {
        Require(track.Clips.AddImported(job, 0.125) == -1);
        Require(job.Step(91) > 0 && track.Clips.AddImported(job, 0.125) == -1);
        int step;
        do { step = job.Step(1024); } while (step > 0);
        Require(step == 0 && job.GetStatus().IsDone);
        File.Move(original, moved);
        Require(track.Clips.AddImported(job, 0.125) == 0 && track.Clips.AddImported(job, 0.625) == 1);
        using var pickup = NewEngine();
        var early = pickup.Tracks.AddAudio().Clips;
        Require(early.AddImported(job, -0.01) == 0 &&
            early.TryGetAudioClipInfo(0, out var clip) && Near(clip.StartBeat, -0.01) &&
            Near(Render(pickup)[1520], 0.35355339));
    }

    File.Delete(moved);
    Require(track.Clips.TryGetAudioClipInfo(0, out var a) && track.Clips.TryGetAudioClipInfo(1, out var b) &&
        a.SampleId == b.SampleId && a.SourceOffsetFrames == 0 && Near(a.StartBeat, 0.125));
    var originalPcm = Render(e);
    Require(Near(originalPcm[8000], 0.35355339) && Near(originalPcm[8001], -0.17677669) &&
        Near(originalPcm[32000], originalPcm[8000]));
    Require(e.History.Undo() && !track.Clips.TryGetAudioClipInfo(1, out _));
    Require(e.History.Redo() && track.Clips.TryGetAudioClipInfo(1, out _));
    Equal(originalPcm, Render(e));
    Console.WriteLine("call nota_track_add_imported_clip");
}

static void Consolidate(string directory)
{
    var source = Path.Combine(directory, "clip.wav");
    var saved = Path.Combine(directory, "bounce.wav");
    Fixture(source);
    float[] before;
    using (var e = NewEngine())
    {
        var audio = e.Tracks.AddAudio();
        var midi = e.Tracks.AddEmptyInstrument();
        var empty = e.Tracks.AddAudio();
        Require(audio.Clips.AddAudio(source, 0.125, 0, Source, 0.5f) == 0 &&
            audio.Clips.AddAudio(source, 0.625, 0, Source, 1) == 1);
        audio.Clips.SetName(0, "first audio");
        Require(midi.Clips.AddMidi(0, 0.5) == 0 && midi.Clips.AddMidi(0.75, 0.5) == 1 &&
            midi.Clips.AddMidi(1.5, 0.25) == 2);
        midi.Clips.SetNotes(0, [new(60, 0.125, 0.25, 0.8f)]);
        midi.Clips.SetNotes(1, [new(65, 0.125, 0.25, 0.75f)]);
        midi.Clips.SetMidiEnvelope(0, MidiEnvelopeKind.Velocity, [new(0, 0.5f)]);
        midi.Clips.SetMidiController(0, 64, [new(0.125, 1)]);
        int[] tracks = [midi.Id, empty.Id, audio.Id];
        Require(!e.Tracks.ConsolidateRange(tracks, 2, 3) && !e.Tracks.ConsolidateRange(tracks, 1, 1));
        before = Render(e);
        Require(e.Tracks.ConsolidateRange(tracks, -0.5, 1));
        Require(e.Tracks.GetLastPlacedClips().SequenceEqual(new ClipRef[] { new(audio.Id, 0), new(midi.Id, 2) }));
        Require(!empty.Clips.TryGetSnapshot(0, out _) &&
            midi.Clips.TryGetSnapshot(0, out var outside) && Near(outside.StartBeat, 1) && Near(outside.LengthBeats, 0.25) &&
            midi.Clips.TryGetSnapshot(2, out var merged) && Near(merged.StartBeat, 0) && Near(merged.LengthBeats, 1));
        var notes = midi.Clips.GetNotes(2);
        Require(notes.Length == 2 && notes[0].Pitch == 60 && Near(notes[0].Velocity, 0.4) &&
            notes[1].Pitch == 65 && Near(notes[1].StartBeat, 0.875) && Near(notes[1].LengthBeats, 0.125));
        var sustain = midi.Clips.GetMidiController(2, 64);
        Require(sustain.Length == 2 && Near(sustain[0].Beat, 0.125) && Near(sustain[0].Value, 1) &&
            Near(sustain[1].Beat, 0.5) && Near(sustain[1].Value, 0));
        Require(audio.Clips.TryGetAudioClipInfo(0, out var clip) && !clip.WarpEnabled &&
            clip.LengthFrames == Bounce && audio.Clips.GetName(0) == "first audio");
        var baked = e.Audio.ReadSample(clip.SampleId);
        Require(baked.Length == Bounce * 2 && Near(baked[8000], 0.25) && Near(baked[8001], -0.125) &&
            Near(baked[32000], 0.5) && Near(baked[20000], 0));
        Equal(before, Render(e));
        Require(e.History.Undo() && audio.Clips.TryGetAudioClipInfo(1, out _));
        Require(e.History.Redo() && !audio.Clips.TryGetAudioClipInfo(1, out _));
        Equal(before, Render(e));
        using var wave = Wave(saved, 3, 4, Bounce);
        foreach (float sample in baked) wave.Write(sample);
    }
    using (var e = NewEngine())
    {
        var track = e.Tracks.AddAudio();
        Require(track.Clips.AddAudio(saved, 0, 0, Bounce, 1) == 0);
        Equal(before, Render(e));
    }
}

static void Warped(string directory)
{
    var path = Path.Combine(directory, "warp.wav");
    Fixture(path);
    using var e = NewEngine();
    var track = e.Tracks.AddAudio();
    Require(track.Clips.AddAudio(path, 0.125, 0, Source, 1) == 0);
    track.Clips.SetWarp(0, true, WarpMode.RePitch);
    track.Clips.SetWarpLength(0, 0.25);
    track.Clips.SetWarpMarkers(0, [0, Source], [0, 0.25]);
    var before = Render(e);
    Require(e.Tracks.ConsolidateRange([track.Id], 0, 0.5));
    Require(track.Clips.TryGetAudioClipInfo(0, out var clip) && clip.WarpEnabled &&
        clip.WarpMode == WarpMode.RePitch && Near(clip.WarpBeats, 0.5) && clip.LengthFrames == Bounce / 2);
    Equal(before, Render(e));
}

static Engine NewEngine()
{
    var e = new Engine();
    e.SetOfflineRender(true, Rate);
    e.Transport.SetBpm(120);
    return e;
}

static void Fixture(string path)
{
    using var writer = Wave(path, 1, 2, Source);
    for (int i = 0; i < Source; ++i)
    {
        writer.Write((short)(i == 1000 ? 16384 : 0));
        writer.Write((short)(i == 1000 ? -8192 : 0));
    }
}

static BinaryWriter Wave(string path, ushort format, ushort bytesPerSample, int frames)
{
    var writer = new BinaryWriter(File.Create(path));
    var frameBytes = (ushort)(2 * bytesPerSample);
    writer.Write(Encoding.ASCII.GetBytes("RIFF"));
    writer.Write(36 + frames * frameBytes);
    writer.Write(Encoding.ASCII.GetBytes("WAVEfmt "));
    writer.Write(16);
    writer.Write(format);
    writer.Write((ushort)2);
    writer.Write(Rate);
    writer.Write(Rate * frameBytes);
    writer.Write(frameBytes);
    writer.Write((ushort)(8 * bytesPerSample));
    writer.Write(Encoding.ASCII.GetBytes("data"));
    writer.Write(frames * frameBytes);
    return writer;
}

static float[] Render(Engine e)
{
    var pcm = new float[Bounce * 2];
    e.Transport.Seek(0);
    e.Transport.Play();
    e.RenderOffline(pcm, Rate);
    e.Transport.Stop();
    Require(pcm.All(float.IsFinite));
    return pcm;
}

static bool Near(double a, double b) => Math.Abs(a - b) <= 1e-6;

static void Equal(float[] a, float[] b)
{
    Require(a.Length == b.Length);
    for (int i = 0; i < a.Length; ++i)
        if (!Near(a[i], b[i]))
            throw new InvalidOperationException(FormattableString.Invariant($"PCM mismatch {i / 2} channel {i % 2}: {a[i]} / {b[i]}"));
}

static void Require(bool result, [System.Runtime.CompilerServices.CallerArgumentExpression("result")] string condition = "")
{
    if (!result) throw new InvalidOperationException($"Clip ABI check failed: {condition}");
}
