// SPDX-License-Identifier: AGPL-3.0-only

using System.Text;
using Nota.Engine;

const int Rate = 48000, Frames = 24000, Quarter = 6000, Buckets = 4;
Require(args.Length == 1);
var impulses = Fixture(args[0], "impulses", 0);
var constant = Fixture(args[0], "constant", 8192);
Waveforms(impulses);
Editing(impulses, constant);
Takes(args[0], impulses, constant);

static void Waveforms(string file)
{
    using var e = NewEngine();
    var clips = Audio(e, file, Quarter, Quarter * 2).Clips;
    var mono = new float[1001];
    Check("nota_clip_audio_mono", clips.ReadAudioMono(0, null, out var rate) == Quarter * 2 && rate == Rate &&
        clips.ReadAudioMono(0, mono, out rate) == mono.Length && rate == Rate && Near(mono[1000], -0.0625) &&
        clips.ReadAudioMono(-1, null, out _) == 0);
    var peaks = new float[Buckets * 2 + 1];
    peaks[Buckets * 2] = 123;
    var rms = new float[Buckets];
    Check("nota_clip_get_peaks", clips.ReadPeaks(0, peaks, 2) == 2 && Near(peaks[0], -0.0625) &&
        Near(peaks[3], 0.09375) && clips.ReadPeaks(-1, peaks, 2) == 0);
    Check("nota_clip_get_source_peaks", clips.ReadSourcePeaks(0, peaks, Buckets) == Buckets && Full(peaks) &&
        peaks[Buckets * 2] == 123 && clips.ReadSourcePeaks(-1, peaks, Buckets) == 0);
    Check("nota_clip_get_source_peaks_range",
        clips.ReadSourcePeaksRange(0, Quarter * 3, Frames, peaks, 1) == 1 &&
        Near(peaks[0], -0.125) && Near(peaks[1], 0) && clips.ReadSourcePeaksRange(-1, 0, 1, peaks, 1) == 0);
    Check("nota_clip_get_levels", clips.ReadSourcePeaks(0, peaks, Buckets, rms, channel: PeakChannel.Left) == Buckets &&
        Near(peaks[1], 0.5) && Near(peaks[6], -0.5) && Near(rms[0], 0.5 / Math.Sqrt(Quarter)) &&
        Near(rms[3], rms[0]) && clips.ReadSourcePeaks(-1, peaks, Buckets, rms) == 0);

    clips = Audio(e, file, 0, Frames).Clips;
    clips.SetWarp(0, true, WarpMode.RePitch);
    clips.SetWarpLength(0, 1);
    clips.SetWarpMarkers(0, [0, Frames], [0, 1]);
    Check("nota_clip_get_warp_full_peaks", clips.ReadWarpFullPeaks(0, peaks, Buckets) == Buckets &&
        Full(peaks) && clips.ReadWarpFullPeaks(-1, peaks, Buckets) == 0);
    Check("nota_clip_get_warp_peaks_range", clips.ReadWarpPeaksRange(0, 0.25, 0.5, peaks, 1) == 1 &&
        Near(peaks[0], -0.0625) && Near(peaks[1], 0) && clips.ReadWarpPeaksRange(-1, 0, 1, peaks, Buckets) == 0);
    Require(clips.RestoreRetainedAudioTiming(0, new(0, 120, 0, 0.5), []));
    var bins = clips.ReadRetainedWarpPeaks(0, 0, 1, peaks, Buckets, rms);
    Console.Error.WriteLine(FormattableString.Invariant($"OBS retained {bins} {peaks[1]} {peaks[2]} {peaks[5]} {peaks[6]} rms {rms[0]}"));
    Check("nota_clip_retained_warp_peaks", bins == Buckets && Full(peaks) && rms[0] > 0 &&
        float.IsFinite(rms[0]) && clips.ReadRetainedWarpPeaks(-1, 0, 1, peaks, Buckets, rms) == 0);
}

