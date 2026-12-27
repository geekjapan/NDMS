// SPDX-License-Identifier: AGPL-3.0-only

#nullable enable

using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Security;
using Nota.Engine;

Require(args.Length == 1);
string root = args[0];
const string identifier = "Temporary.Probe.Effect";
File.WriteAllText(Path.Combine(root, "plugin-loading.txt"), $"{identifier}\nTemporary Probe\n");
string absentBinary = SecurityElement.Escape(Path.Combine(root, "NoPluginBinary.vst3"))!;
File.WriteAllText(Path.Combine(root, "plugins.xml"), $"""
    <KNOWNPLUGINS>
      <PLUGIN name="Temporary Probe" format="VST3" manufacturer="Example"
        file="{absentBinary}" notaId="{identifier}"/>
    </KNOWNPLUGINS>
    """);
Engine.SetDataDirectory(root);
var assembly = typeof(Engine).Assembly;
var imports = new NativeImports(assembly);
using var engine = new Engine();

CheckInventory(imports, "AudioRefreshDevices", "nota_audio_refresh_devices",
    ("AudioInputDevice", "nota_audio_input_device"),
    ("AudioOutputDevice", "nota_audio_output_device"));
CheckInventory(imports, "MidiRefreshDevices", "nota_midi_refresh_devices",
    ("MidiInputDevice", "nota_midi_input_device"));

Require(AudioIo.IsAsioAvailable == (OperatingSystem.IsWindows() && Environment.Is64BitProcess));
Require((int)imports.Call("AudioAsioDriverCount", "nota_audio_asio_driver_count")! == 0);
Require((IntPtr)imports.Call("AudioAsioDriverId", "nota_audio_asio_driver_id", 0)! == IntPtr.Zero);
Require((IntPtr)imports.Call("AudioAsioDriverName", "nota_audio_asio_driver_name", 0)! == IntPtr.Zero);
Calls("nota_audio_asio_driver_count", "nota_audio_asio_driver_id", "nota_audio_asio_driver_name");
var handle = typeof(Engine).GetProperty("Handle", BindingFlags.NonPublic | BindingFlags.Instance)!.GetValue(engine)!;
Require((IntPtr)imports.Call("AudioAsioChannelName", "nota_audio_asio_channel_name", handle, 1, 0)! == IntPtr.Zero);
Call("nota_audio_asio_channel_name");

using var nullHandle = (SafeHandle)Activator.CreateInstance(handle.GetType(),
    BindingFlags.Instance | BindingFlags.NonPublic, binder: null, args: [IntPtr.Zero], culture: null)!;
Require(Convert.ToInt32(imports.Call("AudioApply", "nota_audio_apply", nullHandle)) == 2);
Require((int)imports.Call("AudioInputProbe", "nota_audio_input_probe", nullHandle)! == 0);
Call("nota_audio_apply");

var audio = engine.Audio;
engine.Diagnostics.SetTestInputDevice(4);
Require(audio.InputChannelCount == 4 && audio.GetInputChannelName(3) == "Test 4");
Require(audio.ProbeInput() == 4);
Calls("nota_audio_input_channel_count", "nota_audio_input_channel_name", "nota_audio_input_probe");
audio.SetDisabledInputs([3]);
Require(audio.InputChannelCount == 4);
Call("nota_audio_input_set_disabled");

engine.Diagnostics.SetTestOutputDevice(4);
Require(audio.OutputChannelCount == 4 && audio.GetOutputChannelName(3) == "Test 4");
Require(audio.TrySetOutputRouting(2, 2, 0, 1) && !audio.TrySetOutputRouting(2, 2, 3, 1));
Require(audio.OutputRouting == AudioOutputRoutingState.Ok);
float[] output = [-1f, -1f, -1f, -1f];
Require((int)imports.Call("AudioScatterTest", "nota_audio_scatter_test", handle,
    new float[] { .25f, .75f }, new float[] { .125f, .375f }, output, 4, 1)! == 0);
Require(output.SequenceEqual(new float[] { .25f, 0f, .25f, .75f }));
Calls("nota_audio_output_channel_count", "nota_audio_output_channel_name",
    "nota_audio_set_output_routing", "nota_audio_output_routing_state", "nota_audio_scatter_test");

