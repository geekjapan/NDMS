// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

var path = Path.Combine(args[0], "managed-range-source.wav");
using (var pcm = new BinaryWriter(File.Create(path)))
{
    pcm.Write("RIFF"u8);
    pcm.Write(36 + 65536);
    pcm.Write("WAVEfmt "u8);
    pcm.Write(16);
    pcm.Write((ushort)1);
    pcm.Write((ushort)1);
    pcm.Write(48000);
    pcm.Write(96000);
    pcm.Write((ushort)2);
    pcm.Write((ushort)16);
    pcm.Write("data"u8);
    pcm.Write(65536);
    for (int frame = 0; frame < 32768; ++frame)
        pcm.Write((short)(4096 + (frame % 1024)));
}

using var resident = new Engine();
using var disk = new Engine();
long residentId = Load(resident, SampleLoadingPolicy.MemoryOnly);
long diskId = Load(disk, SampleLoadingPolicy.StreamAlways);
Require(!resident.Samples.IsStreaming(residentId) && disk.Samples.IsStreaming(diskId));
disk.Samples.LoadingPolicy = SampleLoadingPolicy.MemoryOnly;
Require(disk.Samples.IsStreaming(diskId));
Console.WriteLine("call nota_sample_is_streaming");

var expected = new float[1024];
var actual = new float[1024];
for (int block = 0; block < 60; ++block)
{
    resident.RenderOffline(expected.AsSpan());
    disk.RenderOffline(actual.AsSpan());
    Require(expected.AsSpan().SequenceEqual(actual));
    Require(actual[128] > 0);
}
var stats = disk.Samples.ReadStatistics();
Require(stats.ActiveStreams == 1 && stats.StreamCacheBytes > 0);

long Load(Engine engine, SampleLoadingPolicy policy)
{
    engine.Samples.LoadingPolicy = policy;
    engine.SetOfflineRender(true, 48000);
    var clips = engine.Tracks.AddAudio().Clips;
    var index = clips.AddAudio(path, 0);
    Require(clips.TryGetAudioClipInfo(index, out var info));
    engine.Transport.Play();
    return info.SampleId;
}

static void Require(bool value)
{
    if (!value) throw new InvalidOperationException("Streamed WAV did not match resident WAV.");
}
