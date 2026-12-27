// SPDX-License-Identifier: AGPL-3.0-only

using System.Runtime.InteropServices;
using Nota.Engine;

Require(args.Length == 4 && BitConverter.IsLittleEndian);
Require(Engine.Version.EndsWith("-ndms", StringComparison.Ordinal));
Engine.SetDataDirectory(args[2]);
Require(Engine.DataDirectory == args[2]);
using var engine = new Engine();
Require(engine.MasterTrackId == 1000000 && engine.Tracks.Count == 0);
var track = engine.Tracks.AddAudio();
track.Name = "さくらのトラック";
Require(track.Name == "さくらのトラック");
track.SetVolume(0.5f);
track.SetPan(0f);
track.SetMute(true);
track.SetSolo(true);
Require(track.CaptureMuteSolo() == new TrackMuteSolo(false, true, true));
track.SetSolo(false);
track.SetMute(false);
Require(track.TryGetSnapshot(out var snapshot) && snapshot.Volume == 0.5f && snapshot.Pan == 0f);
Require(track.Clips.AddAudio(args[0], 0) == 0);
Require(engine.Tracks.TryGetSnapshot(0, out snapshot) && snapshot.ClipCount == 1);
engine.Transport.SetBpm(90);
Require(engine.Transport.Bpm == 90 && engine.Transport.TempoAt(4) == 90);
Require(engine.Transport.BeatToSeconds(3) == 2 && engine.Transport.SecondsToBeat(2) == 3);
engine.Transport.SetBpm(120);
engine.Transport.Seek(0);
Require(engine.Transport.PositionBeats == 0);
engine.SetOfflineRender(true, 48000);
engine.Transport.Play();
Require(!engine.Transport.IsPlaying);
var pcm = new float[8192 * 2];
engine.RenderOffline(pcm.AsSpan(0, 256), 48000);
Require(engine.Transport.IsPlaying);
for (var offset = 256; offset < pcm.Length; offset += 256)
    engine.RenderOffline(pcm.AsSpan(offset, 256));
engine.Transport.Stop();
Require(engine.Transport.IsPlaying && engine.Transport.PositionBeats > 0.34);
var stopped = new float[2];
engine.RenderOffline(stopped);
Require(!engine.Transport.IsPlaying && engine.Transport.PositionBeats == 0);
File.WriteAllBytes(args[1], MemoryMarshal.AsBytes(pcm.AsSpan()).ToArray());
using (var flac = AudioEncoder.OpenFlac(Path.Combine(args[3], "dotnet.flac"), 48000, 24))
{
    flac.Write(pcm);
    flac.Close();
}
using (var mp3 = AudioEncoder.OpenMp3(Path.Combine(args[3], "dotnet.mp3"), 48000, 320))
{
    mp3.Write(pcm);
    mp3.Close();
}
using (var partial = AudioEncoder.OpenFlac(Path.Combine(args[3], "dotnet-partial.flac"), 48000, 16))
    partial.Discard();
engine.History.Clear();
Require(!engine.History.Undo());
var editCount = engine.History.EditCount;
engine.History.BeginGroup();
track.Name = "first";
engine.History.BeginGroup();
track.Name = "second";
Require(!engine.History.CancelGroup());
engine.History.EndGroup();
Require(engine.History.EditCount == editCount + 2 && engine.History.CanUndo && engine.History.Undo());
Require(track.Name == "さくらのトラック" && !engine.History.CanUndo && engine.History.CanRedo);
engine.History.BeginGroup();
track.Name = "cancel";
Require(!engine.History.CanRedo && engine.History.CancelGroup());
Require(engine.History.CanRedo && engine.History.Redo() && track.Name == "second");
engine.History.Suspend();
track.Name = "suspended";
engine.History.Resume();
Require(engine.History.EditCount == editCount + 3);
engine.History.Clear();
Require(!engine.History.CanUndo && !engine.History.CanRedo);
var gesture = engine.Mixer.BeginMixGesture([MixGestureTarget.Volume(track.Id)]);
Require(gesture > 0);
track.SetVolume(0.7f);
engine.Mixer.EndMixGesture(gesture);
Require(engine.History.EditCount == editCount + 3 && engine.History.Undo());
Require(track.TryGetSnapshot(out snapshot) && snapshot.Volume == 0.5f);
Require(engine.History.Redo() && track.TryGetSnapshot(out snapshot) && snapshot.Volume == 0.7f);
Require(engine.Tracks.Remove(track));
var stale = engine.Tracks.AddAudio();
engine.Reset();
var current = engine.Tracks.AddAudio();
Require(!stale.IsAvailable && current.IsAvailable && current.Id != stale.Id);
engine.Reset();
var replacement = engine.Tracks.AddAudio();
Require(replacement.Id == current.Id && !current.IsAvailable && replacement.IsAvailable);
Require(!current.TryGetSnapshot(out _) && !engine.Tracks.Contains(current));
engine.Dispose();
Require(engine.IsDisposed);

static void Require(bool condition)
{
    if (!condition)
        throw new InvalidOperationException("Nota.Engine ABI smoke assertion failed.");
}
