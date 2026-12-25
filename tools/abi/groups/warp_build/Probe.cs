// SPDX-License-Identifier: AGPL-3.0-only

using System.Text;
using Nota.Engine;

Require(args.Length == 1);
var path = Path.Combine(args[0], "deferred-managed.wav");
const int frames = 96_000;
using (var writer = new BinaryWriter(File.Create(path)))
{
    writer.Write(Encoding.ASCII.GetBytes("RIFF"));
    writer.Write(36 + frames * 4);
    writer.Write(Encoding.ASCII.GetBytes("WAVEfmt "));
    writer.Write(16);
    writer.Write((ushort)1);
    writer.Write((ushort)2);
    writer.Write(48000);
    writer.Write(192000);
    writer.Write((ushort)4);
    writer.Write((ushort)16);
    writer.Write(Encoding.ASCII.GetBytes("data"));
    writer.Write(frames * 4);
    for (int frame = 0; frame < frames; ++frame)
    {
        var impulse = (short)(frame == 4000 ? 16384 : frame == 10000 ? 8192 : 0);
        writer.Write(impulse);
        writer.Write(impulse);
    }
}

using var engine = new Engine();
engine.SetOfflineRender(true, 48000);
engine.Transport.SetBpm(120);
var tracks = engine.Tracks;
var clips = tracks.AddAudio().Clips;
Require(clips.AddAudio(path, 0, 0, frames, 1) == 0);
Require(tracks.WarpBuildRemaining == 0);
tracks.SetDeferWarpBuild(true);
Call("nota_engine_set_defer_warp_build");
clips.SetWarpMarkers(0, [0, frames], [0, 4]);
clips.SetWarp(0, true, WarpMode.RePitch);
Require(tracks.WarpBuildRemaining == frames);
Call("nota_engine_warp_build_remaining");
Require(Listen(engine) == 0);
Require(tracks.WarpBuildStep(1) == frames - 16_384);
Require(tracks.WarpBuildRemaining == frames - 16_384);
Require(tracks.WarpBuildStep(20_000) == frames - 36_384);
Require(Listen(engine) == 0);
Require(tracks.WarpBuildStep(frames) == 0);
Call("nota_engine_warp_build_step");
var before = Listen(engine, 4000);
Require(before > 0.30f);
clips.SetWarpMarkers(0, [0, 4000, frames], [0, 0.25, 4]);
tracks.SetDeferWarpBuild(false);
Require(tracks.WarpBuildRemaining == frames);
Require(Listen(engine, 4000) == before);
var pending = tracks.WarpBuildPoll();
Require(pending > 0 && pending <= frames);
for (int i = 0; pending > 0 && i < 5000; ++i)
{
    Thread.Sleep(1);
    pending = tracks.WarpBuildPoll();
}
Require(pending == 0 && tracks.WarpBuildRemaining == 0);
Call("nota_engine_warp_build_poll");
Require(Listen(engine, 4000) == 0);
Require(MathF.Abs(Listen(engine, 6000) - before) < 1e-6f);

static float Listen(Engine engine, int frame = -1)
{
    var output = new float[256];
    float peak = 0;
    engine.Transport.Seek(0);
    engine.Transport.Play();
    for (int block = 0; block < 64; ++block)
    {
        engine.RenderOffline(output);
        for (int i = 0; i < output.Length; ++i)
        {
            Require(float.IsFinite(output[i]));
            if (frame < 0 || 128 * block + i / 2 == frame)
                peak = MathF.Max(peak, MathF.Abs(output[i]));
        }
    }
    engine.Transport.Stop();
    return peak;
}

static void Call(string name) => Console.WriteLine($"call {name}");
static void Require(bool condition, [System.Runtime.CompilerServices.CallerArgumentExpression(nameof(condition))] string? description = null)
{
    if (!condition) throw new InvalidOperationException($"Warp cache check failed: {description}");
}
