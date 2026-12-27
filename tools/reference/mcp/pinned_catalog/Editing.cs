// SPDX-License-Identifier: AGPL-3.0-only

using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text.Json;
using Nota.Mcp;
using Nota.Mcp.Tools;
using Engine = Nota.Engine.Engine;

internal static class Editing
{
    public static object Observe(string revision, string library, string capture, string data)
    {
        using var manifest = JsonDocument.Parse(File.ReadAllText(capture));
        var input = manifest.RootElement;
        var expectedHash = input.GetProperty("library").GetProperty("sha256").GetString();
        library = Path.GetFullPath(library);
        using var stream = File.OpenRead(library);
        string hash = Convert.ToHexStringLower(SHA256.HashData(stream));
        if (input.GetProperty("original_commit").GetString() != revision || hash != expectedHash)
            throw new ArgumentException("The native library does not match the pinned capture");

        data = Path.GetFullPath(data);
        if (!Directory.Exists(data) || Directory.EnumerateFileSystemEntries(data).Any())
            throw new ArgumentException("Use an empty private engine data directory");
        NativeLibrary.SetDllImportResolver(typeof(Engine).Assembly, (name, _, _) =>
            name == "nota_engine" ? NativeLibrary.Load(library) : IntPtr.Zero);
        Engine.SetDataDirectory(data);

        var dispatch = new SyncDispatch();
        var refresh = new NoRefresh();
        var observed = new Dictionary<string, object>();
        using (var engine = new Engine())
        {
            var tracks = new TrackTools(engine.Tracks, engine.Mixer, engine.History, dispatch, refresh);
            var project = new ProjectTools(engine.Tracks, engine.Transport, engine.History, dispatch, refresh);
            int id = tracks.AddAudioTrack().GetAwaiter().GetResult();
            ProjectTools.TrackInfo Read() =>
                project.GetOverview().GetAwaiter().GetResult().Tracks.Single(track => track.Id == id);

            observed.Add("add_audio_track", new { name = Read().Name });
            tracks.RenameTrack(id, "Synthetic start").GetAwaiter().GetResult();

            void Step<T>(string name, Func<Task> edit, Func<ProjectTools.TrackInfo, T> select)
            {
                engine.History.Clear();
                T before = select(Read());
                edit().GetAwaiter().GetResult();
                var afterState = Read();
                T after = select(afterState);
                bool undone = project.Undo().GetAwaiter().GetResult();
                T undo = select(Read());
                bool redone = project.Redo().GetAwaiter().GetResult();
                T redo = select(Read());
                observed.Add(name, name == "set_track_solo"
                    ? new { before, after, undone, undo, redone, redo, mute_after = afterState.Muted }
                    : (object)new { before, after, undone, undo, redone, redo });
            }

            Step("rename_track", () => tracks.RenameTrack(id, "Synthetic edit"), row => row.Name);
            Step("set_track_volume", () => tracks.SetTrackVolume(id, 0.25f), row => row.Volume);
            Step("set_track_pan", () => tracks.SetTrackPan(id, -0.5f), row => row.Pan);
            Step("set_track_mute", () => tracks.SetTrackMute(id, true), row => row.Muted);
            Step("set_track_solo", () => tracks.SetTrackSolo(id, true), row => row.Soloed);
            Step("set_track_color", () => tracks.SetTrackColor(id, 6), row => row.ColorIndex);
        }
        using (var engine = new Engine())
        {
            var project = new ProjectTools(engine.Tracks, engine.Transport, engine.History, dispatch, refresh);
            var transport = new TransportTools(engine.Transport, engine.Recorder, engine.Mixer, engine.History, dispatch, refresh);
            TransportTools.TransportState Read()
            {
                // The original publishes authoring tempo after an audio block.
                Span<float> silence = stackalloc float[64];
                engine.RenderOffline(silence, 48000.0);
                return transport.GetTransport().GetAwaiter().GetResult();
            }
            double before = Read().Bpm;
            transport.SetTempo(136).GetAwaiter().GetResult();
            double after = Read().Bpm;
            bool undone = project.Undo().GetAwaiter().GetResult();
            double undo = Read().Bpm;
            observed.Add("set_tempo", new { before, after, undone, undo });

            object[] Loop()
            {
                var state = Read();
                return [state.LoopEnabled, state.LoopStart, state.LoopEnd];
            }
            transport.SetLoop(true, 4, 12).GetAwaiter().GetResult();
            object[] loopAfter = Loop();
            undone = project.Undo().GetAwaiter().GetResult();
            observed.Add("set_loop", new { after = loopAfter, undone, undo = Loop() });
        }
        using (var engine = new Engine())
        {
            var tracks = new TrackTools(engine.Tracks, engine.Mixer, engine.History, dispatch, refresh);
            var project = new ProjectTools(engine.Tracks, engine.Transport, engine.History, dispatch, refresh);
            int first = tracks.AddAudioTrack().GetAwaiter().GetResult();
            int bus = tracks.AddReturnTrack().GetAwaiter().GetResult();
            int last = tracks.AddAudioTrack().GetAwaiter().GetResult();
            var labels = new Dictionary<int, string> { [first] = "first", [bus] = "return", [last] = "last" };
            string[] Order() => project.GetOverview().GetAwaiter().GetResult()
                .Tracks.Select(track => labels[track.Id]).ToArray();
            var before = Order();
            engine.History.Clear();
            tracks.MoveTrack(first, 1).GetAwaiter().GetResult();
            var after = Order();
            if (!project.Undo().GetAwaiter().GetResult())
                throw new InvalidOperationException("The pinned reorder did not produce an Undo step");
            observed.Add("move_track_with_return", new { before, after, undo = Order() });
        }
        ObserveMidiEditing(observed, dispatch, refresh);
        ObserveTrackEditing(observed, dispatch, refresh);
        return new { nota_revision = revision, native_sha256 = hash, editing = observed };
    }

