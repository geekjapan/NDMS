// SPDX-License-Identifier: AGPL-3.0-only

using System.Globalization;
using System.Runtime.InteropServices;
using System.Text.Json.Nodes;
using Nota.Application;
using Nota.Application.Samples;
using Nota.Engine;
using Nota.Infrastructure;

CultureInfo.CurrentCulture = CultureInfo.InvariantCulture;
Require(BitConverter.IsLittleEndian, "The PCM capture requires a little-endian host.");
Engine.SetDataDirectory(Environment.GetEnvironmentVariable("NOTA_DATA_DIR")
    ?? throw new InvalidOperationException("NOTA_DATA_DIR is required."));
using var engine = new Engine();
var store = new ProjectStore(new ProjectReset(engine.Reset), engine.Tracks, engine.Transport,
    engine.Mixer, engine.Midi, engine.Session, engine.Audio, new SampleProvenance(engine.Tracks));

if (args is ["--check-save-as", var bundle, var pcm])
{
    var document = ProjectService.Load(bundle);
    Require(document.FormatVersion == 39 && ExtraProbe(Manifest(bundle)) == 7
        && ExtraProbe(JsonNode.Parse(ProjectService.SerializeManifest(document))) == 7,
        "The isolated Save As bundle must preserve v39 and extraProbe=7.");
    RenderBundle(engine, store, bundle, pcm);
    Console.WriteLine("PASS original ProjectStore loaded the isolated Save As bundle.");
    return;
}

Require(args.Length == 2, "Expected the impulse WAV and results directory.");
var results = args[1];
CheckVersions(Path.Combine(results, "format-cases"));

var source = Path.Combine(results, "source.nota");
var copy = Path.Combine(results, "copy.nota");
engine.Transport.SetBpm(120);
var track = engine.Tracks.AddAudio();
track.Clips.AddAudio(args[0], 0);
track.SetVolume(0.5f);
var state = new TransportState(120, 1, false, false);
Require(store.Save(state, source).Count == 0, "Initial save warnings.");

var sourceManifest = Path.Combine(source, ProjectService.ManifestName);
var sourceJson = Manifest(source);
sourceJson["extraProbe"] = 7;
var saved = sourceJson.ToJsonString();
File.WriteAllText(sourceManifest, saved);
var direct = JsonNode.Parse(ProjectService.SerializeManifest(ProjectService.Load(source)));
var loaded = store.Load(source);
Require(loaded.Warnings.Count == 0 && store.Save(loaded.Transport, copy).Count == 0,
    "Roundtrip warnings.");
var roundtrip = Manifest(copy);
Require(engine.Tracks.Count == 1 && File.ReadAllText(sourceManifest) == saved
    && (string)sourceJson["uid"] == (string)roundtrip["uid"], "Roundtrip changed the source or UID.");
Require(ExtraProbe(direct) == 7 && roundtrip["extraProbe"] is null,
    "Unexpected handling of the unknown manifest field.");
Console.WriteLine("ProjectStore: source v39, tracks=1, uid unchanged, source untouched, direct extraProbe=7, engine recapture extraProbe=absent");

var sourcePcm = Path.Combine(results, "source.nota.pcm");
var copyPcm = Path.Combine(results, "copy.nota.pcm");
RenderBundle(engine, store, source, sourcePcm);
RenderBundle(engine, store, copy, copyPcm);
Require(File.ReadAllBytes(sourcePcm).SequenceEqual(File.ReadAllBytes(copyPcm)),
    "PCM changed after Save As.");
Console.WriteLine("PASS 8192 stereo frames identical after saving to a different bundle and reopening.");

