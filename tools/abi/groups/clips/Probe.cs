// SPDX-License-Identifier: AGPL-3.0-only

using System.Text;
using Nota.Engine;

Require(args.Length == 1);
var path = Path.Combine(args[0], "単発.wav");
const int frames = 4800;
using (var stream = File.Create(path))
using (var writer = new BinaryWriter(stream))
{
    writer.Write(Encoding.ASCII.GetBytes("RIFF"));
    writer.Write(36 + frames * 4);
    writer.Write(Encoding.ASCII.GetBytes("WAVEfmt "));
    writer.Write(16);
    writer.Write((ushort)1);
    writer.Write((ushort)2);
    writer.Write(48000);
    writer.Write(48000 * 4);
    writer.Write((ushort)4);
    writer.Write((ushort)16);
    writer.Write(Encoding.ASCII.GetBytes("data"));
    writer.Write(frames * 4);
    for (int frame = 0; frame < frames; ++frame)
    {
        writer.Write((short)(frame == 320 ? 16384 : 0));
        writer.Write((short)(frame == 320 ? -8192 : 0));
    }
}

using var engine = new Engine();
var track = engine.Tracks.AddAudio();
var clips = track.Clips;
var take = track.RestoreTake(path, 3, 8, 0, 256, 1024);
Require(take > 0);
Call("nota_track_restore_take");
Require(track.TakeCount == 1);
Call("nota_track_take_count");
Require(track.TryGetTakeInfo(0, out var takeInfo) && takeInfo.Id == take &&
    takeInfo.Number == 3 && takeInfo.Group == 8 && takeInfo.LengthFrames == 1024);
Require(!track.TryGetTakeInfo(1, out _));
Call("nota_track_take_info");
var index = clips.AddAudio(path, 0.0, 256, 1024, 0.5f);
Require(index == 0);
Call("nota_track_add_audio_clip_ex");
track.SetClipTakeId(index, take);
Require(track.GetClipTakeId(index) == take);
Call("nota_clip_set_take_id");
Call("nota_clip_take_id");
Require(clips.TryGetAudioClipInfo(index, out var clip) && clip.SampleId == takeInfo.SampleId &&
    clip.SourceOffsetFrames == 256 && clip.LengthFrames == 1024 && clip.Gain == 0.5f);
Require(!clips.TryGetAudioClipInfo(1, out _));
Call("nota_track_get_audio_clip_info");
Require(engine.Audio.TryGetSampleInfo(clip.SampleId, out var sample) &&
    sample.SampleRate == 48000 && sample.Channels == 2 && sample.Frames == frames);
Call("nota_sample_get_info");
var data = engine.Audio.ReadSample(clip.SampleId);
Require(data.Length == frames * 2 && data[640] == 0.5f && data[641] == -0.25f);
Call("nota_sample_read");
clips.SetName(index, "試験クリップ");
Require(clips.GetName(index) == "試験クリップ");
Call("nota_clip_set_name");
Call("nota_clip_get_name");
Require(clips.RestoreSourceId(index, 9_223_372_036_854_775_999UL));
Require(clips.GetSourceId(index) == 9_223_372_036_854_775_999UL);
Call("nota_clip_restore_source_id");
Call("nota_clip_source_id");
Require(track.DeleteTake(take) && track.TakeCount == 0 && track.GetClipTakeId(index) == 0);
Require(!track.DeleteTake(take));
Call("nota_track_take_delete");

var source = engine.Tracks.AddInstrument();
var destination = engine.Tracks.AddInstrument();
var sourceIndex = source.Clips.AddMidi(4, 8);
Require(sourceIndex == 0 && destination.Clips.AddMidi(8, 4) == 0);
source.Clips.SetName(sourceIndex, "clipboard");
Require(source.Clips.RestoreSourceId(sourceIndex, 91));
Require(source.Clips.SetArrangementLoop(sourceIndex, 2, 4, -0.5, 8, true));
Require(engine.Tracks.ClipboardClipKind == -1);
Require(source.Clips.Copy(sourceIndex) && !source.Clips.Copy(12));
Call("nota_clip_copy");
Require(engine.Tracks.ClipboardClipKind == 1);
Call("nota_clip_clipboard_kind");
Require(source.Clips.MakeLoopOccurrenceUnique(sourceIndex, 12) == -1);
Require(source.Clips.MakeLoopOccurrenceUnique(sourceIndex, 7) == 1);
Require(source.Clips.TryGetSnapshot(1, out var unique) && unique.StartBeat == 6.5 && unique.LengthBeats == 2);
Require(source.Clips.GetSourceId(0) == 91 && source.Clips.GetSourceId(1) == 0 && source.Clips.GetSourceId(2) == 91);
Call("nota_clip_make_loop_occurrence_unique");
Require(engine.History.Undo());
Require(source.Clips.Cut(sourceIndex) && !source.Clips.Cut(sourceIndex));
Require(!source.Clips.TryGetSnapshot(sourceIndex, out _));
Call("nota_clip_cut");
Require(clips.Paste(8) == -1 && destination.Clips.Paste(8) == 1);
Require(destination.Clips.TryGetSnapshot(1, out var pasted) && pasted.StartBeat == 12 && pasted.LengthBeats == 8);
Require(destination.Clips.GetSourceId(1) == 0 && destination.Clips.GetName(1) == "clipboard");
Call("nota_clip_paste");

