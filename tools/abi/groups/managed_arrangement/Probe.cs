// SPDX-License-Identifier: AGPL-3.0-only

#nullable enable

using Nota.Engine;
using System.Runtime.CompilerServices;

Require(args.Length == 1);
string wave = Path.Combine(args[0], "arrangement.wav");
using (var writer = new BinaryWriter(File.Create(wave)))
{
    const int frames = 4800;
    writer.Write("RIFF"u8);
    writer.Write(36 + frames * 4);
    writer.Write("WAVEfmt "u8);
    writer.Write(16);
    writer.Write((short)1);
    writer.Write((short)2);
    writer.Write(48_000);
    writer.Write(48_000 * 4);
    writer.Write((short)4);
    writer.Write((short)16);
    writer.Write("data"u8);
    writer.Write(frames * 4);
    for (int i = 0; i < frames; i++)
    {
        writer.Write((short)(i % 256 == 64 ? 16384 : 0));
        writer.Write((short)(i % 256 == 64 ? -8192 : 0));
    }
}

SessionSlots(wave);
ClipEditing(wave);
RetainedPlacement(wave);
RhythmAndSidechain();
TrackEditing(wave);

static void SessionSlots(string path)
{
    using var engine = new Engine();
    var session = engine.Session;
    Require(session.InsertScene(8) == 8);
    session.SetSceneName(8, "合成");
    Require(session.DuplicateScene(8) == 9 && session.GetSceneName(9) == "合成");
    Require(session.MoveScene(9, 0) && session.GetSceneName(0) == "合成");
    Require(session.RemoveScene(0) && session.SceneCount == 9);
    Require(session.RemoveScene(8) && session.SceneCount == 8);
    Calls("session_insert_scene", "session_duplicate_scene", "session_move_scene", "session_remove_scene");

    var midi = engine.Tracks.AddInstrument();
    var audio = engine.Tracks.AddAudio();
    session.SetLaunchQuantization(0.5);
    session.AddMidiClip(midi, 0, 4);
    session.SetSlotLength(midi, 0, 3.5);
    Require(session.GetSlotLength(midi, 0) == 3.5 && session.GetSlotState(midi, 0) == SlotState.Filled);
    var note = new MidiNote(60, 0, 0.125, 1);
    session.SetNotes(midi, 0, [note]);
    session.SetClipName(midi, 0, "テイク");
    Require(session.TryGetClipProps(midi, 0, out var props));
    Require(session.SetClipProps(midi, 0, props with
    {
        LaunchMode = (int)SessionLaunchMode.Gate, QuantBeats = -1, Loop = true,
        ChanceA = 100, FollowBeats = 3.5,
    }));
    var take = new SlotTakeLengthInfo(TakeLengthMode.Fixed, 2, 1);
    Require(session.SetSlotTakeLength(midi, 0, take));
    Require(session.TryGetSlotTakeLength(midi, 0, out var readTake) && readTake == take);
    Require(session.GetSlotTakeBeats(midi, 0) == 9);
    var landing = new SlotLandingRuleInfo(TakeLandingAction.Scene, 2, 0.5);
    Require(session.SetSlotLandingRule(midi, 0, landing));
    Require(session.TryGetSlotLandingRule(midi, 0, out var readLanding) && readLanding == landing);
    Require(session.CopySlot(midi, 0, midi, 1) && !session.CopySlot(midi, 0, audio, 1));
    Require(session.GetNotes(midi, 1).SequenceEqual(new[] { note }));
    Require(session.SlotToArrangement(midi, 0, 2) == 0);
    session.CopyFromArrangement(midi, 0, 3);
    Require(session.GetNotes(midi, 3).SequenceEqual(new[] { note }));
    Calls("session_set_slot_length", "session_set_slot_take_length", "session_get_slot_take_length",
        "session_slot_take_beats", "session_set_slot_landing_rule", "session_get_slot_landing_rule",
        "session_copy_slot", "session_slot_to_arrangement", "session_from_arrangement");

    Require(session.AddAudioClip(audio, 4, path, 0.02, 4, 400, 0.5f));
    Require(session.AddAudioFile(audio, 5, path) > 0);
    Require(session.TryGetAudioSlot(audio, 4, out var slot) && slot.SampleId > 0 &&
        slot.LengthBeats == 0.02 && slot.SourceOffsetFrames == 4 && slot.LengthFrames == 400 && slot.Gain == 0.5f);
    Require(!session.TryGetAudioSlot(audio, 3, out _));
    session.SetSlotGain(audio, 4, 0.75f);
    Require(session.GetSlotGain(audio, 4) == 0.75f);
    Require(session.SlotToArrangement(audio, 4, 0) == 0 && session.CopyAudioFromArrangement(audio, 0, 6));
    Require(session.TryGetAudioSlot(audio, 6, out slot) && slot.Gain == 0.75f && slot.SourceOffsetFrames == 4);
    var peaks = new float[4];
    Require(session.ReadSlotPeaks(audio, 4, peaks, 2) == 2 && peaks.Max() >= 0.1f);
    Require(session.ReadSlotPeaks(audio, -1, peaks, 2) == 0);
    Calls("session_add_audio_clip", "session_add_audio_file", "session_get_audio_slot", "session_set_slot_gain",
        "session_slot_gain", "session_audio_from_arrangement", "session_slot_peaks");

    engine.SetOfflineRender(true, 48_000);
    var block = new float[256];
    session.LaunchSlot(midi, 0);
    Require(session.IsSlotLaunchQueued(midi, 0) && session.GetSlotState(midi, 0) == SlotState.Queued);
    Require(session.CancelSlotLaunch(midi, 0));
    engine.RenderOffline(block, 48_000);
    Require(!session.IsSlotLaunchQueued(midi, 0) && session.GetPlayingSlot(midi) < 0);
    session.LaunchScene(0);
    Require(session.IsSceneQueued(0) && session.CancelSceneLaunch(0));
    engine.RenderOffline(block, 48_000);
    Require(!session.IsSceneQueued(0) && session.GetPlayingSlot(midi) < 0);
    session.SetLaunchQuantization(0);
    session.LaunchSlot(midi, 0, 1f);
    engine.RenderOffline(block, 48_000);
    Require(session.GetPlayingSlot(midi) == 0 && session.GetSlotState(midi, 0) == SlotState.Playing);
    session.ReleaseSlot(midi, 0);
    engine.RenderOffline(block, 48_000);
    Require(session.GetPlayingSlot(midi) < 0);
    session.LaunchSlot(midi, 0);
    engine.RenderOffline(block, 48_000);
    Require(session.GetPlayingSlot(midi) == 0);
    session.StopSlot(midi);
    engine.RenderOffline(block, 48_000);
    Require(session.GetPlayingSlot(midi) < 0);
    session.LaunchScene(0);
    engine.RenderOffline(block, 48_000);
    Require(session.GetPlayingSlot(midi) == 0);
    session.StopScene(0);
    engine.RenderOffline(block, 48_000);
    Require(session.GetPlayingSlot(midi) < 0);
    session.LaunchSlot(midi, 0);
    engine.RenderOffline(block, 48_000);
    Require(session.CaptureScene(7) == 7 && session.GetNotes(midi, 7).SequenceEqual(new[] { note }));
    Require(session.GetSlotLength(midi, 7) == 3.5 && session.GetClipName(midi, 7) == "テイク");
    session.ReturnToArrangement();
    engine.RenderOffline(block, 48_000);
    Require(session.IsArrangementActive && session.GetPlayingSlot(midi) < 0);
    Require(session.TryClearSlot(midi, 0) && session.GetSlotState(midi, 0) == SlotState.Empty);
    Require(!session.TryClearSlot(midi, 0));
    Calls("session_launch_slot", "session_slot_launch_queued", "session_slot_state", "session_cancel_slot_launch",
        "session_launch_scene", "session_scene_queued", "session_cancel_scene_launch", "session_launch_slot_vel",
        "session_playing_slot", "session_release_slot", "session_stop_slot", "session_stop_scene",
        "session_capture_scene", "session_back_to_arrangement", "session_clear_slot");
}

