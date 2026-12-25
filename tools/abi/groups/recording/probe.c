// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>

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

static void controller_capture(void) {
    NotaEngine *e = nota_engine_create();
    assert(e && nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    assert(nota_transport_set_bpm(e, 120) == NOTA_OK);
    assert(nota_transport_set_loop(e, 1, 0, 1) == NOTA_OK);
    int track = nota_engine_add_instrument_track(e);
    assert(track > 0 && nota_track_set_armed(e, track, 1) == NOTA_OK);
    assert(nota_transport_play(e) == NOTA_OK);
    static float out[28800];
    assert(nota_engine_render_offline_at(e, out, 1, 48000) == NOTA_OK);
    assert(nota_engine_set_recording(e, 1) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, out, 4800, 48000) == NOTA_OK);
    assert(nota_track_controller(e, track, 1, .3f) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, out, 4800, 48000) == NOTA_OK);
    assert(nota_track_controller(e, track, 1, .4f) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, out, 14400, 48000) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, out, 14400, 48000) == NOTA_OK);
    assert(nota_track_controller(e, track, 1, .9f) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, out, 2000, 48000) == NOTA_OK);
    assert(nota_engine_set_recording(e, 0) == NOTA_OK);
    NotaAutomationPoint points[16];
    int n = nota_midi_clip_ctl_get(e, track, 0, 1, points, 16);
    int earlier = 0, later = 0;
    for (int i = 0; i < n; ++i) {
        earlier |= points[i].beat < .25 && fabsf(points[i].value - .3f) < .012f;
        later |= points[i].beat > .58 && points[i].beat < .63 && fabsf(points[i].value - .9f) < .012f;
    }
    assert(earlier && later);
    CALL(nota_track_controller);
    CALL(nota_midi_clip_ctl_get);
    nota_engine_destroy(e);
}

static void session_unroll(void) {
    NotaEngine *e = nota_engine_create();
    assert(e && nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    assert(nota_engine_session_pass_selftest(NULL) == -1);
    assert(nota_engine_session_pass_selftest(e) == 0);
    CALL(nota_engine_session_pass_selftest);
    assert(nota_audio_record_selftest(e) == 1);
    CALL(nota_audio_record_selftest);
    nota_engine_destroy(e);

    e = nota_engine_create();
    assert(e && nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    assert(nota_transport_set_bpm(e, 120) == NOTA_OK);
    assert(nota_session_set_launch_quant(e, 0) == NOTA_OK);
    int track = nota_engine_add_instrument_track(e);
    assert(track > 0 && nota_session_add_midi_clip(e, track, 0, .25) == NOTA_OK);
    NotaSessionClipProps props;
    assert(nota_session_get_clip_props(e, track, 0, &props));
    props.loop = 1;
    props.velocity_amount = 1;
    assert(nota_session_set_clip_props(e, track, 0, &props) == NOTA_OK);
    NotaExprPoint expression[] = {{0,0,0},{0,.2f,2},{1,0,.2f},{1,.2f,.6f}};
    int id = nota_note_expr_create(e, expression, 4);
    assert(id > 0);
    NotaNoteData input = {.pitch=60,.start_beat=0,.length_beats=.3,.velocity=.8f,.expr_id=id};
    NotaAutomationPoint ramp[] = {{0,0,0},{.2,1,0}};
    assert(nota_session_set_notes(e, track, 0, &input, 1) == NOTA_OK);
    assert(nota_session_ctl_set(e, track, 0, 1, ramp, 2) == NOTA_OK);
    assert(nota_session_launch_slot_vel(e, track, 0, .5f) == NOTA_OK);
    static float out[14400];
    assert(nota_engine_render_offline_at(e, out, 2400, 48000) == NOTA_OK);
    assert(nota_engine_set_recording(e, 1) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, out, 7200, 48000) == NOTA_OK);
    assert(nota_engine_poll(e) == NOTA_OK);
    assert(nota_engine_set_recording(e, 0) == NOTA_OK);
    NotaNoteData captured[4];
    assert(nota_clip_get_notes(e, track, 0, captured, 4) == 2);
    NEAR(captured[0].start_beat, 0);
    NEAR(captured[0].length_beats, .2);
    NEAR(captured[0].velocity, .4);
    assert(captured[0].expr_id > 0 && captured[0].expr_id != id && captured[1].expr_id == id);
    NotaExprPoint rebased[4];
    assert(nota_note_expr_points(e, captured[0].expr_id, rebased, 4) == 4);
    NEAR(rebased[0].beat, 0);
    NEAR(rebased[0].value, 1);
    NEAR(rebased[1].beat, .1);
    NEAR(rebased[2].beat, 0);
    NEAR(rebased[2].value, .4);
    NEAR(captured[1].start_beat, .15);
    NEAR(captured[1].length_beats, .15);
    NotaAutomationPoint curve[16];
    int n = nota_midi_clip_ctl_get(e, track, 0, 1, curve, 16);
    assert(n >= 4);
    NEAR(curve[0].value, .5);
    int reset = 0;
    for (int i = 0; i < n; ++i)
        reset |= fabs(curve[i].beat - .15) < .00001 && curve[i].value == 0;
    assert(reset);
    nota_engine_destroy(e);
}

static void slot_switch_with_follow(void) {
    NotaEngine *e = nota_engine_create();
    assert(e && nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    assert(nota_transport_set_bpm(e, 120) == NOTA_OK);
    assert(nota_session_set_launch_quant(e, 0) == NOTA_OK);
    int track = nota_engine_add_instrument_track(e);
    NotaNoteData note = {.pitch=60,.start_beat=0,.length_beats=.24,.velocity=.8f};
    for (int i = 0; i < 3; ++i) {
        assert(nota_session_add_midi_clip(e, track, i, .25) == NOTA_OK);
        assert(nota_session_set_notes(e, track, i, &note, 1) == NOTA_OK);
    }
    NotaSessionClipProps properties;
    assert(nota_session_get_clip_props(e, track, 1, &properties));
    properties.loop = 1;
    properties.legato = 1;
    properties.velocity_amount = 1;
    properties.follow_a = 4;
    properties.chance_a = 100;
    properties.follow_beats = .02;
    assert(nota_session_set_clip_props(e, track, 1, &properties) == NOTA_OK);
    assert(nota_session_launch_slot(e, track, 0) == NOTA_OK);
    static float pcm[4800];
    assert(nota_engine_render_offline_at(e, pcm, 240, 48000) == NOTA_OK);
    assert(nota_engine_set_recording(e, 1) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, pcm, 240, 48000) == NOTA_OK);
    assert(nota_session_launch_slot_vel(e, track, 1, .5f) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, pcm, 480, 48000) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, pcm, 544, 48000) == NOTA_OK);
    assert(nota_engine_poll(e) == NOTA_OK);
    NotaPassSpan spans[4];
    assert(nota_engine_session_pass_spans(e, spans, 4) == 3);
    assert(spans[1].slot == 1 && !spans[1].open);
    NEAR(spans[1].startBeat, .02);
    NEAR(spans[1].slotPos, .02);
    NEAR(spans[1].endBeat, .04);
    assert(nota_engine_set_recording(e, 0) == NOTA_OK);
    NotaNoteData captured;
    assert(nota_clip_get_notes(e, track, 1, &captured, 1) == 1);
    NEAR(captured.start_beat, 0);
    NEAR(captured.length_beats, .02);
    NEAR(captured.velocity, .4);
    nota_engine_destroy(e);
}

