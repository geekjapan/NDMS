// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

Require(args.Length == 1);
string path = Path.Combine(args[0], "mix.wav");
using (var wave = new BinaryWriter(File.Create(path)))
{
    wave.Write("RIFF"u8);
    wave.Write(36 + 4096 * 4);
    wave.Write("WAVEfmt "u8);
    wave.Write(16);
    wave.Write((ushort)1);
    wave.Write((ushort)2);
    wave.Write(48000);
    wave.Write(48000 * 4);
    wave.Write((ushort)4);
    wave.Write((ushort)16);
    wave.Write("data"u8);
    wave.Write(4096 * 4);
    for (int frame = 0; frame < 4096; ++frame)
    {
        wave.Write((short)16384);
        wave.Write((short)4096);
    }
}

using var engine = new Engine();
var mixer = engine.Mixer;
mixer.SetPanLaw(PanLaw.Stereo, checkpoint: false);
Require(mixer.PanLaw == PanLaw.Stereo && !engine.History.CanUndo);
Call("nota_engine_set_pan_law");
Call("nota_engine_pan_law");
mixer.SetCueVolume(0.75f);
Require(mixer.CueVolume == 0.75f);
Call("nota_engine_set_cue_volume");
Call("nota_engine_cue_volume");
mixer.SetMasterPan(-2f);
Require(mixer.MasterPan == -1f);
mixer.SetMasterPan(0f);
Call("nota_engine_set_master_pan");
Call("nota_engine_master_pan");
mixer.SetMasterVolume(0.5f);
Require(mixer.MasterVolume == 0.5f);
Call("nota_engine_set_master_volume");
Call("nota_engine_master_volume");
var track = engine.Tracks.AddAudio();
Require(track.Clips.AddAudio(path, 0) == 0);
track.SetCue(true);
engine.SetOfflineRender(true, 48000);
engine.Transport.Play();
float[] output = new float[1024];
float[] cueOutput = new float[1024];
engine.Diagnostics.RenderDeviceBlock(output, cueOutput, 512);
engine.Diagnostics.RenderDeviceBlock(output, cueOutput, 512);
Require(mixer.TryReadTrackMeter(track.Id, out var meter) && meter.PeakLeft > meter.PeakRight);
Require(!mixer.TryReadTrackMeter(-1, out _));
Call("nota_engine_track_meter");
Span<TrackMeter> entries = stackalloc TrackMeter[1];
Require(mixer.ReadTrackMeters(entries) == 1 && entries[0].TrackId == track.Id && entries[0].Meter == meter);
Call("nota_engine_read_track_meters");
var master = mixer.ReadMasterMeter();
Require(Near(master.PeakLeft, meter.PeakLeft * 0.5f) && Near(master.RmsLeft, output[0]));
Call("nota_engine_master_meter");
var cue = mixer.ReadCueMeter();
Require(Near(cue.PeakLeft, 0.375f) && Near(cue.RmsRight, 0.09375f));
Call("nota_engine_cue_meter");
Require(mixer.RunMasterAutomationSelfTest() == 0 && engine.Tracks.Count == 1);
Call("nota_engine_master_automation_selftest");

static bool Near(float a, float b) => Math.Abs(a - b) < 1e-5f;
static void Call(string export) => Console.WriteLine($"call {export}");
static void Require(bool condition)
{
    if (!condition)
        throw new InvalidOperationException("Nota.Engine Mixer ABI assertion failed.");
}