    private static object ObserveStep<T>(Engine engine, ProjectTools project, Func<Task> edit, Func<T> read)
    {
        engine.History.Clear();
        T before = read();
        edit().GetAwaiter().GetResult();
        T after = read();
        bool undone = project.Undo().GetAwaiter().GetResult();
        T undo = read();
        bool redone = project.Redo().GetAwaiter().GetResult();
        return new { before, after, undone, undo, redone, redo = read() };
    }

    private static void ObserveMidiEditing(Dictionary<string, object> observed, IEngineDispatch dispatch, IArrangementRefresh refresh)
    {
        using var engine = new Engine();
        var project = new ProjectTools(engine.Tracks, engine.Transport, engine.History, dispatch, refresh);
        var instruments = new InstrumentTools(engine.Tracks, engine.Mixer, engine.Audio, engine.History, dispatch, refresh);
        var midi = new MidiTools(engine.Tracks, engine.Transport, engine.Midi, engine.History, dispatch, refresh);
        int track = instruments.AddInstrumentTrack(6).GetAwaiter().GetResult();
        ProjectTools.TrackInfo Track() => project.GetOverview().GetAwaiter().GetResult().Tracks.Single(row => row.Id == track);
        var instrument = Track();
        observed.Add("add_instrument_track", new { instrument.Type, instrument.InstrumentKind });

        int clip = midi.AddMidiClip(track, 4, 4).GetAwaiter().GetResult();
        ProjectTools.ClipInfo Clip() => Track().Clips.Single(row => row.Index == clip);
        MidiTools.Note[] Notes() => midi.GetClipNotes(track, clip).GetAwaiter().GetResult();
        MidiTools.ClipController[] Controllers() => midi.GetClipControllers(track, clip).GetAwaiter().GetResult();
        object ClipAndNotes() => new { clip = Clip(), notes = Notes() };
        observed.Add("add_midi_clip", new { clipIndex = clip, after = ClipAndNotes() });

        midi.AddNotes(track, clip, [new(61, 0.5, 0.5, 0.75f)]).GetAwaiter().GetResult();
        observed.Add("add_notes", ObserveStep(engine, project,
            () => midi.AddNotes(track, clip, [new(67, 1.5, 0.25, 0.5f)]), Notes));
        observed.Add("get_clip_notes", Notes());
        observed.Add("move_clip", ObserveStep(engine, project, () => midi.MoveClip(track, clip, 8), ClipAndNotes));
        observed.Add("trim_clip", ObserveStep(engine, project, () => midi.TrimClip(track, clip, 8.25, 3.5), ClipAndNotes));
        observed.Add("set_clip_controller", ObserveStep(engine, project,
            () => midi.SetClipController(track, clip, "mod_wheel", [new(0, 0.25f), new(3, 0.5f)]), Controllers));
        observed.Add("get_clip_controllers", Controllers());
    }

    private static void ObserveTrackEditing(Dictionary<string, object> observed, IEngineDispatch dispatch, IArrangementRefresh refresh)
    {
        using var engine = new Engine();
        var project = new ProjectTools(engine.Tracks, engine.Transport, engine.History, dispatch, refresh);
        var tracks = new TrackTools(engine.Tracks, engine.Mixer, engine.History, dispatch, refresh);
        int first = tracks.AddAudioTrack().GetAwaiter().GetResult();
        int second = tracks.AddAudioTrack().GetAwaiter().GetResult();
        ProjectTools.TrackInfo[] Overview() => project.GetOverview().GetAwaiter().GetResult().Tracks;
        var labels = new Dictionary<int, string> { [first] = "first", [second] = "second" };
        string[] Order() => Overview().Select(row => labels[row.Id]).ToArray();
        observed.Add("move_track", ObserveStep(engine, project, () => tracks.MoveTrack(second, 0), Order));

        int group = tracks.AddGroupTrack().GetAwaiter().GetResult();
        observed.Add("add_group_track", new { Overview().Single(row => row.Id == group).Type });
        bool Member() => Overview().Single(row => row.Id == second).GroupId == group;
        observed.Add("set_track_group", ObserveStep(engine, project, () => tracks.SetTrackGroup(second, group), Member));
        bool Linked() => tracks.GetGroupLink(group).GetAwaiter().GetResult();
        bool changed = false;
        var link = ObserveStep(engine, project, async () => changed = await tracks.SetGroupLink(group, true), Linked);
        observed.Add("set_group_link", new { changed, history = link });
        observed.Add("get_group_link", Linked());
    }

    private sealed class SyncDispatch : IEngineDispatch
    {
        public Task<T> InvokeAsync<T>(Func<T> action) => Task.FromResult(action());
        public Task InvokeAsync(Action action)
        {
            action();
            return Task.CompletedTask;
        }
    }

    private sealed class NoRefresh : IArrangementRefresh
    {
        public void Refresh() { }
    }
}
