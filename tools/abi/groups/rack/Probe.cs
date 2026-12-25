// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Require(bool condition)
{
    if (!condition) throw new InvalidOperationException("Instrument Rack check failed.");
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
