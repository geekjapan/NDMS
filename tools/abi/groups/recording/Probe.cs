// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Check(bool condition)
{
    if (!condition)
        throw new InvalidOperationException("Recording ABI behavior differed.");
}

static void Receipt(string symbol) => Console.WriteLine("call " + symbol);

static int ClipCount(Track track)
{
    Check(track.TryGetSnapshot(out var snapshot));
    return snapshot.ClipCount;
}

CheckMidiCapture();
using var engine = new Engine();
engine.Diagnostics.SetTestInputDevice(4);
engine.Transport.SetBpm(120);
engine.RenderOffline(new float[2], 48_000);
engine.Recorder.Start();
Check(engine.Recorder.StartStatus == RecordingStartStatus.NoArmedTrack);
Check(engine.Recorder.RetryTake() == TakeRetryResult.None && !engine.Recorder.IsRecording);

var stereo = engine.Tracks.AddAudio();
var mono = engine.Tracks.AddAudio();
var missing = engine.Tracks.AddAudio();
Check(stereo.SetInput(0, 2) && mono.SetInput(2, 1) && missing.SetInput(4, 1));
stereo.SetArmed(true);
mono.SetArmed(true);
missing.SetArmed(true);

engine.Transport.Seek(1);
engine.Diagnostics.RenderDeviceBlock(new float[2], 1);
engine.Recorder.Start();
Check(engine.Recorder.IsRecording && engine.Recorder.StartStatus == RecordingStartStatus.Started);
Check(engine.Recorder.AudioRecordTrackId == stereo.Id);
Check(Math.Abs(engine.Recorder.AudioRecordStartBeat - 1.0) < 1e-6);
Check(engine.Recorder.GetRecordingTrackIds().SequenceEqual(new[] { stereo.Id, mono.Id }));
Check(engine.Recorder.GetSkippedTracks().SequenceEqual(
    new[] { (missing.Id, RecordingSkipReason.InputUnavailable) }));
Check(engine.Recorder.GetAudioRecordChannels(stereo) == 2);
Check(engine.Recorder.GetAudioRecordChannels(mono) == 1);

var block = new float[] {
    0.5f, -0.25f, 0.125f, 0.875f, 0.5f, -0.25f, 0.125f, 0.875f,
    0.5f, -0.25f, 0.125f, 0.875f, 0.5f, -0.25f, 0.125f, 0.875f,
};
engine.Recorder.RunInputBlockTest(block, 4, 4);
Check(engine.Recorder.AudioRecordLengthBeats == 0);
engine.Poll();
Check(Math.Abs(engine.Recorder.AudioRecordLengthBeats - 4.0 / 24_000.0) < 1e-6);
Check(Math.Abs(engine.Recorder.GetAudioRecordLengthBeats(mono) - 4.0 / 24_000.0) < 1e-6);
var peaks = new float[4];
Check(engine.Recorder.ReadAudioRecordPeaks(peaks, 2) == 2);
Check(peaks.All(peak => peak == 0.125f));
Check(engine.Recorder.ReadAudioRecordPeaks(mono, peaks, 2) == 2);
Check(peaks.All(peak => peak == 0.125f));
Check(engine.Recorder.ReadAudioRecordPeaksRange(stereo, peaks, 2, 0, 9.0 / 24_000.0) == 2);
Check(peaks.SequenceEqual(new[] { 0.125f, 0.125f, 1f, -1f }));
Check(engine.Recorder.ReadAudioRecordPeaksRange(stereo, peaks, 1, 0, 4.0 / 24_000.0, PeakChannel.Right) == 1);
Check(peaks[0] == -0.25f && peaks[1] == -0.25f);

Check(engine.Recorder.RetryTake() == TakeRetryResult.Arrangement);
Check(engine.Recorder.IsRecording && engine.Recorder.AudioRecordLengthBeats == 0);
engine.Diagnostics.RenderDeviceBlock(new float[2], 1);
engine.Diagnostics.FeedTestInput(block, 4, 4);
engine.Recorder.Stop();
Check(!engine.Recorder.IsRecording && ClipCount(stereo) == 1 && ClipCount(mono) == 1);
Check(engine.Recorder.RunTakeRecordTestArmed(block, 4, 4, 2) == 2);
Check(ClipCount(stereo) == 2 && ClipCount(mono) == 2);
var longer = Enumerable.Range(0, 4 * 2048).Select(i => block[i % 4]).ToArray();
Check(engine.Recorder.RunTakeRecordTestArmedDisarm(longer, 4, 2048, 3, stereo.Id, 1024) == 2);
Check(ClipCount(stereo) == 3 && ClipCount(mono) == 3);

foreach (string symbol in new[] {
    "nota_engine_set_recording", "nota_engine_is_recording", "nota_engine_retry_take",
    "nota_engine_record_start_status", "nota_engine_audio_record_track",
    "nota_engine_audio_record_start_beat", "nota_engine_audio_record_length_beats",
    "nota_engine_audio_record_peaks", "nota_engine_recording_tracks",
    "nota_engine_audio_record_length_beats_of", "nota_engine_audio_record_peaks_of",
    "nota_engine_audio_record_peaks_range", "nota_engine_audio_record_channels",
    "nota_engine_audio_record_peaks_range_ch", "nota_engine_record_skipped",
    "nota_take_record_test_armed", "nota_take_record_test_armed_disarm", "nota_engine_input_block_test",
    "nota_engine_poll",
})
    Receipt(symbol);

static void CheckMidiCapture()
{
    using var engine = new Engine();
    engine.SetOfflineRender(true, 48_000);
    var track = engine.Tracks.AddInstrument();
    track.SetArmed(true);
    var output = new float[2048];
    engine.Transport.Play();
    engine.RenderOffline(output, 1, 48_000);
    engine.Recorder.Start();
    engine.Midi.NoteOn(60, 0.75f);
    engine.RenderOffline(output, 48_000);
    var notes = new RecordHeldNote[1];
    Check(engine.Recorder.ReadHeldNotes(notes, out var id, out var scene, out var now) == 1);
    Check(id == track.Id && scene == -1 && notes[0].Pitch == 60 && notes[0].Source == 0);
    Check(Math.Abs(notes[0].Velocity - 0.75f) < 0.01f && now >= notes[0].StartBeat);
    engine.Midi.NoteOff(60);
    engine.RenderOffline(output, 1, 48_000);
    Check(engine.Recorder.ReadHeldNotes(notes, out _, out _, out _) == 0);
    Receipt("nota_engine_record_held_notes");
    engine.Recorder.Stop();
    track.SetArmed(false);

    engine.Session.SetLaunchQuantization(0);
    engine.Session.AddMidiClip(track, 0, 4);
    engine.Session.SetNotes(track, 0, [new MidiNote(64, 0, 0.25, 0.5f)]);
    engine.Session.LaunchSlot(track, 0);
    engine.RenderOffline(output, 48_000);
    engine.Recorder.Start();
    engine.RenderOffline(output, 48_000);
    engine.Poll();
    var spans = new SessionPassSpan[1];
    Check(engine.Session.ReadPassSpans(spans) == 1);
    Check(spans[0].TrackId == track.Id && spans[0].Slot == 0 && spans[0].IsOpen);
    Check(spans[0].EndBeat > spans[0].StartBeat);
    engine.Session.ReturnTrackToArrangement(track);
    engine.RenderOffline(output, 1, 48_000);
    engine.Poll();
    Check(engine.Session.ReadPassSpans(spans) == 1 && !spans[0].IsOpen);
    Receipt("nota_engine_session_pass_spans");
    engine.Recorder.Stop();
}
