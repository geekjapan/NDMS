// SPDX-License-Identifier: AGPL-3.0-only

using System.Diagnostics;
using System.Text.Json;
using System.Text.Json.Nodes;
using Nota.Application;
using Nota.Application.Samples;
using Nota.Engine;
using Nota.Infrastructure;

const int notes = 1000;
const int versions = 100;
Engine.SetDataDirectory(Environment.GetEnvironmentVariable("NOTA_DATA_DIR")
    ?? throw new InvalidOperationException("Expected an isolated NOTA_DATA_DIR."));
using var engine = new Engine();
var store = new ProjectStore(new ProjectReset(engine.Reset), engine.Tracks, engine.Transport,
    engine.Mixer, engine.Midi, engine.Session, engine.Audio, new SampleProvenance(engine.Tracks));
var history = new ProjectHistory("P05-P07 fixed-original probe");
var clock = new TransportState(120, 1, false, false);
ProjectLoadResult loaded = default;
long Ns(long start) => (long)Stopwatch.GetElapsedTime(start).TotalNanoseconds;
Track TrackAt(int index) => engine.Tracks.At(index) ?? throw new InvalidOperationException("Track not loaded");

void Load(string path)
{
    loaded = store.Load(path);
    Require(loaded.Warnings.Count == 0 && engine.Tracks.Count == 2, "Original load warnings or track count");
}

static void Require(bool condition, string error)
{
    if (!condition) throw new InvalidOperationException(error);
}

static void CopyBundle(string from, string to)
{
    Directory.CreateDirectory(to);
    foreach (var path in Directory.GetFiles(from)) File.Copy(path, Path.Combine(to, Path.GetFileName(path)));
    foreach (var path in Directory.GetDirectories(from)) CopyBundle(path, Path.Combine(to, Path.GetFileName(path)));
}

void ValidateNotes(MidiNote[] actual, double delta)
{
    Require(actual.Length == notes, "Note count differs");
    for (var index = 0; index < notes; index++)
        Require(actual[index] == new MidiNote(48 + index % 24, index / 8.0 + delta, 0.0625, 0.5f),
            $"Note {index} differs");
}

object Execute(JsonElement request)
{
    string Get(string key) => request.GetProperty(key).GetString()!;
    var operation = Get("op");
    switch (operation)
    {
        case "ping":
        {
            var start = Stopwatch.GetTimestamp();
            return new { timer_ns = Ns(start) };
        }
        case "seed":
        {
            var track = engine.Tracks.AddInstrument();
            var clip = track.Clips.AddMidi(0, 128);
            track.Clips.SetNotes(clip, Enumerable.Range(0, notes)
                .Select(i => new MidiNote(48 + i % 24, i / 8.0, 0.0625, 0.5f)).ToArray());
            engine.Tracks.AddAudio();
            Require(store.Save(clock, Get("base")).Count == 0, "Synthetic base save warnings");
            Load(Get("base"));
            ValidateNotes(TrackAt(0).Clips.GetNotes(0), 0);
            TrackAt(1).Clips.AddAudio(Get("wav"), 0);
            var bundle = Get("history");
            Require(store.Save(clock, bundle).Count == 0, "Synthetic audio save warnings");
            var manifestPath = Path.Combine(bundle, "project.json");
            var manifest = JsonNode.Parse(File.ReadAllText(manifestPath))!;
            for (var index = 0; index < versions; index++)
            {
                manifest["transport"]!["bpm"] = 120 + index;
                if (index == versions - 1) manifest["tracks"]![1]!["audioClips"] = new JsonArray();
                File.WriteAllText(manifestPath, manifest.ToJsonString());
                File.WriteAllText(Path.Combine(bundle, "history-probe.json"), index.ToString());
                Require(history.Commit(bundle, $"version-{index:D3}") is not null, "Version deduplicated unexpectedly");
            }
            return new { notes, versions };
        }
        case "prepare_edit":
            Load(Get("base"));
            engine.History.Clear();
            return new { ready = true };
        case "edit":
        {
            var track = TrackAt(0);
            var clip = track.Clips;
            var t = Stopwatch.GetTimestamp();
            var moved = clip.GetNotes(0).Select(note => note with { StartBeat = note.StartBeat + 1 }).ToArray();
            var prepare_ns = Ns(t);
            t = Stopwatch.GetTimestamp();
            engine.History.BeginGroup();
            try { clip.SetNotes(0, moved); }
            finally { engine.History.EndGroup(); }
            var commit_ns = Ns(t);
            t = Stopwatch.GetTimestamp();
            var after = clip.GetNotes(0);
            var moved_state_ns = Ns(t);
            ValidateNotes(after, 1);
            t = Stopwatch.GetTimestamp();
            Require(engine.History.Undo(), "Expected one undo entry");
            var restored = clip.GetNotes(0);
            var undo_state_ns = Ns(t);
            ValidateNotes(restored, 0);
            Require(!engine.History.CanUndo && engine.History.CanRedo, "Undo did not restore baseline in one operation");
            return new { prepare_ns, commit_ns, moved_state_ns, undo_state_ns, verified = notes };
        }
        case "prepare_save":
            Load(Get("base"));
            TrackAt(1).Clips.AddAudio(Get("wav"), 0);
            return new { ready = true };
        case "save":
        {
            var t = Stopwatch.GetTimestamp();
            Require(store.Save(loaded.Transport, Get("out")).Count == 0, "Save warnings");
            return new { save_ns = Ns(t) };
        }
        case "reopen":
        {
            var t = Stopwatch.GetTimestamp();
            Load(Get("out"));
            var reopen_ns = Ns(t);
            ValidateNotes(TrackAt(0).Clips.GetNotes(0), 0);
            var track = TrackAt(1);
            Require(engine.Tracks.TryGetClipSnapshot(track.Id, 0, out _), "Audio clip did not reopen");
            return new { reopen_ns, verified = notes };
        }
        case "history":
        {
            var source = Get("history");
            var output = Get("out");
            var t = Stopwatch.GetTimestamp();
            var graph = history.Read(source);
            var list_ns = Ns(t);
            Require(graph.Versions.Count == versions && graph.Head == graph.Versions[^1].Id, "Wrong history graph");
            var selected = graph.Versions[37];
            Require(selected.Parent == graph.Versions[36].Id && selected.Note == "version-037", "Wrong history node");
            t = Stopwatch.GetTimestamp();
            CopyBundle(source, output);
            var isolation_ns = Ns(t);
            t = Stopwatch.GetTimestamp();
            history.Checkout(output, selected.Id);
            var checkout_ns = Ns(t);
            t = Stopwatch.GetTimestamp();
            Load(output);
            var editable_ns = Ns(t);
            ValidateNotes(TrackAt(0).Clips.GetNotes(0), 0);
            Require(loaded.Transport.Bpm == 157, "Wrong restored tempo");
            return new { list_ns, isolation_ns, checkout_ns, editable_ns,
                restore_ns = isolation_ns + checkout_ns + editable_ns, selected = selected.Id };
        }
        default:
            throw new ArgumentException($"Unknown operation {operation}");
    }
}

while (Console.ReadLine() is { } line)
{
    using var request = JsonDocument.Parse(line);
    Console.WriteLine(JsonSerializer.Serialize(Execute(request.RootElement)));
}