static void ClipEditing(string path)
{
    using var engine = new Engine();
    var track = engine.Tracks.AddAudio();
    var clips = track.Clips;
    var targetTrack = engine.Tracks.AddAudio();
    var target = targetTrack.Clips;
    Require(clips.AddAudio(path, 0, 0, 512, 1) == 0);
    Require(clips.TryGetSnapshot(0, out var snapshot) && snapshot.StartBeat == 0);
    clips.SetActive(0, false);
    Require(clips.TryGetSnapshot(0, out snapshot) && !snapshot.IsActive);
    clips.SetActive(0, true);
    Require(clips.TryGetSnapshot(0, out snapshot) && snapshot.IsActive);
    Calls("track_get_clip_info", "clip_set_active");

    clips.SetGain(0, 0.25f);
    clips.SetPitch(0, 12f);
    clips.SetReverse(0, true);
    clips.SetSourceRegion(0, 32, 384);
    Require(clips.TryGetAudioClipInfo(0, out var info) && info.Gain == 0.25f &&
        info.PitchSemitones == 12 && info.Reversed && info.SourceOffsetFrames == 32 && info.LengthFrames == 384);
    Require(clips.RestoreSourceId(0, 91) && clips.GetSourceId(0) == 91 && clips.MakeUnique(0));
    Require(clips.GetSourceId(0) == 0);
    Calls("clip_set_gain", "clip_set_pitch", "clip_set_reverse", "clip_set_source_region", "clip_make_unique");

    Require(clips.SetArrangementLoop(0, 0.1, 0.2, -0.05, 0.6, false));
    Require(!clips.SetArrangementLoop(0, 0.1, 0.09, 0, 0.6, false));
    Require(clips.GetArrangementLoop(0) == (0.1, 0.2, -0.05));
    Require(clips.RestoreAudioLoopTiming(0, 0.125, 0.5, 7));
    Require(clips.GetAudioLoopTiming(0) == (0.125, 0.5, 3));
    Require(clips.ClearArrangementLoop(0, false) && clips.GetArrangementLoop(0) is null &&
        clips.GetAudioLoopTiming(0) is null);
    Calls("clip_set_arrangement_loop", "clip_get_arrangement_loop", "clip_restore_audio_loop_timing",
        "clip_audio_loop_timing", "clip_clear_arrangement_loop");

    double[] frames = [0, 128, 256], beats = [0, 0.25, 0.5];
    clips.SetWarpMarkers(0, frames, beats);
    var markers = clips.GetWarpMarkers(0);
    Require(markers.SourceFrames.SequenceEqual(frames) && markers.Beats.SequenceEqual(beats));
    clips.SetWarp(0, true, (WarpMode)5);
    clips.SetWarpLength(0, 0.75);
    clips.SetWarpTrim(0, 0.125, 0.5);
    Require(clips.TryGetAudioClipInfo(0, out info) && info.WarpEnabled && info.WarpMode == (WarpMode)5 &&
        info.WarpBeats == 0.75 && info.WarpPlayStart == 0.125 && info.WarpPlayEnd == 0.5);
    Calls("clip_set_warp_markers", "clip_get_warp_markers", "clip_set_warp", "clip_set_warp_length", "clip_set_warp_trim");

    AutomationPoint[] volume = [new(0, 0.25f, 0), new(0.125, 0.75f, 0)];
    AutomationPoint[] pan = [new(0, -0.5f, 0), new(0.125, 0.5f, 0)];
    clips.SetVolumeEnvelope(0, volume);
    clips.SetPanEnvelope(0, pan);
    Require(clips.GetVolumeEnvelope(0).SequenceEqual(volume) && clips.GetPanEnvelope(0).SequenceEqual(pan));
    var adsr = new ClipAdsrSettings(0.125, 0.25, 0.5, 0.75f);
    clips.SetAdsr(0, adsr);
    Require(clips.GetAdsr(0) == adsr);
    Calls("clip_volume_env_set", "clip_volume_env_get", "clip_pan_env_set", "clip_pan_env_get", "clip_set_adsr", "clip_get_adsr");

    clips.Move(0, 3);
    Require(clips.TryGetSnapshot(0, out snapshot) && snapshot.StartBeat == 3);
    clips.MoveTo(0, targetTrack, 1);
    Require(target.TryGetSnapshot(0, out snapshot) && snapshot.StartBeat == 1 && !clips.TryGetSnapshot(0, out _));
    Require(target.Duplicate(0) == 1 && target.TryGetSnapshot(1, out var duplicate) &&
        duplicate.StartBeat == snapshot.StartBeat + snapshot.LengthBeats);
    target.Delete(1);
    Require(!target.TryGetSnapshot(1, out _));

    Require(clips.AddAudio(path, 0) == 0);
    double estimate = clips.AutoWarp(0, 120);
    Require(estimate > 0 && clips.TryGetAudioClipInfo(0, out info) && info.WarpEnabled && info.WarpBeats > 0);
    Calls("clip_auto_warp_bpm");

    var timing = new RetainedAudioTimingInfo(2, 120, 0, 0.375);
    AutomationPoint[] tempo = [new(0, 120, 0), new(3, 128, 0)];
    Require(clips.RestoreRetainedAudioTiming(0, timing, tempo));
    Require(clips.TryGetRetainedAudioTiming(0, out var readTiming, out var readTempo) &&
        readTiming == timing && readTempo.SequenceEqual(tempo));
    Calls("clip_restore_retained_audio_timing", "clip_get_retained_audio_timing");
}

