// SPDX-License-Identifier: AGPL-3.0-only
using Nota.Engine;

using var engine = new Engine();
var track = engine.Tracks.AddAudio();
var address = track.Devices.AddAudioEffectIndex(5);
Require(address >= 0);
var rack = track.Devices.EffectRackAt(address);
var chain = rack.AddChain();
Require(chain >= 0 && rack.ChainCount == chain + 1);
var empty = rack.AddChain(0);
Require(empty == chain + 1 && rack.GetChainInstrumentKind(chain) == -2 &&
        rack.GetChainInstrumentKind(empty) == -2 && rack.RemoveChain(empty),
        "Audio racks add empty chains regardless of the instrument argument");
Call("add_chain");
Call("chain_count");

rack.SetChainName(chain, "動作確認");
Require(rack.GetChainName(chain) == "動作確認");
Call("set_chain_name");
Call("chain_name");

var utility = rack.AddAudioEffect(chain, 4);
Require(utility == 0 && rack.GetChainDeviceBuiltinKind(chain, utility) == 4);
Call("add_chain_device");
Call("chain_device_builtin_kind");
rack.SetChainDeviceParameter(chain, utility, 0, -4f);
Require(rack.GetChainDeviceParameter(chain, utility, 0) == -4f);
Call("chain_device_param_set");
Call("chain_device_param_get");

var map = rack.AddMacroMapping(0, chain, utility, 0, -8f, 0f);
Require(map == 0 && rack.MappingCount == 1);
Call("add_macro_mapping");
Call("mapping_count");
rack.SetMacro(0, 0.25f);
Require(rack.GetMacro(0) == 0.25f && rack.GetChainDeviceParameter(chain, utility, 0) == -6f);
Call("macro_set");
Call("macro_get");

rack.Mode = 1;
rack.DryWet = 0.5f;
rack.Volume = 0.75f;
Require(rack.Mode == 1 && rack.DryWet == 0.5f && rack.Volume == 0.75f);
Call("set_mode");
Call("mode");
Call("set_drywet");
Call("drywet");
Call("set_volume");
Call("volume");

static void Call(string name) => Console.WriteLine("call nota_rackdev_" + name);
static void Require(bool value, string operation = "RackDev ABI")
{
    if (!value) throw new InvalidOperationException(operation + " assertion failed.");
}

static void Calls(params string[] names)
{
    foreach (var name in names)
        Call(name);
}

rack.SetChainGain(chain, 0.75f);
rack.SetChainPan(chain, -0.25f);
rack.SetChainMute(chain, true);
rack.SetChainSolo(chain, true);
rack.SetChainZone(chain, 32, 55);
rack.GetChainZone(chain, out var low, out var high);
Require(rack.GetChainGain(chain) == 0.75f && rack.GetChainPan(chain) == -0.25f &&
    rack.IsChainMuted(chain) && rack.IsChainSoloed(chain) && (low, high) == (32, 55), "chain editing");
Calls("set_chain_gain", "chain_gain", "set_chain_pan", "chain_pan", "set_chain_mute", "chain_mute",
    "set_chain_solo", "chain_solo", "set_chain_zone", "chain_zone");

rack.ChainSelect = 0.625f;
rack.SelectorFollows = true;
rack.PdcEnabled = false;
Require(rack.ChainSelect == 0.625f && rack.SelectorFollows && !rack.PdcEnabled, "selector and compensation");
Calls("set_chain_select", "chain_select", "set_sel_follow", "sel_follow", "set_pdc", "pdc");
Require(rack.Checkpoint(), "save chain selector");
rack.ChainSelect = 0.125f;
Require(rack.ChainSelect == 0.125f && engine.History.Undo() && rack.ChainSelect == 0.625f, "undo selector change");
Call("checkpoint");

Require(rack.GetChainDeviceCount(chain) == 1 && rack.GetChainDeviceName(chain, utility) == "Nota Utility" &&
    rack.GetChainDeviceParameterCount(chain, utility) == 18 &&
    rack.GetChainDeviceParameterName(chain, utility, 0) == "Gain" &&
    rack.GetChainDeviceParameterMin(chain, utility, 0) == -24 &&
    rack.GetChainDeviceParameterMax(chain, utility, 0) == 24, "Utility metadata");
Calls("chain_device_count", "chain_device_name", "chain_device_param_count", "chain_device_param_name",
    "chain_device_param_min", "chain_device_param_max");
