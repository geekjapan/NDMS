// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Require(bool condition, string operation = "Instrument Rack")
{
    if (!condition) throw new InvalidOperationException(operation + " check failed.");
}
static void Called(string name) => Console.WriteLine($"call {name}");

Require(args.Length == 1);
using var engine = new Engine();
var track = engine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
var rack = track.Rack;
Require(rack.ChainCount == 0);
Called("nota_engine_add_instrument_rack_track");
Require(rack.AddChain(0) == 0 && rack.ChainCount == 1);
Called("nota_rack_add_chain");
Called("nota_rack_chain_count");

rack.SetChainName(0, "試験チェーン");
Require(rack.GetChainName(0) == "試験チェーン");
Called("nota_rack_set_chain_name");
Called("nota_rack_chain_name");
rack.SetChainZone(0, 48, 59, 0, 127);
rack.GetChainZone(0, out var lo, out var hi, out var min, out var max);
Require((lo, hi, min, max) == (48, 59, 0, 127));
Called("nota_rack_set_chain_zone");
Called("nota_rack_chain_zone");

Require(rack.GetChainInstrumentKind(0) == 0 && rack.GetChainInstrumentName(0) == "Nota Synth");
Called("nota_rack_chain_instrument_kind");
Called("nota_rack_chain_instrument_name");
Require(rack.GetChainInstrumentParameterId(0, 0) == "wave");
Called("nota_rack_chain_instrument_param_id");
var init = rack.GetChainInstrumentState(0);
Require(init.Length == 80);
Called("nota_rack_chain_instrument_get_state");
rack.SetChainInstrumentParameter(0, 0, 0.75f);
Require(rack.GetChainInstrumentParameter(0, 0) == 0.75f);
Called("nota_rack_chain_instrument_param_set");
Called("nota_rack_chain_instrument_param_get");
Require(rack.SetChainInstrumentStateUndoable(0, init) && rack.GetChainInstrumentParameter(0, 0) == 0);
Called("nota_rack_chain_instrument_set_state_undoable");

var copy = rack.DuplicateChain(0);
Require(copy == 1);
rack.SetChainName(copy, "copy");
Require(rack.GetChainName(0) == "試験チェーン");
Called("nota_rack_duplicate_chain");
Require(rack.RemoveChain(copy) && rack.ChainCount == 1);
Called("nota_rack_remove_chain");
Require(rack.AddChainDevice(0, 4) == 0);
Called("nota_rack_add_chain_device");
Require(rack.AddMacroMapping(0, 0, 0, 0, -12f, 0) == 0);
Called("nota_rack_add_macro_mapping");
rack.SetMacro(0, 0.5f);
Require(rack.GetChainDeviceParameter(0, 0, 0) == -6f);
Called("nota_rack_macro_set");
Called("nota_rack_chain_device_param_get");

var clip = track.Clips.AddMidi(0.0, 1.0);
track.Clips.SetNotes(clip, [
    new MidiNote(59, 0.0, 0.04, 0.8f),
    new MidiNote(60, 0.1, 0.04, 0.8f),
]);
engine.SetOfflineRender(true, 48_000);
engine.Transport.Seek(0);
engine.Transport.Play();
var output = new float[8192];
engine.RenderOffline(output);
Require(output[..2400].Any(sample => sample != 0.0f) &&
    output[5000..].All(sample => sample == 0.0f));
engine.Transport.Stop();

var drums = engine.Tracks.AddInstrument(InstrumentKind.DrumRack).Rack;
Require(drums.ChainCount == 0);
Called("nota_engine_add_drum_rack_track");

void RackCalls(params string[] names)
{
    foreach (var name in names)
        Called("nota_rack_" + name);
}

Require(rack.GetChainInstrumentPluginId(0) == "" &&
    rack.GetChainInstrumentParameterCount(0) == 20 &&
    rack.GetChainInstrumentParameterName(0, 0) == "Wave" &&
    rack.GetChainInstrumentParameterDefault(0, 0) == 0, "parameter inspection");
RackCalls("chain_instrument_plugin_id", "chain_instrument_param_count",
    "chain_instrument_param_name", "chain_instrument_param_default");
rack.SetChainInstrumentParameter(0, 0, 0.25f);
Require(rack.RecordChainInstrumentStateUndo(0, init) &&
    rack.GetChainInstrumentParameter(0, 0) == 0.25f &&
    engine.History.Undo() && rack.GetChainInstrumentParameter(0, 0) == 0, "instrument state undo");
RackCalls("chain_instrument_record_state_undo");

rack.SetChainGain(0, 0.75f);
rack.SetChainPan(0, -0.25f);
rack.SetChainMute(0, true);
rack.SetChainSolo(0, true);
Require(rack.GetChainGain(0) == 0.75f && rack.GetChainPan(0) == -0.25f &&
    rack.IsChainMuted(0) && rack.IsChainSoloed(0), "chain mixer properties");
RackCalls("set_chain_gain", "chain_gain", "set_chain_pan", "chain_pan", "set_chain_mute",
    "chain_mute", "set_chain_solo", "chain_solo");
rack.Volume = 0.75f;
rack.Mono = true;
rack.Glide = 0.25f;
Require(rack.Volume == 0.75f && rack.Mono && rack.Glide == 0.25f, "instrument rack voice controls");
RackCalls("set_volume", "volume", "set_mono", "mono", "set_glide", "glide");

