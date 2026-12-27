// SPDX-License-Identifier: AGPL-3.0-only

#include "../../probe_paths.h"
#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

#include "nota/nota_engine.h"

#define CHECK(call) assert((call) == NOTA_OK)
#define CALL(name) puts("call " #name)

static double peak(const float *data, size_t count) {
    double value = 0.0;
    for (size_t i = 0; i < count; i++) value = fmax(value, fabs(data[i]));
    return value;
}

static void clicks(NotaEngine *engine, const char *directory) {
    nota_engine_reset(engine);
    NotaTransportSnapshot snapshot = {.start_beat = -123.0};
    assert(nota_transport_snapshot(engine, &snapshot) == 0 && snapshot.start_beat == -123.0);
    assert(nota_transport_snapshot(NULL, &snapshot) == 0 && snapshot.start_beat == -123.0);
    assert(nota_transport_snapshot(engine, NULL) == 0);
    CHECK(nota_transport_set_time_signature(engine, 3, 8));
    assert(nota_transport_set_count_in(engine, -1) == NOTA_ERR_INVALID_ARG);
    CHECK(nota_transport_set_count_in(engine, 1));
    CHECK(nota_transport_play_count_in(engine));
    assert(nota_transport_count_in_beats(engine) == 3.0 && !nota_transport_is_playing(engine));
    static float lead[12000 * 2];
    CHECK(nota_engine_render_offline_at(engine, lead, 12000, 48000.0));
    assert(peak(lead, 12000 * 2) > 0.1);
    assert(fabs(nota_transport_count_in_beats(engine) - 2.0) < 1e-7);
    assert(nota_transport_position_beats(engine) == 0.0);
    CHECK(nota_transport_stop(engine));
    CHECK(nota_engine_render_offline_at(engine, lead, 12000, 48000.0));
    assert(nota_transport_count_in_beats(engine) == 0.0 && !nota_transport_is_playing(engine));
    assert(peak(lead, 12000 * 2) == 0.0);
    CHECK(nota_transport_play_count_in(engine));
    static float launch[36001 * 2];
    CHECK(nota_engine_render_offline_at(engine, launch, 36001, 48000.0));
    assert(nota_transport_is_playing(engine) && nota_transport_count_in_beats(engine) == 0.0);
    assert(fabs(nota_transport_position_beats(engine) - 1.0 / 24000.0) < 1e-8);
    assert(nota_transport_snapshot(engine, &snapshot) == 1 && snapshot.playing == 1);
    assert(fabs(snapshot.duration_seconds - 1.0 / 48000.0) < 1e-8);
    assert(snapshot.start_beat == 0.0 && snapshot.bpm == 120.0);
    assert(fabs(snapshot.position_beats - 1.0 / 24000.0) < 1e-8);
    CHECK(nota_transport_stop(engine));
    CHECK(nota_engine_render_offline_at(engine, lead, 8, 48000.0));
    CHECK(nota_transport_set_click_preview(engine, 0));
    CHECK(nota_engine_render_offline_at(engine, lead, 128, 48000.0));
    assert(nota_transport_click_preview_step(engine) == 0);
    assert(peak(lead, 256) > 0.1 && !nota_transport_is_playing(engine));
    CHECK(nota_transport_set_click_preview(engine, -1));
    assert(nota_transport_click_preview_step(engine) == -1);
    assert(nota_transport_set_click_preview(engine, -2) == NOTA_ERR_INVALID_ARG);
    CHECK(nota_transport_set_click_preview(engine, 5));
    CHECK(nota_engine_render_offline_at(engine, lead, 128, 48000.0));
    assert(nota_transport_click_preview_step(engine) == -1 && peak(lead, 256) == 0.0);

    char path[4096];
    int length = snprintf(path, sizeof(path), "%s/クリック.wav", directory);
    assert(length > 0 && (size_t)length < sizeof(path));
    static const unsigned char wav[] = {
        'R','I','F','F',44,0,0,0,'W','A','V','E',
        'f','m','t',' ',16,0,0,0,1,0,1,0,0x80,0xbb,0,0,0,0x77,1,0,2,0,16,0,
        'd','a','t','a',8,0,0,0,0,0x40,0,0,0,0,0,0
    };
    FILE *file = probe_fopen(path, "wb");
    assert(file != NULL && fwrite(wav, 1, sizeof(wav), file) == sizeof(wav));
    assert(fclose(file) == 0);
    assert(nota_click_sound_prepare(NULL) == NULL);
    NotaClickSound *sound = nota_click_sound_prepare(path);
    assert(sound != NULL);
    assert(nota_transport_set_click_sound(engine, 2, sound) == NOTA_ERR_INVALID_ARG);
    CHECK(nota_transport_set_click_sound(engine, 1, sound));
    nota_click_sound_destroy(sound);
    CHECK(nota_transport_set_click_volume(engine, 0.5f));
    assert(nota_transport_set_click_volume(engine, NAN) == NOTA_ERR_INVALID_ARG);
    assert(nota_transport_set_click_destination(engine, 3) == NOTA_ERR_INVALID_ARG);
    CHECK(nota_transport_set_click_destination(engine, 1));
    assert(nota_transport_click_destination(engine) == 1);
    CHECK(nota_transport_set_metronome(engine, 1));
    CHECK(nota_transport_seek(engine, 0.0));
    CHECK(nota_transport_play(engine));
    float main_bus[16], cue_bus[16];
    CHECK(nota_engine_render_device_block_cue(engine, main_bus, cue_bus, 8));
    assert(peak(main_bus, 16) == 0.0);
    assert(fabs(cue_bus[0] - 0.25) < 1e-6 && fabs(cue_bus[1] - 0.25) < 1e-6);
    assert(peak(cue_bus + 2, 14) == 0.0);
    CHECK(nota_transport_stop(engine));
    CHECK(nota_transport_set_click_sound(engine, 1, NULL));
    CHECK(nota_transport_set_click_destination(engine, 2));
    assert(nota_transport_click_destination(engine) == 2);
    CHECK(nota_transport_seek(engine, 0.0));
    CHECK(nota_transport_play(engine));
    CHECK(nota_engine_render_device_block_cue(engine, main_bus, cue_bus, 8));
    assert(peak(main_bus, 16) > 0.1 && memcmp(main_bus, cue_bus, sizeof(main_bus)) == 0);
    CALL(nota_transport_set_count_in);
    CALL(nota_transport_play_count_in);
    CALL(nota_transport_count_in_beats);
    CALL(nota_transport_set_metronome);
    CALL(nota_click_sound_prepare);
    CALL(nota_click_sound_destroy);
    CALL(nota_transport_set_click_sound);
    CALL(nota_transport_set_click_preview);
    CALL(nota_transport_click_preview_step);
    CALL(nota_transport_set_click_volume);
    CALL(nota_transport_set_click_destination);
    CALL(nota_transport_click_destination);
    CALL(nota_engine_render_device_block_cue);
    CALL(nota_transport_snapshot);
    printf("layout NotaTransportSnapshot %zu %zu start_beat=%zu position_beats=%zu bpm=%zu "
           "loop_start=%zu loop_end=%zu duration_seconds=%zu elapsed_seconds=%zu playing=%zu looping=%zu\n",
           sizeof(NotaTransportSnapshot), _Alignof(NotaTransportSnapshot),
           offsetof(NotaTransportSnapshot, start_beat), offsetof(NotaTransportSnapshot, position_beats),
           offsetof(NotaTransportSnapshot, bpm), offsetof(NotaTransportSnapshot, loop_start),
           offsetof(NotaTransportSnapshot, loop_end), offsetof(NotaTransportSnapshot, duration_seconds),
           offsetof(NotaTransportSnapshot, elapsed_seconds), offsetof(NotaTransportSnapshot, playing),
           offsetof(NotaTransportSnapshot, looping));
}