rack.SetChainDeviceBypassed(chain, utility, true);
Require(rack.IsChainDeviceBypassed(chain, utility), "bypass Utility");
Calls("set_chain_device_bypassed", "chain_device_bypassed");
rack.SetMacroName(0, "幅");
Require(rack.GetMacroName(0) == "幅", "macro name");
Calls("set_macro_name", "macro_name");
Require(rack.SetMappingRange(map, -12, 4) && rack.SetMappingCurve(map, 1) &&
    rack.GetMappingCurve(map) == 1 && rack.TryGetMapping(map, out var mapping) &&
    mapping == new RackMapping(0, chain, utility, 0, -12, 4) &&
    rack.GetChainDeviceParameter(chain, utility, 0) == -11, "curved mapping");
Calls("set_mapping_range", "set_mapping_curve", "mapping_curve", "mapping_info");
Require(rack.RemoveMapping(map) && rack.MappingCount == 0, "remove mapping");
Call("remove_mapping");

int duplicate = rack.DuplicateChainDevice(chain, utility);
Require(duplicate == 1 && rack.GetChainDeviceCount(chain) == 2 && rack.IsChainDeviceBypassed(chain, duplicate), "duplicate Utility");
Call("chain_device_duplicate");
rack.SetChainDeviceBypassed(chain, duplicate, false);
Require(rack.MoveChainDevice(chain, duplicate, 0) && !rack.IsChainDeviceBypassed(chain, 0), "move Utility");
Call("move_chain_device");
Require(rack.RemoveChainDevice(chain, 0) && rack.GetChainDeviceCount(chain) == 1 &&
    rack.IsChainDeviceBypassed(chain, 0), "remove first child");
Call("remove_chain_device");

int eq = rack.AddAudioEffect(chain, 0);
Require(eq == 1 && rack.GetChainDeviceBuiltinKind(chain, eq) == 0, "add EQ");
var target = rack.GetChainDeviceTarget(chain, eq)?.AudioEffect;
Require(target is not null, "resolve nested EQ identity");
var annotation = new byte[37];
"NEQ1"u8.CopyTo(annotation);
annotation[4] = 1;
annotation[6] = (byte)'X';
Require(target!.TrySetState(annotation) && target.CaptureState().SequenceEqual(annotation), "round-trip EQ annotation");
Calls("chain_device_set_state", "chain_device_get_state");

var copiedChain = rack.DuplicateChain(chain);
Require(copiedChain == chain + 1 && rack.GetChainName(copiedChain) == "動作確認", "duplicate chain");
Call("duplicate_chain");
Require(rack.RemoveChain(copiedChain) && rack.ChainCount == chain + 1, "remove chain");
Call("remove_chain");

var instrumentTrack = engine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
var instruments = instrumentTrack.Devices.EffectRackAt(-1);
int leaf = instruments.AddChain(0);
Require(leaf >= 0 && instruments.GetChainInstrumentKind(leaf) == 0 &&
    instruments.GetChainInstrumentName(leaf) == "Nota Synth" &&
    instruments.GetChainInstrumentParameterCount(leaf) == 20 &&
    instruments.GetChainInstrumentParameterName(leaf, 0) == "Wave" &&
    instruments.GetChainInstrumentParameterId(leaf, 0) == "wave" &&
    instruments.GetChainInstrumentParameterDefault(leaf, 0) == 0 &&
    instruments.GetChainInstrumentPluginId(leaf) == "", "built-in child metadata");
Calls("chain_instrument_kind", "chain_instrument_name", "chain_instrument_param_count",
    "chain_instrument_param_name", "chain_instrument_param_id", "chain_instrument_param_default",
    "chain_instrument_plugin_id");
var initial = instruments.GetChainInstrumentState(leaf);
Require(initial.Length == 80, "instrument state size");
Call("chain_instrument_get_state");
instruments.SetChainInstrumentParameter(leaf, 0, 0.5f);
Require(instruments.GetChainInstrumentParameter(leaf, 0) == 0.5f, "set instrument parameter");
Calls("chain_instrument_param_set", "chain_instrument_param_get");
Require(instruments.RecordChainInstrumentStateUndo(leaf, initial) &&
    instruments.GetChainInstrumentParameter(leaf, 0) == 0.5f && engine.History.Undo() &&
    instruments.GetChainInstrumentParameter(leaf, 0) == 0, "record instrument state undo");
Call("chain_instrument_record_state_undo");
instruments.SetChainInstrumentParameter(leaf, 0, 0.75f);
Require(instruments.SetChainInstrumentStateUndoable(leaf, initial) &&
    instruments.GetChainInstrumentParameter(leaf, 0) == 0, "replace instrument state");