static void Editing(string impulses, string constant)
{
    using (var e = NewEngine())
    {
        var clips = Audio(e, impulses, Quarter, Quarter * 2).Clips;
        clips.ResizeAudio(0, 0, 0.75);
        Check("nota_clip_resize_audio", clips.TryGetAudioClipInfo(0, out var info) && !info.WarpEnabled &&
            info.SourceOffsetFrames == Quarter && info.LengthFrames == 18000 && Reject(() => clips.ResizeAudio(-1, 0, 1)));

        clips = Audio(e, impulses, 0, Frames).Clips;
        Check("nota_clip_stretch_audio", clips.TryStretchAudio(0, 2, 2) &&
            clips.TryGetAudioClipInfo(0, out info) && info.WarpEnabled && IsClip(clips, 0, 2, 2) &&
            !clips.TryStretchAudio(-1, 1, 2));

        clips = e.Tracks.AddEmptyInstrument().Clips;
        Require(clips.AddMidi(0, 2) == 0);
        clips.SetNotes(0, [new(60, 0.5, 0.25, 0.5f)]);
        var stretched = clips.TryStretchMidi(0, 1, 4);
        var shifted = clips.GetNotes(0);
        Check("nota_clip_stretch_midi", stretched && IsClip(clips, 0, 1, 4) && shifted.Length == 1 &&
            Near(shifted[0].StartBeat, 1) && Near(shifted[0].LengthBeats, 0.5) && !clips.TryStretchMidi(-1, 0, 1));

        clips = e.Tracks.AddEmptyInstrument().Clips;
        Require(clips.AddMidi(0, 4) == 0);
        clips.Trim(0, 1, 2);
        Check("nota_clip_trim", IsClip(clips, 0, 1, 2) && Reject(() => clips.Trim(-1, 1, 2)));
        Check("nota_clip_split", clips.Split(0, 2) == 1 && IsClip(clips, 0, 1, 1) && IsClip(clips, 1, 2, 1) &&
            clips.Split(0, 5) == -1);
        clips.SetMidiController(0, 74, [new(0.25, 0.4f)]);
        clips.SetMidiController(0, 1, [new(0.25, 0.4f)]);
        Check("nota_midi_clip_ctl_list", clips.GetMidiControllers(0).SequenceEqual(new[] { 1, 74 }) &&
            clips.GetMidiControllers(-1).Length == 0);

        var a = e.Tracks.AddEmptyInstrument();
        var b = e.Tracks.AddEmptyInstrument();
        Require(a.Clips.AddMidi(0, 4) == 0 && b.Clips.AddMidi(0, 4) == 0);
        int[] ids = [a.Id, b.Id];
        Check("nota_clips_split_range", e.Tracks.SplitClipsInRange(ids, 1, 3) && IsClip(a.Clips, 0, 0, 1) &&
            IsClip(a.Clips, 1, 1, 2) && IsClip(b.Clips, 2, 3, 1) && !e.Tracks.SplitClipsInRange(ids, 5, 6));
        Check("nota_clips_delete_range", e.Tracks.DeleteClipsInRange(ids, 1, 3) && IsClip(a.Clips, 0, 0, 1) &&
            IsClip(b.Clips, 1, 3, 1) && !e.Tracks.DeleteClipsInRange(ids, 1, 3));
        var span = e.Tracks.DuplicateRange(ids, 0, 1);
        var absent = e.Tracks.DuplicateRange(ids, 8, 9);
        var copiedA = FindClip(a.Clips, 1, 1) >= 0;
        var copiedB = FindClip(b.Clips, 1, 1) >= 0;
        var audio = Audio(e, impulses, 0, Frames);
        var empty = e.Tracks.AddEmptyInstrument();
        var mixedSpan = e.Tracks.DuplicateRange([a.Id, audio.Id, empty.Id], 0.25, 0.75);
        var copiedIndex = FindClip(audio.Clips, 0.75, 0.5);
        Console.Error.WriteLine(FormattableString.Invariant($"OBS duplicate {span} {copiedA} {copiedB} absent {absent} mixed {mixedSpan}"));
        Check("nota_clips_duplicate_range", Near(span, 1) && copiedA && copiedB && absent == 0 &&
            Near(mixedSpan, 0.5) && FindClip(a.Clips, 0.75, 0.5) >= 0 && FindClip(empty.Clips, 0.75, 0.5) == -1 &&
            copiedIndex >= 0 && audio.Clips.TryGetAudioClipInfo(copiedIndex, out info) &&
            info.SourceOffsetFrames == Quarter && info.LengthFrames == Quarter * 2);
    }

    using (var e = NewEngine())
    {
        var track = Audio(e, constant, 0, Frames);
        e.Tracks.SplitFades = false;
        Require(track.Clips.Split(0, 0.5) >= 0);
        var before = Render(e);
        var changed = e.Tracks.FadeSplits([track.Id], [0]);
        var after = Render(e);
        Check("nota_clips_fade_splits", changed && Math.Abs(before[Frames - 20]) > Math.Abs(after[Frames - 20]) &&
            Math.Abs(before[Frames + 20]) > Math.Abs(after[Frames + 20]) && Near(before[2000], after[2000]));
    }
}

