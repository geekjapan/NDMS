// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

using var engine = new Engine();
var source = engine.Tracks.AddInstrument(InstrumentKind.DrumRack);
var pad = source.Rack.AddChain(0);
var owner = engine.Tracks.AddAudio().Devices;
var destination = engine.Tracks.AddAudio();
var receiver = destination.Devices;
Require(pad >= 0 && owner.AddAudioEffectIndex(1) == 0);
owner.SetAudioEffectSidechainSource(0, source.Id);
Require(owner.CopyAudioEffect(0) && !owner.CopyAudioEffect(1));
Call("nota_track_copy_device");
Require(owner.DeviceClipboardHasSidechain);
Call("nota_device_clipboard_sidechain");
Require(receiver.PasteAudioEffect(-1) == 0 && receiver.GetAudioEffectSidechainSource(0) == source.Id);
Call("nota_track_paste_device");
Require(receiver.DuplicateAudioEffect(0) == 1);
Call("nota_track_duplicate_device");
Require(owner.WrapInRack(0) == 0);
Call("nota_track_wrap_device_in_rack");
Require(owner.DoesRackChainAcceptSidechain(0, 0, 0) && !owner.DoesRackChainAcceptSidechain(0, 1, 0));
Call("nota_rack_chain_accepts_sidechain");
var key = new NestedSidechainInfo(source.Id, true, -6f, 0.5f);
Require(owner.SetRackChainSidechain(0, 0, 0, key) == 0);
Call("nota_rack_chain_set_sidechain");
Require(owner.GetRackChainSidechain(0, 0, 0) == key);
Call("nota_rack_chain_sidechain");
Require(owner.GetRackChainSidechainPart(0, 0, 0, -2) == -1);
Call("nota_rack_chain_sidechain_part");
Require(owner.SetRackChainSidechainPart(0, 0, 0, pad) == 0 && owner.GetRackChainSidechainPart(0, 0, 0, -1) == pad);
Call("nota_rack_chain_set_sidechain_part");
Require(owner.SetRackChainSidechainKey(0, 0, 0, key, pad) == 0
    && owner.SetRackChainSidechainKey(0, 0, 0, key, pad + 1000) == -1);
Call("nota_rack_chain_set_sidechain_key");
Require(owner.UnwrapRack(0) == 1 && owner.GetAudioEffectSidechainSource(0) == source.Id);
Call("nota_track_unwrap_rack");

var instrument = engine.Tracks.AddInstrument(InstrumentKind.Synth).Devices;
var clone = engine.Tracks.AddEmptyInstrument().Devices;
Require(instrument.AddMidiEffect(0) == 0 && instrument.CopyMidiEffect(0));
Call("nota_track_copy_midi_effect");
Require(clone.PasteMidiEffect(-1) == 0);
Call("nota_track_paste_midi_effect");
Require(clone.DuplicateMidiEffect(0) == 1);
Call("nota_track_duplicate_midi_effect");
Require(instrument.CopyInstrument());
Call("nota_track_copy_instrument");
Require(clone.PasteInstrument() == 0 && clone.InstrumentKind == 0);
Call("nota_track_paste_instrument");
Require(instrument.AddAudioEffectIndex(4) == 0
    && instrument.GroupDevices(0, 1, false, 0, 1) == -3
    && instrument.GroupDevices(0, 1, true, 0, 1) == -1
    && instrument.InstrumentKind == 3);
Call("nota_track_group_devices");
var cc = new NestedCcDestination(-1, 0, 0, 0, 0.5f);
Require(instrument.SetRackChainMidiCcDestination(-1, 0, 0, cc));
Call("nota_rack_chain_midi_set_cc_dest");
Require(instrument.GetRackChainMidiCcDestination(-1, 0, 0) == cc
    && instrument.GetRackChainMidiCcDestination(-1, 0, 2) is null);
Call("nota_rack_chain_midi_cc_dest");
Require(instrument.UngroupRack(2, 0, out int dropped) == 3 && dropped == 0
    && instrument.GroupDevices(0, 1, true, 0, 1) == -1
    && instrument.GetRackChainMidiCcDestination(-1, 0, 0) == cc
    && instrument.UngroupRack(2, 0, out dropped) == 3);
Call("nota_track_ungroup_rack");
Require(instrument.CopyDevices([0], true, [0]) == 3);
Call("nota_track_copy_devices");
Require(instrument.DeviceClipboardKind == 4);
Call("nota_device_clipboard_kind");
Require(instrument.DeviceClipboardCount == 3);
Call("nota_device_clipboard_count");
Require(receiver.PasteDevices(-1, -1, out var skipped) == 1 && skipped == 2);
Call("nota_track_paste_devices");
Require(receiver.TransferDevice(0, 0, source, -1, false, out var flags) == 0
    && flags == 1 && source.Devices.GetAudioEffectSidechainSource(0) == -1);
var moveSource = engine.Tracks.AddInstrument(InstrumentKind.PhysicalSynth);
var moveTarget = engine.Tracks.AddEmptyInstrument();
var count = engine.Tracks.Count;
Require(moveSource.Devices.TransferDevice(2, 0, moveTarget, -1, false, out flags) == 0
    && flags == 4 && engine.Tracks.Count == count - 1 && moveTarget.Devices.InstrumentKind == 2);
Call("nota_track_transfer_device");

static void Call(string symbol) => Console.WriteLine("call " + symbol);
static void Require(bool check)
{
    if (!check) throw new InvalidOperationException("Device links ABI assertion failed");
}
