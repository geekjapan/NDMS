// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

Require(args.Length == 1);
using var engine = new Engine();
var track = engine.Tracks.AddInstrument(InstrumentKind.WavetableSynth);
var frames = Enumerable.Range(0, 2048).Select(i => (float)Math.Sin(i * 2 * Math.PI / 2048)).ToArray();
Require(AuroraWavetable.FromFrames(frames, 1, "波形", 1, out var table) == AuroraWavetableResult.Ok && table is not null);
Call("nota_aurora_table_from_frames");
Require(table!.GetInfo().Frames == 1 && table.GetInfo().Name == "波形");
Call("nota_aurora_table_info");
Require(table.ReadFrames().SequenceEqual(frames));
Call("nota_aurora_table_frames");
Require(track.Aurora.SetTable(0, table, undoable: false));
Call("nota_track_aurora_set_table");
table.Dispose();
Require(track.Aurora.ReadTable(0).SequenceEqual(frames));
Call("nota_aurora_table_free");
Call("nota_track_aurora_table_read");
Require(track.Aurora.ReadTablePreview(0, 1, 2, 3).Length == 9);
Call("nota_track_aurora_table_preview");
Require(track.Aurora.GetState(true).Length > track.Aurora.GetState(false).Length + 8192);
Call("nota_track_aurora_state");
Require(track.Aurora.SetSource(0, false));
Require(track.Aurora.TryGetTableInfo(0, out var info) && info.Frames == 1 && !info.UseCustom);
Call("nota_track_aurora_set_source");
Require(track.Aurora.SetMissing(1, "missing"));
Require(track.Aurora.TryGetTableInfo(1, out info) && info.Missing && info.Name == "missing");
Call("nota_track_aurora_set_missing");
Require(track.Aurora.ClearTable(0));
Require(track.Aurora.TryGetTableInfo(0, out info) && !info.HasTable);
Call("nota_track_aurora_clear_table");
Call("nota_track_aurora_table_info");

var rhythm = engine.Tracks.AddInstrument(InstrumentKind.RhythmMachine).Rhythm;
Require(rhythm.GetVoiceDeviceCount(0) == 0);
Require(rhythm.AddVoiceDevice(0, 4) == 0 && rhythm.GetVoiceDeviceCount(0) == 1);
Call("nota_rhythm_add_voice_device");
Call("nota_rhythm_voice_device_count");
Require(rhythm.GetVoiceDeviceName(0, 0) == "Nota Utility");
Call("nota_rhythm_voice_device_name");
Require(rhythm.GetVoiceDeviceBuiltinKind(0, 0) == 4);
Call("nota_rhythm_voice_device_builtin_kind");
Require(rhythm.GetVoiceDeviceParameterCount(0, 0) > 0);
Call("nota_rhythm_voice_device_param_count");
Require(rhythm.GetVoiceDeviceParameterName(0, 0, 0).Length > 0);
Call("nota_rhythm_voice_device_param_name");
float low = rhythm.GetVoiceDeviceParameterMin(0, 0, 0);
float high = rhythm.GetVoiceDeviceParameterMax(0, 0, 0);
Require(low < high);
Call("nota_rhythm_voice_device_param_min");
Call("nota_rhythm_voice_device_param_max");
float value = low * 0.25f + high * 0.75f;
rhythm.SetVoiceDeviceParameter(0, 0, 0, value);
Require(MathF.Abs(rhythm.GetVoiceDeviceParameter(0, 0, 0) - value) < 1e-4f);
Call("nota_rhythm_voice_device_param_set");
Call("nota_rhythm_voice_device_param_get");
rhythm.SetVoiceDeviceBypassed(0, 0, true);
Require(rhythm.IsVoiceDeviceBypassed(0, 0));
Call("nota_rhythm_set_voice_device_bypassed");
Call("nota_rhythm_voice_device_bypassed");
Require(rhythm.RemoveVoiceDevice(0, 0) && rhythm.GetVoiceDeviceCount(0) == 0);
Call("nota_rhythm_remove_voice_device");
rhythm.KitName = "基準キット";
Require(rhythm.KitName == "基準キット");
Call("nota_rhythm_set_kit_name");
Call("nota_rhythm_kit_name");
rhythm.SetMacroName(0, "調整");
Require(rhythm.GetMacroName(0) == "調整");
Call("nota_rhythm_set_macro_name");
Call("nota_rhythm_macro_name");
Require(rhythm.MacroMappingCount == 0 && !rhythm.TryGetMacroMapping(0, out _, out _));
Call("nota_rhythm_macro_mapping_count");
Call("nota_rhythm_macro_mapping_info");

static void Require(bool success)
{
    if (!success)
        throw new InvalidOperationException("instrument ABI observation failed");
}

static void Call(string name) => Console.WriteLine($"call {name}");
