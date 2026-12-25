// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Require(bool condition)
{
    if (!condition) throw new InvalidOperationException("Custom or preset binding check failed.");
}
static void Called(string name) => Console.WriteLine($"call {name}");

Require(args.Length == 1);
var fixtures = Path.Combine(args[0], "..", "c-work");
byte[] bytes = File.ReadAllBytes(Path.Combine(fixtures, "scope_gain.ncdp"));
using var engine = new Engine();
var custom = engine.CustomDevices;
Require(custom.IntrinsicsJson().Contains("\"scope\"", StringComparison.Ordinal));
Called("nota_engine_custom_intrinsics_json");
Require(custom.CheckProgram(bytes.AsSpan(0, 5))?.Code == 1);
Require(custom.CheckProgram(bytes) is null);
Called("nota_engine_custom_program_load");
Called("nota_engine_custom_program_free");

var track = engine.Tracks.AddAudio();
int index = track.Devices.AddAudioEffectIndex(28);
Require(index == 0);
Require(custom.SetProgram(track.Id, index, bytes) is null);
Called("nota_engine_custom_set");
Require(custom.GetFingerprint(track.Id, index) == string.Concat(Enumerable.Repeat("07", 32)));
Called("nota_engine_custom_fingerprint");
Require(custom.GetParamDisplay(track.Id, index, 0) == 2.0);
Called("nota_engine_custom_param_display");
Require(custom.GetFault(track.Id, index).State == CustomFaultState.Untrusted);
Require(track.Clips.AddAudio(Path.Combine(fixtures, "合成.wav"), 0) >= 0);
engine.SetOfflineRender(true, 48_000);
engine.Transport.Play();
var dry = new float[256];
engine.RenderOffline(dry, 48_000);
custom.SetTrusted(track.Id, index, true);
engine.Transport.Seek(0);
var wet = new float[256];
engine.RenderOffline(wet, 48_000);
Require(wet.Zip(dry, (a, b) => Math.Abs(a - 2 * b) < 1e-6f).All(ok => ok) && wet.Any(v => v != 0));
Called("nota_engine_custom_set_trusted");
Require(custom.GetFault(track.Id, index).State == CustomFaultState.Running);
Called("nota_engine_custom_fault");
Require(custom.GetLoad(track.Id, index) >= 0);
Called("nota_engine_custom_load");
var scope = new float[16];
Require(custom.ReadTap(track.Id, index, 0, scope) == scope.Length && scope.Any(v => v > 0));
Called("nota_engine_custom_tap_read");
custom.ClearFault(track.Id, index);
engine.Transport.Seek(0);
engine.RenderOffline(wet, 48_000);
Require(custom.GetFault(track.Id, index).State == CustomFaultState.Running);
Called("nota_engine_custom_clear_fault");
engine.Transport.Stop();

var instrument = engine.Tracks.AddInstrument(InstrumentKind.Synth);
Require(instrument.Devices.TrySetBuiltinInstrument(20));
string fingerprint = string.Concat(Enumerable.Repeat("11", 32));
Require(custom.SetSample(instrument.Id, -1, 2, [0.125f, -0.125f], 1, 48_000, fingerprint));
Require(custom.GetSampleFingerprint(instrument.Id, -1, 2) == fingerprint &&
        custom.GetSampleFingerprint(instrument.Id, -1, 2, loaded: true) == fingerprint);
Called("nota_engine_custom_buffer_set");
Called("nota_engine_custom_buffer_fingerprint");

int delay = track.Devices.AddAudioEffectIndex(3);
Require(delay >= 0);
int tag = track.Devices.SetPresetTag(PresetSurfaceKind.Effect, delay, "user:delay", "音色");
Require(tag > 0 && track.Devices.GetPresetTag(PresetSurfaceKind.Effect, delay) == tag);
Called("nota_track_device_set_preset_tag");
Called("nota_track_device_preset_tag");
var preset = track.Devices.GetPresetTagInfo(tag);
Require(preset is { Id: "user:delay", Name: "音色" } && preset.Loaded.Length > 6);
Called("nota_preset_tag_info");
Require(track.Devices.IsPresetModified(PresetSurfaceKind.Effect, delay) == 0);
track.Devices.SetAudioEffectParameter(delay, 6, preset!.Loaded[6] < 0.5f ? 0.9f : 0);
Require(track.Devices.IsPresetModified(PresetSurfaceKind.Effect, delay) == 1);
Called("nota_track_device_preset_modified");
Require(DeviceChain.RunPresetTagSelfTest(engine));
Called("nota_engine_preset_tag_selftest");
Require(CustomDevices.SelfTest().Failures == 0);
Called("nota_engine_custom_self_test");
