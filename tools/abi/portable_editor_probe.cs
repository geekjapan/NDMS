// SPDX-License-Identifier: AGPL-3.0-only

using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Runtime.Loader;
using System.Xml.Linq;
using Nota.Engine;

static class Probe
{
    private const string GainId = "vst3:4e444d53544553544741494e56335431";
    private const string NoteId = "vst3:4e444d53544553544e4f544556335431";
    private const string EditorTitle = "NDMS · Plug-in";
    private const string DiagnosticTitle = "NDMS Plugin Host Test";

    public static int Main(string[] args)
    {
        if (args.Length != 7 || args[0] is not ("--isolated-display" or "--headless") ||
            !args.Skip(1).All(Path.IsPathFullyQualified) || IntPtr.Size != 8 ||
            !(OperatingSystem.IsLinux() || OperatingSystem.IsWindows()))
        {
            Console.Error.WriteLine("usage: portable_editor_probe --isolated-display|--headless " +
                "<pinned-Nota.Engine.dll> <native-library> <scratch-dir> <built-worker> " +
                "<built-gain.vst3> <built-note.vst3> (absolute paths on Linux or 64-bit Windows)");
            return 2;
        }

        var assemblyPath = Path.GetFullPath(args[1]);
        var assembly = AssemblyLoadContext.Default.LoadFromAssemblyPath(assemblyPath);
        Require(Path.GetFullPath(assembly.Location) == assemblyPath, "load the requested pinned assembly");
        nint library = NativeLibrary.Load(args[2]);
        NativeLibrary.SetDllImportResolver(assembly, (name, _, _) => name == "nota_engine" ? library : 0);
        Run(assembly, library, args[3], args[4], args[5], args[6], args[0] == "--headless");
        return 0;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static void Run(Assembly assembly, nint library, string directory, string worker,
        string gain, string note, bool headless)
    {
        Require(typeof(Engine).Assembly == assembly, "use the requested pinned assembly");
        using (var catalog = new FileStream(Path.Combine(directory, "plugins.xml"), FileMode.CreateNew))
        {
            new XElement("KNOWNPLUGINS",
                CatalogEntry("NDMS Gain Fixture", GainId, gain, false),
                CatalogEntry("NDMS Note Fixture", NoteId, note, true)).Save(catalog);
        }
        Engine.SetDataDirectory(directory);
        using var engine = new Engine();
        int effect = PluginHost.FindIndex(GainId);
        Require(effect >= 0, "find the Gain fixture");
        Require(PluginHost.RunPluginEditorSleepSelfTest(-1) == 1, "reject a negative catalog index");
        Require(PluginHost.RunPluginEditorSleepSelfTest(effect) == 19, "require Gain approval");
        ApproveFixture(engine, library, "rack_effect", worker, gain, GainId);
        Require(PluginHost.RunPluginEditorSleepSelfTest(effect) == 0, "run the Gain sleep diagnostic");
        Call("nota_engine_plugin_editor_sleep_selftest");

        if (headless)
        {
            Console.WriteLine("not run: diagnostic, rack and track editor windows (headless mode)");
            return;
        }

        int instrument = PluginHost.FindIndex(NoteId);
        Require(instrument >= 0, "find the Note fixture");
        ApproveFixture(engine, library, "rack_instrument", worker, note, NoteId);
        TestDiagnostic();
        TestRacks(engine, effect, instrument);
        ApproveFixture(engine, library, "track_effect", worker, gain, GainId);
        TestTrack(engine, effect);
    }

    private static XElement CatalogEntry(string name, string id, string path, bool instrument) =>
        new("PLUGIN", new XAttribute("name", name), new XAttribute("format", "VST3"),
            new XAttribute("notaId", id), new XAttribute("file", path),
            instrument ? new XAttribute("isInstrument", "1") : null);

    private static void ApproveFixture(Engine engine, nint library, string kind, string worker,
        string artifact, string id)
    {
        var stage = Marshal.GetDelegateForFunctionPointer<Stage>(
            NativeLibrary.GetExport(library, "ndms_pluginhost_stage_" + kind));
        var approve = Marshal.GetDelegateForFunctionPointer<Approve>(
            NativeLibrary.GetExport(library, "ndms_pluginhost_approve_" + kind));
        // The pinned client only exposes the existing ABI; the extensions need its internal handle.
        var handle = (SafeHandle?)typeof(Engine).GetProperty("Handle",
            BindingFlags.Instance | BindingFlags.NonPublic)?.GetValue(engine);
        if (handle is null) throw new InvalidOperationException("pinned Engine.Handle is missing");

        bool retained = false;
        try
        {
            handle.DangerousAddRef(ref retained);
            nint address = handle.DangerousGetHandle();
            int result = stage(address, worker, artifact, id, out Selection receipt);
            Require(result == 0 && receipt.Token != 0, $"stage {kind} fixture (result {result})");
            result = approve(address, id, in receipt);
            Require(result == 0, $"approve {kind} fixture (result {result})");
        }
        finally
        {
            if (retained) handle.DangerousRelease();
        }
    }

    private static void TestDiagnostic()
    {
        Require(NativeWindows.Find(DiagnosticTitle).Handle == 0, "diagnostic window starts absent");
        for (int cycle = 0; cycle < 2; cycle++)
        {
            PluginHost.OpenTestWindow();
            var first = NativeWindows.Find(DiagnosticTitle);
            Require(first.Handle != 0 && first.Visible, "diagnostic window is visible");
            PluginHost.OpenTestWindow();
            Require(NativeWindows.Find(DiagnosticTitle) == first, "repeat open reuses the diagnostic window");
            NativeWindows.Close(first.Handle);
            if (OperatingSystem.IsLinux())
                Require(PluginHost.Pump() == 1, "service the X11 diagnostic window close");
            WaitForWindow(DiagnosticTitle, false);
        }
        Call("nota_pluginhost_open_test_window");
    }

    private static void TestRacks(Engine engine, int effect, int instrument)
    {
        var track = engine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
        Require(track.Rack.AddChain(0) == 0 && track.Rack.AddPluginChainDevice(0, effect) == 0,
            "create the root rack effect");
        RackCase(engine, "nota_rack_open_chain_device_editor",
            () => track.Rack.OpenChainDeviceEditor(0, 0), () => track.Rack.RemoveChain(0));

        var audio = engine.Tracks.AddAudio();
        int slot = audio.Devices.AddAudioEffectIndex(5);
        Require(slot == 0, "create the audio rack");
        var audioRack = audio.Devices.EffectRackAt(slot);
        Require(audioRack.AddPluginChainDevice(0, effect) == 0, "create the audio rack effect");
        RackCase(engine, "nota_rackdev_open_chain_device_editor",
            () => audioRack.OpenChainDeviceEditor(0, 0), () => audioRack.RemoveChainDevice(0, 0));

        Require(track.Rack.AddPluginInstrumentChain(instrument) == 0, "create the root rack instrument");
        RackCase(engine, "nota_rack_open_chain_instrument_editor",
            () => track.Rack.OpenChainInstrumentEditor(0), () => track.Rack.RemoveChain(0));

        Require(track.Rack.AddChain(4) == 0, "create the nested Drum Rack");
        var pads = track.Devices.EffectRackAt(-1).GetChainInstrumentTarget(0)?.Instrument?.DrumRack;
        if (pads is null) throw new InvalidOperationException("find the nested Drum Rack");
        Require(pads.AddPluginInstrumentChain(instrument) == 0, "create the nested rack instrument");
        RackCase(engine, "nota_rackdev_open_chain_instrument_editor",
            () => pads.OpenChainInstrumentEditor(0), () => pads.RemoveChain(0));
    }

    private static void RackCase(Engine engine, string symbol, Action open, Func<bool> remove)
    {
        Require(engine.ServicePluginLoads() == 0, $"{symbol}: no pending editor changes");
        WaitForWindow(EditorTitle, false);
        open();
        int changes = 0;
        for (int attempt = 0; attempt < 24 && changes == 0; attempt++)
        {
            changes = engine.ServicePluginLoads();
            if (changes == 0) Thread.Sleep(5);
        }
        Require(changes == 1 && engine.ServicePluginLoads() == 0, $"{symbol}: one opening notification");
        WaitForWindow(EditorTitle, true);
        Require(remove(), $"{symbol}: remove the target");
        WaitForWindow(EditorTitle, false);
        Require(engine.ServicePluginLoads() == 0, $"{symbol}: no pending changes after retirement");
        Call(symbol);
    }

    private static void TestTrack(Engine engine, int effect)
    {
        var devices = engine.Tracks.AddAudio().Devices;
        int slot = devices.AddAudioPluginIndex(effect);
        Require(slot == 0 && engine.WaitForPluginLoads(7000) == 0, "load the approved track effect");
        Require(devices.GetPluginLoadStatus(slot).State == PluginLoadState.Loaded &&
            devices.GetAudioEffectPluginId(slot) == GainId, "confirm the loaded VST3 is Gain");
        Require(!devices.IsPluginEditorOpen(slot), "track editor starts closed");
        devices.OpenPluginEditor(slot);
        try
        {
            Require(devices.IsPluginEditorOpen(slot), "track editor reports open");
            WaitForWindow(EditorTitle, true);
        }
        finally
        {
            devices.ClosePluginEditor(slot);
        }
        Require(!devices.IsPluginEditorOpen(slot), "track editor reports closed");
        WaitForWindow(EditorTitle, false);
        Require(devices.GetPluginLoadStatus(slot).State == PluginLoadState.Loaded,
            "track effect stays loaded after editor close");
        Call("nota_plugin_open_editor");
        Call("nota_plugin_close_editor");
    }

    private static void WaitForWindow(string title, bool visible)
    {
        for (int attempt = 0; attempt < 50; attempt++)
        {
            var window = NativeWindows.Find(title);
            if (visible ? window.Visible : window.Handle == 0) return;
            Thread.Sleep(5);
        }
        throw new InvalidOperationException($"expected {title} to be {(visible ? "visible" : "destroyed")}");
    }

    internal static void Require(bool result, string observation)
    {
        if (!result) throw new InvalidOperationException(observation);
    }

    private static void Call(string symbol) => Console.WriteLine($"call {symbol}");

    [StructLayout(LayoutKind.Sequential)]
    private struct Selection
    {
        public ulong Token;
        [MarshalAs(UnmanagedType.ByValArray, SizeConst = 32)]
        public byte[] Digest;
    }

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate int Stage(nint engine, [MarshalAs(UnmanagedType.LPUTF8Str)] string worker,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string artifact,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string id, out Selection selection);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate int Approve(nint engine, [MarshalAs(UnmanagedType.LPUTF8Str)] string id,
        in Selection selection);
}

static class NativeWindows
{
    private const string X11 = "libX11.so.6";

