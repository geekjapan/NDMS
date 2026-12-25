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

using (var input = new Engine())
{
    input.Midi.NoteOn(67, 0.8f);
    input.Midi.NoteOn(59, 0.5f);
    var held = new int[2];
    Check(input.Midi.ReadLiveHeldNotes(held) == 2 && held is [59, 67], "Pressed pitches");
    input.Midi.NoteOff(59);
    Check(input.Midi.ReadLiveHeldNotes(held) == 1 && held[0] == 67, "Released pitch");
}
Call("nota_engine_live_held_notes");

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

var instrumentRack = engine.Tracks.AddInstrument(InstrumentKind.InstrumentRack);
var parts = instrumentRack.Devices.PartCount;
var partRack = instrumentRack.Devices.EffectRackAt(-1);
Check(partRack.AddChain((int)InstrumentKind.Synth) == parts, "Instrument Rack part");
partRack.SetChainName(parts, "高音");
Check(instrumentRack.Devices.PartCount == parts + 1 &&
      instrumentRack.Devices.GetPartName(parts) == "高音" &&
      rhythm.Devices.PartCount == 8 && rhythm.Devices.GetPartName(0) == "1 Kick", "Part metadata");
Call("nota_track_part_count");
Call("nota_track_part_name");

var external = engine.Tracks.AddInstrument(InstrumentKind.ExternalMidi);
Check(external.Id > 0 && external.GetExternalMidi()?.Channel == 1 && external.ExternalMidiStatus == 0, "Unbound destination");
Check(external.SetExternalMidi("synthetic:missing", 0, "舞台", "stage"), "Set external destination");
Check(external.GetExternalMidi() is { OutputUid: "synthetic:missing", Channel: 0, OutputName: "舞台", RoleId: "stage" }
    && external.ExternalMidiStatus == 2, "Disconnected destination");
Check(!external.SetExternalMidi("synthetic:invalid", 17) && external.GetExternalMidi()?.Channel == 0, "Invalid channel");
Check(engine.History.Undo() && external.ExternalMidiStatus == 0, "Undo external destination");
Call("nota_engine_add_external_midi_track");
Call("nota_external_midi_set");
Call("nota_external_midi_status");
Call("nota_external_midi_channel");
Call("nota_external_midi_text");

using (var playback = new Engine())
{
    playback.SetOfflineRender(true, 48000);
    var destination = playback.Tracks.AddInstrument(InstrumentKind.ExternalMidi);
    Check(destination.SetExternalMidi("synthetic:missing", 0), "Disconnected offline destination");
    var scale = destination.Devices.AddMidiEffect(2);
    destination.Devices.SetMidiEffectParameter(scale, 2, 12);
    playback.Midi.NoteOn(destination, 60, 0.8f);
    Check(destination.ReadSoundingNotes(out _, out _) == 0, "No delivered MIDI before render");
    var frames = new float[256];
    playback.RenderOffline(frames, 48000);
    Check(Array.TrueForAll(frames, sample => sample == 0) &&
        destination.ReadSoundingNotes(out ulong low, out ulong high) == 1 &&
        low == 0 && high == 1UL << 8, "Post-effect pitch and silent disconnected output");
    playback.Midi.NoteOff(destination, 60);
    playback.RenderOffline(frames, 48000);
    Check(destination.ReadSoundingNotes(out _, out _) == 0, "Delivered note release");
    Call("nota_track_sounding_notes");

    var audio = playback.Tracks.AddAudio();
    var ceiling = audio.Devices.AddAudioEffect(14);
    Check(ceiling != null && audio.Devices.LatencySamples == 144, "Default insert latency");
    ceiling!.SetParameter(5, 5);
    Check(audio.Devices.LatencySamples == 240 && playback.MasterTrack.Devices.LatencySamples == 0, "Own strip latency");
    Call("nota_track_latency_samples");
}

