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