static void tempo_mapping(NotaEngine *engine, const char *directory) {
    nota_engine_reset(engine);
    assert(nota_transport_loop_record_mode(engine) == 0);
    CHECK(nota_transport_set_loop_record_mode(engine, 1));
    assert(nota_transport_loop_record_mode(engine) == 1);
    assert(nota_transport_set_loop_record_mode(engine, 2) == NOTA_ERR_INVALID_ARG);
    assert(nota_transport_loop_record_mode(engine) == 1);
    CHECK(nota_transport_set_loop_record_mode(engine, 0));
    CHECK(nota_transport_set_metronome(engine, 0));
    CHECK(nota_transport_set_time_signature(engine, 4, 4));
    CHECK(nota_transport_set_bpm(engine, 120.0));
    float silence[2];
    CHECK(nota_engine_render_offline_at(engine, silence, 1, 48000.0));
    assert(nota_tempo_mapping_begin(engine, 0.0) == 0);
    assert(nota_tempo_mapping_begin(engine, NAN) == 0);
    uint64_t mapping = nota_tempo_mapping_begin(engine, 1.0);
    assert(mapping != 0 && nota_tempo_mapping_begin(engine, 2.0) == 0);
    assert(nota_tempo_mapping_convert(engine, mapping, 1.0, 0) == 0.5);
    assert(nota_tempo_mapping_points(engine, mapping, NULL, 0) == 1);
    NotaTempoMappingPreview preview = {0};
    CHECK(nota_tempo_mapping_preview(engine, mapping, 0.75, &preview));
    assert(preview.seconds == 0.75 && preview.bpm_before == 80.0 && preview.bpm_after == 144.0);
    assert(preview.minimum_seconds < preview.seconds && preview.maximum_seconds > preview.seconds);
    assert(fabs(nota_tempo_mapping_convert(engine, mapping, 4.0, 0) - 2.0) < 1e-8);
    assert(fabs(nota_tempo_mapping_convert(engine, mapping, 0.75, 1) - 1.0) < 1e-8);
    assert(nota_tempo_beat_to_seconds(engine, 1.0) == 0.5);
    NotaAutomationPoint points[5];
    assert(nota_tempo_mapping_points(engine, mapping, NULL, 0) == 5);
    assert(nota_tempo_mapping_points(engine, mapping, points, 2) == 2);
    assert(nota_tempo_mapping_points(engine, mapping, points, 5) == 5);
    assert(points[1].beat == 1.0 && points[1].value == 80.0f);
    assert(points[2].beat == 1.0 && points[2].value == 144.0f);
    assert(nota_tempo_mapping_points(engine, mapping, points, -1) == 0);
    assert(nota_tempo_mapping_preview(engine, mapping, NAN, &preview) == NOTA_ERR_INVALID_ARG);
    assert(preview.seconds == 0.75);
    CHECK(nota_tempo_mapping_finish(engine, mapping, 0));
    CHECK(nota_tempo_mapping_finish(engine, mapping, 0));
    assert(isnan(nota_tempo_mapping_convert(engine, mapping, 1.0, 0)));
    assert(!nota_engine_tempo_automated(engine) && !nota_engine_can_undo(engine));

    mapping = nota_tempo_mapping_begin(engine, 1.0);
    assert(mapping != 0);
    CHECK(nota_transport_set_bpm(engine, 100.0));
    assert(isnan(nota_tempo_mapping_convert(engine, mapping, 1.0, 0)));
    assert(nota_tempo_mapping_finish(engine, mapping, 1) == NOTA_ERR_INVALID_ARG);
    CHECK(nota_transport_set_bpm(engine, 120.0));

    char path[4096];
    int length = snprintf(path, sizeof(path), "%s/timing.wav", directory);
    assert(length > 0 && (size_t)length < sizeof(path));
    static const unsigned char wav[44 + 2048] = {
        'R','I','F','F',36,8,0,0,'W','A','V','E',
        'f','m','t',' ',16,0,0,0,1,0,1,0,0x80,0xbb,0,0,0,0x77,1,0,2,0,16,0,
        'd','a','t','a',0,8,0,0, [44 + 512 * 2 + 1] = 0x40,
    };
    FILE *file = probe_fopen(path, "wb");
    assert(file != NULL && fwrite(wav, 1, sizeof(wav), file) == sizeof(wav));
    assert(fclose(file) == 0);
    int32_t track = nota_engine_add_audio_track(engine);
    assert(track > 0 && nota_track_add_audio_clip(engine, track, path, 0.5) == 0);
    CHECK(nota_transport_seek(engine, 0.0));
    CHECK(nota_transport_play(engine));
    static float original[2 * 13030], edited[2 * 13030];
    CHECK(nota_engine_render_offline_at(engine, original, 13030, 48000));
    assert(original[(12000 + 512) * 2] > 0.1f);
    CHECK(nota_transport_stop(engine));

    mapping = nota_tempo_mapping_begin(engine, 1.0);
    assert(mapping != 0);
    CHECK(nota_tempo_mapping_preview(engine, mapping, 0.75, &preview));
    CHECK(nota_tempo_mapping_finish(engine, mapping, 1));
    CHECK(nota_tempo_mapping_finish(engine, mapping, 1));
    assert(nota_engine_tempo_automated(engine));
    assert(fabs(nota_tempo_beat_to_seconds(engine, 1.0) - 0.75) < 1e-8);
    NotaRetainedAudioTiming retained;
    assert(nota_clip_get_retained_audio_timing(engine, track, 0, &retained, NULL, 0) == 0);
    assert(retained.original_start_beat == 0.5 && retained.start_seconds == 0.25);
    assert(fabs(retained.end_seconds - (0.25 + 1024.0 / 48000.0)) < 1e-8);
    CHECK(nota_transport_seek(engine, 0.0));
    CHECK(nota_transport_play(engine));
    CHECK(nota_engine_render_offline_at(engine, edited, 13030, 48000));
    assert(memcmp(edited, original, sizeof(original)) == 0);
    CHECK(nota_transport_stop(engine));
    CHECK(nota_engine_undo(engine));
    assert(!nota_engine_tempo_automated(engine));
    assert(nota_clip_get_retained_audio_timing(engine, track, 0, &retained, NULL, 0) == -1);
    CHECK(nota_engine_redo(engine));
    assert(nota_engine_tempo_automated(engine));
    assert(nota_clip_get_retained_audio_timing(engine, track, 0, &retained, NULL, 0) == 0);

    nota_engine_reset(engine);
    const double fractional_bpm = 121.123456789;
    CHECK(nota_transport_set_bpm(engine, fractional_bpm));
    CHECK(nota_engine_render_offline_at(engine, silence, 1, 48000.0));
    track = nota_engine_add_audio_track(engine);
    assert(track > 0 && nota_track_add_audio_clip(engine, track, path, 0.5) == 0);
    mapping = nota_tempo_mapping_begin(engine, 1.0);
    assert(mapping != 0);
    CHECK(nota_tempo_mapping_preview(engine, mapping, 0.75, &preview));
    CHECK(nota_tempo_mapping_finish(engine, mapping, 1));
    assert(nota_clip_get_retained_audio_timing(engine, track, 0, &retained, NULL, 0) == 0);
    assert(retained.flat_bpm == fractional_bpm);
    assert(fabs(retained.start_seconds - 30.0 / fractional_bpm) < 1e-14);

    CALL(nota_transport_set_loop_record_mode);
    CALL(nota_transport_loop_record_mode);
    CALL(nota_tempo_mapping_begin);
    CALL(nota_tempo_mapping_preview);
    CALL(nota_tempo_mapping_finish);
    CALL(nota_tempo_mapping_convert);
    CALL(nota_tempo_mapping_points);
    CALL(nota_engine_tempo_automated);
    CALL(nota_tempo_beat_to_seconds);
    CALL(nota_transport_set_bpm);
    CALL(nota_engine_add_audio_track);
    CALL(nota_track_add_audio_clip);
    CALL(nota_clip_get_retained_audio_timing);
    printf("layout NotaTempoMappingPreview %zu %zu seconds=%zu minimum_seconds=%zu maximum_seconds=%zu "
           "bpm_before=%zu bpm_after=%zu\n", sizeof(NotaTempoMappingPreview), _Alignof(NotaTempoMappingPreview),
           offsetof(NotaTempoMappingPreview, seconds), offsetof(NotaTempoMappingPreview, minimum_seconds),
           offsetof(NotaTempoMappingPreview, maximum_seconds), offsetof(NotaTempoMappingPreview, bpm_before),
           offsetof(NotaTempoMappingPreview, bpm_after));
}