Call("chain_instrument_set_state_undoable");
Require(instruments.SetChainInstrument(leaf, 2) && instruments.GetChainInstrumentKind(leaf) == 2,
    "switch child instrument");
Call("set_chain_instrument");
Require(instrumentTrack.Rack.AddChainMidi(leaf, 4) == 0, "add child MIDI effect");
instrumentTrack.Rack.SetChainMidiParameter(leaf, 0, 1, 0.375f);
Require(instruments.DuplicateChainMidi(leaf, 0) == 1 &&
    instrumentTrack.Rack.GetChainMidiParameter(leaf, 1, 1) == 0.375f, "duplicate child MIDI effect");
Call("chain_midi_duplicate");

static void WriteImpulse(string path, short amplitude, int silence = 0)
{
    using var wav = new BinaryWriter(File.Create(path));
    wav.Write("RIFF"u8);
    wav.Write(44 + silence * 2);
    wav.Write("WAVEfmt "u8);
    wav.Write(16);
    wav.Write((short)1);
    wav.Write((short)1);
    wav.Write(48000);
    wav.Write(96000);
    wav.Write((short)2);
    wav.Write((short)16);
    wav.Write("data"u8);
    wav.Write(8 + silence * 2);
    foreach (short sample in new short[] { amplitude, 0, -8192, 0 }) wav.Write(sample);
    for (int i = 0; i < silence; i++) wav.Write((short)0);
}

var path = Path.Combine(args[0], "短いインパルス.wav");
var replacement = Path.Combine(args[0], "短いインパルス交換.wav");
WriteImpulse(path, 16384);
WriteImpulse(replacement, 8192);
var drums = engine.Tracks.AddInstrument(InstrumentKind.DrumRack).Devices.EffectRackAt(-1);
int pad = drums.AddSamplerChain(path, 52, true);
Require(pad == 0, "add drum sampler");
Require(drums.TryGetChainSamplerInfo(pad, out var sampler) &&
    sampler is { RootNote: 52, Loop: true, SampleId: > 0 }, "drum sampler metadata");
Calls("add_sampler_chain", "chain_sampler_info");
Require(drums.SetChainSamplerRoot(pad, 71) && drums.TryGetChainSamplerInfo(pad, out var root) &&
    root == new SamplerInfo(sampler.SampleId, 71, true), "change sample root");
Call("set_chain_sampler_root");
Require(drums.SetChainSamplerSample(pad, replacement, 64) && drums.TryGetChainSamplerInfo(pad, out var changed) &&
    changed is { RootNote: 64, Loop: false, SampleId: > 0 } && changed.SampleId != sampler.SampleId, "replace drum sample");
Call("set_chain_sampler_sample");
drums.SetChainTriggerNote(pad, 43);
drums.SetChainChoke(pad, 2);
drums.SetChainTune(pad, 7);
drums.SetChainDecay(pad, 0.625f);
drums.Swing = 0.375f;
drums.Humanize = 0.25f;
Require(drums.GetChainTriggerNote(pad) == 43 && drums.GetChainChoke(pad) == 2 &&
    drums.GetChainTune(pad) == 7 && drums.GetChainDecay(pad) == 0.625f &&
    drums.Swing == 0.375f && drums.Humanize == 0.25f, "drum controls");
Calls("set_chain_trigger_note", "chain_trigger_note", "set_chain_choke", "chain_choke",
    "set_chain_tune", "chain_tune", "set_chain_decay", "chain_decay", "set_swing", "swing",
    "set_humanize", "humanize");

var transferTrack = engine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
var transfer = transferTrack.Devices.EffectRackAt(-1);
int source = transfer.AddChain(0);
int destination = transfer.AddChain(0);
Require(source == 0 && destination == 1, "create transfer chains");
long chainId = transfer.GetChainId(source);
Require(chainId > 0 && transfer.GetChainId(destination) != chainId &&
    transfer.GetChainId(-1) == 0, "read chain identities");
Require(transfer.AddAudioEffect(source, 4) == 0, "add source Utility");
transfer.SetChainDeviceParameter(source, 0, 0, 3.25f);
Require(transfer.CopyChainDevice(source, 0) && !transfer.CopyChainDevice(source, 9), "copy audio child");
Require(transfer.PasteChainMidi(destination, 0) == -2 && transfer.PasteChainDevice(destination, 0) == 0 &&
    transfer.GetChainDeviceParameter(destination, 0, 0) == 3.25f, "paste audio child");
