// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("Transport ABI behavior differed");
}

static void Receipt(string name) => Console.WriteLine("call " + name);

using var engine = new Engine();
var transport = engine.Transport;
transport.SetTimeSignature(3, 4);
Check(transport.GetMeterMarkers().Length == 0);
Receipt("nota_transport_set_time_signature");
var value = new MeterMarker(2, 7, 8, 32, 0x8000000000000002UL, 32, 0x80000001U);
Check(transport.TrySetMeterMarkers([new MeterMarker(0, 4, 4), value]));
var markers = transport.GetMeterMarkers();
Check(markers.Length == 2 && markers[1] == value);
Check(!transport.TrySetMeterMarkers([new MeterMarker(2, 3, 4)]));
Check(transport.GetMeterMarkers()[1] == value);
Check(transport.TrySetMeterMarkers([]) && transport.GetMeterMarkers().Length == 0);
Receipt("nota_transport_set_meter_markers");
Receipt("nota_transport_meter_marker_count");
Receipt("nota_transport_meter_marker");

transport.SetLoop(true, 0.25, 0.5);
Check(transport.LoopEnabled && transport.LoopStart == 0.25 && transport.LoopEnd == 0.5);
transport.Seek(0.25);
transport.Play();
engine.RenderOffline(new float[12002], 48000.0);
Check(Math.Abs(transport.PositionBeats - (0.25 + 1.0 / 24000.0)) < 1e-8);
transport.Stop();
var stopped = new float[] { 1.0f, 1.0f };
engine.RenderOffline(stopped, 48000.0);
Check(!transport.IsPlaying && stopped[0] == 0.0f && stopped[1] == 0.0f);
transport.SetLoop(false, 0.25, 0.5);
Check(!transport.LoopEnabled && transport.LoopStart == 0.25 && transport.LoopEnd == 0.5);
Receipt("nota_transport_set_loop");
Receipt("nota_transport_loop_enabled");
Receipt("nota_transport_loop_start");
Receipt("nota_transport_loop_end");
Receipt("nota_transport_seek");
Receipt("nota_transport_play");
Receipt("nota_engine_render_offline_at");
Receipt("nota_transport_position_beats");
Receipt("nota_transport_stop");
Receipt("nota_transport_is_playing");

transport.SetSections([
    new ArrangementSection(12, 4, "サビ"),
    new ArrangementSection(-3, 8, "序奏"),
    new ArrangementSection(14, 0, "Dropped"),
    new ArrangementSection(7, 2, "Overlap"),
], checkpoint: false);
var sections = transport.GetSections();
Check(sections.Count == 3);
Check(sections[0] == new ArrangementSection(0, 8, "序奏"));
Check(sections[2] == new ArrangementSection(12, 4, "サビ"));
Check(transport.SectionOverlaps(0) && transport.SectionOverlaps(1) && !transport.SectionOverlaps(2));
transport.SetSections([], checkpoint: false);
Check(transport.GetSections().Count == 0);
Receipt("nota_engine_set_sections");
Receipt("nota_engine_section_count");
Receipt("nota_engine_section_start");
Receipt("nota_engine_section_length");
Receipt("nota_engine_section_name");
Receipt("nota_section_overlaps");

engine.Reset();
Check(!transport.TryGetSnapshot(out _));
transport.SetTimeSignature(3, 8);
transport.SetCountIn(1);
transport.PlayWithCountIn();
Check(transport.CountInBeats == 3 && !transport.IsPlaying);
var lead = new float[12000 * 2];
engine.RenderOffline(lead, 48000.0);
Check(lead.Any(sample => Math.Abs(sample) > 0.1f));
Check(Math.Abs(transport.CountInBeats - 2) < 1e-7);
transport.Stop();
engine.RenderOffline(lead, 48000.0);
Check(transport.CountInBeats == 0 && !transport.IsPlaying && lead.All(sample => sample == 0));
transport.PlayWithCountIn();
engine.RenderOffline(new float[36001 * 2], 48000.0);
Check(transport.TryGetSnapshot(out var published) && transport.IsPlaying
    && Math.Abs(published.PositionBeats - 1.0 / 24000.0) < 1e-8);
Receipt("nota_transport_set_count_in");
Receipt("nota_transport_play_count_in");
Receipt("nota_transport_count_in_beats");
Receipt("nota_transport_snapshot");
transport.Stop();
engine.RenderOffline(new float[16], 48000.0);
transport.SetClickDestination(ClickDestination.Main);
Check(transport.ClickDestination == ClickDestination.Main);
transport.SetClickVolume(0.5f);
transport.SetClickPreview(0);
engine.RenderOffline(new float[256], 48000.0);
Check(transport.ClickPreviewStep == 0);
transport.SetClickPreview(null);
Check(transport.ClickPreviewStep == -1);
Receipt("nota_transport_set_click_destination");
Receipt("nota_transport_click_destination");
Receipt("nota_transport_set_click_volume");
Receipt("nota_transport_set_click_preview");
Receipt("nota_transport_click_preview_step");

engine.Reset();
transport.SetTimeSignature(4, 4);
Check(transport.LoopRecordingMode == LoopRecordingMode.Overdub);
transport.SetLoopRecordingMode(LoopRecordingMode.Replace);
Check(transport.LoopRecordingMode == LoopRecordingMode.Replace);
transport.SetLoopRecordingMode(LoopRecordingMode.Overdub);
Receipt("nota_transport_set_loop_record_mode");
Receipt("nota_transport_loop_record_mode");
transport.SetBpm(120);
engine.RenderOffline(new float[2], 48000.0);
ulong mapping = transport.BeginTempoMapping(1);
Check(mapping != 0 && transport.BeginTempoMapping(2) == 0);
Check(transport.GetTempoMappingPoints(mapping).Length == 1);
Check(transport.TryPreviewTempoMapping(mapping, 0.75, out var preview));
Check(preview.Seconds == 0.75 && preview.BpmBefore == 80 && preview.BpmAfter == 144);
Check(transport.ConvertTempoMapping(mapping, 0.75, toBeat: true) == 1);
Check(transport.BeatToSeconds(1) == 0.5);
var points = transport.GetTempoMappingPoints(mapping);
Check(points.Length == 5 && points[1].Beat == 1 && points[2].Beat == 1
    && points[1].Value == 80 && points[2].Value == 144);
Check(transport.FinishTempoMapping(mapping, commit: true));
Check(transport.IsTempoAutomated && transport.BeatToSeconds(1) == 0.75);
Check(double.IsNaN(transport.ConvertTempoMapping(mapping, 1, toBeat: false)));
Check(engine.History.Undo() && transport.BeatToSeconds(1) == 0.5);
Check(engine.History.Redo() && transport.BeatToSeconds(1) == 0.75);
Receipt("nota_tempo_mapping_begin");
Receipt("nota_tempo_mapping_preview");
Receipt("nota_tempo_mapping_finish");
Receipt("nota_tempo_mapping_convert");
Receipt("nota_tempo_mapping_points");
Receipt("nota_engine_tempo_automated");
Receipt("nota_tempo_beat_to_seconds");
Receipt("nota_transport_set_bpm");
Receipt("nota_engine_undo");
Receipt("nota_engine_redo");
