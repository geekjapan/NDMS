// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

if (args.Length != 1) throw new ArgumentException("Expected a scratch data directory.");
string dir = args[0];
File.WriteAllText(Path.Combine(dir, "plugin-loading.txt"),
    "Synthetic.Managed.Plugin\nSynthétique 音\n");
File.WriteAllText(Path.Combine(dir, "plugins.xml"), """
    <KNOWNPLUGINS>
      <PLUGIN name="Synthétique 音" format="VST3" category="Test" manufacturer="Example"
        file="/synthetic/ManagedProbe.vst3" notaId="Synthetic.Managed.Plugin"/>
    </KNOWNPLUGINS>
    """);
Engine.SetDataDirectory(dir);
Call("nota_set_data_dir");
PluginHost.SetAutoloadScope(true);
try
{
    Check(PluginHost.TakeFrozenPluginNotice() == "Synthétique 音");
    Check(PluginHost.TakeFrozenPluginNotice() == "");
    Call("nota_pluginhost_frozen_notice");
    Check(PluginHost.Count == 1);
    Call("nota_pluginhost_plugin_count");
    int index = PluginHost.FindIndex("Synthetic.Managed.Plugin");
    Check(index == 0 && PluginHost.FindIndex("absent") == -1);
    Call("nota_pluginhost_index_of_id");
    Check(PluginHost.GetId(index) == "Synthetic.Managed.Plugin" && PluginHost.GetId(-1) is null);
    Call("nota_pluginhost_plugin_id");
    Check(PluginHost.GetDescription(index) == "Synthétique 音 | VST3 | fx | Example");
    Call("nota_pluginhost_plugin_desc");
    Check(PluginHost.GetEntry(index) is { Name: "Synthétique 音", Format: "VST3",
        Vendor: "Example", Category: "Test", IsInstrument: false });
    Call("nota_pluginhost_plugin_entry");
}
finally
{
    PluginHost.SetAutoloadScope(false);
}
Call("nota_pluginhost_autoload_scope");

Check(PluginHost.GetFormats().Any(format => format.Id == "AudioUnit"
    && format.DisplayName == "Audio Unit" && !format.IsFileBased));
Call("nota_pluginhost_format_count");
Call("nota_pluginhost_format_id");
Call("nota_pluginhost_format_display_name");
Call("nota_pluginhost_format_is_file_based");
Check(PluginHost.GetScanProgress() is null);
Call("nota_pluginhost_scan_progress");
Check(PluginHost.FailedScanCount == 0);
Call("nota_pluginhost_scan_failed_count");
Check(PluginHost.Pump() == 0);
Call("nota_pluginhost_pump");
PluginHost.PushEditorKey('z', true);
var keys = new int[1];
var down = new byte[1];
Check(PluginHost.DrainEditorKeys(keys, down) == 1 && keys[0] == 'Z' && down[0] == 1);
Check(PluginHost.DrainEditorKeys(keys, down) == 0);
Call("nota_editor_keys_push");
Call("nota_editor_keys_drain");

using var engine = new Engine();
var rhythm = engine.Tracks.AddInstrument(InstrumentKind.RhythmMachine);
Call("nota_engine_add_rhythm_track");
int bank = Enumerable.Range(0, rhythm.Devices.GetPluginParameterCount(-1))
    .Single(parameter => rhythm.Devices.GetPluginParameterId(-1, parameter) == "bank");
Check(rhythm.Devices.GetPluginParameterName(-1, bank) == "Perform Bank");
Check(rhythm.Devices.GetPluginParameterName(-1, -1) == "");
Call("nota_plugin_param_name");
Check(rhythm.Devices.GetPluginParameterText(-1, bank) == "A");
rhythm.Devices.SetPluginParameter(-1, bank, 0.67f);
Check(rhythm.Devices.GetPluginParameterText(-1, bank) == "C");
Call("nota_plugin_param_text");
Check(rhythm.Devices.GetPluginParameterSteps(-1, bank) == 4);
Call("nota_plugin_param_steps");
Check(rhythm.Devices.GetPluginParameterStepText(-1, bank, 3) == "D");
Check(rhythm.Devices.GetPluginParameterStepText(-1, bank, 4) == "");
Call("nota_plugin_param_step_text");
Check(rhythm.Devices.GetPluginLastTouchedParameter(-1) == -1);
Call("nota_plugin_last_touched_param");
rhythm.Devices.SetPluginSleepMode(-1, (int)PluginSleepMode.Never);
Call("nota_plugin_set_sleep_mode");
Check(rhythm.Devices.GetPluginSleepMode(-1) == (int)PluginSleepMode.Never);
Call("nota_plugin_sleep_mode");
Check(engine.ServicePluginLoads() == 0);
Call("nota_engine_plugin_loads_service");
Check(engine.WaitForPluginLoads(0) == 0);
Call("nota_engine_plugin_loads_wait");
Check(!rhythm.Devices.PerformPluginLoadAction(-1, 3));
Call("nota_device_plugin_load_action");
Check(!rhythm.Devices.IsPluginEditorOpen(-1));
Call("nota_plugin_editor_is_open");

static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("Plugin host ABI check failed.");
}
static void Call(string name) => Console.WriteLine($"call {name}");