static void CheckVersions(string root)
{
    for (var version = 0; version <= 40; version++)
    {
        var bundle = Path.Combine(root, version == 0 ? "missing-version" : $"v{version}");
        Directory.CreateDirectory(bundle);
        var input = new JsonObject { ["extraProbe"] = 7, ["transport"] = new JsonObject { ["bpm"] = 88 } };
        if (version > 0)
            input["formatVersion"] = version;
        if (version == 33)
            input["tempoPoints"] = JsonNode.Parse("""[{"beat":0,"bpm":100},{"beat":4,"bpm":140}]""");
        var manifest = Path.Combine(bundle, ProjectService.ManifestName);
        var original = input.ToJsonString();
        File.WriteAllText(manifest, original);

        ProjectDocument document;
        try
        {
            document = ProjectService.Load(bundle);
        }
        catch (NotSupportedException) when (version == 40)
        {
            Require(File.ReadAllText(manifest) == original, "v40 changed on refusal.");
            Console.WriteLine("v40 refused");
            continue;
        }
        Require(version < 40 && document.FormatVersion == 39, $"Unexpected v{version} migration.");
        var output = JsonNode.Parse(ProjectService.SerializeManifest(document));
        Require(ExtraProbe(output) == 7 && File.ReadAllText(manifest) == original,
            $"v{version} changed the source or extraProbe.");
        if (version <= 20)
            Require((string)output["mixer"]["panLaw"] == "balance" && (bool)output["mixer"]["panLawLegacy"],
                $"v{version} did not select legacy pan.");
        if (version == 33)
        {
            var lane = output["master"]["automation"][0];
            Require(output["tempoPoints"] is null && (int)lane["target"] == 6
                && (double)output["transport"]["bpm"] == 100
                && JsonNode.DeepEquals(lane["points"], JsonNode.Parse("""
                    [{"beat":0,"value":100,"curve":0},{"beat":4,"value":100,"curve":0},{"beat":4,"value":140,"curve":0}]
                    """)), "v33 tempo migration differs.");
            Console.WriteLine($"v33 tempo lane {lane.ToJsonString()}");
        }
    }
    Console.WriteLine("PASS ProjectService.Load + SerializeManifest: no version and v1..v39 -> v39 (40 minimal documents), extraProbe retained, legacy pan for missing/v1..v20, sources untouched.");
}

static void RenderBundle(Engine engine, ProjectStore store, string bundle, string output)
{
    const int frames = 8192;
    const int channels = 2;
    const int block = 128;
    Require(store.Load(bundle).Warnings.Count == 0 && engine.Tracks.Count == 1,
        "Reopened bundle must load one track without warnings.");
    engine.SetOfflineRender(true, 48000);
    engine.Transport.Seek(0);
    engine.Transport.Play();
    var pcm = new float[frames * channels];
    for (var offset = 0; offset < pcm.Length; offset += block * channels)
        engine.RenderOffline(pcm.AsSpan(offset, block * channels));
    engine.Transport.Stop();
    engine.SetOfflineRender(false);

    Require(pcm.All(float.IsFinite), "Non-finite PCM sample.");
    var peaks = Enumerable.Range(0, channels)
        .Select(channel => Enumerable.Range(0, frames).MaxBy(frame => Math.Abs(pcm[channels * frame + channel])))
        .ToArray();
    var left = pcm[channels * peaks[0]];
    var right = pcm[channels * peaks[1] + 1];
    Require(peaks.SequenceEqual(new[] { 257, 513 }) && left > 0 && right < 0,
        "Expected signed peaks at frames 257 and 513.");
    Console.WriteLine($"{Path.GetFileName(bundle)} peak frames={peaks[0]},{peaks[1]} values={left},{right}");
    File.WriteAllBytes(output, MemoryMarshal.AsBytes(pcm.AsSpan()).ToArray());
}

static JsonNode Manifest(string bundle) => JsonNode.Parse(File.ReadAllText(Path.Combine(bundle, ProjectService.ManifestName)));
static int? ExtraProbe(JsonNode manifest) => (int?)manifest?["extraProbe"];
static void Require(bool condition, string message)
{
    if (!condition)
        throw new InvalidOperationException(message);
}