static void RetainedPlacement(string path)
{
    using var engine = new Engine();
    var source = engine.Tracks.AddAudio();
    var destination = engine.Tracks.AddAudio();
    var clips = source.Clips;
    Require(clips.AddAudio(path, 2) == 0);
    var timing = new RetainedAudioTimingInfo(2, 120, 1, 1.375);
    Require(clips.RestoreRetainedAudioTiming(0, timing, []));
    clips.Move(0, 2);
    Require(clips.TryGetRetainedAudioTiming(0, out var read, out _) && read == timing);
    clips.MoveTo(0, destination, 2);
    Require(!clips.TryGetSnapshot(0, out _));
    clips = destination.Clips;
    Require(clips.TryGetRetainedAudioTiming(0, out read, out _) && read == timing);
    Require(clips.Duplicate(0) == 1);
    Require(clips.TryGetSnapshot(1, out var copy) && copy.StartBeat == 2.75 &&
        Math.Abs(copy.LengthBeats - 0.2) < 1e-8 && !clips.HasRetainedAudioTiming(1));
    Require(clips.HasRetainedAudioTiming(0));
    clips.Delete(1);

    Require(clips.AddAudio(path, 4.5) == 1);
    clips.Move(0, 4);
    Require(clips.TryGetSnapshot(0, out var neighbor) && neighbor.StartBeat == 4.5);
    Require(clips.TryGetSnapshot(1, out var moved) && moved.StartBeat == 4 &&
        Math.Abs(moved.LengthBeats - 0.2) < 1e-8 && !clips.HasRetainedAudioTiming(1));
    Require(engine.History.Undo());
    Require(clips.TryGetRetainedAudioTiming(0, out read, out _) && read == timing);
    Calls("clip_move", "clip_move_to_track", "clip_duplicate", "clip_delete");
}

