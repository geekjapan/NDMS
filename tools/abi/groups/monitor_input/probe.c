// SPDX-License-Identifier: AGPL-3.0-only
#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stdio.h>

#define PASS(name) puts("call " #name)

static void silence(const float *pcm, size_t count) {
    for (size_t i = 0; i < count; ++i)
        assert(pcm[i] == 0);
}

static void monitor(void) {
    NotaEngine *e = nota_engine_create();
    assert(e);
    assert(nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    nota_engine_set_monitor_input_test(NULL, 48000, 128);
    nota_engine_set_monitor_input_test(e, 48000, 128);
    int track = nota_engine_add_audio_track(e);
    assert(track > 0);
    assert(nota_track_set_input(e, track, 0, 2) == NOTA_OK);
    assert(nota_track_set_volume(e, track, 1.0f) == NOTA_OK);
    assert(nota_track_set_monitor(e, track, 1) == NOTA_OK);

    float out[256], input[2048];
    for (int i = 0; i < 2048; i += 2) {
        input[i] = .25f;
        input[i + 1] = -.5f;
    }
    nota_engine_push_monitor_frames(e, NULL, 128);
    nota_engine_push_monitor_frames(e, input, -1);
    nota_engine_push_monitor_frames(e, input, 128);
    assert(nota_engine_render_device_block(e, out, 128) == NOTA_OK);
    silence(out, 256);
    nota_engine_push_monitor_frames(e, input, 1024);
    assert(nota_engine_render_device_block(e, out, 128) == NOTA_OK);
    assert(out[240] > .1f && fabsf(out[241] + 2 * out[240]) < .0001f);
    assert(nota_transport_position_beats(e) == 0);

    nota_engine_set_monitor_input_test(e, 44100, 128);
    assert(nota_track_set_input(e, track, 1, 1) == NOTA_OK);
    nota_engine_push_monitor_frames(e, input, 1024);
    assert(nota_engine_render_device_block(e, out, 128) == NOTA_OK);
    assert(out[240] < -.1f && fabsf(out[241] - out[240]) < .0001f);
    assert(nota_track_set_monitor(e, track, 0) == NOTA_OK);
    assert(nota_engine_render_device_block(e, out, 128) == NOTA_OK);
    silence(out, 256);

    PASS(nota_engine_set_monitor_input_test);
    PASS(nota_engine_push_monitor_frames);
    nota_engine_destroy(e);
}

static void midi(void) {
    NotaEngine *e = nota_engine_create();
    assert(e && nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    int track = nota_engine_add_instrument_track(e);
    assert(track > 0 && nota_track_set_armed(e, track, 1) == NOTA_OK);
    assert(nota_track_set_midi_input(e, track, -2, 3) == NOTA_OK);
    float out[2048];
    assert(nota_transport_play(e) == NOTA_OK);
    assert(nota_engine_render_device_block(e, out, 1) == NOTA_OK);
    assert(nota_engine_set_recording(e, 1) == NOTA_OK);
    nota_engine_push_midi_for_test(NULL, 2, 0x90, 2, 60, 95);
    nota_engine_push_midi_for_test(e, 2, 0xf0, 2, 60, 95);
    nota_engine_push_midi_for_test(e, 2, 0x90, 1, 60, 95);
    assert(nota_engine_render_device_block(e, out, 1024) == NOTA_OK);
    silence(out, 2048);
    nota_engine_push_midi_for_test(e, 2, 0x94, 18, 188, 223);
    assert(nota_engine_render_device_block(e, out, 1024) == NOTA_OK);
    NotaRecordHeldNote held;
    assert(nota_engine_record_held_notes(e, &held, 1, NULL, NULL, NULL) == 1);
    assert(held.pitch == 60 && held.source == 0);
    float peak = 0;
    for (size_t i = 0; i < 2048; ++i)
        peak = fmaxf(peak, fabsf(out[i]));
    assert(peak > .01f);
    nota_engine_push_midi_for_test(e, 2, 0x90, 2, 60, 0);
    assert(nota_engine_render_device_block(e, out, 1024) == NOTA_OK);
    assert(nota_engine_record_held_notes(e, &held, 1, NULL, NULL, NULL) == 0);
    assert(nota_engine_set_recording(e, 0) == NOTA_OK);
    PASS(nota_engine_push_midi_for_test);
    nota_engine_destroy(e);
}

int main(void) {
    monitor();
    midi();
    NotaEngine *e = nota_engine_create();
    assert(e && nota_audio_record_selftest(NULL) == 0 && nota_audio_record_selftest(e) == 1);
    PASS(nota_audio_record_selftest);
    nota_engine_destroy(e);
}
