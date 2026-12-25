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
CheckControllerCapture();
CheckCapturedExpression();
CheckWarpedSessionAudio();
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

static void CheckControllerCapture()
{
    using var engine = new Engine();
    engine.SetOfflineRender(true, 48_000);
    engine.Transport.SetBpm(120);
    var track = engine.Tracks.AddInstrument();
    track.SetArmed(true);
    engine.Transport.Play();
    engine.RenderOffline(new float[2], 48_000);
    engine.Recorder.Start();
    var output = new float[9600];
    engine.RenderOffline(output, 48_000);
    engine.Midi.SendController(track, 1, .3f);
    engine.RenderOffline(output, 48_000);
    engine.Midi.SendController(track, 1, .9f);
    engine.RenderOffline(output, 48_000);
    engine.Recorder.Stop();
    var curve = track.Clips.GetMidiController(0, 1);
    Check(curve.Any(point => Math.Abs(point.Value - .3f) < .012f));
    Check(curve.Any(point => Math.Abs(point.Value - .9f) < .012f));
    Receipt("nota_track_controller");
    Receipt("nota_midi_clip_ctl_get");
    Check(engine.Session.RunSessionPassSelfTest() == 0);
    Receipt("nota_engine_session_pass_selftest");
    Check(engine.Session.RunAudioRecordSelfTest());
    Receipt("nota_audio_record_selftest");
}


static void CheckCapturedExpression()
{
    using var engine = new Engine();
    engine.SetOfflineRender(true, 48_000);
    engine.Transport.SetBpm(120);
    engine.Session.SetLaunchQuantization(0);
    var track = engine.Tracks.AddInstrument();
    engine.Session.AddMidiClip(track, 0, .25);
    var expression = engine.Midi.CreateNoteExpression([new(0, 0, 0), new(0, .2f, 2)]);
    Check(expression > 0);
    engine.Session.SetNotes(track, 0, [new MidiNote(60, 0, .3, .8f, expression)]);
    engine.Session.LaunchSlot(track, 0);
    engine.RenderOffline(new float[4_800], 48_000);
    engine.Recorder.Start();
    engine.RenderOffline(new float[4_800], 48_000);
    engine.Poll();
    engine.Recorder.Stop();
    var captured = track.Clips.GetNotes(0)[0];
    Check(captured.ExpressionId > 0 && captured.ExpressionId != expression);
    var points = engine.Midi.GetNoteExpression(captured.ExpressionId);
    Check(points.Length == 2 && points[0].Beat == 0 && Math.Abs(points[0].Value - 1f) < 1e-6);
}

static void CheckWarpedSessionAudio()
{
    using var engine = new Engine();
    engine.SetOfflineRender(true, 48_000);
    engine.Transport.SetBpm(120);
    engine.Session.SetLaunchQuantization(0);
    var track = engine.Tracks.AddAudio();
    var impulse = new float[9_600];
    impulse[2_400] = impulse[2_401] = .8f;
    Check(track.PasteAudioFrames(impulse, 4_800, 4, "impulse") == 0);
    track.Clips.SetWarp(0, true, WarpMode.RePitch);
    track.Clips.SetWarpMarkers(0, [0, 4_800], [0, .4]);
    Check(engine.Session.CopyAudioFromArrangement(track, 0, 0));
    engine.Session.LaunchSlot(track, 0);
    engine.RenderOffline(new float[2_400], 48_000);
    engine.Recorder.Start();
    var heard = new float[12_000];
    engine.RenderOffline(heard, 48_000);
    engine.Poll();
    engine.Recorder.Stop();
    Check(track.Clips.TryGetAudioClipInfo(0, out var clip) && clip.WarpEnabled);
    Check(Math.Abs(clip.StartBeat - .05) < 1e-6 && Math.Abs(clip.WarpPlayStart - .05) < 1e-6);
    Check(Math.Abs(clip.WarpPlayEnd - .30) < 1e-6);
    engine.Session.ReturnTrackToArrangement(track);
    engine.Transport.Seek(.05);
    engine.Transport.Play();
    var landed = new float[12_000];
    engine.RenderOffline(landed, 48_000);
    static double Rms(float[] pcm) => Math.Sqrt(pcm.Average(sample => (double)sample * sample));
    static int Peak(float[] pcm) => Array.IndexOf(pcm, pcm.Max()) / 2;
    Check(Rms(heard) > 0 && Math.Abs(Rms(heard) - Rms(landed)) < .0005);
    Check(Math.Abs(Peak(heard) - Peak(landed)) <= 1);
}
