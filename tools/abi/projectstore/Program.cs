// SPDX-License-Identifier: AGPL-3.0-only

using System.Runtime.InteropServices;
using System.Text.Json.Nodes;
using Nota.Application;
using Nota.Application.Samples;
using Nota.Engine;
using Nota.Infrastructure;

Check(args.Length == 1 || (args.Length == 2 && args[1] == "rollback"),
    "Expected the synthetic fixture workspace and optional rollback mode.");
if (args.Length == 2)
{
    Rollback(args[0]);
    return;
}
var workspace = args[0];
var source = Path.Combine(workspace, "source.nota");
var saved = Path.Combine(workspace, "saved.nota");
var baseline = Manifest(source);
var uid = baseline["uid"]?.GetValue<string>();
Check(!string.IsNullOrEmpty(uid), "The synthetic bundle needs a UID.");
Check(Engine.Version.EndsWith("-ndms", StringComparison.Ordinal), "Expected the Rust ABI library.");
Engine.SetDataDirectory(Path.Combine(workspace, "settings"));
using var engine = new Engine();
var store = OpenStore(engine);

Console.WriteLine("phase load");
var loaded = store.Load(source);
CheckWarnings(loaded.Warnings, "Load");
Check(engine.Tracks.Count == 1, "Expected one track in the loaded fixture.");
Console.WriteLine("phase render-before-save");
Render(engine, Path.Combine(workspace, "before.pcm"));

const string sampleTrackName = "合成インパルス";
var track = engine.Tracks.At(0) ?? throw new InvalidOperationException("Missing expected track.");
track.Name = sampleTrackName;
Check(track.Name == sampleTrackName, "UTF-8 track name did not survive edit.");

Console.WriteLine("phase save-as");
CheckWarnings(store.Save(loaded.Transport, saved), "Save As");
var savedManifest = Manifest(saved);
Check((int?)savedManifest["formatVersion"] == 39, "Save As wrote the wrong format version.");
Check((string)savedManifest["uid"] == uid, "Save As changed the bundle UID.");
Check((string)savedManifest["tracks"]?[0]?["name"] == sampleTrackName, "Save As lost the track edit.");

Console.WriteLine("phase reopen");
var reopened = store.Load(saved);
CheckWarnings(reopened.Warnings, "Reopen");
Check(engine.Tracks.Count == 1 && engine.Tracks.At(0)?.Name == sampleTrackName,
    "Reopen lost the track edit.");
Console.WriteLine("phase render-after-save");
Render(engine, Path.Combine(workspace, "after.pcm"));
Console.WriteLine("PASS unchanged ProjectStore load, Save As, reopen and render");

static ProjectStore OpenStore(Engine engine) =>
    new(new ProjectReset(engine.Reset), engine.Tracks, engine.Transport,
        engine.Mixer, engine.Midi, engine.Session, engine.Audio, new SampleProvenance(engine.Tracks));

