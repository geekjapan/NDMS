// SPDX-License-Identifier: AGPL-3.0-only

using System.Diagnostics;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security;
using Nota.Engine;

string worker = Environment.GetEnvironmentVariable("NDMS_TEST_VST3_GUI_WORKER") ?? "";
string artifact = Environment.GetEnvironmentVariable("NDMS_TEST_VST3_GUI_FIXTURE") ?? "";
const string id = "vst3:4e444d53544553544e4f544556335431";
Require(Path.IsPathFullyQualified(worker) && Path.IsPathFullyQualified(artifact),
    "select the explicitly approved editor fixtures");
File.WriteAllText(Path.Combine(args[0], "plugins.xml"),
    "<KNOWNPLUGINS><PLUGIN name=\"AULowpass\" format=\"AudioUnit\" manufacturer=\"Apple\" notaId=\"au:aufx:lpas:appl\"/>" +
    "<PLUGIN name=\"NDMS Editor Fixture\" format=\"VST3\" isInstrument=\"1\" file=\"" +
    SecurityElement.Escape(artifact) + "\" notaId=\"" + id + "\"/></KNOWNPLUGINS>");
Engine.SetDataDirectory(args[0]);
using var engine = new Engine();
int effect = PluginHost.FindIndex("au:aufx:lpas:appl");
int instrument = PluginHost.FindIndex(id);
Require(effect >= 0 && instrument >= 0, "find the exact editor test catalog entries");
IntPtr library = NativeLibrary.Load(Path.Combine(AppContext.BaseDirectory, "libnota_engine.dylib"));
var grant = Marshal.GetDelegateForFunctionPointer<Grant>(
    NativeLibrary.GetExport(library, "ndms_pluginhost_allow_stock_au"));
var stage = Marshal.GetDelegateForFunctionPointer<Stage>(
    NativeLibrary.GetExport(library, "ndms_pluginhost_stage_rack_instrument"));
var approve = Marshal.GetDelegateForFunctionPointer<Approve>(
    NativeLibrary.GetExport(library, "ndms_pluginhost_approve_rack_instrument"));
var handle = (SafeHandle)typeof(Engine).GetField("_handle", BindingFlags.NonPublic | BindingFlags.Instance)!
    .GetValue(engine)!;
bool retained = false;
try
{
    handle.DangerousAddRef(ref retained);
    IntPtr token = handle.DangerousGetHandle();
    Require(grant(token, worker) == 0, "authorize the stock worker");
    Require(stage(token, worker, artifact, id, out Selection receipt) == 0 &&
        approve(token, id, in receipt) == 0, "approve the exact VST3 editor fixture");
}
finally
{
    if (retained) handle.DangerousRelease();
}

var track = engine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
Require(track.Rack.AddChain(0) == 0 && track.Rack.AddPluginChainDevice(0, effect) == 0,
    "create root rack effect");
Require(OwnChild("before opening") == 0, "unexpected worker before opening");
track.Rack.OpenChainDeviceEditor(0, 0);
int rootEffectPid = Opened(engine, "root effect");
Console.WriteLine("call nota_rack_open_chain_device_editor");
Require(track.Rack.RemoveChain(0), "remove the root effect target");
Retired(engine, rootEffectPid, "root effect");

var audio = engine.Tracks.AddAudio();
var audioRack = audio.Devices.EffectRackAt(audio.Devices.AddAudioEffectIndex(5));
Require(audioRack.AddPluginChainDevice(0, effect) == 0, "create audio rack effect");
Require(OwnChild("before opening") == 0, "unexpected worker before opening");
audioRack.OpenChainDeviceEditor(0, 0);
int audioRackPid = Opened(engine, "audio rack");
Console.WriteLine("call nota_rackdev_open_chain_device_editor");
Require(audioRack.RemoveChainDevice(0, 0), "remove the audio rack target");
Require(audioRack.GetChainDeviceCount(0) == 0, "verify the audio rack target is absent");
Retired(engine, audioRackPid, "audio rack");

