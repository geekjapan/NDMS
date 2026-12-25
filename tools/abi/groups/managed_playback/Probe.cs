// SPDX-License-Identifier: AGPL-3.0-only

using System.Reflection;
using System.Runtime.InteropServices;
using Nota.Engine;

Require(args.Length == 1);
string directory = args[0];
VerifyFrozenPlugin(directory);
string source = Path.Combine(directory, "source.wav");
string click = Path.Combine(directory, "click.wav");
string cycle = Path.Combine(directory, "cycle.wav");
var impulses = new float[4800 * 2];
impulses[257 * 2] = 0.5f;
impulses[513 * 2 + 1] = -0.25f;
WriteWave(source, impulses, floatingPoint: true, channels: 2);
WriteWave(click, [0.5f, 0, 0, 0]);
WriteWave(cycle, Enumerable.Range(0, 2048).Select(i => (float)Math.Sin(i * Math.Tau / 2048)).ToArray(),
    floatingPoint: true);

using var engine = new Engine();
VerifyAudition(engine, source);
VerifyClick(engine, click);
VerifyCapture();
VerifyInstrumentAndParameters(cycle);

static void VerifyAudition(Engine engine, string source)
{
    using var original = engine.Preview.CreateAuditionRig();
    Require(original.SampleRate == 48000 && original.SetSourceFile(source, 0.25));
    CheckPeaks(original, original.Render([], 120, 0, 0.4), -0.25f, 0.5f);
    using var mix = original.CreatePart();
    Require(mix.AddSourceFrom(original, 0.5f) && mix.CacheSource("managed-playback", 0.6f));
    using var cached = mix.CreatePart();
    Require(!cached.UseCachedSource("missing") && cached.UseCachedSource("managed-playback"));
    Require(cached.AddDevice(4) == 0 && !cached.DeviceParam(0, "invalid", 0));
    Require(cached.DeviceParam(0, "Gain", -3));
    CheckPeaks(cached, cached.Render([], 120, 0, 0.4), -0.212383732f, 0.424767464f);
    cached.Cancel();
    Require(cached.Render([], 120, 0, 1) == -1 && cached.Seconds > 0);

    AuditionNote[] notes = [new(0, 0.25, 60, 1.0f)];
    using var kit = original.CreatePart();
    Require(kit.UseKit());
    Require(kit.KitAddPad(60, source, 0.5f, -0.25f, 1) == 0);
    Require(kit.KitPadAddDevice(0, 4) == 0 && kit.KitPadDeviceParam(0, 0, "Gain", -3));
    Require(kit.AddMidiEffect(4) == 0 && kit.MidiParam(0, "Drive", 1));
    CheckPeaks(kit, kit.Render(notes, 120, 0.5, 0.4, rolling: true), -0.0663699135f, 0.176986441f);

    using var sampler = original.CreatePart();
    Require(sampler.SetInstrument(1) && sampler.SetSamplerSample(source, 60));
    Require(sampler.InstrumentParam("volume", 0.5f));
    CheckPeaks(sampler, sampler.Render(notes, 120, 0.5, 0.4), -0.0883883461f, 0.176776692f);

    using var mosaic = original.CreatePart();
    Require(mosaic.SetInstrument(17));
    string escaped = source.Replace("%", "%25").Replace(" ", "%20").Replace("\n", "%0A").Replace("\r", "%0D");
    Require(mosaic.SetMosaicProgram($"mosaic 1\nfile {escaped}\ngroup\nzone f=0 root=60\n"));
    CheckPeaks(mosaic, mosaic.Render(notes, 120, 0.5, 0.4), -0.139653593f, 0.279307187f);

    using var wavetable = original.CreatePart();
    var track = engine.Tracks.AddInstrument(InstrumentKind.WavetableSynth);
    byte[] state = track.Aurora.GetState(includeTables: false);
    Require(wavetable.SetInstrument((int)InstrumentKind.WavetableSynth) && state.Length > 0);
    Require(wavetable.InstrumentState(state));
    long frames = wavetable.Render(notes, 120, 0.5, 0.4);
    var peaks = new float[128];
    Require(frames > 0 && wavetable.ReadPeaks(peaks, 64) == 64 && peaks.Any(x => Math.Abs(x) > 0.001f));

    original.Dispose();
    bool closed = false;
    try { _ = original.Seconds; }
    catch (ObjectDisposedException) { closed = true; }
    Require(closed);
    foreach (string name in new[] {
        "add_device", "add_midi_effect", "add_source_from", "cache_source", "cancel", "create",
        "destroy", "device_param", "instrument_param", "instrument_state", "kit_add_pad",
        "kit_pad_add_device", "kit_pad_device_param", "midi_param", "peaks", "render", "seconds",
        "set_instrument", "set_mosaic_program", "set_sampler_sample", "set_source_file",
        "use_cached_source", "use_kit",
    }) Call("nota_audition_" + name);
}

