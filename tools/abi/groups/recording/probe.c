// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdio.h>

#define CALL(name) puts("call " #name)
#define NEAR(actual, expected) assert(fabs((actual) - (expected)) < 0.000001)

static int32_t track(NotaEngine *engine, int32_t first, int32_t width) {
    int32_t id = nota_engine_add_audio_track(engine);
    assert(id > 0);
    assert(nota_track_set_input(engine, id, first, width) == NOTA_OK);
    assert(nota_track_set_armed(engine, id, 1) == NOTA_OK);
    return id;
}

static int clips(NotaEngine *engine, int index) {
    NotaTrackInfo info;
    assert(nota_engine_get_track_info(engine, index, &info) == 1);
    return info.clip_count;
}

static void midi_capture(void) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    assert(nota_engine_set_offline_render(engine, 1, 48000) == NOTA_OK);
    const int track = nota_engine_add_instrument_track(engine);
    assert(track > 0 && nota_track_set_armed(engine, track, 1) == NOTA_OK);
    float output[2048];
    assert(nota_transport_play(engine) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, output, 1, 48000) == NOTA_OK);
    assert(nota_engine_set_recording(engine, 1) == NOTA_OK);
    assert(nota_engine_note_on(engine, 60, 0.75f) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, output, 1024, 48000) == NOTA_OK);
    int32_t active = 0, scene = -2;
    double now = 0.0;
    NotaRecordHeldNote note;
    assert(nota_engine_record_held_notes(engine, &note, 1, &active, &scene, &now) == 1);
    assert(active == track && scene == -1 && note.pitch == 60 && note.source == 0);
    assert(fabs(note.velocity - 0.75f) < 0.01f && now >= note.start_beat);
    assert(nota_engine_note_off(engine, 60) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, output, 1, 48000) == NOTA_OK);
    assert(nota_engine_record_held_notes(engine, NULL, 0, NULL, NULL, NULL) == 0);
    CALL(nota_engine_record_held_notes);
    assert(nota_engine_set_recording(engine, 0) == NOTA_OK);
    assert(nota_track_set_armed(engine, track, 0) == NOTA_OK);

    assert(nota_session_set_launch_quant(engine, 0) == NOTA_OK);
    assert(nota_session_add_midi_clip(engine, track, 0, 4) == NOTA_OK);
    NotaNoteData fixture = {.pitch = 64, .length_beats = 0.25, .velocity = 0.5f};
    assert(nota_session_set_notes(engine, track, 0, &fixture, 1) == NOTA_OK);
    assert(nota_session_launch_slot(engine, track, 0) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, output, 1024, 48000) == NOTA_OK);
    assert(nota_engine_set_recording(engine, 1) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, output, 1024, 48000) == NOTA_OK);
    assert(nota_engine_poll(engine) == NOTA_OK);
    NotaPassSpan span;
    assert(nota_engine_session_pass_spans(engine, &span, 1) == 1);
    assert(span.trackId == track && span.slot == 0 && span.open);
    assert(span.endBeat > span.startBeat && span.slotPos > 0.0);
    assert(nota_session_track_back_to_arrangement(engine, track) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, output, 1, 48000) == NOTA_OK);
    assert(nota_engine_poll(engine) == NOTA_OK);
    assert(nota_engine_session_pass_spans(engine, &span, 1) == 1 && !span.open);
    assert(span.endBeat > span.startBeat);
    CALL(nota_engine_session_pass_spans);
    assert(nota_engine_set_recording(engine, 0) == NOTA_OK);
    nota_engine_destroy(engine);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    assert(nota_set_data_dir(argv[1]) == NOTA_OK);
    midi_capture();
    assert(nota_engine_is_recording(NULL) == 0);
    assert(nota_engine_set_recording(NULL, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_retry_take(NULL) == 0);
    assert(nota_engine_record_start_status(NULL) == 0);
    int32_t midi_track = 999, midi_scene = 999;
    double now = 999.0;
    assert(nota_engine_record_held_notes(NULL, NULL, 0, &midi_track, &midi_scene, &now) == 0);
    assert(midi_track == 0 && midi_scene == -1 && now == 0.0);

    NotaEngine *engine = nota_engine_create();
    assert(engine);
    assert(nota_engine_set_offline_render(engine, 1, 48000.0) == NOTA_OK);
    assert(nota_transport_set_bpm(engine, 120.0) == NOTA_OK);
    nota_engine_set_test_input_device(engine, 4);

    assert(nota_engine_set_recording(engine, 1) == NOTA_OK);
    assert(nota_engine_record_start_status(engine) == 1);
    assert(!nota_engine_is_recording(engine));
    assert(nota_engine_retry_take(engine) == 0);

    int32_t stereo = track(engine, 0, 2);
    int32_t mono = track(engine, 2, 1);
    int32_t off = track(engine, 3, 1);
    int32_t missing = track(engine, 4, 1);
    int32_t disabled = 3;
    nota_audio_input_set_disabled(engine, &disabled, 1);
    assert(nota_transport_seek(engine, 1.0) == NOTA_OK);
    float output[2];
    assert(nota_engine_render_device_block(engine, output, 1) == NOTA_OK);
    assert(nota_engine_set_recording(engine, 1) == NOTA_OK);
    assert(nota_engine_is_recording(engine));
    assert(nota_engine_record_start_status(engine) == 0);
    assert(nota_engine_audio_record_track(engine) == stereo);
    NEAR(nota_engine_audio_record_start_beat(engine), 1.0);
    CALL(nota_engine_record_start_status);
    CALL(nota_engine_audio_record_track);
    CALL(nota_engine_audio_record_start_beat);

    int32_t lanes[2] = {-1, -1};
    assert(nota_engine_recording_tracks(engine, NULL, 0) == 2);
    assert(nota_engine_recording_tracks(engine, lanes, 1) == 2);
    assert(lanes[0] == stereo && lanes[1] == -1);
    assert(nota_engine_recording_tracks(engine, lanes, 2) == 2);
    assert(lanes[0] == stereo && lanes[1] == mono);
    CALL(nota_engine_recording_tracks);

    int32_t skip[2] = {0}, reasons[2] = {0};
    assert(nota_engine_record_skipped(engine, NULL, NULL, 0) == 2);
    assert(nota_engine_record_skipped(engine, skip, reasons, 2) == 2);
    assert(skip[0] == off && reasons[0] == 3);
    assert(skip[1] == missing && reasons[1] == 1);
    CALL(nota_engine_record_skipped);

    assert(nota_engine_audio_record_channels(engine, stereo) == 2);
    assert(nota_engine_audio_record_channels(engine, mono) == 1);
    assert(nota_engine_audio_record_channels(engine, off) == 0);
    CALL(nota_engine_audio_record_channels);

    float frame[] = {0.50f, -0.25f, 0.125f, 0.875f};
    float block[16];
    for (int i = 0; i < 16; ++i) block[i] = frame[i % 4];
    nota_engine_input_block_test(engine, block, 4, 4);
    assert(nota_engine_audio_record_length_beats(engine) == 0.0);
    assert(nota_engine_poll(engine) == NOTA_OK);
    NEAR(nota_engine_audio_record_length_beats(engine), 4.0 / 24000.0);
    CALL(nota_engine_poll);
    NEAR(nota_engine_audio_record_length_beats_of(engine, mono), 4.0 / 24000.0);
    assert(nota_engine_audio_record_length_beats_of(engine, off) == 0.0);
    CALL(nota_engine_input_block_test);
    CALL(nota_engine_audio_record_length_beats);
    CALL(nota_engine_audio_record_length_beats_of);

    float peaks[4] = {0};
    assert(nota_engine_audio_record_peaks(engine, peaks, 2) == 2);
    assert(peaks[0] == 0.125f && peaks[3] == 0.125f);
    assert(nota_engine_audio_record_peaks_of(engine, mono, peaks, 2) == 2);
    assert(peaks[0] == 0.125f && peaks[3] == 0.125f);
    assert(nota_engine_audio_record_peaks_of(engine, off, peaks, 2) == 0);
    CALL(nota_engine_audio_record_peaks);
    CALL(nota_engine_audio_record_peaks_of);

    assert(nota_engine_audio_record_peaks_range(engine, stereo, peaks, 2, 0.0, 9.0 / 24000.0) == 2);
    assert(peaks[0] == 0.125f && peaks[1] == 0.125f && peaks[2] == 1.0f && peaks[3] == -1.0f);
    assert(nota_engine_audio_record_peaks_range(engine, stereo, peaks, 2, 1.0, 0.0) == 0);
    CALL(nota_engine_audio_record_peaks_range);

    assert(nota_engine_audio_record_peaks_range_ch(engine, stereo, 1, peaks, 1, 0.0, 4.0 / 24000.0) == 1);
    assert(peaks[0] == 0.50f && peaks[1] == 0.50f);
    assert(nota_engine_audio_record_peaks_range_ch(engine, stereo, 2, peaks, 1, 0.0, 4.0 / 24000.0) == 1);
    assert(peaks[0] == -0.25f && peaks[1] == -0.25f);
    assert(nota_engine_audio_record_peaks_range_ch(engine, mono, 2, peaks, 1, 0.0, 4.0 / 24000.0) == 1);
    assert(peaks[0] == 0.125f && peaks[1] == 0.125f);
    CALL(nota_engine_audio_record_peaks_range_ch);

    assert(nota_engine_session_pass_spans(engine, NULL, 0) == 0);
    assert(nota_engine_record_held_notes(engine, NULL, 0, &midi_track, &midi_scene, &now) == 0);
    assert(midi_track == 0 && midi_scene == -1);
    assert(nota_engine_retry_take(engine) == 1);
    assert(nota_engine_is_recording(engine));
    assert(nota_engine_audio_record_length_beats(engine) == 0.0);
    assert(clips(engine, 0) == 0 && clips(engine, 1) == 0);
    CALL(nota_engine_retry_take);

    assert(nota_engine_render_device_block(engine, output, 1) == NOTA_OK);
    nota_engine_feed_input_test(engine, block, 4, 4);
    assert(nota_engine_set_recording(engine, 0) == NOTA_OK);
    assert(!nota_engine_is_recording(engine));
    assert(nota_engine_audio_record_track(engine) == 0);
    assert(clips(engine, 0) == 1 && clips(engine, 1) == 1);
    assert(clips(engine, 2) == 0 && clips(engine, 3) == 0);
    CALL(nota_engine_set_recording);
    CALL(nota_engine_is_recording);

    assert(nota_take_record_test_armed(engine, block, 4, 4, 2.0) == 2);
    assert(clips(engine, 0) == 2 && clips(engine, 1) == 2);
    assert(nota_take_record_test_armed(engine, NULL, 4, 4, 2.0) == 0);
    CALL(nota_take_record_test_armed);

    float longer[4 * 2048];
    for (int i = 0; i < 4 * 2048; ++i) longer[i] = frame[i % 4];
    assert(nota_take_record_test_armed_disarm(engine, longer, 4, 2048, 3.0, stereo, 1024) == 2);
    assert(clips(engine, 0) == 3 && clips(engine, 1) == 3);
    NotaAudioClipInfo first, second;
    assert(nota_track_get_audio_clip_info(engine, stereo, 2, &first) == 1);
    assert(nota_track_get_audio_clip_info(engine, mono, 2, &second) == 1);
    NotaSampleInfo left, right;
    assert(nota_sample_get_info(engine, first.sample_id, &left) == 1);
    assert(nota_sample_get_info(engine, second.sample_id, &right) == 1);
    assert(left.frames == 1024 && left.channels == 2);
    assert(right.frames == 2048 && right.channels == 1);
    CALL(nota_take_record_test_armed_disarm);

    printf("layout NotaPassSpan %zu %zu trackId=%zu slot=%zu startBeat=%zu endBeat=%zu slotPos=%zu open=%zu warped=%zu\n",
        sizeof(NotaPassSpan), _Alignof(NotaPassSpan),
        offsetof(NotaPassSpan, trackId), offsetof(NotaPassSpan, slot), offsetof(NotaPassSpan, startBeat),
        offsetof(NotaPassSpan, endBeat), offsetof(NotaPassSpan, slotPos), offsetof(NotaPassSpan, open),
        offsetof(NotaPassSpan, warped));
    printf("layout NotaRecordHeldNote %zu %zu pitch=%zu source=%zu start_beat=%zu velocity=%zu\n",
        sizeof(NotaRecordHeldNote), _Alignof(NotaRecordHeldNote), offsetof(NotaRecordHeldNote, pitch),
        offsetof(NotaRecordHeldNote, source), offsetof(NotaRecordHeldNote, start_beat),
        offsetof(NotaRecordHeldNote, velocity));

    nota_engine_destroy(engine);
    return 0;
}
