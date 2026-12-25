// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("Device DSP ABI behavior differed");
}

static void Receipt(string name) => Console.WriteLine("call " + name);

using var engine = new Engine();
var track = engine.Tracks.AddInstrument();
var chain = track.Devices;
int filter = chain.AddAudioEffectIndex(7);
int chorus = chain.AddAudioEffectIndex(25);
int phaser = chain.AddAudioEffectIndex(24);
int rackIndex = chain.AddAudioEffectIndex(5);
var rack = chain.EffectRackAt(rackIndex);
int rackChain = rack.AddChain();
int rackSlot = rack.AddAudioEffect(rackChain, 25);
Check(filter == 0 && chorus == 1 && phaser == 2 && rackIndex == 3 && rackChain >= 0 && rackSlot >= 0);
chain.SetAudioEffectParameter(filter, 16, 1f);
chain.SetAudioEffectParameter(filter, 19, 1f);
chain.SetAudioEffectParameter(filter, 10, 0.5f);
chain.SetAudioEffectParameter(filter, 11, 0f);
chain.SetAudioEffectParameter(filter, 20, 0.5f);
chain.SetAudioEffectParameter(filter, 23, 0f);
chain.SetAudioEffectParameter(filter, 24, 0f);
float[] raw = new float[33], left = new float[33], right = new float[33];
var info = chain.ReadAutoFilterLfoPreview(filter, raw, left, right);
Check(info.Count == 33 && info.Cycles == 16 && info.Seconds == 4 && info.Synced && info.Stereo &&
    info.Phase == -1 && MathF.Abs(left[0]) < 1e-6f && MathF.Abs(right[0] - 1f) < 1e-6f);
Receipt("nota_auto_filter_lfo_preview");
chain.SetAudioEffectParameter(chorus, 1, 0.5f);
chain.SetAudioEffectParameter(chorus, 6, 0.4f);
float[] voices = new float[33 * 3];
Check(chain.ReadChorusLfoPreview(chorus, false, voices) == 3 && MathF.Abs(voices[0] - 12f) < 1e-6f);
Check(chain.ReadChorusLfoPreview(chorus, true, voices) == 3 && voices[0] < 0 && voices[1] > 0);
Receipt("nota_chorus_lfo_preview");
chain.SetAudioEffectParameter(phaser, 1, 0.5f);
chain.SetAudioEffectParameter(phaser, 2, 0.5f);
var stereo = chain.ReadStereoLfoPreview(phaser, left, right);
Check(stereo.Count == 33 && stereo.Phase == 0 && MathF.Abs(left[0] - 500f) < 1e-3f);
Receipt("nota_stereo_lfo_preview");

var rhythmTrack = engine.Tracks.AddInstrument();
Check(rhythmTrack.Devices.TrySetBuiltinInstrument((int)InstrumentKind.RhythmMachine));
var rhythm = rhythmTrack.Rhythm;
int rhythmChorus = rhythm.AddVoiceDevice(0, 25);
Check(rhythmChorus >= 0);
rhythm.SetVoiceDeviceParameter(0, rhythmChorus, 1, 0.5f);
rhythm.SetVoiceDeviceParameter(0, rhythmChorus, 6, 0.4f);
var rhythmEffect = rhythm.GetVoiceDeviceTarget(0, rhythmChorus)?.AudioEffect;
Check(rhythmEffect is not null && rhythmEffect.ReadChorusLfoPreview(false, voices) == 3 &&
    MathF.Abs(voices[0] - 12f) < 1e-6f && MathF.Abs(voices[1] - 14.078461f) < 2e-6f);

float[] mono = new float[10_000];
for (int i = 0; i < mono.Length; ++i)
    mono[i] = 0.75f * MathF.Sin(2 * MathF.PI * 1000 * i / 48000);
var analysis = AudioMedia.AnalyzeSpectrum(mono, 48000.0, 512, 0.01, 3);
Check(analysis.Length == 3 && analysis[0].Length == 256);
int peak = Array.IndexOf(analysis[0], analysis[0].Max());
Check(peak >= 143 && peak <= 147 && analysis[0][peak] > -5f && analysis[0][peak] < -2f);
Receipt("nota_spectrum_analyze_offline");

int arp = chain.AddMidiEffect(0);
Check(arp == 0);
chain.SetMidiEffectCcDestination(arp, rackIndex, 3);
Check(chain.GetMidiEffectCcDestinationDevice(arp) == rackIndex);
Receipt("nota_midi_effect_cc_dest_device");
Check(chain.GetMidiEffectCcDestinationParameter(arp) == 3);
Receipt("nota_midi_effect_cc_dest_param");
Receipt("nota_midi_effect_set_cc_dest");
Check(chain.GetMidiEffectCcDepth(arp) == 1f);
chain.SetMidiEffectCcDepth(arp, 0.35f);
Check(chain.GetMidiEffectCcDepth(arp) == 0.35f);
Receipt("nota_midi_effect_cc_depth");
Receipt("nota_midi_effect_set_cc_depth");
Check(chain.SetMidiEffectCcDestinationPath(arp, rackChain, rackSlot) &&
    !chain.SetMidiEffectCcDestinationPath(arp, rackChain + 24, rackSlot));
Receipt("nota_midi_effect_set_cc_dest_path");
Check(chain.GetMidiEffectCcDestinationPath(arp) == (rackChain, rackSlot));
Receipt("nota_midi_effect_cc_dest_path");
