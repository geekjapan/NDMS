// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

Engine.SetDataDirectory(args[0]);
using var engine = new Engine();
Check(engine.Automation.RunPluginAutomationSelfTest());
Call("nota_engine_plugin_automation_selftest");
PluginHost.SetEditorTypingKeys(['a', 0xF700]);
PluginHost.PushEditorKey('a', true);
PluginHost.SetEditorTypingKeys([]);
PluginHost.PushEditorKey('a', false);
var keys = new int[2];
var down = new byte[2];
Check(PluginHost.DrainEditorKeys(keys, down) == 2 &&
    keys[0] == 'A' && keys[1] == 'A' && down[0] == 1 && down[1] == 0);
Check(PluginHost.DrainEditorKeys(keys, down) == 0);
Call("nota_editor_keys_set_claimed");
Call("nota_editor_keys_push");
Call("nota_editor_keys_drain");
if (OperatingSystem.IsMacOS() &&
    Environment.GetEnvironmentVariable("NDMS_ABI_NO_EDITOR_WINDOWS") is null)
{
    PluginHost.OpenTestWindow();
    PluginHost.OpenTestWindow();
    Call("nota_pluginhost_open_test_window");
    Check(PluginHost.RunPluginEditorSleepSelfTest(-1) == 1);
    Call("nota_engine_plugin_editor_sleep_selftest");
}
static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("Plugin editor ABI check failed.");
}
static void Call(string name) => Console.WriteLine($"call {name}");
