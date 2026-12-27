// SPDX-License-Identifier: AGPL-3.0-only

#nullable enable

using System.Reflection;
using System.Runtime.InteropServices;
using Nota.Engine;

Require(args.Length == 1, "expected a scratch directory");
string? worker = Environment.GetEnvironmentVariable("NDMS_TEST_MANAGED_STOCK_EDITOR");
if (worker is not null)
{
    Require(Path.IsPathFullyQualified(worker), "expected the trusted local plugin host executable");
    File.WriteAllText(Path.Combine(args[0], "plugins.xml"), """
        <KNOWNPLUGINS>
          <PLUGIN name="AULowpass" format="AudioUnit" manufacturer="Apple"
            notaId="au:aufx:lpas:appl"/>
        </KNOWNPLUGINS>
        """);
}
Engine.SetDataDirectory(args[0]);
using var engine = new Engine();
var sampler = engine.Tracks.AddInstrument(InstrumentKind.Sampler).Devices;
Require(sampler.GetInstrumentParameterDefault(1) == .5f, "sampler parameter has its factory default");
sampler.SetPluginParameter(-1, 1, .25f);
Require(sampler.GetPluginParameter(-1, 1) == .25f, "sampler parameter changed");
Require(sampler.GetInstrumentParameterDefault(1) == .5f, "editing did not change the default");
Require(sampler.GetInstrumentParameterDefault(-1) == 0f, "invalid parameter has no default");
Call("nota_instrument_param_default");

var devices = engine.Tracks.AddAudio().Devices;
ExpectInvalid(() => devices.OpenPluginEditor(100));
ExpectInvalid(() => devices.ClosePluginEditor(100));
if (worker is not null)
{
    const string stockId = "au:aufx:lpas:appl";
    int catalog = PluginHost.FindIndex(stockId);
    Require(catalog >= 0 && devices.AddAudioPluginIndex(catalog) < 0, "stock plugin requires consent");
    AuthorizeStock(engine, worker);
    int slot = devices.AddAudioPluginIndex(catalog);
    Require(slot == 0 && engine.WaitForPluginLoads(7000) == 0, "stock plugin load completed");
    Require(devices.GetPluginLoadStatus(slot).State == PluginLoadState.Loaded &&
        devices.GetAudioEffectPluginId(slot) == stockId, "loaded Apple AULowpass");

    ExpectInvalid(() => devices.OpenPluginEditor(slot + 100));
    ExpectInvalid(() => devices.ClosePluginEditor(slot + 100));
    Require(!devices.IsPluginEditorOpen(slot), "editor starts closed");
    devices.OpenPluginEditor(slot);
    try
    {
        // On Rust this queries the host's AppKit visibility, window number and frame.
        Require(devices.IsPluginEditorOpen(slot), "stock plugin editor is visible");
    }
    finally
    {
        devices.ClosePluginEditor(slot);
    }
    Require(!devices.IsPluginEditorOpen(slot), "stock plugin editor closed");
    Require(devices.GetPluginLoadStatus(slot).State == PluginLoadState.Loaded,
        "closing the editor left the stock plugin loaded");
}
Call("nota_plugin_open_editor");
Call("nota_plugin_close_editor");

static void AuthorizeStock(Engine engine, string worker)
{
    // Only the NDMS-specific opt-in is external to the unchanged managed client.
    IntPtr library = NativeLibrary.Load(Path.Combine(AppContext.BaseDirectory, "libnota_engine.dylib"));
    try
    {
        var authorize = Marshal.GetDelegateForFunctionPointer<Authorize>(
            NativeLibrary.GetExport(library, "ndms_pluginhost_allow_stock_au"));
        var handleProperty = typeof(Engine).GetProperty("Handle", BindingFlags.Instance | BindingFlags.NonPublic);
        var handle = (SafeHandle)handleProperty!.GetValue(engine)!;
        bool retained = false;
        try
        {
            handle.DangerousAddRef(ref retained);
            Require(authorize(handle.DangerousGetHandle(), worker) == 0, "stock plugin host authorized");
        }
        finally
        {
            if (retained)
                handle.DangerousRelease();
        }
    }
    finally
    {
        NativeLibrary.Free(library);
    }
}

static void ExpectInvalid(Action call)
{
    try
    {
        call();
    }
    catch (EngineException error) when (error.ErrorCode == 2)
    {
        return;
    }
    throw new InvalidOperationException("Invalid editor slot was not rejected.");
}

static void Require(bool result, string observation)
{
    if (!result)
        throw new InvalidOperationException(observation);
}

static void Call(string symbol) => Console.WriteLine($"call {symbol}");

[UnmanagedFunctionPointer(CallingConvention.Cdecl)]
delegate int Authorize(IntPtr engine, [MarshalAs(UnmanagedType.LPUTF8Str)] string worker);