static void Takes(string directory, string impulses, string constant)
{
    using (var e = NewEngine())
    {
        var track = Audio(e, constant, 0, Frames / 2);
        Require(track.Clips.AddAudio(constant, 0.5, Frames / 2, Frames / 2, 1) == 1 &&
            track.Clips.AddAudio(constant, 2, 0, Frames / 2, 1) == 2);
        track.RestoreJoinedEdges([2, 1, 3]);
        var first = track.GetClipJoinedEdges(0);
        var second = track.GetClipJoinedEdges(1);
        var separated = track.GetClipJoinedEdges(2);
        var pcm = Render(e);
        Check("nota_track_restore_joined_edges", first == 2 && second == 1 && separated == 0 &&
            Math.Abs(pcm[Frames]) > 0.15 && Near(pcm[Frames - 2], pcm[Frames]));
        Check("nota_clip_joined_edges", first == 2 && second == 1 && separated == 0 && track.GetClipJoinedEdges(-1) == 0);
    }
    using (var e = NewEngine())
    {
        var track = Audio(e, constant, 0, Frames);
        var original = track.RestoreTake(constant, 1, 1, 0, 0, Frames);
        var alternative = track.RestoreTake(impulses, 2, 1, 0, 0, Frames);
        Require(original > 0 && alternative > 0 && original != alternative);
        track.SetClipTakeId(0, original);
        var outside = track.CompTake(alternative, 2, 3);
        var substituted = track.CompTake(alternative, 0.25, 0.75);
        var comp = Render(e);
        var audible = comp[2000] > 0 && comp[14000] < 0 && comp[26000] > 0 && comp[38000] > 0;
        Console.Error.WriteLine(FormattableString.Invariant($"OBS comp {comp[2000]} {comp[14000]} {comp[26000]} {comp[38000]}"));
        Check("nota_track_take_comp", !outside && substituted && audible);
        var flattened = track.FlattenTakes();
        var flat = Render(e);
        using (var writer = new BinaryWriter(File.Create(Path.Combine(directory, "flatten.f32le"))))
            foreach (var sample in flat) writer.Write(sample);
        Check("nota_track_takes_flatten", flattened && track.TakeCount == 0 &&
            audible && comp.Zip(flat).All(pair => Near(pair.First, pair.Second)) && !track.FlattenTakes());
    }
    using (var e = NewEngine())
    {
        var track = e.Tracks.AddAudio();
        e.SetOfflineRender(true, Rate);
        e.Transport.SetLoop(true, 0, 0.25);
        var capture = new float[Quarter * 4];
        for (int i = 0; i < Quarter; ++i)
        {
            capture[2 * i] = 0.25f;
            capture[2 * (i + Quarter)] = -0.5f;
        }
        var recorded = track.RunTakeRecordTest(capture, Quarter * 2, 0);
        var first = track.TryGetTakeInfo(0, out var start);
        var second = track.TryGetTakeInfo(1, out var end);
        Console.Error.WriteLine(FormattableString.Invariant($"OBS record exact boundary {recorded} takes {track.TakeCount} lengths {start.LengthFrames} {end.LengthFrames}"));
        Check("nota_take_record_test", recorded && track.TakeCount == 2 && first && second &&
            start.LengthFrames == Quarter && end.LengthFrames == Quarter && !track.RunTakeRecordTest(capture, 0, 0));
    }
}

static string Fixture(string directory, string name, int level)
{
    var path = Path.Combine(directory, name + ".wav");
    using var writer = new BinaryWriter(File.Create(path));
    writer.Write(Encoding.ASCII.GetBytes("RIFF"));
    writer.Write(36 + Frames * 4);
    writer.Write(Encoding.ASCII.GetBytes("WAVEfmt "));
    writer.Write(16);
    writer.Write((ushort)1);
    writer.Write((ushort)2);
    writer.Write(Rate);
    writer.Write(Rate * 4);
    writer.Write((ushort)4);
    writer.Write((ushort)16);
    writer.Write(Encoding.ASCII.GetBytes("data"));
    writer.Write(Frames * 4);
    int[] peaks = [16384, -8192, 12288, -16384];
    for (int frame = 0; frame < Frames; ++frame)
    {
        var left = level != 0 ? level : (frame % Quarter == 1000 ? peaks[frame / Quarter] : 0);
        writer.Write((short)left);
        writer.Write((short)(-left / 2));
    }
    return path;
}

static Engine NewEngine()
{
    var e = new Engine();
    e.Transport.SetBpm(120);
    return e;
}

static Track Audio(Engine e, string path, int offset, int length)
{
    var track = e.Tracks.AddAudio();
    Require(track.Clips.AddAudio(path, 0, offset, length, 1) == 0);
    return track;
}

static float[] Render(Engine e)
{
    var pcm = new float[Frames * 2];
    e.Transport.Seek(0);
    e.Transport.Play();
    e.RenderOffline(pcm, Rate);
    e.Transport.Stop();
    Require(pcm.All(float.IsFinite));
    return pcm;
}

static int FindClip(ClipCollection clips, double start, double length)
{
    for (int i = 0; clips.TryGetSnapshot(i, out var clip); ++i)
        if (Near(clip.StartBeat, start) && Near(clip.LengthBeats, length)) return i;
    return -1;
}

static bool IsClip(ClipCollection clips, int index, double start, double length) =>
    clips.TryGetSnapshot(index, out var clip) && Near(clip.StartBeat, start) && Near(clip.LengthBeats, length);
static bool Full(float[] peaks) => Near(peaks[1], 0.125) && Near(peaks[2], -0.0625) &&
    Near(peaks[5], 0.09375) && Near(peaks[6], -0.125);
static bool Near(double a, double b) => Math.Abs(a - b) <= 1e-6;
static bool Reject(Action action)
{
    try { action(); }
    catch (EngineException) { return true; }
    return false;
}
static void Check(string name, bool result)
{
    if (result) Console.WriteLine($"call {name}");
    else Console.Error.WriteLine($"MISMATCH {name}");
}
static void Require(bool result)
{
    if (!result) throw new InvalidOperationException("Clip fixture setup failed");
}