Calls("chain_device_copy", "chain_device_paste");
var originalAudio = transfer.GetChainDeviceTarget(source, 0);
Require(originalAudio is not null && transfer.MoveChainDeviceToChain(source, 0, source) == -1 &&
    transfer.MoveChainDeviceToChain(source, 0, destination) == 1 &&
    transfer.GetChainDeviceCount(source) == 0 && transfer.GetChainId(source) == chainId &&
    transfer.GetChainDeviceParameter(destination, 1, 0) == 3.25f, "move audio child");
Require(engine.History.Undo() && transfer.GetChainDeviceCount(source) == 1, "undo audio transfer");
Calls("chain_device_move_to", "chain_id");

Require(transferTrack.Rack.AddChainMidi(source, 4) == 0, "add source Velocity");
transferTrack.Rack.SetChainMidiParameter(source, 0, 1, 0.375f);
Require(transfer.CopyChainMidi(source, 0), "copy MIDI child");
Require(transfer.PasteChainDevice(destination, 0) == -2 && transfer.PasteChainMidi(destination, -1) == 0 &&
    transferTrack.Rack.GetChainMidiParameter(destination, 0, 1) == 0.375f, "paste MIDI child");
Require(transfer.MoveChainMidiToChain(source, 0, destination) == 1 &&
    transferTrack.Rack.GetChainMidiCount(source) == 0 &&
    transferTrack.Rack.GetChainMidiParameter(destination, 1, 1) == 0.375f, "move MIDI child");
Calls("chain_midi_copy", "chain_midi_paste", "chain_midi_move_to");

int topMidi = transferTrack.Devices.AddMidiEffect(4);
int topAudio = transferTrack.Devices.AddAudioEffectIndex(4);
Require(topMidi == 0 && topAudio == 0 &&
    transferTrack.Devices.CopyDevices([topMidi], true, [topAudio]) == 3, "copy mixed device selection");
Require(transfer.PasteChainDevices(source, 0, -1, out int skipped, out int firstMidi, out int firstAudio) == 2 &&
    skipped == 1 && firstMidi == 0 && firstAudio == 1 &&
    transferTrack.Rack.GetChainMidiCount(source) == 1 && transfer.GetChainDeviceCount(source) == 2,
    "paste supported devices from mixed selection");
Require(engine.History.Undo() && transferTrack.Rack.GetChainMidiCount(source) == 0 &&
    transfer.GetChainDeviceCount(source) == 1, "undo whole mixed paste");
Call("chain_paste_devices");

int mosaic = transfer.AddChain(17);
Require(mosaic == 2 && transfer.GetChainMosaicProgram(mosaic) == "" &&
    !transfer.SetChainMosaicProgram(-1, "mosaic 1\n"), "address Mosaic chain");
var mosaicPath = Path.Combine(args[0], "mosaic.wav");
WriteImpulse(mosaicPath, 12288);
// The isolated Windows fixture lives on a local drive. Mosaic stores its verbatim path.
if (OperatingSystem.IsWindows())
    mosaicPath = @"\\?\" + Path.GetFullPath(mosaicPath);
var mosaicProgram = $"mosaic 1\nfile {mosaicPath}\ngroup\nzone f=0 root=63\n";
Require(transfer.SetChainMosaicProgram(mosaic, mosaicProgram) &&
    transfer.GetChainMosaicProgram(mosaic) == mosaicProgram, "load nested Mosaic program");
Require(transfer.TryGetChainMosaicStatus(mosaic, out var status), "read Mosaic load status");
for (int tries = 0; status.State == 1 && tries < 200; tries++)
{
    Thread.Sleep(5);
    Require(transfer.TryGetChainMosaicStatus(mosaic, out status), "poll Mosaic load status");
}
Require(status is { State: 2, FilesDone: 1, FilesTotal: 1, Missing: 0, Zones: 1, Serial: > 0, RamBytes: > 0 } &&
    status.DiskDone == status.DiskTotal && status.DiskTotal == new FileInfo(mosaicPath).Length,
    "verify decoded Mosaic asset status");
long zoneId = transfer.GetChainMosaicZoneSampleId(mosaic, 0);
Require(zoneId > 0 && transfer.GetChainMosaicZoneSampleId(mosaic, 0) == zoneId &&
    transfer.GetChainMosaicZoneSampleId(mosaic, -1) == 0, "resolve Mosaic zone sample identity");
