// SPDX-License-Identifier: AGPL-3.0-only
using Nota.Engine;

using var engine = new Engine();
var track = engine.Tracks.AddAudio();
var address = track.Devices.AddAudioEffectIndex(5);
Require(address >= 0);
var rack = track.Devices.EffectRackAt(address);
var chain = rack.AddChain();
Require(chain >= 0 && rack.ChainCount == chain + 1);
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
static void Require(bool value)
{
    if (!value) throw new InvalidOperationException("RackDev ABI assertion failed.");
}
