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
        return new { nota_revision = revision, native_sha256 = hash, editing = observed };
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