Require((int)imports.Call("MidiSourceOfUid", "nota_midi_source_of_uid", handle, "synthetic:absent")! == -1);
Call("nota_midi_source_of_uid");
Require(engine.Gamepads.Count == 0);
Require(Marshal.PtrToStringUTF8((IntPtr)imports.Call("GamepadUid", "nota_gamepad_uid", handle, -1)!) == "");
Require(Marshal.PtrToStringUTF8((IntPtr)imports.Call("GamepadName", "nota_gamepad_name", handle, -1)!) == "");
// The null handle cannot enter wireless discovery.
imports.Call("GamepadStart", "nota_gamepad_start", nullHandle);
Require(engine.Gamepads.Count == 0);
Calls("nota_gamepad_uid", "nota_gamepad_name", "nota_gamepad_start");

var track = engine.Tracks.AddInstrument(InstrumentKind.Synth);
var devices = track.Devices;
Require(devices.GetPluginParameterCount(-1) > 2);
Require(devices.GetPluginParameterId(-1, 0) == "wave");
Require(devices.GetPluginParameterIndexFromV1(-1, 2) == 2);
Require(devices.GetPluginParameterDefault(-1, 0) == 0);
devices.SetPluginParameter(-1, 0, 0.5f);
Require(devices.GetPluginParameter(-1, 0) == 0.5f);
Calls("nota_plugin_param_count", "nota_plugin_param_id", "nota_plugin_param_index_from_v1",
    "nota_plugin_param_default", "nota_plugin_param_set", "nota_plugin_param_get");

int from = devices.AddMidiEffect(6), to = devices.AddMidiEffect(6);
Require(from == 0 && to == 1);
var source = devices.MidiRackAt(from);
var target = devices.MidiRackAt(to);
int priorCount = target.ChainCount;
int chain = source.AddChain();
Require(chain >= 0);
source.SetChainName(chain, "Portable state");
byte[] payload = devices.GetMidiEffectState(from);
Require(payload.AsSpan().StartsWith("NRK1"u8));
Require(devices.SetMidiEffectState(to, payload, checkpoint: true));
Require(target.ChainCount == priorCount + 1 && target.GetChainName(chain) == "Portable state");
Require(engine.History.Undo() && target.ChainCount == priorCount);
Calls("nota_midi_effect_get_state", "nota_midi_effect_set_state");

CheckPluginState(identifier, engine);
CheckSearchPaths(root, imports);

static void CheckPluginState(string identifier, Engine engine)
{
    // The frozen catalog row has no executable and never begins a plugin load.
    PluginHost.SetAutoloadScope(true);
    try
    {
        int catalog = PluginHost.FindIndex(identifier);
        Require(catalog >= 0);
        var devices = engine.Tracks.AddAudio().Devices;
        int slot = devices.AddAudioPluginIndex(catalog);
        Require(slot == 0);
        var load = devices.GetPluginLoadStatus(slot);
        Require(load is { State: PluginLoadState.Failed, ReasonCode: 5, ReasonArgument: not null });
        Require(!devices.PerformPluginLoadAction(slot, 9));
        Calls("nota_device_plugin_load_state", "nota_device_plugin_load_reason_code",
            "nota_device_plugin_load_reason_arg", "nota_device_plugin_load_action");
        byte[] state = [0x91, 0x02, 0xff];
        devices.SetPluginState(slot, state);
        Require(devices.GetPluginState(slot).SequenceEqual(state));
        Require(devices.GetPluginState(slot, includeEditorPreviews: false).SequenceEqual(state));
        Calls("nota_plugin_set_state", "nota_plugin_get_state", "nota_plugin_get_state_without_previews");

        byte[] preview = [0x45, 0x12, 0x23];
        int serial = devices.GetPluginPreviewSerial(slot);
        Require(devices.SetPluginPreview(slot, preview));
        Require(devices.GetPluginPreviewSerial(slot) != serial);
        Require(devices.GetPluginPreview(slot).SequenceEqual(preview));
        Calls("nota_plugin_preview_set", "nota_plugin_preview_serial", "nota_plugin_preview_get");
    }
    finally
    {
        PluginHost.SetAutoloadScope(false);
    }
}

