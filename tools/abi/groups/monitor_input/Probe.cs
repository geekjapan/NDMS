// SPDX-License-Identifier: AGPL-3.0-only
using Nota.Engine;

using (var engine = new Engine())
{
    engine.SetOfflineRender(true, 48_000);
    engine.Diagnostics.SetTestMonitorInput(48_000, 128);
    var track = engine.Tracks.AddAudio();
    Require(track.SetInput(0, 2));
    track.SetVolume(1);
    track.Monitor = true;
    var input = Enumerable.Range(0, 2048).Select(i => i % 2 == 0 ? .25f : -.5f).ToArray();
    var output = new float[256];
    engine.Diagnostics.PushTestMonitorFrames(input, 128);
    engine.Diagnostics.RenderDeviceBlock(output, 128);
    Require(output.All(x => x == 0));
    engine.Diagnostics.PushTestMonitorFrames(input, 1024);
    engine.Diagnostics.RenderDeviceBlock(output, 128);
    Require(output[240] > .1f && Math.Abs(output[241] + 2 * output[240]) < .0001f);
    engine.Diagnostics.SetTestMonitorInput(44_100, 128);
    Require(track.SetInput(1, 1));
    engine.Diagnostics.PushTestMonitorFrames(input, 1024);
    engine.Diagnostics.RenderDeviceBlock(output, 128);
    Require(output[240] < -.1f && Math.Abs(output[241] - output[240]) < .0001f);
    track.Monitor = false;
    engine.Diagnostics.RenderDeviceBlock(output, 128);
    Require(output.All(x => x == 0));
    Console.WriteLine("call nota_engine_set_monitor_input_test");
    Console.WriteLine("call nota_engine_push_monitor_frames");
}

using (var engine = new Engine())
{
    engine.SetOfflineRender(true, 48_000);
    var track = engine.Tracks.AddInstrument();
    track.SetArmed(true);
    Require(track.SetMidiInputSource(-2, 3));
    var output = new float[2048];
    var held = new RecordHeldNote[1];
    engine.Transport.Play();
    engine.Diagnostics.RenderDeviceBlock(output, 1);
    engine.Recorder.Start();
    engine.Midi.PushTestMessage(2, 0xf0, 2, 60, 95);
    engine.Midi.PushTestMessage(2, 0x90, 1, 60, 95);
    engine.Diagnostics.RenderDeviceBlock(output, 1024);
    Require(output.All(x => x == 0));
    engine.Midi.PushTestMessage(2, 0x94, 18, 188, 223);
    engine.Diagnostics.RenderDeviceBlock(output, 1024);
    Require(engine.Recorder.ReadHeldNotes(held, out _, out _, out _) == 1);
    Require(held[0].Pitch == 60 && held[0].Source == 0 && output.Max(Math.Abs) > .01f);
    engine.Midi.PushTestMessage(2, 0x90, 2, 60, 0);
    engine.Diagnostics.RenderDeviceBlock(output, 1024);
    Require(engine.Recorder.ReadHeldNotes(held, out _, out _, out _) == 0);
    engine.Recorder.Stop();
    Console.WriteLine("call nota_engine_push_midi_for_test");
}

using (var engine = new Engine())
{
    Require(engine.Session.RunAudioRecordSelfTest());
    Console.WriteLine("call nota_audio_record_selftest");
}

static void Require(bool condition)
{
    if (!condition)
        throw new InvalidOperationException("monitor input ABI assertion failed");
}