static void RhythmAndSidechain()
{
    using var engine = new Engine();
    var rhythm = engine.Tracks.AddInstrument(InstrumentKind.RhythmMachine).Rhythm;
    Require(rhythm.AddVoiceDevice(0, 0) == 0 && rhythm.AddVoiceDevice(0, 1) == 1);
    var first = rhythm.GetVoiceDeviceTarget(0, 0);
    var second = rhythm.GetVoiceDeviceTarget(0, 1);
    Require(first?.IsAvailable == true && second?.IsAvailable == true);
    rhythm.MoveVoiceDevice(0, 0, 1);
    Require(rhythm.GetVoiceDeviceBuiltinKind(0, 0) == 1 && rhythm.GetVoiceDeviceBuiltinKind(0, 1) == 0);
    Require(rhythm.GetVoiceDeviceTarget(0, 0)?.Identity == second!.Identity &&
        rhythm.GetVoiceDeviceTarget(0, 1)?.Identity == first!.Identity);
    Calls("rhythm_voice_device_id", "rhythm_move_voice_device");

    var mapping = rhythm.AddMacroMapping(0, 0, RackMapping.PadControls, RackMapping.PadVolume, 0.25f, 0.75f);
    Require(mapping >= 0 && rhythm.MacroMappingCount == 1);
    Require(rhythm.SetMacroMappingRange(mapping, 0.125f, 0.875f) && rhythm.SetMacroMappingCurve(mapping, 2));
    Require(rhythm.TryGetMacroMapping(mapping, out var changed, out var curve) &&
        changed.RangeMin == 0.125f && changed.RangeMax == 0.875f && curve == 2);
    Require(rhythm.RemoveMacroMapping(mapping) && rhythm.MacroMappingCount == 0);
    Require(rhythm.AddMacroMapping(0, 0, RackMapping.PadControls, RackMapping.PadVolume, 0.25f, 0.75f) >= 0);
    rhythm.ClearMacros();
    Require(rhythm.MacroMappingCount == 0);
    Calls("rhythm_add_macro_mapping", "rhythm_set_macro_mapping_range", "rhythm_set_macro_mapping_curve",
        "rhythm_remove_macro_mapping", "rhythm_clear_macros");

    var source = engine.Tracks.AddAudio();
    var target = engine.Tracks.AddAudio();
    int compressor = target.Devices.AddAudioEffectIndex(1);
    int capacity = target.Devices.SidechainRouteCapacity;
    Require(capacity > 0 && target.Devices.SidechainRoutesFree == capacity &&
        !target.Devices.IsSidechainRouteInUse(source.Id, -1));
    Require(target.SetRoutingSidechain(-1, -1, 1, compressor, new(source.Id, -1, false, 0, 1)) == 0);
    Require(target.Devices.SidechainRoutesFree == capacity - 1 && target.Devices.IsSidechainRouteInUse(source.Id, -1));
    Require(target.SetRoutingSidechain(-1, -1, 1, compressor, new(-1, -1, false, 0, 1)) == 0);
    Require(target.Devices.SidechainRoutesFree == capacity && !target.Devices.IsSidechainRouteInUse(source.Id, -1));
    Calls("sidechain_route_capacity", "sidechain_routes_free", "sidechain_route_in_use");
}