static void loop_midi_take(NotaEngine *engine, int replace, int second_note) {
    nota_engine_reset(engine);
    CHECK(nota_transport_set_bpm(engine, 120.0));
    CHECK(nota_transport_set_loop(engine, 1, 0.0, 1.0));
    CHECK(nota_transport_set_loop_record_mode(engine, 0));
    int32_t track = nota_engine_add_instrument_track(engine);
    assert(track > 0);
    CHECK(nota_track_set_armed(engine, track, 1));
    CHECK(nota_transport_seek(engine, 0.0));
    static float output[48000];
    CHECK(nota_engine_render_offline_at(engine, output, 1, 48000));
    CHECK(nota_transport_play(engine));
    CHECK(nota_engine_render_offline_at(engine, output, 1, 48000));
    CHECK(nota_engine_set_recording(engine, 1));
    assert(nota_engine_is_recording(engine));
    CHECK(nota_engine_note_on(engine, 60, 0.75f));
    CHECK(nota_engine_render_offline_at(engine, output, 1024, 48000));
    CHECK(nota_engine_note_off(engine, 60));
    CHECK(nota_transport_set_loop_record_mode(engine, replace));
    CHECK(nota_engine_render_offline_at(engine, output, 24000, 48000));
    if (second_note) {
        CHECK(nota_engine_note_on(engine, 62, 0.75f));
        CHECK(nota_engine_render_offline_at(engine, output, 1024, 48000));
        CHECK(nota_engine_note_off(engine, 62));
    }
    CHECK(nota_engine_render_offline_at(engine, output, 1, 48000));
    CHECK(nota_engine_set_recording(engine, 0));
    NotaNoteData notes[2];
    const int count = nota_clip_get_notes(engine, track, 0, notes, 2);
    assert(count == (!replace && second_note ? 2 : 1));
    if (!replace || !second_note) assert(notes[0].pitch == 60);
    if (second_note) assert(notes[count - 1].pitch == 62);
}