Require(engine.History.Undo() && transfer.GetChainMosaicProgram(mosaic) == "" &&
    transfer.TryGetChainMosaicStatus(mosaic, out status) && status.State == 0 &&
    transfer.GetChainMosaicZoneSampleId(mosaic, 0) == 0, "undo Mosaic load");
Calls("chain_mosaic_set_program", "chain_mosaic_program", "chain_mosaic_status", "chain_mosaic_zone_sample_id");

Require(rack.GetChainMeter(0) == 0f && rack.GetChainMeter(-1) == 0f,
    "read idle rack meter");
Require(rack.LiveSelector == 0.5f, "read initial live selector");


Require(drums.GetChainSamplerPlayPosition(pad) == -1f &&
    drums.GetChainSamplerPlayPosition(-1) == -1f, "read idle sampler position");

var ir = Path.Combine(args[0], "impulse-response.wav");
WriteImpulse(ir, 16384, silence: 12);
int chamber = rack.AddAudioEffect(0, 20);
Require(chamber >= 0 && !rack.LoadChainDeviceFile(-1, chamber, ir) &&
    rack.LoadChainDeviceFile(0, chamber, ir), "load Chamber impulse response");
var chamberEffect = rack.GetChainDeviceTarget(0, chamber)?.AudioEffect;
Require(chamberEffect is not null &&
    chamberEffect.CaptureState().AsSpan().StartsWith("CHMB"u8) &&
    rack.GetChainDeviceParameter(0, chamber, 6) == 1f, "read imported Chamber impulse response");
Require(rack.GetChainDeviceText(0, chamber, 2) == "impulse-response" &&
    rack.GetChainDeviceText(0, chamber, -1) == "", "read Chamber IR name");
var chamberWave = new float[16];
Require(rack.ReadChainDeviceLayerWave(0, chamber, 0, chamberWave, chamberWave.Length) == 16 &&
    chamberWave.Max() == 1f && chamberWave[15] == 0f, "read normalized Chamber waveform");
Calls("chain_device_load_file", "chain_device_text", "chain_device_layer_wave");

var readbackPath = Path.Combine(args[0], "readback.wav");
WriteImpulse(readbackPath, 16384, silence: 4092);
var liveTrack = engine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
var liveRack = liveTrack.Rack;
Require(liveRack.AddChain(0) == 0 && liveRack.AddSamplerChain(readbackPath, 60, false) == 1 &&
    liveRack.AddChain(14) == 2 && liveRack.AddChain(10) == 3,
    "prepare audible rack with Sampler, Pentad, and Grain");
var liveMidi = liveTrack.Devices.MidiRackAt(liveTrack.Devices.AddMidiEffect(6));
var liveAudio = liveTrack.Devices.EffectRackAt(liveTrack.Devices.AddAudioEffectIndex(5));
int compressor = liveAudio.AddAudioEffect(0, 1);
int pan = liveAudio.AddAudioEffect(0, 9);
Require(compressor == 0 && pan == 1, "add rack Compressor and Auto Pan");
liveAudio.SetChainDeviceParameter(0, pan, 1, 1f);
liveAudio.SetChainDeviceParameter(0, pan, 4, 0.5f);
liveAudio.SetChainDeviceParameter(0, compressor, 0, -54f);
liveAudio.ChainSelect = 0.625f;
Require(liveAudio.LiveSelector == 0.5f && liveRack.GetChainSamplerPlayPosition(1) == -1f &&
    liveRack.GetChainInstrumentVoiceCount(2) == 0 && liveRack.GetChainInstrumentVoiceCount(9) == -1,
    "read telemetry before rendering");
engine.SetOfflineRender(true, 48000);
engine.Midi.NoteOn(liveTrack, 60, 0.75f);
engine.RenderOffline(new float[128]);
Require(liveRack.GetChainMeter(0) > 0f && liveAudio.GetChainMeter(0) > 0f &&
    liveAudio.LiveSelector == 0.625f && liveMidi.GetChainActivity(0) > 0f, "observe offline DSP");
float position = liveRack.GetChainSamplerPlayPosition(1);
Require(position > 0f && position < 1f &&
    liveTrack.Devices.EffectRackAt(-1).GetChainSamplerPlayPosition(1) == position,
    "observe active Sampler position");
var liveInstrument = liveTrack.Devices.EffectRackAt(-1);
int voiceCount = liveRack.GetChainInstrumentVoiceCount(2);
var held = new[] { -2, -2 };
Require(voiceCount > 0 && liveInstrument.GetChainInstrumentVoiceCount(2) == voiceCount &&
    liveRack.ReadChainInstrumentHeldNotes(2, held) == 1 && held[0] == 60 && held[1] == -2 &&
    liveInstrument.ReadChainInstrumentHeldNotes(2, held) == 1, "observe Pentad voices and held note");
