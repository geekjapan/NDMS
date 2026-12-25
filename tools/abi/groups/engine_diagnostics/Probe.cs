// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

using var engine = new Engine();
engine.Diagnostics.RenderThreads = 0;
Require(engine.Diagnostics.RenderThreads == 0 && engine.Diagnostics.RenderThreadsCpuSeconds == 0);
Console.WriteLine("call nota_engine_set_render_threads");
Console.WriteLine("call nota_engine_render_threads");
Console.WriteLine("call nota_engine_render_threads_cpu_seconds");
var cpu = engine.Diagnostics.ReadAudioThreadCpuSeconds();
Require(cpu.Length == 1 && double.IsNaN(cpu[0]));
Console.WriteLine("call nota_engine_audio_thread_cpu_seconds");
engine.Diagnostics.RenderThreads = 2;
Require(engine.Diagnostics.RenderThreads == 2);
var initial = engine.Diagnostics.ReadAudioThreadCpuSeconds();
Require(initial.Length == 3 && double.IsNaN(initial[0]));
engine.SetOfflineRender(true, 48000);
var mono = engine.Tracks.AddAudio();
var anti = engine.Tracks.AddAudio();
mono.Clips.AddAudio(Wave("managed-center.wav", 16384, 16384), 0);
anti.Clips.AddAudio(Wave("managed-anti.wav", 8192, -8192), 0);
var rows = new StereoMeasureReading[4];
Require(engine.Mixer.ReadStereoMeasures(rows.AsSpan(0, 1)) == 3);
Require(rows[0].TrackId == mono.Id && rows[0].LevelDb == -200);
engine.Transport.Play();
var frames = new float[256];
for (int block = 0; block < 420; ++block)
    engine.RenderOffline(frames);
Require(engine.Mixer.ReadStereoMeasures(rows) == 3);
Require(rows[0].TrackId == mono.Id && rows[0].Correlation > 0.99f && rows[0].Width < 0.01f);
Require(rows[1].TrackId == anti.Id && rows[1].Correlation < -0.99f && rows[1].Width == 1);
Require(rows[2].Balance < -0.3f && MathF.Abs(rows[0].LevelDb - (-9.136731f)) < 0.002f);
Console.WriteLine("call nota_engine_stereo_measures");
Require(engine.Mixer.RunMixUndoSelfTest());
Console.WriteLine("call nota_engine_mix_undo_selftest");

string Wave(string name, short left, short right)
{
    var path = Path.Combine(args[0], name);
    using var pcm = new BinaryWriter(File.Create(path));
    pcm.Write("RIFF"u8);
    pcm.Write(36 + 65536 * 4);
    pcm.Write("WAVEfmt "u8);
    pcm.Write(16);
    pcm.Write((ushort)1);
    pcm.Write((ushort)2);
    pcm.Write(48000);
    pcm.Write(192000);
    pcm.Write((ushort)4);
    pcm.Write((ushort)16);
    pcm.Write("data"u8);
    pcm.Write(65536 * 4);
    for (int frame = 0; frame < 65536; ++frame)
    {
        pcm.Write(left);
        pcm.Write(right);
    }
    return path;
}

static void Require(bool condition)
{
    if (!condition) throw new InvalidOperationException("Engine diagnostic measurement mismatch.");
}