    internal static (nint Handle, bool Visible) Find(string title)
    {
        if (OperatingSystem.IsWindows())
        {
            nint first = FindWindowExW(0, 0, null, title);
            if (first == 0) return default;
            Probe.Require(FindWindowExW(0, first, null, title) == 0, $"multiple windows named {title}");
            return (first, IsWindowVisible(first));
        }

        nint display = OpenDisplay();
        XGrabServer(display);
        try
        {
            Probe.Require(XQueryTree(display, XDefaultRootWindow(display), out _, out _,
                out nint children, out uint count) != 0, "enumerate X11 windows");
            try
            {
                (nint Handle, bool Visible) found = default;
                for (int index = 0; index < count; index++)
                {
                    nint window = Marshal.ReadIntPtr(children, index * IntPtr.Size);
                    if (XFetchName(display, window, out nint name) == 0 || name == 0) continue;
                    bool matches;
                    try { matches = Marshal.PtrToStringUTF8(name) == title; }
                    finally { XFree(name); }
                    if (!matches) continue;

                    Probe.Require(found.Handle == 0, $"multiple windows named {title}");
                    Probe.Require(XGetWindowAttributes(display, window, out var attributes) != 0,
                        $"read X11 window attributes for {title}");
                    found = (window, attributes.MapState == 2);
                }
                return found;
            }
            finally
            {
                if (children != 0) XFree(children);
            }
        }
        finally
        {
            XUngrabServer(display);
            XCloseDisplay(display);
        }
    }