var compressorBlock = new float[128];
for (int i = 0; i < 32; i++)
    engine.RenderOffline(compressorBlock);
var envelope = new float[14];
Require(liveAudio.ReadChainDeviceScope(0, compressor, envelope, 13) == 0 &&
    liveAudio.ReadChainDeviceScope(0, compressor, envelope, envelope.Length) == envelope.Length &&
    envelope[0] > 0f && envelope[4] > 0f && envelope[8] == 48000f &&
    liveAudio.GetChainDeviceGainReduction(0, compressor) == envelope[4], "observe actual compression");
var panScope = new float[32];
Require(liveAudio.ReadChainDeviceScope(0, pan, panScope, 32) == 32 &&
    Math.Abs(panScope[5]) is > 0.001f and <= 1f && panScope[11] == 48000f &&
    Math.Abs(liveAudio.GetChainDeviceGainReduction(0, pan) -
        (0.5f + 0.5f * (panScope[4] - panScope[3]))) < 1e-6f,
    "observe actual panning");

float phaseBefore = panScope[6];
liveAudio.SendChainDeviceAction(0, pan, 99, 0, 0f);
engine.RenderOffline(compressorBlock);
Require(liveAudio.ReadChainDeviceScope(0, pan, panScope, 32) == 32 &&
    panScope[6] >= phaseBefore, "ignore an unsupported action");
liveAudio.SendChainDeviceAction(0, pan, 0, 0, 0f);
engine.RenderOffline(compressorBlock);
Require(liveAudio.ReadChainDeviceScope(0, pan, panScope, 32) == 32 &&
    panScope[6] < phaseBefore, "restart the Auto Pan LFO");
Call("chain_device_action");

var grainScope = new float[17];
int floats = liveRack.ReadChainInstrumentScope(3, grainScope);
var firstGrain = new float[5];
Require(floats >= 5 && floats == 2 + 3 * (int)grainScope[1] && grainScope[0] >= 1 &&
    float.IsFinite(grainScope[2]) && Math.Abs(grainScope[3]) <= 1f && grainScope[4] >= 0f &&
    liveInstrument.ReadChainInstrumentScope(3, firstGrain) == 5 && firstGrain[1] == 1 &&
    firstGrain[2] == grainScope[2], "observe live grain position, pan and envelope");
engine.Midi.NoteOff(liveTrack, 60);
Calls("chain_device_gain_reduction", "chain_device_scope");
Calls("chain_meter", "live_selector", "chain_sampler_play_position",
    "chain_instrument_voice_count", "chain_instrument_held_notes", "chain_instrument_scope");
foreach (var name in new [] { "nota_rack_chain_meter", "nota_midirack_chain_activity",
    "nota_rack_chain_sampler_play_position", "nota_rack_chain_instrument_voice_count",
    "nota_rack_chain_instrument_held_notes", "nota_rack_chain_instrument_scope" })
    Console.WriteLine("call " + name);

var observeInstrument = engine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
var instrumentMidi = observeInstrument.Rack;
Require(instrumentMidi.AddChain(0) == 0 && instrumentMidi.AddChainMidi(0, 4) == 0 &&
    instrumentMidi.AddChainMidi(0, 0) == 1, "prepare instrument MIDI observation");
instrumentMidi.SetChainMidiParameter(0, 1, 9, 1f);
var observeMidi = engine.Tracks.AddInstrument();
var effectMidi = observeMidi.Devices.MidiRackAt(observeMidi.Devices.AddMidiEffect(6));
Require(effectMidi.AddChainDevice(0, 4) == 0 && effectMidi.AddChainDevice(0, 0) == 1,
    "prepare MIDI rack observation");
effectMidi.SetChainDeviceParameter(0, 1, 9, 1f);
Require(instrumentMidi.GetChainMidiLastIn(0, 0) == -1 && effectMidi.GetChainDeviceLastIn(0, 0) == -1,
    "read idle Velocity observation");
engine.Midi.NoteOn(observeInstrument, 60, 0.75f);
engine.Midi.NoteOn(observeMidi, 63, 0.75f);
var previewBlock = new float[1024];
for (int i = 0; i < 36; i++)
    engine.RenderOffline(previewBlock);
