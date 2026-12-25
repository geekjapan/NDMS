// SPDX-License-Identifier: AGPL-3.0-only

using System;
using System.IO;
using Nota.Engine;

if (args.Length != 1) throw new ArgumentException("Scratch path required");

const int rate = 48000;
var block = new float[512];
var path = Path.Combine(args[0], "activity.wav");
using (var wave = new BinaryWriter(File.Create(path)))
{
    wave.Write("RIFF"u8);
    wave.Write(rate * 4 + 36);
    wave.Write("WAVEfmt "u8);
    wave.Write(16);
    wave.Write((short)1);
    wave.Write((short)2);
    wave.Write(rate);
    wave.Write(rate * 4);
    wave.Write((short)4);
    wave.Write((short)16);
    wave.Write("data"u8);
    wave.Write(rate * 4);
    for (int i = 0; i < rate; i++)
    {
        wave.Write((short)16384);
        wave.Write((short)-8192);
    }
}

using (var engine = new Engine())
{
    engine.SetOfflineRender(true, rate);
    var source = engine.Tracks.AddAudio();
    var target = engine.Tracks.AddAudio();
    source.Clips.AddAudio(path, 0);
    target.Clips.AddAudio(path, 0);
    var compressor = target.Devices.AddAudioEffectIndex(1);
    Check(compressor >= 0, "Create detector");
    var identity = target.GetRoutingObjectId(-1, -1, 1, compressor);
    var wrongIdentity = source.GetRoutingObjectId(-1, -1, 4, -1);
    Check(identity != 0 && wrongIdentity != 0 && identity != wrongIdentity, "Separate endpoint identities");
    Check(target.SetRoutingSidechain(-1, -1, 1, compressor, new(source.Id, -1, true, 0, 1)) == 0,
        "Connect detector");
    engine.Transport.Play();
    engine.RenderOffline(block, rate);
    target.ReadRoutingOutputActivity(-1, -1, 1, compressor, identity, out float peak, out ulong midi);
    Check(peak == 0 && midi == 0, "No measurement before a request");
    engine.Mixer.RequestRoutingKeyActivity();
    engine.RenderOffline(block, rate);
    target.ReadRoutingOutputActivity(-1, -1, 1, compressor, identity, out peak, out midi);
    Check(peak > 0.001f && midi == 0, "Processed insert output");
    var master = engine.Tracks.Master;
    var masterId = master.GetRoutingObjectId(-1, -1, 4, -1);
    float pcmPeak = 0;
    foreach (float sample in block) pcmPeak = Math.Max(pcmPeak, Math.Abs(sample));
    master.ReadRoutingOutputActivity(-1, -1, 4, -1, masterId, out peak, out midi);
    Check(masterId != 0 && pcmPeak > 0.01f && Math.Abs(peak - pcmPeak) < 0.00001f && midi == 0,
        "Master activity equals the peak of rendered output");
    target.ReadRoutingKeyActivity(-1, -1, 1, compressor, identity, out peak, out midi);
    Check(Math.Abs(peak - 0.5f) < 0.0001f && midi == 0, "Actual PCM at the requested detector");
    target.ReadRoutingKeyActivity(-1, -1, 1, compressor, wrongIdentity, out peak, out midi);
    Check(peak == 0 && midi == 0, "Mismatched identities cannot read activity");
    for (int i = 0; i < 56; i++)
        engine.RenderOffline(block, rate);
    target.ReadRoutingOutputActivity(-1, -1, 1, compressor, identity, out peak, out midi);
    Check(peak == 0 && midi == 0, "The measurement window expires while audio continues");
    Check(target.SetRoutingSidechain(-1, -1, 1, compressor, new(-1, -1, true, 0, 1)) == 0,
        "Disconnect detector");
    engine.Mixer.RequestRoutingKeyActivity();
    engine.RenderOffline(block, rate);
    target.ReadRoutingKeyActivity(-1, -1, 1, compressor, identity, out peak, out midi);
    Check(peak == 0 && midi == 0, "A disconnected detector stays silent");
}
Call("nota_routing_request_key_activity");
Call("nota_routing_output_activity");
Call("nota_routing_key_activity");

using (var engine = new Engine())
{
    engine.SetOfflineRender(true, rate);
    var instrument = engine.Tracks.AddInstrument(InstrumentKind.Synth);
    int scale = instrument.Devices.AddMidiEffect(2);
    var trackId = instrument.GetRoutingObjectId(-1, -1, 4, -1);
    var effectId = instrument.GetRoutingObjectId(-1, -1, 2, scale);
    Check(trackId != 0 && effectId != 0 && instrument.GetRoutingMidiOutputSerial(trackId) == 0,
        "No MIDI pulse before delivery");
    instrument.Clips.SetNotes(instrument.Clips.AddMidi(0, 2), [new MidiNote(60, 0, 1, 0.8f)]);
    engine.Mixer.RequestRoutingKeyActivity();
    engine.Transport.Play();
    engine.RenderOffline(block, rate);
    ulong serial = instrument.GetRoutingMidiOutputSerial(trackId);
    Check(serial == 1 && instrument.GetRoutingMidiOutputSerial(effectId) == 0,
        "One post-effects delivery pulse at the instrument strip");
    instrument.ReadRoutingOutputActivity(-1, -1, 2, scale, effectId, out float peak, out ulong midi);
    Check(peak == 0 && midi == 1, "The effect endpoint produced a MIDI pulse");
    instrument.ReadRoutingOutputActivity(-1, -1, 4, -1, trackId, out peak, out midi);
    Check(peak == 0 && midi == 1, "The instrument boundary carried input MIDI");
    engine.RenderOffline(block, rate);
    Check(instrument.GetRoutingMidiOutputSerial(trackId) == serial, "Held note without events has no new pulse");
    engine.Tracks.AddAudio();
    Check(instrument.GetRoutingMidiOutputSerial(trackId) == serial, "Graph edits preserve a surviving endpoint serial");
}
Call("nota_routing_midi_output_serial");

static void Check(bool condition, string message)
{
    if (!condition) throw new InvalidOperationException(message);
}
static void Call(string name) => Console.WriteLine($"call {name}");