    internal static void Close(nint window)
    {
        if (OperatingSystem.IsWindows())
        {
            const uint wmClose = 0x0010;
            SendMessageW(window, wmClose, 0, 0);
            return;
        }
        nint display = OpenDisplay();
        try
        {
            XDestroyWindow(display, window);
            XSync(display, false);
        }
        finally { XCloseDisplay(display); }
    }

    private static nint OpenDisplay()
    {
        nint display = XOpenDisplay(0);
        Probe.Require(display != 0, "connect to the dedicated X11 display");
        return display;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct XWindowAttributes
    {
        public int X, Y, Width, Height, BorderWidth, Depth;
        public nint Visual, Root;
        public int Class, BitGravity, WinGravity, BackingStore;
        public nuint BackingPlanes, BackingPixel;
        public int SaveUnder;
        public nint Colormap;
        public int MapInstalled, MapState;
        public nint AllEventMasks, YourEventMask, DoNotPropagateMask;
        public int OverrideRedirect;
        public nint Screen;
    }

    [DllImport("user32", ExactSpelling = true, CharSet = CharSet.Unicode)]
    private static extern nint FindWindowExW(nint parent, nint after, string? className, string title);
    [DllImport("user32", ExactSpelling = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsWindowVisible(nint window);
    [DllImport("user32", ExactSpelling = true)]
    private static extern nint SendMessageW(nint window, uint message, nuint wParam, nint lParam);

    [DllImport(X11)] private static extern nint XOpenDisplay(nint displayName);
    [DllImport(X11)] private static extern nint XDefaultRootWindow(nint display);
    [DllImport(X11)] private static extern int XCloseDisplay(nint display);
    [DllImport(X11)] private static extern int XGrabServer(nint display);
    [DllImport(X11)] private static extern int XUngrabServer(nint display);
    [DllImport(X11)] private static extern int XQueryTree(nint display, nint window,
        out nint root, out nint parent, out nint children, out uint count);
    [DllImport(X11)] private static extern int XFetchName(nint display, nint window, out nint name);
    [DllImport(X11)] private static extern int XGetWindowAttributes(nint display, nint window,
        out XWindowAttributes attributes);
    [DllImport(X11)] private static extern int XFree(nint memory);
    [DllImport(X11)] private static extern int XDestroyWindow(nint display, nint window);
    [DllImport(X11)] private static extern int XSync(nint display, [MarshalAs(UnmanagedType.Bool)] bool discard);
}
