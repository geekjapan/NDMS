// SPDX-License-Identifier: AGPL-3.0-only
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security;
using Nota.Engine;

string root = args[0];
string fixture = Environment.GetEnvironmentVariable("NDMS_TEST_VST3_INSTRUMENT") ?? "";
string worker = Environment.GetEnvironmentVariable("NDMS_TEST_HOSTED_WORKER") ?? "";
string id = "vst3:4e444d53544553544e4f544556335431";
Require(Path.IsPathFullyQualified(fixture) && Path.IsPathFullyQualified(worker), "select fixture and worker");
File.WriteAllText(Path.Combine(root, "plugins.xml"),
    "<KNOWNPLUGINS><PLUGIN name=\"NDMS Note Fixture\" isInstrument=\"1\" format=\"VST3\" manufacturer=\"NDMS\" " +
    "file=\"" + SecurityElement.Escape(fixture) + "\" notaId=\"" + id + "\"/></KNOWNPLUGINS>");
Engine.SetDataDirectory(root);
using var engine = new Engine();
int catalog = PluginHost.FindIndex(id);
Require(catalog >= 0, "catalog contains the selected exact class");
var track = engine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
string libraryName = OperatingSystem.IsWindows() ? "nota_engine.dll" :
    OperatingSystem.IsLinux() ? "libnota_engine.so" : "libnota_engine.dylib";
IntPtr library = NativeLibrary.Load(Path.Combine(AppContext.BaseDirectory, libraryName));
bool isRust = NativeLibrary.TryGetExport(library, "ndms_pluginhost_stage_rack_instrument", out IntPtr stageSymbol);
SafeHandle? handle = null;
if (isRust)
{
    var stage = Marshal.GetDelegateForFunctionPointer<Stage>(stageSymbol);
    var approve = Marshal.GetDelegateForFunctionPointer<Approve>(
        NativeLibrary.GetExport(library, "ndms_pluginhost_approve_rack_instrument"));
    handle = (SafeHandle)typeof(Engine).GetField("_handle", BindingFlags.NonPublic | BindingFlags.Instance)!
        .GetValue(engine)!;
    bool kept = false;
    try
    {
        handle.DangerousAddRef(ref kept);
        IntPtr token = handle.DangerousGetHandle();
        Require(track.Rack.AddPluginInstrumentChain(catalog) == -1, "deny an unapproved catalog row");
        Require(stage(token, worker, fixture, id, out Selection selection) == 0 && selection.Token > 0,
            "stage one selected artifact");
        Require(track.Rack.AddPluginInstrumentChain(catalog) == -1, "stage grants no load authority");
        Require(approve(token, id, in selection) == 0, "approve the exact receipt");
        Require(approve(token, id, in selection) != 0, "a consumed receipt cannot be approved twice");
    }
    finally
    {
        if (kept) handle.DangerousRelease();
    }
}

Require(track.Rack.AddPluginInstrumentChain(catalog) == 0 && engine.WaitForPluginLoads(5000) == 0,
    "load approved instrument at the root rack address");
Console.WriteLine("call nota_rack_add_plugin_instrument_chain");
var target = track.Devices.EffectRackAt(-1).GetChainInstrumentTarget(0)!;
Require(target.ParameterCount > 0 && target.GetParameterName(0).Length > 0, "query actual instrument metadata");
Require(target.TrySetParameter(0, 0.5f) && target.TryGetParameter(0, out float selected) &&
    Math.Abs(selected - 0.5f) < 0.001f, "set and read normalized instrument gain");
var voice = target.Instrument!;
byte[] state = voice.CaptureState();
Require(state.Length > 0 && target.TrySetParameter(0, 0.25f) && voice.RestoreStateUndoable(state) &&
    target.TryGetParameter(0, out selected) && Math.Abs(selected - 0.5f) < 0.001f, "restore the actual VST3 state");

var nested = engine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
Require(nested.Rack.AddChain(4) == 0, "create nested Drum Rack");
var pads = nested.Devices.EffectRackAt(-1).GetChainInstrumentTarget(0)?.Instrument?.DrumRack;
Require(pads is not null && pads.AddPluginInstrumentChain(catalog) == 0 &&
    engine.WaitForPluginLoads(5000) == 0 && pads.GetChainInstrumentTarget(0)?.ParameterCount > 0,
    "load approved instrument on the nested pad");
Console.WriteLine("call nota_rackdev_add_plugin_instrument_chain");
pads!.SetChainTriggerNote(0, 60);
foreach (var source in new[] { track, nested })
{
    int clip = source.Clips.AddMidi(0, 1);
    Require(clip == 0, "add a synthetic MIDI clip");
    source.Clips.SetNotes(clip, [new MidiNote(60, 0, 0.25, 1)]);
}
engine.Transport.Seek(0);
engine.Transport.Play();
var output = new float[1024];
engine.RenderOffline(output, 48000.0);
Require(output.Skip(128).Sum(sample => Math.Abs(sample)) > 1f, "render actual hosted instrument output");

static void Require(bool condition, string observation)
{
    if (!condition) throw new InvalidOperationException(observation);
}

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