Require(instrumentMidi.GetChainMidiLastIn(0, 0) == 95 && instrumentMidi.GetChainMidiLastOut(0, 0) > 0 &&
    effectMidi.GetChainDeviceLastIn(0, 0) == 95 && effectMidi.GetChainDeviceLastOut(0, 0) > 0,
    "observe transformed MIDI velocity");
float[] arpInstrument = new float[8], arpMidi = new float[8];
Require(instrumentMidi.ReadChainMidiScope(0, 1, arpInstrument) == 5 &&
    effectMidi.ReadChainDeviceScope(0, 1, arpMidi) == 5 &&
    arpInstrument[1] > 0 && arpInstrument[2] > 0 && arpInstrument[4] == 60 &&
    arpMidi[1] > 0 && arpMidi[2] > 0 && arpMidi[4] == 63, "read active arpeggiator scopes");
instrumentMidi.SendChainMidiCommand(0, 1, 1);
effectMidi.SendChainDeviceCommand(0, 1, 1);
engine.RenderOffline(new float[64]);
Require(instrumentMidi.ReadChainMidiScope(0, 1, arpInstrument) == 5 &&
    effectMidi.ReadChainDeviceScope(0, 1, arpMidi) == 5 &&
    arpInstrument[1] == 0 && arpInstrument[2] > 0 && arpMidi[1] == 0 && arpMidi[2] > 0,
    "restart arpeggiators without dropping held notes");
engine.Midi.NoteOff(observeInstrument, 60);
engine.Midi.NoteOff(observeMidi, 63);
foreach (var name in new [] {
    "nota_rack_chain_midi_last_in", "nota_rack_chain_midi_last_out", "nota_rack_chain_midi_scope",
    "nota_rack_chain_midi_command", "nota_midirack_chain_device_last_in",
    "nota_midirack_chain_device_last_out", "nota_midirack_chain_device_scope",
    "nota_midirack_chain_device_command",
})
    Console.WriteLine("call " + name);

using var audition = new Engine();
var auditionTrack = audition.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
var auditionRack = auditionTrack.Rack;
Require(auditionRack.AddSamplerChain(readbackPath, 60, false) == 0, "prepare editor Sampler audition");
audition.SetOfflineRender(true, 48000);
var auditionBlock = new float[128];
auditionRack.SendChainInstrumentAction(0, 1, 128, 0f);
audition.RenderOffline(auditionBlock);
Require(auditionRack.GetChainSamplerPlayPosition(0) == -1f, "ignore an invalid audition pitch");
auditionRack.SendChainInstrumentAction(0, 1, 60, 0f);
audition.RenderOffline(auditionBlock);
Require(auditionRack.GetChainSamplerPlayPosition(0) > 0f && auditionBlock.Any(sample => sample != 0f),
    "audition the Sampler without an incoming MIDI note");
for (int i = 0; i < 72; i++)
    audition.RenderOffline(auditionBlock);
Require(auditionRack.GetChainSamplerPlayPosition(0) == -1f, "let the audition finish");
var auditionEffectRack = auditionTrack.Devices.EffectRackAt(-1);
auditionEffectRack.SendChainInstrumentAction(0, 1, 62, 0f);
audition.RenderOffline(auditionBlock);
Require(auditionEffectRack.GetChainSamplerPlayPosition(0) > 0f, "audition the addressed rack instrument");
Console.WriteLine("call nota_rack_chain_instrument_action");
Call("chain_instrument_action");

