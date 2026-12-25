// SPDX-License-Identifier: AGPL-3.0-only

using System;
using System.IO;
using Nota.Engine;

if (args.Length != 1) throw new ArgumentException("Scratch path required");
var path = Path.Combine(args[0], "pulse.wav");
File.WriteAllBytes(path, new byte[] {
    (byte)'R', (byte)'I', (byte)'F', (byte)'F', 44, 0, 0, 0, (byte)'W', (byte)'A', (byte)'V', (byte)'E',
    (byte)'f', (byte)'m', (byte)'t', (byte)' ', 16, 0, 0, 0, 1, 0, 2, 0, 128, 187, 0, 0, 0, 238, 2, 0, 4, 0, 16, 0,
    (byte)'d', (byte)'a', (byte)'t', (byte)'a', 8, 0, 0, 0, 0, 64, 0, 32, 0, 0, 0, 0,
});

void Check(bool condition, string message)
{
    if (!condition) throw new InvalidOperationException(message);
}
void Call(string name) => Console.WriteLine($"call {name}");

var mono = AudioMedia.DecodeMono(path, 0, out double sampleRate);
Check(mono is [0.375f, 0f] && sampleRate == 48000, "Stereo average and rate");
Call("nota_file_decode_mono");

using var engine = new Engine();
var constructors = new (InstrumentKind Kind, string Name)[] {
    (InstrumentKind.Synth, "nota_engine_add_instrument_track"),
    (InstrumentKind.PhysicalSynth, "nota_engine_add_physical_synth_track"),
    (InstrumentKind.WavetableSynth, "nota_engine_add_wavetable_synth_track"),
    (InstrumentKind.VoltSynth, "nota_engine_add_volt_synth_track"),
    (InstrumentKind.BassSynth, "nota_engine_add_bass_synth_track"),
    (InstrumentKind.PendulumSynth, "nota_engine_add_pendulum_synth_track"),
    (InstrumentKind.OperatorSynth, "nota_engine_add_operator_synth_track"),
    (InstrumentKind.FluxSynth, "nota_engine_add_flux_synth_track"),
    (InstrumentKind.Monolith, "nota_engine_add_monolith_track"),
    (InstrumentKind.Pentad, "nota_engine_add_pentad_track"),
    (InstrumentKind.Consort, "nota_engine_add_consort_track"),
    (InstrumentKind.Keys, "nota_engine_add_keys_track"),
    (InstrumentKind.Twin, "nota_engine_add_twin_track"),
    (InstrumentKind.Custom, "nota_engine_add_custom_instrument_track"),
};
foreach (var constructor in constructors)
{
    var track = engine.Tracks.AddInstrument(constructor.Kind);
    Check(track.Id > 0, constructor.Name);
    Call(constructor.Name);
}
Check(engine.Tracks.AddEmptyInstrument().Id > 0, "Empty instrument");
Call("nota_engine_add_empty_instrument_track");

var mosaic = engine.Tracks.AddInstrument(InstrumentKind.Mosaic);
const string ProgramText = "mosaic 1\nfile samples:pulse.wav\nzone f=0\n";
Check(mosaic.Id > 0 && !mosaic.SetMosaicProgram(ProgramText), "Root required");
Call("nota_engine_add_mosaic_track");
Engine.SetSamplePathRoot("samples", args[0]);
Check(mosaic.SetMosaicProgram(ProgramText) && mosaic.GetMosaicProgram() == ProgramText, "Mosaic sample root");
Call("nota_path_root_set");

var sampler = engine.Tracks.AddSampler(path, 72, true);
Check(sampler.TryGetSamplerInfo(out var sample) && sample.SampleId > 0 && sample.RootNote == 72 && sample.Loop, "Loaded Sampler");
Call("nota_engine_add_sampler_track");
var empty = engine.Tracks.AddInstrument(InstrumentKind.Sampler);
Check(empty.TryGetSamplerInfo(out var blank) && blank.SampleId == 0, "Empty Sampler");
Call("nota_engine_add_sampler_instrument_track");
Check(empty.SetSamplerSample(path, 54) && empty.TryGetSamplerInfo(out var replaced) && replaced.SampleId == sample.SampleId && replaced.RootNote == 54, "Sampler sample");
Call("nota_track_set_sampler_sample");
Check(empty.SetSamplerRoot(62) && empty.TryGetSamplerInfo(out var rooted) && rooted.RootNote == 62, "Sampler root");
Call("nota_track_set_sampler_root");
Call("nota_track_sampler_info");

var grain = engine.Tracks.AddInstrument(InstrumentKind.GrainSynth);
Check(grain.Id > 0, "Grain");
Call("nota_engine_add_grain_synth_track");
Check(grain.SetGrainSample(path, 54) && grain.TryGetGrainInfo(out var grainSample) && grainSample.SampleId == sample.SampleId && grainSample.RootNote == 54, "Grain sample");
Call("nota_track_set_grain_sample");
Check(grain.SetGrainRoot(67) && grain.TryGetGrainInfo(out var grainRoot) && grainRoot.RootNote == 67, "Grain root");
Call("nota_track_set_grain_root");
Call("nota_track_grain_info");

var rhythm = engine.Tracks.AddInstrument(InstrumentKind.RhythmMachine);
Check(rhythm.Id > 0, "Rhythm");
Call("nota_engine_add_rhythm_track");
Check(rhythm.Rhythm.SetVoiceSample(2, path) && rhythm.Rhythm.GetVoiceSource(2) == 1, "Rhythm sample source");
Call("nota_track_rhythm_set_voice_sample");
rhythm.SendInstrumentAction(6, 2, 0);
Check(rhythm.Rhythm.GetVoiceSource(2) == 0 && rhythm.Rhythm.TryGetVoiceInfo(2, out var voice) && voice.SampleId == sample.SampleId,
    "Rhythm source and retained asset");
Call("nota_track_instrument_action");
Call("nota_track_rhythm_voice_source");
Call("nota_track_rhythm_voice_info");

Check(engine.Midi.SetRoles(new [] { new MidiRoleInfo("stage", "舞台", "", "") }) && engine.Midi.GetRoles()[0].Name == "舞台", "MIDI roles");
Call("nota_midi_roles_set");
Call("nota_midi_role_count");
Call("nota_midi_role_text");
Check(engine.Midi.RebindRole("stage", "port:7", "Desk MIDI") && engine.Midi.GetRoles()[0].OutputUid == "port:7", "MIDI role rebind");
Call("nota_midi_role_rebind");

var synth = engine.Tracks.AddInstrument(InstrumentKind.Synth);
Check(!synth.SetInstrumentStateUndoable(Array.Empty<byte>()) && synth.SetInstrumentStateUndoable(new byte[] { 0, 0, 0, 63 }),
    "Undoable instrument state");
Call("nota_track_instrument_set_state_undoable");
