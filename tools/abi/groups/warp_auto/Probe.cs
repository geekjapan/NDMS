// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

var path = Path.Combine(args[0], "managed-tempo-pulses.wav");
using (var pcm = new BinaryWriter(File.Create(path)))
{
    pcm.Write("RIFF"u8);
    pcm.Write(36 + 64000);
    pcm.Write("WAVEfmt "u8);
    pcm.Write(16);
    pcm.Write((ushort)1);
    pcm.Write((ushort)1);
    pcm.Write(8000);
    pcm.Write(16000);
    pcm.Write((ushort)2);
    pcm.Write((ushort)16);
    pcm.Write("data"u8);
    pcm.Write(64000);
    for (int frame = 0; frame < 32000; ++frame)
        pcm.Write((short)((frame + 3200) % 4000 < 40 ? 24000 : 0));
}

using var engine = new Engine();
var clips = engine.Tracks.AddAudio().Clips;
var index = clips.AddAudio(path, 0);
Require(Math.Abs(clips.AutoWarp(index) - 120) <= 0.5);
var automatic = clips.GetWarpMarkers(index);
Require(automatic.SourceFrames.SequenceEqual(new[] { 0d, 32000d }));
Require(automatic.Beats.SequenceEqual(new[] { 0d, 8d }));
Console.WriteLine("call nota_clip_auto_warp");

Require(Math.Abs(clips.BeatWarp(index) - 120) <= 0.5);
var beatWarp = clips.GetWarpMarkers(index);
Require(beatWarp.Beats.Length > 2 && beatWarp.Beats[0] == 0 && beatWarp.Beats[^1] == 8);
Require(beatWarp.Beats.All(beat => beat * 4 == Math.Round(beat * 4)));
Console.WriteLine("call nota_clip_beat_warp");

static void Require(bool value)
{
    if (!value) throw new InvalidOperationException("Automatic warp validation failed.");
}