Require(rack.AddChainDevice(0, 1) == 1 && rack.GetChainDeviceCount(0) == 2 &&
    rack.GetChainDeviceBuiltinKind(0, 0) == 4 &&
    rack.GetChainDeviceName(0, 0) == "Nota Utility" &&
    rack.GetChainDeviceParameterCount(0, 0) == 18 &&
    rack.GetChainDeviceParameterName(0, 0, 0) == "Gain" &&
    rack.GetChainDeviceParameterMin(0, 0, 0) == -24 &&
    rack.GetChainDeviceParameterMax(0, 0, 0) == 24, "local Utility metadata");
RackCalls("chain_device_count", "chain_device_builtin_kind", "chain_device_name",
    "chain_device_param_count", "chain_device_param_name", "chain_device_param_min", "chain_device_param_max");
rack.SetChainDeviceParameter(0, 0, 0, -7);
rack.SetChainDeviceBypassed(0, 0, true);
Require(rack.GetChainDeviceParameter(0, 0, 0) == -7 && rack.IsChainDeviceBypassed(0, 0), "local Utility edit");
RackCalls("chain_device_param_set", "set_chain_device_bypassed", "chain_device_bypassed");
rack.SetMacroName(0, "音量");
Require(rack.GetMacroName(0) == "音量" && rack.GetMacro(0) == 0.5f, "named macro value");
RackCalls("set_macro_name", "macro_name", "macro_get");
Require(rack.SetMappingRange(0, -8, 0) && rack.SetMappingCurve(0, 1) &&
    rack.GetMappingCurve(0) == 1 && rack.GetChainDeviceParameter(0, 0, 0) == -6,
    "mapping curve updates gain");
RackCalls("set_mapping_range", "set_mapping_curve", "mapping_curve");
Require(rack.MoveChainDevice(0, 0, 1) && rack.GetChainDeviceBuiltinKind(0, 1) == 4 &&
    rack.MappingCount == 1 && rack.TryGetMapping(0, out var mapping) &&
    mapping == new RackMapping(0, 0, 1, 0, -8, 0), "mapping follows moved device");
RackCalls("move_chain_device", "mapping_count", "mapping_info");
Require(rack.RemoveMapping(0) && rack.MappingCount == 0, "remove mapping");
RackCalls("remove_mapping");
Require(rack.RemoveChainDevice(0, 1) && rack.GetChainDeviceCount(0) == 1, "remove child");
RackCalls("remove_chain_device");
Require(rack.SetChainInstrument(0, 2) && rack.GetChainInstrumentKind(0) == 2, "switch built-in instrument");
RackCalls("set_chain_instrument");

static void WriteImpulse(string path, short amplitude)
{
    using var wav = new BinaryWriter(File.Create(path));
    wav.Write("RIFF"u8);
    wav.Write(44);
    wav.Write("WAVEfmt "u8);
    wav.Write(16);
    wav.Write((short)1);
    wav.Write((short)1);
    wav.Write(48000);
    wav.Write(96000);
    wav.Write((short)2);
    wav.Write((short)16);
    wav.Write("data"u8);
    wav.Write(8);
    foreach (short sample in new short[] { amplitude, 0, -8192, 0 }) wav.Write(sample);
}

var path = Path.Combine(args[0], "試験インパルス.wav");
var replacement = Path.Combine(args[0], "試験インパルス交換.wav");
WriteImpulse(path, 16384);
WriteImpulse(replacement, 8192);
int pad = drums.AddSamplerChain(path, 36, true);
Require(pad == 0, "add sampler");
Require(drums.TryGetChainSamplerInfo(pad, out var sampler) &&
    sampler is { RootNote: 36, Loop: true, SampleId: > 0 }, "load sampler");
RackCalls("add_sampler_chain", "chain_sampler_info");
Require(drums.SetChainSamplerRoot(pad, 37) && drums.TryGetChainSamplerInfo(pad, out var tuned) &&
    tuned == new SamplerInfo(sampler.SampleId, 37, true), "update sampler root");
RackCalls("set_chain_sampler_root");
Require(drums.SetChainSamplerSample(pad, replacement, 38) && drums.TryGetChainSamplerInfo(pad, out var replaced) &&
    replaced is { RootNote: 38, Loop: false, SampleId: > 0 } && replaced.SampleId != sampler.SampleId, "swap sampler content");
RackCalls("set_chain_sampler_sample");
drums.SetChainTriggerNote(pad, 39);
drums.SetChainChoke(pad, 2);
drums.SetChainTune(pad, 12);
drums.SetChainDecay(pad, 0.625f);
drums.Swing = 0.375f;
drums.Humanize = 0.25f;
Require(drums.GetChainTriggerNote(pad) == 39 && drums.GetChainChoke(pad) == 2 &&
    drums.GetChainTune(pad) == 12 && drums.GetChainDecay(pad) == 0.625f &&
    drums.Swing == 0.375f && drums.Humanize == 0.25f, "drum controls");
RackCalls("set_chain_trigger_note", "chain_trigger_note", "set_chain_choke", "chain_choke",
    "set_chain_tune", "chain_tune", "set_chain_decay", "chain_decay", "set_swing", "swing",
    "set_humanize", "humanize");

Require(drums.GetChainMeter(0) == 0f && drums.GetChainMeter(-1) == 0f, "read idle drum meter");
RackCalls("chain_meter");

Require(drums.GetChainSamplerPlayPosition(0) == -1f && drums.GetChainSamplerPlayPosition(-1) == -1f,
    "read idle sampler position");
RackCalls("chain_sampler_play_position");