using (var playback = new Engine())
{
    var samplePath = Path.Combine(args[0], "long-impulse-managed.wav");
    byte[] header = {
        (byte)'R', (byte)'I', (byte)'F', (byte)'F', 36, 32, 0, 0, (byte)'W', (byte)'A', (byte)'V', (byte)'E',
        (byte)'f', (byte)'m', (byte)'t', (byte)' ', 16, 0, 0, 0, 1, 0, 1, 0, 128, 187, 0, 0, 0, 119, 1, 0, 2, 0, 16, 0,
        (byte)'d', (byte)'a', (byte)'t', (byte)'a', 0, 32, 0, 0,
    };
    var impulse = new byte[44 + 8192];
    header.CopyTo(impulse, 0);
    for (int i = 45; i < impulse.Length; i += 2)
        impulse[i] = 64;
    File.WriteAllBytes(samplePath, impulse);
    playback.SetOfflineRender(true, 48000);
    var sampleTrack = playback.Tracks.AddInstrument(InstrumentKind.Sampler);
    var grainTrack = playback.Tracks.AddInstrument(InstrumentKind.GrainSynth);
    Check(sampleTrack.SetSamplerSample(samplePath) && grainTrack.SetGrainSample(samplePath), "Sample playhead fixture");
    var positions = new float[2];
    Check(sampleTrack.SamplerPlayPosition == -1 && grainTrack.ReadGrainPlayPositions(positions) == 0, "Idle playheads");
    MidiNote first = new(60, 0, 1, 0.8f);
    sampleTrack.Clips.SetNotes(sampleTrack.Clips.AddMidi(0, 2), new[] { first });
    grainTrack.Clips.SetNotes(grainTrack.Clips.AddMidi(0, 2), new[] { first, new MidiNote(67, 0, 1, 0.8f) });
    var tap = new float[256];
    Check(sampleTrack.ReadInstrumentOutput(tap) == tap.Length &&
        Array.TrueForAll(tap, value => value == 0), "Prime the instrument output tap");
    playback.Transport.Play();
    var output = new float[512];
    playback.RenderOffline(output, 48000);
    float cursor = sampleTrack.SamplerPlayPosition;
    Check(cursor > 0 && cursor < 1 && grainTrack.ReadGrainPlayPositions(positions) == 2 &&
        Array.TrueForAll(positions, position => position is >= 0 and <= 1), "Moving sample playheads");
    playback.RenderOffline(output, 48000);
    Check(sampleTrack.SamplerPlayPosition > cursor, "Sampler cursor advanced");
    Check(sampleTrack.ReadInstrumentOutput(tap) == tap.Length &&
        Array.Exists(tap, value => value > 0.001f), "Sampler output tap reads the rendered waveform");
    var scope = new float[17];
    var count = grainTrack.ReadInstrumentScope(scope);
    Check(scope[0] == 2 && count >= 5 && count == 2 + (int)scope[1] * 3, "Grain cloud scope");
    for (int i = 2; i < count; ++i)
    {
        float tolerance = (i - 2) % 3 == 2 ? 0.001f : 0;
        Check(scope[i] >= -tolerance && scope[i] <= 1 + tolerance, "Grain cloud scope values");
    }
    Call("nota_track_sampler_play_position");
    Call("nota_track_grain_play_positions");
    Call("nota_track_instrument_scope");
    Call("nota_track_instrument_output");

    using var mosaicEngine = new Engine();
    var loaded = mosaicEngine.Tracks.AddInstrument(InstrumentKind.Mosaic);
    Check(loaded.TryGetMosaicStatus(out var status) && status.State == 0 &&
        loaded.GetMosaicZoneSampleId(0) == 0, "Empty Mosaic");
    Check(loaded.SetMosaicProgram($"mosaic 1\nfile {samplePath}\nzone f=0 root=60\nzone f=0 root=67\n"), "Load Mosaic program");
    for (int attempt = 0; attempt < 500; ++attempt)
    {
        Check(loaded.TryGetMosaicStatus(out status), "Read Mosaic loading status");
        if (status.State == 2) break;
        System.Threading.Thread.Sleep(1);
    }
    Check(status is { State: 2, FilesDone: 1, FilesTotal: 1, Missing: 0, Zones: 2,
        DiskDone: 8236, DiskTotal: 8236, RamBytes: 16384 } && status.Serial != 0, "Ready Mosaic accounting");
    int serial = status.Serial;
    Check(loaded.TryGetMosaicStatus(out status) && status.Serial == serial, "Cached Mosaic program");
    long id = loaded.GetMosaicZoneSampleId(0);
    Check(id > 0 && loaded.GetMosaicZoneSampleId(1) == id && loaded.GetMosaicZoneSampleId(2) == 0,
        "Stable ID for both zones using the decoded sample");
    Check(mosaicEngine.Audio.TryGetSampleInfo(id, out var info) &&
        info is { Channels: 1, Frames: 4096, SampleRate: 48000 } &&
        mosaicEngine.Audio.ReadSample(id) is [0.5f, 0.5f, ..], "Mosaic zone PCM");
    Check(mosaicEngine.History.Undo() && loaded.TryGetMosaicStatus(out status) && status.State == 0,
        "Mosaic undo restores the empty program");
    Call("nota_track_mosaic_status");
    Call("nota_track_mosaic_zone_sample_id");
}