Require(track.Rack.AddPluginInstrumentChain(instrument) == 0, "create an approved root rack instrument");
Require(OwnChild("before opening") == 0, "unexpected worker before opening");
track.Rack.OpenChainInstrumentEditor(0);
int rootInstrumentPid = Opened(engine, "root instrument");
Console.WriteLine("call nota_rack_open_chain_instrument_editor");
Require(track.Rack.RemoveChain(0), "remove the root instrument target");
Retired(engine, rootInstrumentPid, "root instrument");

Require(track.Rack.AddChain(4) == 0, "create a nested Drum Rack");
var pads = track.Devices.EffectRackAt(-1).GetChainInstrumentTarget(0)?.Instrument?.DrumRack;
Require(pads is not null && pads.AddPluginInstrumentChain(instrument) == 0, "create a nested hosted voice");
Require(OwnChild("before opening") == 0, "unexpected worker before opening");
pads!.OpenChainInstrumentEditor(0);
int padPid = Opened(engine, "nested pad");
Console.WriteLine("call nota_rackdev_open_chain_instrument_editor");

Require(pads.RemoveChain(0), "remove the nested pad target");
Retired(engine, padPid, "nested pad");

static int Opened(Engine engine, string label)
{
    for (int i = 0; i < 24; ++i)
    {
        int before = OwnChild(label);
        long start = Stopwatch.GetTimestamp();
        int changes = engine.ServicePluginLoads();
        double elapsedMs = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
        if (changes == 0)
        {
            Thread.Sleep(5);
            continue;
        }

        int pid = OwnChild(label);
        Require(changes == 1 && pid > 0 && pid == before,
            $"{label}: opening reported {changes} changes, worker PID before {before} after {pid}, service {elapsedMs:F1} ms");
        int subsequentChanges = engine.ServicePluginLoads();
        Require(subsequentChanges == 0 && OwnChild(label) == pid,
            $"{label}: opening did not leave a stable owned worker {pid}, next changes {subsequentChanges}");
        return pid;
    }
    throw new InvalidOperationException($"{label}: no visible editor notification");
}

static void Retired(Engine engine, int pid, string label)
{
    int changes = engine.ServicePluginLoads();
    int remaining = OwnChild(label);
    Require(changes == 1 && remaining == 0 && engine.ServicePluginLoads() == 0,
        $"{label}: removing target left worker {remaining}, expected retirement of {pid}, changes {changes}");
}

static int OwnChild(string label)
{
    int[] pids = new int[4];
    int count = OwnProcesses.ListChildren(Environment.ProcessId, pids, sizeof(int) * pids.Length);
    Require(count == 0 || count == 1, $"{label}: unexpected direct child count {count}");
    return count == 0 ? 0 : pids[0];
}

static void Require(bool condition, string operation)
{
    if (!condition) throw new InvalidOperationException(operation);
}

[StructLayout(LayoutKind.Sequential)]
struct Selection
{
    public ulong Token;
    [MarshalAs(UnmanagedType.ByValArray, SizeConst = 32)]
    public byte[] Digest;
}

[UnmanagedFunctionPointer(CallingConvention.Cdecl)]
delegate int Grant(IntPtr engine, [MarshalAs(UnmanagedType.LPUTF8Str)] string worker);
[UnmanagedFunctionPointer(CallingConvention.Cdecl)]
delegate int Stage(IntPtr engine, [MarshalAs(UnmanagedType.LPUTF8Str)] string worker,
    [MarshalAs(UnmanagedType.LPUTF8Str)] string artifact, [MarshalAs(UnmanagedType.LPUTF8Str)] string id,
    out Selection selection);
[UnmanagedFunctionPointer(CallingConvention.Cdecl)]
delegate int Approve(IntPtr engine, [MarshalAs(UnmanagedType.LPUTF8Str)] string id, in Selection selection);

static class OwnProcesses
{
    [DllImport("/usr/lib/libSystem.B.dylib", EntryPoint = "proc_listchildpids")]
    internal static extern int ListChildren(int pid, [Out] int[] children, int size);
}
