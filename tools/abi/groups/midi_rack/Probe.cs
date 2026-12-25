// SPDX-License-Identifier: AGPL-3.0-only
using Nota.Engine;

static void Require(bool condition, string operation)
{
    if (!condition)
        throw new InvalidOperationException(operation);
}

static void Called(string name) => Console.WriteLine($"call {name}");

Require(args.Length == 1, "scratch directory");
using var engine = new Engine();
var track = engine.Tracks.AddInstrument();
var devices = track.Devices;
int slot = devices.AddMidiEffect(6);
Require(slot >= 0, "create MIDI rack");
var rack = devices.MidiRackAt(slot);
Require(rack.ChainCount == 1, "default chain");
Called("nota_midirack_chain_count");

int chain = rack.AddChain();
Require(chain == 1, "add chain");
Called("nota_midirack_add_chain");
rack.SetChainName(chain, "高音");
Require(rack.GetChainName(chain) == "高音", "UTF-8 chain name");
Called("nota_midirack_set_chain_name");
Called("nota_midirack_chain_name");
rack.SetChainZone(chain, 72, 96, 32, 127);
rack.GetChainZone(chain, out int low, out int high, out int soft, out int hard);
Require((low, high, soft, hard) == (72, 96, 32, 127), "managed four-output zone");
Called("nota_midirack_set_chain_zone");
Called("nota_midirack_chain_zone");

int device = rack.AddChainDevice(chain, 4);
Require(device == 0 && rack.GetChainDeviceKind(chain, device) == 4, "Velocity child");
Called("nota_midirack_chain_device_add");
Called("nota_midirack_chain_device_kind");
Require(rack.AddMacroMapping(2, chain, device, 1, 0.2f, 0.6f) == 0, "map Fixed");
Called("nota_midirack_add_macro_mapping");
rack.SetMacro(2, 0.5f);
Require(Math.Abs(rack.GetChainDeviceParameter(chain, device, 1) - 0.4f) < 1e-6f,
    "mapping updates the selected child");
Called("nota_midirack_macro_set");
Called("nota_midirack_chain_device_param_get");

byte[] saved = devices.GetMidiEffectState(slot);
Require(saved.Length > 8 && saved[0] == (byte)'N', "NRK1 state");
int loaded = devices.AddMidiEffect(6);
Require(loaded > slot, "load target rack");
devices.SetMidiEffectParameter(loaded, 2, 0.1f);
Require(devices.SetMidiEffectState(loaded, saved, false), "restore during load");
var recovered = devices.MidiRackAt(loaded);
Require(recovered.GetChainName(chain) == "高音" && recovered.MappingCount == 1, "restored metadata");
Require(Math.Abs(recovered.GetMacro(2) - 0.5f) < 1e-6f, "restored macro supersedes positional default");
Called("nota_midirack_mapping_count");
Called("nota_midirack_macro_get");

void MidiCalls(params string[] names)
{
    foreach (string name in names)
        Called("nota_midirack_" + name);
}

rack.SetChainSelect(chain, 64, 127);
rack.GetChainSelectRange(chain, out var selectLow, out var selectHigh);
Require((selectLow, selectHigh) == (64, 127), "selector range");
MidiCalls("set_chain_select", "chain_select_range");
rack.SetChainTranspose(chain, -100);
rack.SetChainVelocityScale(chain, 0.75f);
rack.SetChainMute(chain, true);
rack.SetChainSolo(chain, true);
Require(rack.GetChainTranspose(chain) == -48 && rack.GetChainVelocityScale(chain) == 0.75f &&
    rack.IsChainMuted(chain) && rack.IsChainSoloed(chain), "chain controls and transpose clamp");
MidiCalls("set_chain_transpose", "chain_transpose", "set_chain_vel_scale", "chain_vel_scale",
    "set_chain_mute", "chain_mute", "set_chain_solo", "chain_solo");
rack.Mode = 2;
rack.Mode = 1;
rack.Selector = 0.625f;
rack.Merge = false;
rack.Thru = false;
Require(rack.Mode == 2 && rack.Selector == 0.625f && !rack.Merge && !rack.Thru, "rack controls");
MidiCalls("set_mode", "mode", "set_selector", "selector", "set_merge", "merge", "set_thru", "thru");

Require(rack.GetChainDeviceCount(chain) == 1 &&
    rack.GetChainDeviceName(chain, device) == "Nota Velocity" &&
    rack.GetChainDeviceParameterCount(chain, device) == 9 &&
    rack.GetChainDeviceParameterName(chain, device, 1) == "Fixed" &&
    rack.GetChainDeviceParameterMin(chain, device, 1) == 0 &&
    rack.GetChainDeviceParameterMax(chain, device, 1) == 1, "child metadata");