float[] RenderFlux(string path, int sourceKind, int part)
{
    using var playback = new Engine();
    playback.SetOfflineRender(true, 48000);
    var flux = playback.Tracks.AddInstrument(InstrumentKind.FluxSynth);
    var parameters = new float[] { 0.34f, 0.28f, 1f, 0f, 0f, 0.45f, 0.40f,
        0.62f, 0.55f, 0f, 0f, 0.50f, 0.70f };
    var state = new byte[parameters.Length * sizeof(float)];
    Buffer.BlockCopy(parameters, 0, state, 0, state.Length);
    Check(flux.SetInstrumentStateUndoable(state), "Author Flux React parameters");
    var key = sourceKind switch
    {
        2 => playback.Tracks.AddInstrument(InstrumentKind.RhythmMachine),
        3 => playback.Tracks.AddInstrument(InstrumentKind.InstrumentRack),
        _ => playback.Tracks.AddAudio(),
    };
    Check(flux.Devices.DoesInstrumentAcceptSidechain() && !key.Devices.DoesInstrumentAcceptSidechain(),
        "Flux sidechain capability");
    key.DisconnectOutput();
    flux.Clips.SetNotes(flux.Clips.AddMidi(0, 2), new[] { new MidiNote(60, 0, 1, 0.8f) });
    if (sourceKind == 3)
    {
        int chain = key.Devices.EffectRackAt(-1).AddChain((int)InstrumentKind.Synth);
        Check(chain >= 0, "Add the Rack source chain");
        key.Clips.SetNotes(key.Clips.AddMidi(0, 2), new[] { new MidiNote(60, 0, 1, 0.8f) });
        var automation = playback.MasterTrack.Automation;
        int lane = automation.Add(AutomationTarget.Tempo);
        Check(lane >= 0, "Add dynamic tempo");
        automation.SetPoints(lane, new[] { new AutomationPoint(0, 120), new AutomationPoint(0.25, 100) });
        if (part >= 0) part = chain;
    }
    else if (sourceKind == 2)
        key.Clips.SetNotes(key.Clips.AddMidi(0, 2), new[] { new MidiNote(36, 0, 1, 0.9f) });
    else
        key.Clips.AddAudio(path, 0);
    Check(flux.Devices.GetInstrumentSidechainKey() is { SourceTrackId: -1, Part: -1 }, "Internal key");
    Check(flux.Devices.SetInstrumentSidechainKey(key.Id, 8) == -1, "Invalid source part");
    if (sourceKind == 1)
    {
        flux.Devices.SetInstrumentSidechainSource(key.Id);
        Check(flux.Devices.GetInstrumentSidechainSource() == key.Id, "Whole-track source");
    }
    else if (sourceKind == 2 || (sourceKind == 3 && part >= 0))
    {
        Check(flux.Devices.SetInstrumentSidechainKey(key.Id, part) == 0 &&
            flux.Devices.GetInstrumentSidechainKey() is { } route &&
            route.SourceTrackId == key.Id && route.Part == part, "Set a specific source part");
    }
    var output = new float[4096];
    playback.Transport.Play();
    playback.RenderOffline(output, 48000);
    return output;
}

double Difference(float[] first, float[] second)
{
    double distance = 0;
    for (int i = 0; i < first.Length; ++i)
    {
        double sample = first[i] - second[i];
        distance += sample * sample;
    }
    return distance;
}

var keyPath = Path.Combine(args[0], "long-impulse-managed.wav");
var dryFlux = RenderFlux(keyPath, 0, -1);
Check(Difference(dryFlux, RenderFlux(keyPath, 1, -1)) > 0.01, "Whole-track key changes Flux PCM");
Check(Difference(dryFlux, RenderFlux(keyPath, 2, 0)) > 0.001, "Kick part changes Flux PCM");
Check(Difference(dryFlux, RenderFlux(keyPath, 2, 1)) < 0.000001, "A silent snare part leaves PCM unchanged");
Check(Difference(RenderFlux(keyPath, 3, -2), RenderFlux(keyPath, 3, 0)) > 0.001,
    "Dynamic-tempo Rack chain reaches Flux throughout each mixer block");
