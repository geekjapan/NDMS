// SPDX-License-Identifier: AGPL-3.0-only

using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text.Json;
using Microsoft.Extensions.DependencyInjection;
using Nota.Application.Samples;
using Nota.Mcp;
using Nota.Mcp.Devices;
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
        ObserveSectionEditing(observed, dispatch, refresh);
        ObserveNoteReplacement(observed, dispatch, refresh);
        ObserveSessionEditing(observed, dispatch, refresh);
        ObserveRackDeviceEditing(observed, dispatch, refresh);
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

    private static void ObserveSectionEditing(Dictionary<string, object> observed, IEngineDispatch dispatch, IArrangementRefresh refresh)
    {
        using var engine = new Engine();
        var project = new ProjectTools(engine.Tracks, engine.Transport, engine.History, dispatch, refresh);
        var instruments = new InstrumentTools(engine.Tracks, engine.Mixer, engine.Audio, engine.History, dispatch, refresh);
        var midi = new MidiTools(engine.Tracks, engine.Transport, engine.Midi, engine.History, dispatch, refresh);
        int track = instruments.AddInstrumentTrack(6).GetAwaiter().GetResult();
        foreach (int start in new[] { 1, 5 })
        {
            int clip = midi.AddMidiClip(track, start, 2).GetAwaiter().GetResult();
            midi.AddNotes(track, clip, [new(60 + start, 0.5, 0.5, 0.75f)]).GetAwaiter().GetResult();
        }

        object Read() => new
        {
            sections = project.ListSections().GetAwaiter().GetResult(),
            clips = project.GetOverview().GetAwaiter().GetResult().Tracks.Single(row => row.Id == track)
                .Clips.OrderBy(row => row.StartBeat).Select(row => new
                {
                    row.StartBeat, row.LengthBeats,
                    notes = midi.GetClipNotes(track, row.Index).GetAwaiter().GetResult()
                }).ToArray()
        };
        observed.Add("set_sections", ObserveStep(engine, project, () => project.SetSections([
            new(0, 4, "Synthetic A"), new(4, 4, "", true)
        ]), Read));
        observed.Add("move_section", ObserveStep(engine, project, () => project.MoveSection(0, 2), Read));
        observed.Add("duplicate_section_with_content", ObserveStep(engine, project, () => project.DuplicateSectionWithContent(1), Read));
        observed.Add("delete_section_with_content", ObserveStep(engine, project, () => project.DeleteSectionWithContent(1), Read));
    }

    private static void ObserveNoteReplacement(Dictionary<string, object> observed, IEngineDispatch dispatch, IArrangementRefresh refresh)
    {
        using var engine = new Engine();
        var project = new ProjectTools(engine.Tracks, engine.Transport, engine.History, dispatch, refresh);
        var instruments = new InstrumentTools(engine.Tracks, engine.Mixer, engine.Audio, engine.History, dispatch, refresh);
        var midi = new MidiTools(engine.Tracks, engine.Transport, engine.Midi, engine.History, dispatch, refresh);
        int track = instruments.AddInstrumentTrack(6).GetAwaiter().GetResult();
        int clip = midi.AddMidiClip(track, 4, 4).GetAwaiter().GetResult();
        midi.AddNotes(track, clip, [new(61, 0.5, 0.5, 0.75f)]).GetAwaiter().GetResult();
        MidiTools.Note[] Notes() => midi.GetClipNotes(track, clip).GetAwaiter().GetResult();
        observed.Add("set_clip_notes", ObserveStep(engine, project, () => midi.SetClipNotes(track, clip, [
            new(65, 1.5, 0.25, 0.5f), new(67, 2, 0.75, 0.25f)
        ]), Notes));
        observed.Add("clear_notes", ObserveStep(engine, project, () => midi.ClearNotes(track, clip), Notes));
    }

    private static void ObserveSessionEditing(Dictionary<string, object> observed, IEngineDispatch dispatch, IArrangementRefresh refresh)
    {
        using var engine = new Engine();
        var project = new ProjectTools(engine.Tracks, engine.Transport, engine.History, dispatch, refresh);
        var instruments = new InstrumentTools(engine.Tracks, engine.Mixer, engine.Audio, engine.History, dispatch, refresh);
        var session = new SessionTools(engine.Tracks, engine.Session, engine.Recorder, engine.History,
            new SampleProvenance(engine.Tracks), dispatch, refresh);
        int track = instruments.AddInstrumentTrack(6).GetAwaiter().GetResult();
        session.InsertScene(0).GetAwaiter().GetResult();
        session.AddSessionMidiClip(track, 0, 4).GetAwaiter().GetResult();

        SessionTools.Note[] Notes(int scene) => session.GetSessionNotes(track, scene).GetAwaiter().GetResult();
        object Read()
        {
            var snapshot = session.GetSession().GetAwaiter().GetResult();
            return new
            {
                snapshot.SceneCount,
                scenes = snapshot.Scenes.Select(row => new { row.Index, row.Name, row.Color }).ToArray(),
                slots = snapshot.FilledSlots.Where(row => row.TrackId == track).Select(row => new
                {
                    row.Scene, row.Name, row.Color, row.LengthBeats, row.LaunchMode, row.Legato,
                    row.Loop, row.VelocityAmount, notes = Notes(row.Scene)
                }).ToArray()
            };
        }

        observed.Add("set_session_notes", ObserveStep(engine, project,
            () => session.SetSessionNotes(track, 0, [new(63, 0.5, 0.5, 0.75f)]), () => Notes(0)));
        observed.Add("set_session_clip", ObserveStep(engine, project, () => session.SetSessionClip(track, 0,
            name: "Synthetic slot", color: 6, launchMode: "gate", legato: true, loop: false, velocityAmount: 0.5f), Read));
        observed.Add("set_scene", ObserveStep(engine, project,
            () => session.SetScene(0, name: "Synthetic scene", color: 3), Read));
        observed.Add("duplicate_scene", ObserveStep(engine, project, () => session.DuplicateScene(0), Read));
        observed.Add("move_scene", ObserveStep(engine, project, () => session.MoveScene(1, 3), Read));
        observed.Add("delete_scene", ObserveStep(engine, project, () => session.DeleteScene(3), Read));
        observed.Add("copy_session_slot", ObserveStep(engine, project, () => session.CopySessionSlot(track, 0, track, 2), Read));
        observed.Add("clear_session_slot", ObserveStep(engine, project, () => session.ClearSessionSlot(track, 2), Read));
    }

    private static void ObserveRackDeviceEditing(Dictionary<string, object> observed, IEngineDispatch dispatch, IArrangementRefresh refresh)
    {
        using var engine = new Engine();
        var project = new ProjectTools(engine.Tracks, engine.Transport, engine.History, dispatch, refresh);
        var instruments = new InstrumentTools(engine.Tracks, engine.Mixer, engine.Audio, engine.History, dispatch, refresh);
        var racks = new RackTools(engine.Tracks, engine.History, dispatch, refresh);
        using var services = new ServiceCollection()
            .AddSingleton(dispatch)
            .AddSingleton(refresh)
            .BuildServiceProvider();
        var devices = new DeviceInterfaceTools(services, engine.Tracks, engine.Transport, engine.History, dispatch, refresh);
        int track = instruments.AddInstrumentTrack(3).GetAwaiter().GetResult();
        int targetChain = racks.AddRackChain(track, 16).GetAwaiter().GetResult();
        int siblingChain = racks.AddRackChain(track, 16).GetAwaiter().GetResult();
        var target = new DeviceRef(track, "instrument", Rack: new RackRef(targetChain, "instrument"));
        var sibling = new DeviceRef(track, "instrument", Rack: new RackRef(siblingChain, "instrument"));

        DeviceInterfaceTools.RawParam[] Parameters(DeviceRef address) =>
            (DeviceInterfaceTools.RawParam[])devices.GetDeviceState(address, raw: true).GetAwaiter().GetResult().Parameters!;
        var original = Parameters(target);
        var other = Parameters(sibling);
        var rejected = false;
        engine.History.Clear();
        try
        {
            devices.SetDeviceParams(target, raw: [new(Index: 1, Value: 0.25f), new(Index: 3, Value: 1.5f)])
                .GetAwaiter().GetResult();
        }
        catch (ArgumentException error) when (error.Message.Contains("raw[1].value", StringComparison.Ordinal))
        {
            rejected = true;
        }
        if (!rejected || !Parameters(target).SequenceEqual(original) || project.Undo().GetAwaiter().GetResult())
            throw new InvalidOperationException("The rejected rack edit changed device parameters or history");

        float[] Read()
        {
            var current = Parameters(target);
            var untouched = Parameters(sibling);
            if (!untouched.SequenceEqual(other))
                throw new InvalidOperationException("The rack edit changed the sibling device");
            return [current[1].Value, current[3].Value, untouched[1].Value, untouched[3].Value];
        }
        var history = ObserveStep(engine, project,
            () => devices.SetDeviceParams(target, raw: [new(Index: 1, Value: 0.75f), new(Index: 3, Value: 0.125f)]), Read);
        observed.Add("set_device_params", new { rejected, history });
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
