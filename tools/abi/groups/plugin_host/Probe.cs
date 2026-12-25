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

static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("Plugin host ABI check failed.");
}
static void Call(string name) => Console.WriteLine($"call {name}");
