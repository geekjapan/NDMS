// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

var path = Path.Combine(args[0], "managed-pcm.wav");
using (var pcm = new BinaryWriter(File.Create(path)))
{
    pcm.Write("RIFF"u8);
    pcm.Write(36 + 512);
    pcm.Write("WAVEfmt "u8);
    pcm.Write(16);
    pcm.Write((ushort)1);
    pcm.Write((ushort)1);
    pcm.Write(48000);
    pcm.Write(96000);
    pcm.Write((ushort)2);
    pcm.Write((ushort)16);
    pcm.Write("data"u8);
    pcm.Write(512);
    pcm.Write(new byte[512]);
}

using var engine = new Engine();
var loading = engine.Samples;
Require(loading.LoadingPolicy == SampleLoadingPolicy.Auto);
Require(loading.ThresholdBytes == 16 * 1024 * 1024);
loading.ThresholdBytes = 64;
Require(loading.ThresholdBytes == 64);
Console.WriteLine("call nota_engine_set_stream_threshold_bytes");
Console.WriteLine("call nota_engine_stream_threshold_bytes");
loading.LoadingPolicy = SampleLoadingPolicy.MemoryOnly;
Require(loading.LoadingPolicy == SampleLoadingPolicy.MemoryOnly);
Console.WriteLine("call nota_engine_set_sample_load_policy");
Console.WriteLine("call nota_engine_sample_load_policy");

Require(engine.Tracks.AddAudio().Clips.AddAudio(path, 0) == 0);
var statistics = loading.ReadStatistics();
Require(statistics.ActiveStreams == 0 && statistics.StreamThresholdBytes == 64);
Require(statistics.ResidentSampleBytes >= 1024 && statistics.StreamCacheBytes == 0);
Require(statistics.PagesFaulted == 0 && statistics.PagesServedAsync == 0 &&
    statistics.PagesServedSync == 0 && statistics.RtUnderruns == 0);
engine.Reset();
Require(loading.ReadStatistics().ResidentSampleBytes == 0 && loading.ThresholdBytes == 64);
Console.WriteLine("call nota_engine_streaming_stats");

static void Require(bool value)
{
    if (!value) throw new InvalidOperationException("Sample memory policy validation failed.");
}