static void CheckSearchPaths(string root, NativeImports imports)
{
    const string format = "VST3";
    string fixture = Directory.CreateDirectory(Path.Combine(root, "empty-plugins")).FullName;
    Require(PluginHost.GetDefaultScanPathCount(format) > 0 &&
        PluginHost.GetDefaultScanPath(format, 0) is { Length: > 0 });
    Require(PluginHost.GetDefaultScanPath(format, -1) is null);
    Calls("nota_pluginhost_default_scan_path_count", "nota_pluginhost_default_scan_path");
    PluginHost.AddScanPath(fixture);
    int global = Enumerable.Range(0, PluginHost.GetScanPathCount())
        .Single(index => PluginHost.GetScanPath(index) == fixture);
    PluginHost.RemoveScanPath(global);
    Require(PluginHost.IsScanPathRemoved(fixture));
    Calls("nota_pluginhost_add_scan_path", "nota_pluginhost_scan_path_count",
        "nota_pluginhost_scan_path", "nota_pluginhost_remove_scan_path", "nota_pluginhost_is_scan_path_removed");

    PluginHost.AddScanPath(format, fixture);
    int local = Enumerable.Range(0, PluginHost.GetScanPathCount(format))
        .Single(index => PluginHost.GetScanPath(format, index) == fixture);
    PluginHost.RemoveScanPath(format, local);
    Require(PluginHost.IsScanPathRemoved(format, fixture));
    string standard = PluginHost.GetDefaultScanPath(format, 0)!;
    int standardIndex = Enumerable.Range(0, PluginHost.GetScanPathCount(format))
        .First(index => PluginHost.GetScanPath(format, index) == standard);
    PluginHost.RemoveScanPath(format, standardIndex);
    Require(PluginHost.IsScanPathRemoved(format, standard));
    Require(PluginHost.RestoreDefaultScanPaths(format) >= 1);
    Require(!PluginHost.IsScanPathRemoved(format, standard));
    Calls("nota_pluginhost_add_scan_path_for", "nota_pluginhost_scan_path_count_for",
        "nota_pluginhost_scan_path_for", "nota_pluginhost_remove_scan_path_for",
        "nota_pluginhost_is_scan_path_removed_for", "nota_pluginhost_restore_default_scan_paths");

    // A null worker is rejected before searching for or loading plugins.
    Require((int)imports.Call("PluginHostScan", "nota_pluginhost_scan", (object?)null)! < 0);
    Require((int)imports.Call("PluginHostScanEx", "nota_pluginhost_scan_ex", null, fixture, 0)! < 0);
    Require(Marshal.PtrToStringUTF8((IntPtr)imports.Call("PluginHostScanCurrent", "nota_pluginhost_scan_current")!) == "");
    Calls("nota_pluginhost_scan", "nota_pluginhost_scan_ex", "nota_pluginhost_scan_current");
}

static void CheckInventory(NativeImports imports, string refresh, string entryPoint, params (string, string)[] groups)
{
    // Refresh reads metadata only; no device identifiers or names enter receipts.
    imports.Call(refresh, entryPoint);
    foreach (var (name, symbol) in groups)
    {
        int count = (int)imports.Call(name + "Count", symbol + "_count")!;
        Require(count >= 0);
        foreach (string suffix in new[] { "Uid", "Name" })
        {
            string field = symbol + "_" + suffix.ToLowerInvariant();
            Require((IntPtr)imports.Call(name + suffix, field, -1)! == IntPtr.Zero);
            Require((IntPtr)imports.Call(name + suffix, field, count)! == IntPtr.Zero);
            if (count > 0)
                Require((IntPtr)imports.Call(name + suffix, field, 0)! != IntPtr.Zero);
            Call(field);
        }
        Call(symbol + "_count");
    }
    Call(entryPoint);
}

static void Require(bool condition, [CallerArgumentExpression(nameof(condition))] string? expression = null)
{
    if (!condition)
        throw new InvalidOperationException($"Managed I/O ABI assertion failed: {expression}");
}

static void Call(string symbol) => Console.WriteLine($"call {symbol}");

static void Calls(params string[] symbols)
{
    foreach (string symbol in symbols)
        Call(symbol);
}

sealed class NativeImports(Assembly managedAssembly)
{
    public object? Call(string name, string symbol, params object?[] args)
    {
        var type = managedAssembly.GetType("Nota.Engine.Interop.NativeMethods", throwOnError: true)!;
        var method = type.GetMethod(name, BindingFlags.NonPublic | BindingFlags.Static)
            ?? throw new MissingMethodException(type.FullName, name);
        string? entryPoint = method.GetCustomAttribute<LibraryImportAttribute>()?.EntryPoint
            ?? method.GetCustomAttribute<DllImportAttribute>()?.EntryPoint;
        if (entryPoint != symbol)
            throw new InvalidOperationException($"Original import does not declare {symbol}.");
        return method.Invoke(null, args);
    }
}