MidiCalls("chain_device_count", "chain_device_name", "chain_device_param_count",
    "chain_device_param_name", "chain_device_param_min", "chain_device_param_max");
rack.SetChainDeviceParameter(chain, device, 1, 0.45f);
rack.SetChainDeviceBypassed(chain, device, true);
Require(rack.GetChainDeviceParameter(chain, device, 1) == 0.45f &&
    rack.IsChainDeviceBypassed(chain, device), "child editing");
MidiCalls("chain_device_param_set", "chain_device_set_bypassed", "chain_device_bypassed");
rack.SetMacroName(2, "強さ");
Require(rack.GetMacroName(2) == "強さ", "macro name");
MidiCalls("set_macro_name", "macro_name");
Require(rack.SetMappingCurve(0, 1) && rack.SetMappingRange(0, 0.25f, 0.75f) &&
    rack.GetChainDeviceParameter(chain, device, 1) == 0.375f, "curved macro");
MidiCalls("set_mapping_curve", "set_mapping_range");
Require(rack.AddChainDevice(chain, 2) == 1 && rack.MoveChainDevice(chain, device, 1) &&
    rack.GetChainDeviceKind(chain, 1) == 4, "move child and mapping address");
MidiCalls("chain_device_move");
Require(rack.GetMappingInfo(0, out var macro, out var mappedChain, out var mappedDevice,
    out var parameter, out var minimum, out var maximum, out var curve) != 0 &&
    (macro, mappedChain, mappedDevice, parameter, minimum, maximum, curve) ==
    (2, chain, 1, 1, 0.25f, 0.75f, 1), "mapping address follows move");
MidiCalls("mapping_info");
var duplicate = rack.DuplicateChain(chain);
Require(duplicate == 2 && rack.MappingCount == 2, "duplicate chain with mapping");
MidiCalls("duplicate_chain");
Require(rack.RemoveChainDevice(duplicate, 1) && rack.GetChainDeviceCount(duplicate) == 1 &&
    rack.MappingCount == 1, "remove child and its mapping");
MidiCalls("chain_device_remove");
Require(rack.RemoveMapping(0) && rack.MappingCount == 0, "remove mapping");
MidiCalls("remove_mapping");
Require(rack.RemoveChain(duplicate) && rack.ChainCount == 2, "remove chain");
MidiCalls("remove_chain");
Require(rack.Checkpoint(), "checkpoint");
rack.Selector = 0.125f;
Require(rack.Selector == 0.125f && engine.History.Undo() && rack.Selector == 0.625f, "checkpoint restores selector");
MidiCalls("checkpoint");

var ins = engine.Tracks.AddInstrument(InstrumentKind.InstrumentRack).Rack;
int leaf = ins.AddChain(0);
Require(leaf >= 0 && ins.AddChainMidi(leaf, 4) == 0 && ins.AddChainMidi(leaf, 2) == 1 &&
    ins.GetChainMidiCount(leaf) == 2 && ins.GetChainMidiKind(leaf, 0) == 4, "instrument rack MIDI children");
void ChainCalls(params string[] names)
{
    foreach (string name in names)
        Called("nota_rack_chain_midi_" + name);
}
ChainCalls("add", "count", "kind");
Require(ins.GetChainMidiName(leaf, 0) == "Nota Velocity" &&
    ins.GetChainMidiParameterCount(leaf, 0) == 9 &&
    ins.GetChainMidiParameterName(leaf, 0, 1) == "Fixed" &&
    ins.GetChainMidiParameterMin(leaf, 0, 1) == 0 &&
    ins.GetChainMidiParameterMax(leaf, 0, 1) == 1, "instrument rack MIDI child metadata");
ChainCalls("name", "param_count", "param_name", "param_min", "param_max");
ins.SetChainMidiParameter(leaf, 0, 1, 0.375f);
ins.SetChainMidiBypassed(leaf, 0, true);
Require(ins.GetChainMidiParameter(leaf, 0, 1) == 0.375f &&
    ins.IsChainMidiBypassed(leaf, 0), "instrument rack MIDI child controls");
ChainCalls("param_set", "param_get", "set_bypassed", "bypassed");
Require(ins.MoveChainMidi(leaf, 0, 1) && ins.GetChainMidiKind(leaf, 1) == 4, "instrument rack MIDI move");
Require(ins.RemoveChainMidi(leaf, 1) && ins.GetChainMidiCount(leaf) == 1, "instrument rack MIDI remove");
ChainCalls("move", "remove");

Require(recovered.GetChainActivity(0) == 0f && recovered.GetChainActivity(-1) == 0f,
    "read idle MIDI rack activity");
MidiCalls("chain_activity");