int main(int argc, const char *argv[]) {
    assert(argc == 2);
    NotaEngine* engine = nota_engine_create();
    assert(engine != NULL);
    CHECK(nota_transport_set_time_signature(engine, 3, 4));
    assert(nota_transport_set_time_signature(engine, 0, 4) == NOTA_ERR_INVALID_ARG);
    assert(nota_transport_set_time_signature(NULL, 3, 4) == NOTA_ERR_INVALID_ARG);
    assert(nota_transport_meter_marker_count(engine) == 0);
    CALL(nota_transport_set_time_signature);

    NotaMeterMarker markers[] = {
        { .bar = 0, .numerator = 4, .denominator = 4 },
        { .bar = 2, .numerator = 7, .denominator = 8, .click_count = 32,
          .click_accents = UINT64_C(0x8000000000000002), .grid_count = 32,
          .grid_accents = UINT32_C(0x80000001) },
    };
    CHECK(nota_transport_set_meter_markers(engine, markers, 2));
    assert(nota_transport_meter_marker_count(engine) == 2);
    NotaMeterMarker read = {0};
    CHECK(nota_transport_meter_marker(engine, 1, &read));
    assert(read.bar == 2 && read.numerator == 7 && read.denominator == 8);
    assert(read.click_count == 32 && read.click_accents == markers[1].click_accents);
    assert(read.grid_count == 32 && read.grid_accents == markers[1].grid_accents);
    markers[1].bar = 0;
    assert(nota_transport_set_meter_markers(engine, markers, 2) == NOTA_ERR_INVALID_ARG);
    assert(nota_transport_set_meter_markers(engine, NULL, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_transport_set_meter_markers(engine, NULL, -1) == NOTA_ERR_INVALID_ARG);
    assert(nota_transport_meter_marker_count(engine) == 2);
    assert(nota_transport_meter_marker(engine, 2, &read) == NOTA_ERR_INVALID_ARG);
    assert(nota_transport_meter_marker(engine, -1, &read) == NOTA_ERR_INVALID_ARG);
    assert(nota_transport_meter_marker(engine, 0, NULL) == NOTA_ERR_INVALID_ARG);
    assert(read.bar == 2 && read.grid_accents == UINT32_C(0x80000001));
    CHECK(nota_engine_undo(engine));
    assert(nota_transport_meter_marker_count(engine) == 0);
    CHECK(nota_engine_redo(engine));
    assert(nota_transport_meter_marker_count(engine) == 2);
    CHECK(nota_transport_meter_marker(engine, 1, &read));
    assert(read.bar == 2 && read.grid_accents == UINT32_C(0x80000001));
    CALL(nota_engine_redo);
    CHECK(nota_transport_set_meter_markers(engine, NULL, 0));
    assert(nota_transport_meter_marker_count(engine) == 0);
    assert(nota_transport_meter_marker_count(NULL) == 0);
    CALL(nota_transport_set_meter_markers);
    CALL(nota_transport_meter_marker_count);
    CALL(nota_transport_meter_marker);
    printf("layout NotaMeterMarker %zu %zu bar=%zu numerator=%zu denominator=%zu click_count=%zu "
           "click_accents=%zu grid_count=%zu grid_accents=%zu\n",
           sizeof(NotaMeterMarker), _Alignof(NotaMeterMarker), offsetof(NotaMeterMarker, bar),
           offsetof(NotaMeterMarker, numerator), offsetof(NotaMeterMarker, denominator),
           offsetof(NotaMeterMarker, click_count), offsetof(NotaMeterMarker, click_accents),
           offsetof(NotaMeterMarker, grid_count), offsetof(NotaMeterMarker, grid_accents));

    assert(nota_transport_loop_start(engine) == 0.0 && nota_transport_loop_end(engine) == 0.0);
    CHECK(nota_transport_set_loop(engine, 7, 0.25, 0.5));
    assert(nota_transport_loop_enabled(engine) == 1);
    assert(nota_transport_loop_start(engine) == 0.25 && nota_transport_loop_end(engine) == 0.5);
    CHECK(nota_transport_seek(engine, 0.25));
    CHECK(nota_transport_play(engine));
    float buffer[2 * 6001];
    CHECK(nota_engine_render_offline_at(engine, buffer, 6001, 48000.0));
    assert(fabs(nota_transport_position_beats(engine) - (0.25 + 1.0 / 24000.0)) < 1e-8);
    CHECK(nota_transport_stop(engine));
    float stopped[2] = {1.0f, 1.0f};
    CHECK(nota_engine_render_offline_at(engine, stopped, 1, 48000.0));
    assert(nota_transport_is_playing(engine) == 0 && stopped[0] == 0.0f && stopped[1] == 0.0f);
    CHECK(nota_transport_set_loop(engine, 0, 0.25, 0.5));
    assert(nota_transport_loop_enabled(engine) == 0);
    assert(nota_transport_loop_start(engine) == 0.25 && nota_transport_loop_end(engine) == 0.5);
    CHECK(nota_transport_set_loop(engine, 1, 0.5, 0.25));
    assert(nota_transport_loop_enabled(engine) == 0);
    assert(nota_transport_loop_start(engine) == 0.5 && nota_transport_loop_end(engine) == 0.25);
    CHECK(nota_transport_set_loop(engine, 1, 0.0, 0.0));
    assert(nota_transport_loop_enabled(engine) == 0);
    assert(nota_transport_set_loop(NULL, 1, 0.0, 1.0) == NOTA_ERR_INVALID_ARG);
    CALL(nota_transport_seek);
    CALL(nota_transport_play);
    CALL(nota_engine_render_offline_at);
    CALL(nota_transport_position_beats);
    CALL(nota_transport_stop);
    CALL(nota_transport_is_playing);
    CALL(nota_transport_set_loop);
    CALL(nota_transport_loop_enabled);
    CALL(nota_transport_loop_start);
    CALL(nota_transport_loop_end);

    nota_engine_reset(engine);
    assert(nota_engine_section_count(engine) == 0);
    const NotaSection sections[] = {
        { 12.0, 4.0, "サビ" },
        { -3.0, 8.0, "序奏" },
        { 14.0, 0.0, "Dropped" },
        { 20.0, 2.0, NULL },
        { 7.0, 2.0, "Overlap" },
    };
    CHECK(nota_engine_set_sections(engine, sections, 5, 0));
    assert(nota_engine_can_undo(engine) == 0);
    assert(nota_engine_section_count(engine) == 4);
    assert(nota_engine_section_start(engine, 0) == 0.0);
    assert(nota_engine_section_start(engine, 1) == 7.0);
    assert(nota_engine_section_start(engine, 2) == 12.0);
    assert(nota_engine_section_length(engine, 0) == 8.0);
    assert(nota_engine_section_length(engine, 2) == 4.0);
    const char *intro = nota_engine_section_name(engine, 0);
    const char *chorus = nota_engine_section_name(engine, 2);
    assert(strcmp(intro, "序奏") == 0 && strcmp(chorus, "サビ") == 0);
    assert(strcmp(nota_engine_section_name(engine, 3), "") == 0);
    assert(nota_engine_section_start(engine, -1) == 0.0);
    assert(nota_engine_section_length(engine, 4) == 0.0);
    assert(strcmp(nota_engine_section_name(engine, 4), "") == 0);
    assert(nota_section_overlaps(engine, 0) == 1);
    assert(nota_section_overlaps(engine, 1) == 1);
    assert(nota_section_overlaps(engine, 2) == 0);
    assert(nota_section_overlaps(engine, -1) == 0);
    CHECK(nota_engine_set_sections(engine, sections, 5, 1));
    assert(nota_engine_can_undo(engine) == 0);
    assert(nota_engine_set_sections(engine, NULL, 1, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_section_count(engine) == 4 && strcmp(intro, "序奏") == 0);
    CHECK(nota_engine_set_sections(engine, NULL, 0, 1));
    assert(nota_engine_section_count(engine) == 0 && nota_engine_can_undo(engine) == 1);
    CHECK(nota_engine_undo(engine));
    assert(nota_engine_section_count(engine) == 4);
    assert(strcmp(nota_engine_section_name(engine, 0), "序奏") == 0);
    CALL(nota_engine_reset);
    CALL(nota_engine_can_undo);
    CALL(nota_engine_undo);
    CALL(nota_engine_set_sections);
    CALL(nota_engine_section_count);
    CALL(nota_engine_section_start);
    CALL(nota_engine_section_length);
    CALL(nota_engine_section_name);
    CALL(nota_section_overlaps);
    printf("layout NotaSection %zu %zu start_beat=%zu length_beats=%zu name_utf8=%zu\n",
           sizeof(NotaSection), _Alignof(NotaSection), offsetof(NotaSection, start_beat),
           offsetof(NotaSection, length_beats), offsetof(NotaSection, name_utf8));

    clicks(engine, argv[1]);
    tempo_mapping(engine, argv[1]);
    loop_midi_take(engine, 0, 1);
    loop_midi_take(engine, 1, 1);
    loop_midi_take(engine, 1, 0);
    nota_engine_destroy(engine);
    assert(nota_transport_meter_marker_count(engine) == 0);
    assert(nota_transport_set_loop(engine, 1, 0.0, 1.0) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_section_count(engine) == 0);
    CALL(nota_engine_create);
    CALL(nota_engine_destroy);
    return 0;
}
