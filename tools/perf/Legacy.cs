// SPDX-License-Identifier: AGPL-3.0-only

using System.Diagnostics;
using System.Runtime.InteropServices;
using Nota.Application;
using Nota.Application.Samples;
using Nota.Engine;
using Nota.Infrastructure;

const int frames = 8192;
const int channels = 2;
const int block = 128;
if (args.Length != 3 || args[0] is not ("render" or "mix") || !BitConverter.IsLittleEndian)
    throw new ArgumentException("Expected render|mix BUNDLE PCM on a little-endian host.");
Engine.SetDataDirectory(Environment.GetEnvironmentVariable("NOTA_DATA_DIR")
    ?? throw new InvalidOperationException("NOTA_DATA_DIR is required."));
using var engine = new Engine();
var store = new ProjectStore(new ProjectReset(engine.Reset), engine.Tracks, engine.Transport,
    engine.Mixer, engine.Midi, engine.Session, engine.Audio, new SampleProvenance(engine.Tracks));
if (store.Load(args[1]).Warnings.Count != 0 || engine.Tracks.Count != 1)
    throw new InvalidOperationException("Expected the synthetic one-track bundle without load warnings.");
engine.SetOfflineRender(true, 48000);
var pcm = new float[frames * channels];
if (args[0] == "mix")
{
    Start(engine);
    Render(engine, pcm);
    engine.Transport.Stop();
}
Start(engine);
var started = Stopwatch.GetTimestamp();
Render(engine, pcm);
var mixNs = Stopwatch.GetElapsedTime(started).Ticks * 100;
engine.Transport.Stop();
File.WriteAllBytes(args[2], MemoryMarshal.AsBytes(pcm.AsSpan()).ToArray());
if (args[0] == "mix")
    Console.WriteLine(mixNs);

static void Start(Engine engine)
{
    engine.Transport.Seek(0);
    engine.Transport.Play();
}

static void Render(Engine engine, float[] pcm)
{
    for (var offset = 0; offset < pcm.Length; offset += block * channels)
        engine.RenderOffline(pcm.AsSpan(offset, block * channels));
}