var a = engine.Tracks.AddInstrument();
var b = engine.Tracks.AddInstrument();
var ac = a.Clips.AddMidi(0, 2);
var bc = b.Clips.AddMidi(1, 2);
ClipRef[] block = [new(a.Id, ac), new(b.Id, bc)];
Require(engine.Tracks.ClipboardBlockCount == 0);
Require(engine.Tracks.CopyClipBlock(block));
Call("nota_clips_block_copy");
Require(engine.Tracks.ClipboardBlockCount == 2);
Call("nota_clips_block_count");
Require(engine.Tracks.PasteClipBlock(0) == 2);
Require(a.Clips.TryGetSnapshot(1, out var first) && first.StartBeat == 2);
Require(b.Clips.TryGetSnapshot(1, out var second) && second.StartBeat == 3);
Call("nota_clips_block_paste");
Require(engine.Tracks.GetLastPlacedClips().SequenceEqual(new ClipRef[] { new(a.Id, 1), new(b.Id, 1) }));
Call("nota_clips_last_placed");
Require(engine.History.Undo());
Require(engine.Tracks.DuplicateClipBlock(block) == 3);
Require(a.Clips.TryGetSnapshot(1, out first) && first.StartBeat == 3);
Call("nota_clips_block_duplicate");
Require(engine.Tracks.CutClipBlock(block));
Require(a.Clips.TryGetSnapshot(0, out first) && first.StartBeat == 3);
Require(engine.History.Undo());
Call("nota_clips_block_cut");
Require(engine.Tracks.CopyRange([a.Id], 0.5, 1.5));
Require(engine.Tracks.ClipboardBlockCount == 1 && engine.Tracks.PasteClipBlock(3.5) == 1);
Require(a.Clips.TryGetSnapshot(3, out first) && first.StartBeat == 3.5 && first.LengthBeats == 1);
Call("nota_clips_copy_range");
Require(engine.Tracks.CutRange([a.Id], 0.5, 1.5));
Require(a.Clips.TryGetSnapshot(0, out first) && first.StartBeat == 0 && first.LengthBeats == 0.5);
Call("nota_clips_cut_range");
Require(engine.Tracks.CopyClipBlockAt([new(a.Id, 0, a.Id, 1)]));
Require(!engine.Tracks.CopyClipBlockAt([new(a.Id, 0, a.Id, 0.25)]));
Call("nota_clips_block_copy_at");
Require(engine.Tracks.LinkClipBlockAt([new(a.Id, 0, b.Id, 6)]));
var linked = engine.Tracks.GetLastPlacedClips().Single();
Require(linked.TrackId == b.Id && b.Clips.GetSourceId(linked.Index) == a.Clips.GetSourceId(0)
    && a.Clips.GetSourceId(0) != 0);
Call("nota_clips_block_link_at");
Require(engine.Tracks.MoveClipBlock([new(a.Id, 0, a.Id, 7)]));
Require(a.Clips.TryGetSnapshot(0, out first) && first.StartBeat == 7);
Call("nota_clips_block_move");
Require(engine.Tracks.ArrangementClipsToSession([new(a.Id, 0)], 8) == 8);
Require(engine.Session.GetSlotLength(a, 8) == 0.5);
Call("nota_clips_to_session");
Require(engine.Tracks.CopyClipBlock([new(a.Id, 0)]) && engine.Tracks.PasteClipBlockToSession(b.Id, 9) == 9);
Require(engine.Session.GetSlotLength(b, 9) == 0.5);
Call("nota_clips_block_paste_to_session");

static void Call(string name) => Console.WriteLine($"call {name}");
static void Require(bool result)
{
    if (!result) throw new InvalidOperationException("Clip ABI behavior mismatch");
}
