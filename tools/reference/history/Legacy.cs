// SPDX-License-Identifier: AGPL-3.0-only

using System.Text.Json;
using Nota.Infrastructure;

if (args.Length != 3 || args[0] is not ("write" or "read" or "edited"))
    throw new ArgumentException("Expected write, read, or edited, followed by the bundle path and writer version.");

var (mode, bundle, writerVersion) = (args[0], Path.GetFullPath(args[1]), int.Parse(args[2]));
const string Marker = "灯台 Écho";
var notes = new[]
{
    new NoteDto { Pitch = 69, Start = 0, Length = 0.5, Velocity = 0.875f },
    new NoteDto { Pitch = 74, Start = 0.75, Length = 1.5, Velocity = 0.5f },
};

if (mode == "write")
{
    if (Directory.Exists(bundle)) throw new IOException("Refusing to overwrite an existing bundle.");
    var document = new ProjectDocument { SceneCount = 4 };
    if (document.FormatVersion != writerVersion) throw new InvalidDataException("Unexpected writer format.");
    document.Transport.Bpm = 137.5;
    document.Extra = new()
    {
        ["ndmsLegacyProbe"] = JsonSerializer.SerializeToElement(new { marker = Marker, source = writerVersion }),
    };
    var track = new TrackDto
    {
        Name = Marker, Type = 1, Volume = 0.75f, Instrument = new InstrumentDto { Kind = 0 },
    };
    track.MidiClips.Add(new MidiClipDto { Name = "八分", LengthBeats = 4, Notes = notes });
    document.Tracks.Add(track);
    if (document.SampleRefs.Count != 0 || document.StateBlobs.Count != 0)
        throw new InvalidDataException("Expected a bundle without samples or plug-in state.");
    ProjectService.Save(document, bundle, null!);
}

var loaded = ProjectService.Load(bundle);
var item = loaded.Tracks.Single();
var clip = item.MidiClips.Single();
if (loaded.Extra is null || !loaded.Extra.TryGetValue("ndmsLegacyProbe", out var extra))
    throw new InvalidDataException("Missing unknown project field.");
if (loaded.FormatVersion != ProjectService.CurrentFormatVersion || loaded.SceneCount != 4 ||
    loaded.Transport.Bpm != 137.5 || item.Type != 1 || item.Name != Marker || item.Instrument?.Kind != 0 ||
    item.Volume != (mode == "edited" ? 0.625f : 0.75f) ||
    clip.Name != "八分" || !clip.Active || clip.StartBeat != 0 || clip.LengthBeats != 4 ||
    !clip.Notes.Select(note => (note.Pitch, note.Start, note.Length, note.Velocity))
        .SequenceEqual(notes.Select(note => (note.Pitch, note.Start, note.Length, note.Velocity))) ||
    extra.GetProperty("marker").GetString() != Marker || extra.GetProperty("source").GetInt32() != writerVersion)
    throw new InvalidDataException($"Unexpected project data after {mode} for v{writerVersion}.");

Console.WriteLine($"PASS {mode} v{writerVersion} loaded as v{loaded.FormatVersion}");