Call("nota_track_instrument_accepts_sidechain");
Call("nota_track_set_instrument_sidechain_source");
Call("nota_track_instrument_sidechain_source");
Call("nota_track_set_instrument_sidechain_key");
Call("nota_track_instrument_sidechain_key");

using (var playback = new Engine())
{
    playback.SetOfflineRender(true, 48000);
    var pentad = playback.Tracks.AddInstrument(InstrumentKind.Pentad);
    Check(pentad.ActiveVoiceCount == 0, "Idle Pentad voice count");
    playback.Midi.NoteOn(pentad, 67, 0.7f);
    playback.Midi.NoteOn(pentad, 59, 0.7f);
    playback.Midi.NoteOn(pentad, 67, 0.8f);
    var output = new float[512];
    playback.RenderOffline(output, 48000);
    var pitches = new int[2];
    Check(pentad.ActiveVoiceCount > 0 && pentad.ReadHeldNotes(pitches) == 2 &&
        pitches is [67, 59], "Pentad voices and ordered held chord");
    playback.Midi.NoteOff(pentad, 67);
    playback.RenderOffline(output, 48000);
    Check(pentad.ReadHeldNotes(pitches) == 2 && pitches is [67, 59], "Repeated pitch remains held");
    playback.Midi.NoteOff(pentad, 67);
    playback.RenderOffline(output, 48000);
    Check(pentad.ReadHeldNotes(pitches) == 1 && pitches[0] == 59, "Pentad release");
    Call("nota_track_active_voices");
    Call("nota_track_held_notes");
}

using (var previewEngine = new Engine())
{
    int Parameter(InstrumentEdit instrument, string id)
    {
        for (int index = 0; index < instrument.Count; ++index)
            if (instrument.Id(index) == id) return index;
        throw new InvalidOperationException($"Missing authored control {id}");
    }
    previewEngine.SetOfflineRender(true, 48000);
    var samplerTrack = previewEngine.Tracks.AddInstrument(InstrumentKind.Sampler);
    var samplerEdit = samplerTrack.Devices.EditInstrument();
    samplerEdit.Set(Parameter(samplerEdit, "lfoshape"), 0.25f);
    var wave = new float[8];
    var idle = samplerEdit.ReadLfoPreview(0, wave);
    Check(idle.Count == 8 && idle.Phase == -1 && wave[0] == -1 && wave[4] == 1,
        "Sampler's authored triangle");

    var twinTrack = previewEngine.Tracks.AddInstrument(InstrumentKind.Twin);
    var twinEdit = twinTrack.Devices.EditInstrument();
    using var preset = new MemoryStream();
    using var writer = new BinaryWriter(preset);
    writer.Write(new byte[] { (byte)'T', (byte)'W', (byte)'N', (byte)'1' });
    writer.Write(twinEdit.Count);
    for (int index = 0; index < twinEdit.Count; ++index)
        writer.Write(twinEdit.Id(index) switch
        {
            "lo.a.lfo1shape" or "lo.a.modfxdepth" => 0.4f,
            "lo.a.modfxtype" => 1f,
            "lo.a.modfxrate" => 0f,
            _ => twinEdit.Default(index),
        });
    Check(twinTrack.SetInstrumentStateUndoable(preset.ToArray()), "Author a Twin preset");
    Check(twinEdit.ReadLfoPreview(0, wave).Count == wave.Length &&
        wave[0] == 1 && wave[4] == 0 && wave[7] == -0.75f, "Twin's authored descending LFO");
    var channels = new float[15];
    Check(twinEdit.ReadModulationEffectPreview(channels) == 3 &&
        channels[0] == 0 && channels[1] > 0.34f && channels[2] < -0.34f &&
        Math.Abs(channels[3] - 0.4f) < 0.001f, "Twin's authored three-voice modulation");
    Check(twinEdit.ReadModulationEffectPreview(channels, side: 1) == 1 &&
        channels[1] == 0 && channels[2] == 0, "Independent Twin side selection");
    previewEngine.Midi.NoteOn(twinTrack, 60, 0.8f);
    previewEngine.RenderOffline(new float[512], 48000);
    var active = twinEdit.ReadLfoPreview(0, wave);
    Check(active.Count == wave.Length && active.Phase is >= 0 and < 1, "Live Twin LFO playhead");
    Call("nota_instrument_lfo_preview");
    Call("nota_instrument_mod_fx_preview");
}
