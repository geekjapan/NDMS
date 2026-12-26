// SPDX-License-Identifier: AGPL-3.0-only
using System.Globalization;
using System.Runtime.InteropServices;
using System.Text.Json;
using Nota.Application;
using Nota.Application.Samples;
using Nota.Engine;
using Nota.Infrastructure;

CultureInfo.CurrentCulture = CultureInfo.InvariantCulture;
Engine.SetDataDirectory(Environment.GetEnvironmentVariable("NOTA_DATA_DIR")
    ?? throw new InvalidOperationException("Set a dedicated synthetic NOTA_DATA_DIR."));
using var engine = new Engine();
var store = new ProjectStore(new ProjectReset(engine.Reset), engine.Tracks, engine.Transport,
    engine.Mixer, engine.Midi, engine.Session, engine.Audio, new SampleProvenance(engine.Tracks));

var history = new ProjectHistory(typeof(Engine).Assembly.GetName().Version!.ToString());

switch (args)
{
    case ["author", var authorVersion, var wav, var bundle, var pcm]:
        Require(!Directory.Exists(bundle), "Writer destination already exists.");
        engine.Transport.SetBpm(120);
        var track = engine.Tracks.AddAudio();
        track.Clips.AddAudio(wav, 0);
        track.Clips.AddAudio(wav, 0.25);
        track.SetVolume(0.5f);
        Require(store.Save(new TransportState(120, 1, false, false), bundle).Count == 0,
            "Real ProjectStore.Save returned warnings.");
        using (var manifest = ReadManifest(bundle))
        {
            Require(manifest.RootElement.GetProperty("formatVersion").GetInt32() == int.Parse(authorVersion),
                "Unexpected raw format from ProjectStore.Save.");
        }
        Console.WriteLine($"ProjectStore.Save raw v{authorVersion}, engine assembly {typeof(Engine).Assembly.GetName().Version}");
        RenderBundle(bundle, pcm, 0.5f);
        break;
    case ["render", var bundle, var pcm, var volume]:
        RenderBundle(bundle, pcm, float.Parse(volume));
        break;
    case ["history-read", var bundle]:
        Console.WriteLine(JsonSerializer.Serialize(history.Read(bundle),
            new JsonSerializerOptions { PropertyNamingPolicy = JsonNamingPolicy.CamelCase }));
        break;
    case ["history-checkout", var bundle, var version, var pcm, var volume]:
        history.Checkout(bundle, version);
        RenderBundle(bundle, pcm, float.Parse(volume));
        break;
    case ["history-commit", var bundle, var note, var volume]:
        var loaded = store.Load(bundle);
        Require(loaded.Warnings.Count == 0 && engine.Tracks.Count == 1, "Cannot load parent for Nota commit.");
        engine.Tracks.At(0)!.SetVolume(float.Parse(volume));
        Require(store.Save(loaded.Transport, bundle).Count == 0, "Nota branch save returned warnings.");
        Require(history.Commit(bundle, note) is not null, "Nota branch did not record a new version.");
        break;
    default:
        throw new InvalidOperationException("Expected author, render, history-read, history-checkout or history-commit.");
}

void RenderBundle(string bundle, string pcmFile, float expectedVolume)
{
    var loaded = store.Load(bundle);
    Require(loaded.Warnings.Count == 0, "ProjectStore.Load warnings: " + string.Join("; ", loaded.Warnings));
    Require(engine.Tracks.Count == 1, "Expected one audio track.");
    using var manifest = ReadManifest(bundle);
    var items = manifest.RootElement.GetProperty("tracks");
    Require(items[0].GetProperty("audioClips").GetArrayLength() == 2
        && items[0].GetProperty("volume").GetSingle() == expectedVolume, "Clips or saved track level differ.");
    const int frameCount = 8192;
    const int blockSamples = 256;
    engine.SetOfflineRender(true, 48000);
    engine.Transport.Seek(0);
    engine.Transport.Play();
    var pcm = new float[frameCount * 2];
    for (var i = 0; i < pcm.Length; i += blockSamples)
        engine.RenderOffline(pcm.AsSpan(i, blockSamples));
    engine.Transport.Stop();
    Require(pcm.All(float.IsFinite), "Nonfinite PCM.");
    Require(pcm[2 * 257] > 0 && pcm[2 * 513 + 1] < 0 && pcm[2 * 6257] > 0 && pcm[2 * 6513 + 1] < 0,
        "PCM is silent or impulse alignment differs.");
    using var output = new FileStream(pcmFile, FileMode.CreateNew, FileAccess.Write);
    output.Write(MemoryMarshal.AsBytes(pcm.AsSpan()));
    Console.WriteLine($"ProjectStore.Load {Path.GetFileName(bundle)} raw v{manifest.RootElement.GetProperty("formatVersion").GetInt32()}, warnings=0, 8192 frames, peaks={pcm[514]},{pcm[1027]},{pcm[12514]},{pcm[13027]}");
}

static JsonDocument ReadManifest(string bundle) => JsonDocument.Parse(File.ReadAllBytes(Path.Combine(bundle, "project.json")));
static void Require(bool condition, string message)
{
    if (!condition) throw new InvalidOperationException(message);
}
