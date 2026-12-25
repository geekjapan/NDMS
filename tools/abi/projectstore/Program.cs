// SPDX-License-Identifier: AGPL-3.0-only

using System.Runtime.InteropServices;
using System.Text.Json.Nodes;
using Nota.Application;
using Nota.Application.Samples;
using Nota.Engine;
using Nota.Infrastructure;

Check(args.Length == 1, "Expected the synthetic fixture workspace.");
var workspace = args[0];
var source = Path.Combine(workspace, "source.nota");
var saved = Path.Combine(workspace, "saved.nota");
var baseline = Manifest(source);
var uid = baseline["uid"]?.GetValue<string>();
Check(!string.IsNullOrEmpty(uid), "The synthetic bundle needs a UID.");
Check(Engine.Version.EndsWith("-ndms", StringComparison.Ordinal), "Expected the Rust ABI library.");
Engine.SetDataDirectory(Path.Combine(workspace, "settings"));
using var engine = new Engine();
var store = new ProjectStore(new ProjectReset(engine.Reset), engine.Tracks, engine.Transport,
    engine.Mixer, engine.Midi, engine.Session, engine.Audio, new SampleProvenance(engine.Tracks));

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
