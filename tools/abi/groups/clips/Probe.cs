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

static void Call(string name) => Console.WriteLine($"call {name}");
static void Require(bool result)
{
    if (!result) throw new InvalidOperationException("Clip ABI behavior mismatch");
}