static void Rollback(string workspace)
{
    const string originalVersion = "0.42.1";
    const string uid = "2ccb2eb5-0561-4051-a9ec-45b007cdb9d9";
    var bundle = Path.Combine(workspace, "original.nota");
    var version = Engine.Version;
    Check(version == originalVersion, $"Expected Nota {originalVersion}, got {version}.");
    Engine.SetDataDirectory(Path.Combine(workspace, "settings"));
    using var engine = new Engine();
    var store = OpenStore(engine);
    var history = new ProjectHistory(version);

    Console.WriteLine("phase original-load");
    ReadSong("最新版", 96, 0.25f, "current", "original-current.pcm");

    Console.WriteLine("phase original-history");
    var state = history.Read(bundle);
    Check(state.Versions.Count == 2, "Expected two saved versions.");
    var (first, last) = (state.Versions[0], state.Versions[1]);
    Check(first.Parent is null && last.Parent == first.Id && state.Head == last.Id && first.Id != last.Id,
        "History ancestry or head was lost.");
    Check(first.Note == "first" && last.Note == "second", "History notes were lost.");
    Check(state.Versions.All(entry => entry.CanOpen && entry.ProjectFormat == 39),
        "Expected both saved versions to open as v39.");

    Console.WriteLine("phase original-checkout-first");
    history.Checkout(bundle, first.Id);
    Check(history.Read(bundle).Head == first.Id, "The first checkout did not update the head.");
    ReadSong("初版", 120, 0.5f, "first", "original-first.pcm");

    Console.WriteLine("phase original-checkout-current");
    history.Checkout(bundle, last.Id);
    Check(history.Read(bundle).Head == last.Id, "The current checkout did not update the head.");
    ReadSong("最新版", 96, 0.25f, "current", "original-return.pcm");
    Console.WriteLine("PASS original ProjectStore and ProjectHistory rollback");
    return;

    void ReadSong(string name, double bpm, float volume, string layout, string pcm)
    {
        var loaded = store.Load(bundle);
        CheckWarnings(loaded.Warnings, $"Load {name}");
        Check(loaded.MissingPlugins.Count == 0 && !loaded.TempoClamped, "Unexpected load fallback.");
        Check(store.ProjectUid == uid, "The saved song UID changed.");
        var track = engine.Tracks.At(0) ?? throw new InvalidOperationException("Missing expected track.");
        Check(engine.Tracks.Count == 1 && track.Name == name
            && track.TryGetSnapshot(out var trackState) && trackState.Volume == volume,
            "Track name or mixer level was lost.");
        Check(loaded.Transport.Bpm == bpm && !loaded.Transport.PanLawLegacy,
            $"Expected saved tempo {bpm} and current pan law flag, got {loaded.Transport.Bpm} and {loaded.Transport.PanLawLegacy}.");
        Check(engine.Mixer.PanLaw == PanLaw.Balance, $"Unexpected pan law {engine.Mixer.PanLaw}.");
        var device = track.Devices.AudioEffectAt(0);
        Check(track.Devices.AudioEffectCount == 1 && device is not null
            && device.GetInfo().BuiltinKind == 4 && device.IsBypassed
            && device.ReadParameter(0).Value == -12f && device.ReadParameter(2).Value == 75f,
            "The built-in Utility effect lost its state.");
        var sidecar = JsonNode.Parse(File.ReadAllText(Path.Combine(bundle, "window-layout.json")));
        Check(sidecar?["layout"]?.GetValue<string>() == layout, "The version's settings sidecar was lost.");
        Render(engine, Path.Combine(workspace, pcm));
        Check(engine.Transport.Bpm == bpm, $"Expected playing tempo {bpm}, got {engine.Transport.Bpm}.");
    }
}

static JsonNode Manifest(string bundle) => JsonNode.Parse(File.ReadAllText(Path.Combine(bundle, "project.json")))
    ?? throw new InvalidOperationException("Missing project manifest.");

static void CheckWarnings(IEnumerable<string> warnings, string operation)
{
    var observed = string.Join('\n', warnings);
    Check(observed.Length == 0, $"{operation} returned warnings\n{observed}");
}

static void Render(Engine engine, string path)
{
    Check(BitConverter.IsLittleEndian, "Expected a little-endian test host.");
    var pcm = new float[8192 * 2];
    engine.SetOfflineRender(true, 48000);
    engine.Transport.Seek(0);
    engine.Transport.Play();
    for (var offset = 0; offset < pcm.Length; offset += 128 * 2)
        engine.RenderOffline(pcm.AsSpan(offset, 128 * 2));
    engine.Transport.Stop();
    engine.SetOfflineRender(false);
    Check(pcm.All(float.IsFinite), "Expected finite PCM.");
    File.WriteAllBytes(path, MemoryMarshal.AsBytes(pcm.AsSpan()).ToArray());
}

static void Check(bool condition, string detail)
{
    if (!condition) throw new InvalidOperationException(detail);
}