static void warped_session_audio(void) {
    enum { N = 4800, BLOCK = 6000 };
    NotaEngine *e = nota_engine_create();
    assert(e && nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    assert(nota_transport_set_bpm(e, 120) == NOTA_OK);
    assert(nota_session_set_launch_quant(e, 0) == NOTA_OK);
    static float input[2 * N];
    static float recorded[2 * BLOCK];
    static float rendered[2 * BLOCK];
    input[2 * 1200] = input[2 * 1200 + 1] = .8f;
    int track = nota_engine_add_audio_track(e);
    assert(track > 0);
    assert(nota_track_paste_audio_frames(e, track, input, N, 4, "impulse") == 0);
    assert(nota_clip_set_warp(e, track, 0, 1, 5) == NOTA_OK);
    double source[] = {0,N};
    double beats[] = {0,.4};
    assert(nota_clip_set_warp_markers(e, track, 0, source, beats, 2) == NOTA_OK);
    assert(nota_session_audio_from_arrangement(e, track, 0, 0) == NOTA_OK);
    assert(nota_session_launch_slot(e, track, 0) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, recorded, 1200, 48000) == NOTA_OK);
    assert(nota_engine_set_recording(e, 1) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, recorded, BLOCK, 48000) == NOTA_OK);
    assert(nota_engine_poll(e) == NOTA_OK);
    NotaPassSpan span;
    assert(nota_engine_session_pass_spans(e, &span, 1) == 1 && span.warped);
    assert(nota_engine_set_recording(e, 0) == NOTA_OK);
    NotaAudioClipInfo landed;
    assert(nota_track_get_audio_clip_info(e, track, 0, &landed));
    assert(landed.warp_enabled && landed.warp_mode == 5);
    NEAR(landed.start_beat, .05);
    NEAR(landed.warp_play_start, .05);
    NEAR(landed.warp_play_end, .30);
    assert(nota_session_track_back_to_arrangement(e, track) == NOTA_OK);
    assert(nota_transport_seek(e, .05) == NOTA_OK);
    assert(nota_transport_play(e) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, rendered, BLOCK, 48000) == NOTA_OK);
    double before = 0, after = 0;
    int before_peak = 0, after_peak = 0;
    for (int i = 0; i < BLOCK; ++i) {
        double a = recorded[2 * i], b = rendered[2 * i];
        before += a * a;
        after += b * b;
        if (fabs(a) > fabs(recorded[2 * before_peak])) before_peak = i;
        if (fabs(b) > fabs(rendered[2 * after_peak])) after_peak = i;
    }
    fprintf(stderr, "warp impulse before=%d after=%d rms=%.8f/%.8f\n",
        before_peak, after_peak, sqrt(before / BLOCK), sqrt(after / BLOCK));
    assert(before > 0 && after > 0);
    assert(abs(after_peak - before_peak) <= 1);
    assert(fabs(sqrt(before / BLOCK) - sqrt(after / BLOCK)) < .0005);
    nota_engine_destroy(e);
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
    controller_capture();
    session_unroll();
    slot_switch_with_follow();
    warped_session_audio();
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
