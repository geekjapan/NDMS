// SPDX-License-Identifier: AGPL-3.0-only

using System.Diagnostics;
using Nota.Engine;

var path = Path.Combine(args[0], "無音プレビュー.wav");
using (var file = new BinaryWriter(File.Create(path)))
{
    file.Write("RIFF"u8);
    file.Write(96036);
    file.Write("WAVEfmt "u8);
    file.Write(16);
    file.Write((ushort)1);
    file.Write((ushort)1);
    file.Write(48000);
    file.Write(96000);
    file.Write((ushort)2);
    file.Write((ushort)16);
    file.Write("data"u8);
    file.Write(96000);
    file.Write(new byte[96000]);
}

using var engine = new Engine();
Require(!engine.Audio.IsRunning && engine.Audio.SampleRate == 0);
Require(engine.Diagnostics.CpuLoad == 0);

engine.Diagnostics.SetTestTone(false);
Call("nota_engine_set_test_tone");
engine.Diagnostics.SetTestToneFrequency(880);
Call("nota_engine_set_frequency");

engine.Preview.PlayFile(path);
Require(engine.Preview.IsPlaying && engine.Preview.PositionSeconds == 0);
Call("nota_engine_preview_file");
engine.Preview.PlayFile(path, 0.25);
Require(engine.Preview.PositionSeconds == 0.25);
engine.Preview.SetLoop(true);
Call("nota_engine_set_preview_loop");
engine.Preview.SetGain(0.5f);
Call("nota_engine_set_preview_gain");
Require(engine.Preview.RunSelfTest() && engine.Preview.PositionSeconds == 0.25);
Call("nota_engine_preview_selftest");

Require(engine.Diagnostics.RunGraphRetireSelfTest());
Call("nota_engine_graph_retire_selftest");

int xruns = engine.Diagnostics.XrunCount;
Require(engine.Diagnostics.RunXrunSelfTest());
Require(engine.Diagnostics.XrunCount == xruns + 1);
Call("nota_engine_xrun_selftest");
Call("nota_engine_xrun_count");

engine.Audio.Start();
Require(engine.Audio.IsRunning && engine.Audio.SampleRate > 0);
var elapsed = Stopwatch.StartNew();
while (engine.Preview.PositionSeconds <= 0.25 && elapsed.ElapsedMilliseconds < 1000)
    Thread.Sleep(5);
Require(engine.Preview.IsPlaying && engine.Preview.PositionSeconds > 0.25);
Require(engine.Diagnostics.CpuLoad is > 0 and <= 1);
Call("nota_engine_cpu_load");
Call("nota_engine_preview_file_at");
Call("nota_engine_preview_position");
Call("nota_engine_preview_active");
Call("nota_engine_start");

engine.Preview.Stop();
Require(!engine.Preview.IsPlaying);
Call("nota_engine_stop_preview");
engine.Audio.Stop();
Require(!engine.Audio.IsRunning && engine.Audio.SampleRate == 0);
Require(engine.Diagnostics.CpuLoad == 0);
Call("nota_engine_is_running");
Call("nota_engine_sample_rate");
Call("nota_engine_stop");

static void Require(bool success)
{
    if (!success)
        throw new InvalidOperationException("Runtime ABI assertion failed.");
}

static void Call(string name) => Console.WriteLine($"call {name}");
