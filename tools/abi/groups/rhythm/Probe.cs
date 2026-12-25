// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

Require(args.Length == 1);
using var engine = new Engine();
var rhythm = engine.Tracks.AddInstrument(InstrumentKind.RhythmMachine).Rhythm;
Require(rhythm.AddVoiceDevice(0, 20) == 0 && rhythm.AddVoiceDevice(1, 20) == 0);
var chamber = rhythm.GetVoiceDeviceTarget(0, 0)!.AudioEffect!;
var receiver = rhythm.GetVoiceDeviceTarget(1, 0)!.AudioEffect!;
string path = Path.Combine(args[0], "response.wav");
using (var file = new BinaryWriter(File.Create(path)))
{
    file.Write("RIFF"u8);
    file.Write(100);
    file.Write("WAVEfmt "u8);
    file.Write(16);
    file.Write((short)1);
    file.Write((short)1);
    file.Write(48000);
    file.Write(96000);
    file.Write((short)2);
    file.Write((short)16);
    file.Write("data"u8);
    file.Write(64);
    for (int i = 0; i < 32; i++)
        file.Write((short)(i == 1 ? 24576 : i == 17 ? 8192 : 0));
}

Require(chamber.LoadFile(path));
Call("nota_rhythm_voice_device_load_file");
Require(chamber.GetText(0) == "response");
Call("nota_rhythm_voice_device_text");
byte[] asset = chamber.CaptureState();
Require(asset.Length == 164 && asset.AsSpan(0, 4).SequenceEqual("CHMB"u8));
Call("nota_rhythm_voice_device_get_state");
Require(receiver.TrySetState(asset) && receiver.GetText(2) == "response" && receiver.CaptureState().SequenceEqual(asset));
Call("nota_rhythm_voice_device_set_state");
float[] peaks = new float[2];
Require(chamber.ReadLayerWave(0, peaks, 2) == 2 && peaks[0] == 1f && MathF.Abs(peaks[1] - 1f / 3f) < 1e-6f);
Call("nota_rhythm_voice_device_layer_wave");

Require(rhythm.AddVoiceDevice(2, 15) == 0);
var strata = rhythm.GetVoiceDeviceTarget(2, 0)!.AudioEffect!;
using var payload = new MemoryStream();
using (var writer = new BinaryWriter(payload, System.Text.Encoding.UTF8, leaveOpen: true))
{
    foreach (int word in new[] { 1, 48000, 2, 1, 1, 0, 0, 0 })
        writer.Write(word);
    foreach (float sample in new[] { 0.5f, 1f, 0.25f, 0f })
        writer.Write(sample);
}
Require(strata.TrySetState(payload.ToArray()));
Require(strata.TrySendAction(6, 0, 1f) && strata.TrySendAction(7, 0, -9f));
byte[] edited = strata.CaptureState();
Require(BitConverter.ToSingle(edited, 20) == -9f && BitConverter.ToInt32(edited, 24) == 1);
Call("nota_rhythm_voice_device_action");

var meterTrack = engine.Tracks.AddInstrument(InstrumentKind.RhythmMachine);
Require(meterTrack.Rhythm.AddVoiceDevice(0, 1) == 0);
meterTrack.Rhythm.SetVoiceDeviceParameter(0, 0, 0, -60f);
meterTrack.Rhythm.SetVoiceDeviceParameter(0, 0, 2, 0.1f);
engine.SetOfflineRender(true, 48000);
engine.Midi.NoteOn(meterTrack, 36, 0.9f);
float[] audio = new float[512];
engine.RenderOffline(audio);
float reduction = meterTrack.Rhythm.GetVoiceDeviceGainReduction(0, 0);
Require(reduction > 3f && audio.Any(sample => MathF.Abs(sample) > 0.001f));
Call("nota_rhythm_voice_device_gain_reduction");
float[] scope = new float[14 + 3 * 2048];
Require(meterTrack.Rhythm.ReadVoiceDeviceScope(0, 0, scope, scope.Length) == scope.Length);
Require(scope[0] > scope[1] && scope[1] > 0f && scope[4] == reduction && scope[8] == 48000f);
Call("nota_rhythm_voice_device_scope");

static void Call(string name) => Console.WriteLine($"call {name}");
static void Require(bool value, [System.Runtime.CompilerServices.CallerLineNumber] int line = 0)
{
    if (!value) throw new InvalidOperationException($"Rhythm probe failed on line {line}");
}