static void TrackEditing(string path)
{
    using var engine = new Engine();
    var instrument = engine.Tracks.AddInstrument();
    instrument.SetArmed(true);
    Require(instrument.TryGetSnapshot(out var armed) && armed.IsArmed);
    instrument.SetArmed(false);
    Require(instrument.TryGetSnapshot(out armed) && !armed.IsArmed);
    Calls("track_set_armed");

    var entry = new ArticulationEntry(1, 0, 0, 0, 0, 1);
    ArticulationAction[] actions = [new(0, 0, 23, 100)];
    const string json = """{"defaultId":1,"entries":[{"id":1,"name":"Test action 23"}]}""";
    Require(instrument.SetArticulationMap(1, [entry], actions, json));
    string? map = instrument.GetArticulationMapJson();
    Require(map == json);
    Require(instrument.ClearArticulationMap() && string.IsNullOrEmpty(instrument.GetArticulationMapJson()));
    Calls("track_set_articulation_map", "track_get_articulation_map_json", "track_clear_articulation_map");

    var audio = engine.Tracks.AddAudio();
    long take = audio.RestoreTake(path, 1, 1, 0, 0, 512);
    var peaks = new float[4];
    Require(take > 0 && audio.ReadTakePeaks(0, peaks, 2) == 2 && peaks.Max() >= 0.1f);
    Require(audio.ReadTakePeaks(-1, peaks, 2) == 0);
    Calls("track_take_peaks");

    Require(instrument.Devices.InstrumentPluginId.Length == 0);
    Require(audio.Devices.AddAudioEffectIndex(0) == 0 && audio.Devices.GetAudioEffectPluginId(0).Length == 0);
    Require(audio.Devices.AddAudioPluginIndex(-1) == -1 && audio.Devices.AudioEffectCount == 1);
    bool invalidPluginRejected = false;
    try { instrument.Devices.SetInstrumentPlugin(-1); }
    catch (EngineException) { invalidPluginRejected = true; }
    Require(invalidPluginRejected && instrument.Devices.InstrumentPluginId.Length == 0);
    Calls("track_add_effect_plugin", "track_device_plugin_id", "track_instrument_plugin_id",
        "track_set_instrument_plugin");

    var master = engine.Tracks.Master;
    int rackSlot = master.Devices.AddAudioEffectIndex(5);
    var rack = master.Devices.EffectRackAt(rackSlot)!;
    int chain = rack.AddChain();
    int slot = rack.AddAudioEffect(chain, 0);
    int modulator = instrument.Modulation.AddId(ModulatorKind.Lfo);
    Require(rackSlot >= 0 && chain >= 0 && slot >= 0 && modulator >= 0);
    int route = instrument.Modulation.AddNestedCvLink(0, modulator, -1, -1, -1, -1,
        0, master.Id, rackSlot, chain, slot, 0);
    Require(route >= 0 && instrument.Modulation.GetCvLinkTargetTrack(route) == master.Id &&
        instrument.Modulation.GetCvLinkPath(route) == (-1, -1, chain, slot));
    Calls("track_add_nested_cv_link");

    var mosaic = engine.Tracks.AddInstrument(InstrumentKind.Mosaic);
    Engine.SetSamplePathRoot("samples", Path.GetDirectoryName(path));
    string program = $"mosaic 1\nfile samples:{Path.GetFileName(path)}\nzone f=0\n";
    Require(mosaic.SetMosaicProgram(program));
    Require(mosaic.GetMosaicProgram() == program);
    Calls("track_mosaic_set_program", "track_mosaic_program");
}

static void Calls(params string[] names)
{
    foreach (string name in names) Console.WriteLine($"call nota_{name}");
}

static void Require(bool condition, [CallerArgumentExpression(nameof(condition))] string? expression = null)
{
    if (!condition) throw new InvalidOperationException(expression);
}
