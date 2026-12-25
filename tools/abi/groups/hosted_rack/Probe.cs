// SPDX-License-Identifier: AGPL-3.0-only

using System.Reflection;
using System.Runtime.InteropServices;
using Nota.Engine;

string scratch = args[0];
File.WriteAllText(Path.Combine(scratch, "plugins.xml"),
    "<KNOWNPLUGINS><PLUGIN name=\"AULowpass\" descriptiveName=\"AULowpass\" format=\"AudioUnit\"" +
    " manufacturer=\"Apple\" category=\"Effect\" file=\"AudioUnit:Effects/aufx,lpas,appl\"" +
    " notaId=\"au:aufx:lpas:appl\"/></KNOWNPLUGINS>");
Engine.SetDataDirectory(scratch);
using var engine = new Engine();
int catalog = PluginHost.FindIndex("au:aufx:lpas:appl");
Require(catalog >= 0, "load the exact stock identity from the synthetic catalog");
var track = engine.Tracks.AddAudio();
int host = track.Devices.AddAudioEffectIndex(5);
Require(host == 0, "add audio rack");
var rack = track.Devices.EffectRackAt(host);
IntPtr native = NativeLibrary.Load(Path.Combine(AppContext.BaseDirectory, "libnota_engine.dylib"));
if (NativeLibrary.TryGetExport(native, "ndms_pluginhost_allow_stock_au", out IntPtr grantAddress))
{
    Require(rack.AddPluginChainDevice(0, catalog) == -1, "require explicit trusted worker approval");
    string worker = Environment.GetEnvironmentVariable("NDMS_P29_STOCK_HOST") ?? "";
    Require(Path.IsPathFullyQualified(worker), "locate the authorized stock worker");
    var handle = (SafeHandle)typeof(Engine).GetField("_handle", BindingFlags.NonPublic | BindingFlags.Instance)!
        .GetValue(engine)!;
    bool retained = false;
    try
    {
        handle.DangerousAddRef(ref retained);
        var grant = Marshal.GetDelegateForFunctionPointer<GrantStock>(grantAddress);
        Require(grant(handle.DangerousGetHandle(), worker) == 0, "approve the exact worker");
    }
    finally
    {
        if (retained) handle.DangerousRelease();
    }
}

Require(rack.AddPluginChainDevice(500, catalog) == -1, "reject invalid rack chain");
int slot = rack.AddPluginChainDevice(0, catalog);
Require(slot == 0 && engine.WaitForPluginLoads(5000) == 0, "open the approved effect");
Call("nota_rackdev_add_plugin_chain_device");
var target = rack.GetChainDeviceTarget(0, slot)!;
int count = target.ParameterCount;
Require(count >= 2, "enumerate live parameters");
Call("nota_rackdev_chain_device_plugin_param_count");
int cutoff = Enumerable.Range(0, count).First(i => target.GetParameterName(i).Contains("Cutoff", StringComparison.OrdinalIgnoreCase));
Call("nota_rackdev_chain_device_plugin_param_name");
Require(!target.TrySetParameter(cutoff, float.NaN) &&
    target.TrySetParameter(cutoff, 0.01f) &&
    target.TryGetParameter(cutoff, out float value) && Math.Abs(value - 0.01f) < 0.001f,
    "set and read the normalized cutoff");
Call("nota_rackdev_chain_device_plugin_param_set");
Call("nota_rackdev_chain_device_plugin_param_get");
var effect = target.AudioEffect!;
byte[] state = effect.CaptureState();
Require(state.Length > 0 && target.TrySetParameter(cutoff, 0.25f) && effect.TrySetState(state) &&
    target.TryGetParameter(cutoff, out value) && Math.Abs(value - 0.01f) < 0.001f,
    "restore the captured effect state");

const int frames = 4096;
string wavePath = Path.Combine(scratch, "input.wav");
using (var file = new BinaryWriter(File.Create(wavePath)))
{
    file.Write("RIFF"u8);
    file.Write(36 + frames * 2);
    file.Write("WAVEfmt "u8);
    file.Write(16);
    file.Write((ushort)1);
    file.Write((ushort)1);
    file.Write(48000);
    file.Write(96000);
    file.Write((ushort)2);
    file.Write((ushort)16);
    file.Write("data"u8);
    file.Write(frames * 2);
    for (int i = 0; i < frames; i++) file.Write((short)(i % 2 == 0 ? 8192 : -8192));
}
Require(track.Clips.AddAudio(wavePath, 0) == 0, "add synthetic alternating samples");
double wet = Energy(engine);
Require(target.TrySetBypassed(true), "bypass the exact effect");
double dry = Energy(engine);
Require(dry > 10 && wet < dry * 0.1, "measure low-pass attenuation in normal rack rendering");

var ir = engine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
Require(ir.Rack.AddChain(0) == 0 && ir.Rack.AddPluginChainDevice(0, catalog) == 0 &&
    engine.WaitForPluginLoads(5000) == 0 &&
    ir.Devices.EffectRackAt(-1).GetChainDeviceTarget(0, 0)!.ParameterCount == count,
    "open the stock effect in an Instrument Rack");
Call("nota_rack_add_plugin_chain_device");

static double Energy(Engine engine)
{
    engine.Transport.Seek(0);
    engine.Transport.Play();
    var buffer = new float[2048];
    engine.RenderOffline(buffer, 48000.0);
    return buffer.Skip(512).Sum(sample => Math.Abs(sample));
}

static void Call(string symbol) => Console.WriteLine("call " + symbol);
static void Require(bool condition, string observation)
{
    if (!condition) throw new InvalidOperationException(observation);
}

[UnmanagedFunctionPointer(CallingConvention.Cdecl)]
delegate int GrantStock(IntPtr handle, [MarshalAs(UnmanagedType.LPUTF8Str)] string worker);
