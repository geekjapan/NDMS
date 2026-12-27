// SPDX-License-Identifier: AGPL-3.0-only

using System.Reflection;
using System.Runtime.InteropServices;
using System.Security;
using Nota.Engine;

string scratch = args[0];
bool portable = OperatingSystem.IsLinux() || OperatingSystem.IsWindows();
const string stockId = "au:aufx:lpas:appl";
const string gainId = "vst3:4e444d53544553544741494e56335431";
string fixture = Environment.GetEnvironmentVariable("NDMS_ABI_EFFECT_FIXTURE") ?? "";
string worker = Environment.GetEnvironmentVariable(
    portable ? "NDMS_TEST_HOSTED_WORKER" : "NDMS_P29_STOCK_HOST") ?? "";
if (portable)
    Require(Path.IsPathFullyQualified(fixture) && Path.IsPathFullyQualified(worker), "locate the Gain fixture and worker");
File.WriteAllText(Path.Combine(scratch, "plugins.xml"), portable ?
    "<KNOWNPLUGINS><PLUGIN name=\"NDMS Gain\" format=\"VST3\" file=\"" +
    SecurityElement.Escape(fixture) + "\" notaId=\"" + gainId + "\"/></KNOWNPLUGINS>" :
    "<KNOWNPLUGINS><PLUGIN name=\"AULowpass\" descriptiveName=\"AULowpass\" format=\"AudioUnit\"" +
    " manufacturer=\"Apple\" category=\"Effect\" file=\"AudioUnit:Effects/aufx,lpas,appl\"" +
    " notaId=\"au:aufx:lpas:appl\"/></KNOWNPLUGINS>");
Engine.SetDataDirectory(scratch);
using var engine = new Engine();
int catalog = PluginHost.FindIndex(portable ? gainId : stockId);
Require(catalog >= 0, "load the selected identity from the synthetic catalog");
var track = engine.Tracks.AddAudio();
int host = track.Devices.AddAudioEffectIndex(5);
Require(host == 0, "add audio rack");
var rack = track.Devices.EffectRackAt(host);
string libraryName = OperatingSystem.IsWindows() ? "nota_engine.dll" :
    OperatingSystem.IsLinux() ? "libnota_engine.so" : "libnota_engine.dylib";
IntPtr native = NativeLibrary.Load(Path.Combine(AppContext.BaseDirectory, libraryName));
if (portable || NativeLibrary.TryGetExport(native, "ndms_pluginhost_allow_stock_au", out _))
{
    Require(rack.AddPluginChainDevice(0, catalog) == -1, "require explicit trusted worker approval");
    Require(Path.IsPathFullyQualified(worker), "locate the authorized worker");
    var handle = (SafeHandle)typeof(Engine).GetField("_handle", BindingFlags.NonPublic | BindingFlags.Instance)!
        .GetValue(engine)!;
    bool retained = false;
    try
    {
        handle.DangerousAddRef(ref retained);
        nint address = handle.DangerousGetHandle();
        if (portable)
        {
            var stage = Marshal.GetDelegateForFunctionPointer<Stage>(
                NativeLibrary.GetExport(native, "ndms_pluginhost_stage_rack_effect"));
            var approve = Marshal.GetDelegateForFunctionPointer<Approve>(
                NativeLibrary.GetExport(native, "ndms_pluginhost_approve_rack_effect"));
            Require(stage(address, worker, fixture, gainId, out Selection selection) == 0 && selection.Token != 0,
                "stage the selected Gain fixture");
            Require(rack.AddPluginChainDevice(0, catalog) == -1, "stage grants no load authority");
            Require(approve(address, gainId, in selection) == 0, "approve the selected Gain fixture");
        }
        else
        {
            var grant = Marshal.GetDelegateForFunctionPointer<GrantStock>(
                NativeLibrary.GetExport(native, "ndms_pluginhost_allow_stock_au"));
            Require(grant(address, worker) == 0, "approve the exact worker");
        }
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
Require(portable ? count == 1 : count >= 2, "enumerate live parameters");
Call("nota_rackdev_chain_device_plugin_param_count");
int cutoff = Enumerable.Range(0, count).First(i => portable ? target.GetParameterName(i) == "Linear gain" :
    target.GetParameterName(i).Contains("Cutoff", StringComparison.OrdinalIgnoreCase));
Call("nota_rackdev_chain_device_plugin_param_name");
float attenuation = portable ? 0.0625f : 0.01f;
Require(!target.TrySetParameter(cutoff, float.NaN) &&
    target.TrySetParameter(cutoff, attenuation) &&
    target.TryGetParameter(cutoff, out float value) && Math.Abs(value - attenuation) < 0.001f,
    "set and read the normalized parameter");
Call("nota_rackdev_chain_device_plugin_param_set");
Call("nota_rackdev_chain_device_plugin_param_get");
var effect = target.AudioEffect!;
byte[] state = effect.CaptureState();
Require(state.Length > 0 && target.TrySetParameter(cutoff, 0.25f) && effect.TrySetState(state) &&
    target.TryGetParameter(cutoff, out value) && Math.Abs(value - attenuation) < 0.001f,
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
float[] wetSamples = Render(engine);
double wet = Energy(wetSamples);
Require(target.TrySetBypassed(true), "bypass the exact effect");
float[] drySamples = Render(engine);
double dry = Energy(drySamples);
Require(dry > 10 && wet < dry * 0.1, "measure attenuation in normal rack rendering");
if (portable)
    Require(wetSamples.SequenceEqual(drySamples.Select(sample => sample * attenuation)),
        "verify the exact Gain PCM");

var ir = engine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
Require(ir.Rack.AddChain(0) == 0 && ir.Rack.AddPluginChainDevice(0, catalog) == 0 &&
    engine.WaitForPluginLoads(5000) == 0 &&
    ir.Devices.EffectRackAt(-1).GetChainDeviceTarget(0, 0)!.ParameterCount == count,
    "open the selected effect in an Instrument Rack");
Call("nota_rack_add_plugin_chain_device");

static float[] Render(Engine engine)
{
    engine.Transport.Seek(0);
    engine.Transport.Play();
    var buffer = new float[2048];
    engine.RenderOffline(buffer, 48000.0);
    return buffer[512..];
}

static double Energy(float[] samples) => samples.Sum(sample => Math.Abs(sample));

static void Call(string symbol) => Console.WriteLine("call " + symbol);
static void Require(bool condition, string observation)
{
    if (!condition) throw new InvalidOperationException(observation);
}

[UnmanagedFunctionPointer(CallingConvention.Cdecl)]
delegate int GrantStock(IntPtr handle, [MarshalAs(UnmanagedType.LPUTF8Str)] string worker);

[StructLayout(LayoutKind.Sequential)]
struct Selection
{
    public ulong Token;
    [MarshalAs(UnmanagedType.ByValArray, SizeConst = 32)]
    public byte[] Digest;
}

[UnmanagedFunctionPointer(CallingConvention.Cdecl)]
delegate int Stage(IntPtr engine, [MarshalAs(UnmanagedType.LPUTF8Str)] string worker,
    [MarshalAs(UnmanagedType.LPUTF8Str)] string binary, [MarshalAs(UnmanagedType.LPUTF8Str)] string id,
    out Selection selection);

[UnmanagedFunctionPointer(CallingConvention.Cdecl)]
delegate int Approve(IntPtr engine, [MarshalAs(UnmanagedType.LPUTF8Str)] string id, in Selection selection);