using (var grainEngine = new Engine())
{
    string file = Path.Combine(args[0], "grain-managed.wav");
    const int frames = 16384;
    using (var wave = new BinaryWriter(File.Create(file)))
    {
        wave.Write("RIFF"u8);
        wave.Write(36 + frames * 2);
        wave.Write("WAVEfmt "u8);
        wave.Write(16);
        wave.Write((ushort)1);
        wave.Write((ushort)1);
        wave.Write(48000);
        wave.Write(96000);
        wave.Write((ushort)2);
        wave.Write((ushort)16);
        wave.Write("data"u8);
        wave.Write(frames * 2);
        for (int i = 0; i < frames; i++)
            wave.Write((short)8192);
    }

    var nestedTrack = grainEngine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
    Require(nestedTrack.Rack.AddChain(4) == 0, "create nested Drum Rack");
    var nestedRack = nestedTrack.Devices.EffectRackAt(-1).GetChainInstrumentTarget(0)?.Instrument?.DrumRack;
    Require(nestedRack is not null && nestedRack.AddChain(10) == 0 &&
        nestedRack.SetChainGrainSample(0, file, 33), "load Grain in the nested pad");
    Require(nestedRack!.TryGetChainGrainInfo(0, out var nestedGrain) && nestedGrain.RootNote == 33,
        "read the nested Grain source");

    var grainTrack = grainEngine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
    Require(grainTrack.Rack.AddChain(10) == 0 && grainTrack.Rack.AddChain(10) == 1,
        "create two Grain leaves");
    var grainRack = grainTrack.Devices.EffectRackAt(-1);
    long identity = grainRack.GetChainId(1);
    Require(grainRack.TryGetChainGrainInfo(1, out var before) && before.SampleId > 0 && before.RootNote == 60 &&
        grainEngine.Audio.TryGetSampleInfo(before.SampleId, out var defaultAudio) && defaultAudio.Channels == 1 &&
        defaultAudio.Frames > 0, "read Grain default PCM");
    Require(!grainRack.SetChainGrainSample(2, file, 60) && grainRack.SetChainGrainSample(1, file, -20),
        "author sample for the addressed leaf");
    Require(grainRack.TryGetChainGrainInfo(1, out var first) && first.RootNote == 0 && first.SampleId != before.SampleId,
        "assign the initial decoded sample and clamp root");
    var originalTarget = grainRack.GetChainInstrumentTarget(1)!;
    var grainReplacement = originalTarget.Instrument!.ReplaceGrainSample(file, 190);
    Require(grainReplacement is not null && !originalTarget.IsAvailable && grainReplacement.Target.IsAvailable,
        "replace editor identity when loading the same file again");
    Require(grainRack.TryGetChainGrainInfo(1, out var loaded) && loaded.RootNote == 127 &&
        loaded.SampleId != first.SampleId && grainRack.GetChainId(1) == identity &&
        grainEngine.Audio.TryGetSampleInfo(loaded.SampleId, out var metadata) &&
        metadata.Frames == frames && metadata.Channels == 1 && metadata.SampleRate == 48000,
        "replace PCM independently of the rack chain identity");
    File.Delete(file);
    var pcm = grainEngine.Audio.ReadSample(loaded.SampleId);
    Require(grainEngine.Audio.ReadSample(nestedGrain.SampleId).Length == frames, "retain the nested sample");
    Require(pcm.Length == frames && pcm.All(sample => sample == 0.25f) &&
        !grainRack.SetChainGrainSample(1, file, 65), "retain decoded PCM after source removal");

    Require(grainEngine.History.Undo() && grainRack.TryGetChainGrainInfo(1, out var undone) &&
        undone.SampleId == first.SampleId && undone.RootNote == 0 && originalTarget.IsAvailable, "restore the exact prior source");
    Require(grainEngine.History.Redo() && grainRack.TryGetChainGrainInfo(1, out var redone) &&
        redone.SampleId == loaded.SampleId && redone.RootNote == 127, "reapply the exact retained source");
    Require(grainRack.DuplicateChain(1) == 2 && grainRack.TryGetChainGrainInfo(2, out var grainDuplicate) &&
        grainDuplicate.SampleId != loaded.SampleId && grainDuplicate.RootNote == 60, "duplicate with native default source");
    Require(grainRack.TryGetChainGrainInfo(2, out grainDuplicate) && grainRack.RemoveChain(2) &&
        !grainEngine.Audio.TryGetSampleInfo(grainDuplicate.SampleId, out _), "remove the duplicate from the sample registry");
    Require(grainRack.RemoveChain(0) && grainRack.TryGetChainGrainInfo(0, out var shifted) &&
        shifted.SampleId == loaded.SampleId && grainRack.GetChainId(0) == identity,
        "preserve source through a chain index change");

    grainEngine.SetOfflineRender(true, 48000);
    grainRack.SetChainInstrumentParameter(0, 22, 0f);
    grainEngine.Midi.NoteOn(grainTrack, 60, 1f);
    var block = new float[1024];
    float sum = 0f;
    for (var i = 0; i < 8; i++)
    {
        grainEngine.RenderOffline(block);
        sum += block.Sum();
    }
    Require(sum > 1f, "render the retained source from the active rack");
    Calls("chain_grain_set_sample", "chain_grain_info");
}

Require(EffectRack.RunRackDeviceSelfTest(engine), "run the native audio rack diagnostic");
Require(EffectRack.RunDrumRackSelfTest(engine), "run the native drum rack diagnostic");
Console.WriteLine("call nota_engine_rack_device_selftest");
Console.WriteLine("call nota_engine_drum_rack_selftest");