static void CheckPeaks(AuditionRig rig, long frames, float low, float high)
{
    var peaks = new float[128];
    Require(frames == 3168 && Math.Abs(rig.Seconds * rig.SampleRate - frames) < 1e-6);
    Require(rig.ReadPeaks(peaks, 64) == 64);
    Require(Math.Abs(peaks.Min() - low) < 1e-6 && Math.Abs(peaks.Max() - high) < 1e-6);
}

static void VerifyClick(Engine engine, string click)
{
    var transport = engine.Transport;
    Require(!transport.SetClickSound(true, click + ".missing"));
    Require(transport.SetClickSound(true, click));
    transport.SetClickVolume(0.5f);
    transport.SetClickDestination(ClickDestination.Cue);
    transport.SetMetronome(true);
    transport.Seek(0);
    transport.Play();
    var main = new float[16];
    var cue = new float[16];
    engine.Diagnostics.RenderDeviceBlock(main, cue, 8);
    Require(main.All(x => x == 0) && cue.SequenceEqual([0.25f, 0.25f, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
    transport.Stop();
    Require(transport.SetClickSound(true, null));
    transport.SetClickDestination(ClickDestination.MainAndCue);
    transport.Seek(0);
    transport.Play();
    engine.Diagnostics.RenderDeviceBlock(main, cue, 8);
    Require(main.SequenceEqual(cue) && main.Any(x => Math.Abs(x) > 0.1f));
    transport.Stop();
    transport.SetMetronome(false);
    transport.Seek(0);
    transport.Play();
    engine.Diagnostics.RenderDeviceBlock(main, 8);
    Require(main.All(x => x == 0));
    transport.Stop();
    Call("nota_click_sound_prepare");
    Call("nota_click_sound_destroy");
    Call("nota_transport_set_click_sound");
    Call("nota_transport_set_metronome");
    Call("nota_engine_render_device_block");
    Call("nota_engine_render_device_block_cue");
}

static void VerifyCapture()
{
    using var engine = new Engine();
    var track = engine.Tracks.AddAudio();
    engine.Diagnostics.SetTestOutputDevice(4);
    Require(engine.Audio.OutputChannelCount == 4 && engine.Audio.GetOutputChannelName(3) == "Test 4");
    Call("nota_engine_set_test_output_device");
    engine.Diagnostics.SetTestInputDevice(4);
    Require(engine.Audio.InputChannelCount == 4 && track.SetInput(1, 1) && track.IsInputAvailable);
    Call("nota_engine_set_test_input_device");
    float[] block = Enumerable.Range(0, 8).SelectMany(_ => new[] { 0.25f, -0.5f, 0.125f, 0.75f }).ToArray();
    Require(track.RunTakeRecordTestN(block, 4, 8, 0.0));
    Require(track.Clips.TryGetAudioClipInfo(0, out _));
    var pcm = new float[8];
    Require(track.Clips.ReadAudioMono(0, pcm, out _) == 8 && pcm.All(x => x == -0.5f));
    Call("nota_take_record_test_n");
    track.SetArmed(true);
    engine.Recorder.Start();
    Require(engine.Recorder.GetAudioRecordLengthBeats(track) == 0);
    engine.Diagnostics.FeedTestInput(block, 8, 4);
    Require(engine.Recorder.GetAudioRecordLengthBeats(track) > 0);
    engine.Recorder.Stop();
    Call("nota_engine_feed_input_test");
}

static void VerifyInstrumentAndParameters(string cycle)
{
    using var engine = new Engine();
    Require(AuroraWavetable.Build(cycle + ".txt", out var invalid) == AuroraWavetableResult.UnsupportedFormat && invalid is null);
    Require(AuroraWavetable.Build(cycle, out var table) == AuroraWavetableResult.Ok && table is not null);
    using (table!)
    {
        var info = table!.GetInfo();
        Require(info.Frames == 1 && info.Origin == 1);
        float[] samples = table.ReadFrames();
        Require(samples.Length == 2048 && samples[512] == 1 && samples[1536] == -1);
    }
    Call("nota_aurora_table_build");

    var track = engine.Tracks.AddAudio();
    Require(track.Devices.GetBuiltinDeviceParameterDefault(4, 2) == 100);
    Require(track.Devices.GetBuiltinDeviceParameterFlags(0, 64) == (1u << 2));
    Call("nota_builtin_device_param_default");
    Call("nota_builtin_device_param_flags");

    const string countEntry = "nota_engine_master_volume_automation_count";
    Require(ReadMasterVolumeAutomationCount(engine, countEntry) == 0);
    engine.Mixer.SetMasterVolumeAutomation([new(0, 0.25f), new(2, 0.75f)]);
    Require(ReadMasterVolumeAutomationCount(engine, countEntry) == 2);
    Call(countEntry);
}

static void VerifyFrozenPlugin(string directory)
{
    const string id = "Synthetic.ManagedPlayback.Instrument";
    File.WriteAllText(Path.Combine(directory, "plugins.xml"), $"""
        <KNOWNPLUGINS>
          <PLUGIN name="Synthetic Instrument" format="VST3" isInstrument="1"
            file="/synthetic/ManagedPlaybackInstrument.vst3" notaId="{id}"/>
        </KNOWNPLUGINS>
        """);
    File.WriteAllText(Path.Combine(directory, "plugins-froze-nota.txt"), id + "\n");
    Engine.SetDataDirectory(directory);
    using var engine = new Engine();
    int count = engine.Tracks.Count;
    bool rejected = false;
    try { _ = engine.Tracks.AddPluginInstrument(-1); }
    catch (InvalidOperationException error) when (error.Message == "Failed to load plugin instrument.")
    {
        rejected = true;
    }
    Require(rejected && engine.Tracks.Count == count);
    int index = PluginHost.FindIndex(id);
    Require(index >= 0);
    PluginHost.SetAutoloadScope(true);
    try
    {
        var instrument = engine.Tracks.AddPluginInstrument(index);
        Require(instrument.Id > 0 && engine.Tracks.Count == count + 1 && instrument.Devices.InstrumentPluginId == id);
        Require(engine.WaitForPluginLoads(1000) == 0 && engine.ServicePluginLoads() == 0);
        Require(instrument.Devices.GetPluginLoadStatus(-1) is { State: PluginLoadState.Failed, ReasonCode: 5 });
    }
    finally
    {
        PluginHost.SetAutoloadScope(false);
    }
    Call("nota_engine_add_plugin_instrument_track");
    Call("nota_engine_plugin_loads_service");
    Call("nota_engine_plugin_loads_wait");
}

static int ReadMasterVolumeAutomationCount(Engine engine, string entry)
{
    const BindingFlags member = BindingFlags.NonPublic;
    var assembly = typeof(Engine).Assembly;
    var handle = typeof(Engine).GetProperty("Handle", member | BindingFlags.Instance)
        ?? throw new MissingMemberException("Engine.Handle");
    var native = assembly.GetType("Nota.Engine.Interop.NativeMethods", throwOnError: true)!;
    var import = native.GetMethod("MasterVolumeAutomationCount", member | BindingFlags.Static,
        binder: null, types: [handle.PropertyType], modifiers: null)
        ?? throw new MissingMethodException(native.FullName, "MasterVolumeAutomationCount");
    Require(import.ReturnType == typeof(int) && import.GetCustomAttribute<LibraryImportAttribute>()?.EntryPoint == entry);
    return (int)import.Invoke(null, [handle.GetValue(engine)])!;
}

static void WriteWave(string path, float[] pcm, bool floatingPoint = false, short channels = 1)
{
    using var writer = new BinaryWriter(File.Create(path));
    short sampleBytes = floatingPoint ? (short)4 : (short)2;
    writer.Write("RIFF"u8);
    writer.Write(36 + pcm.Length * sampleBytes);
    writer.Write("WAVEfmt "u8);
    writer.Write(16);
    writer.Write(floatingPoint ? (short)3 : (short)1);
    writer.Write(channels);
    writer.Write(48000);
    writer.Write(48000 * sampleBytes * channels);
    writer.Write((short)(sampleBytes * channels));
    writer.Write((short)(sampleBytes * 8));
    writer.Write("data"u8);
    writer.Write(pcm.Length * sampleBytes);
    foreach (float value in pcm)
        if (floatingPoint) writer.Write(value);
        else writer.Write((short)(value * 32768));
}

static void Call(string name) => Console.WriteLine("call " + name);

static void Require(bool condition, [System.Runtime.CompilerServices.CallerArgumentExpression(nameof(condition))] string? expression = null)
{
    if (!condition) throw new InvalidOperationException("Managed playback ABI assertion failed for " + expression);
}
