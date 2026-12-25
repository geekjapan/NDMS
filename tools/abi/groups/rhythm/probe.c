// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

#define CALL(name) puts("call " #name)

static void make_impulse(const char *path) {
    const unsigned char header[] = {
        'R','I','F','F', 100,0,0,0, 'W','A','V','E',
        'f','m','t',' ', 16,0,0,0, 1,0,1,0, 0x80,0xbb,0,0,
        0,0x77,1,0, 2,0,16,0, 'd','a','t','a', 64,0,0,0
    };
    unsigned char samples[64] = {0};
    samples[3] = 0x60;
    samples[35] = 0x20;
    FILE *file = fopen(path, "wb");
    assert(file);
    assert(fwrite(header, 1, sizeof header, file) == sizeof header);
    assert(fwrite(samples, 1, sizeof samples, file) == sizeof samples);
    assert(fclose(file) == 0);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    int track = nota_engine_add_rhythm_track(engine);
    assert(track > 0);
    assert(nota_rhythm_add_voice_device(engine, track, 0, 20) == 0);
    assert(nota_rhythm_voice_device_get_state(engine, track, 0, 0, NULL, 0) == 12);
    uint8_t state[512] = {0};
    assert(nota_rhythm_voice_device_get_state(engine, track, 0, 0, state, 4) == 12);
    assert(memcmp(state, "CHMB", 4) == 0);
    char path[4096];
    int path_size = snprintf(path, sizeof path, "%s/synthetic-ir.wav", argv[1]);
    assert(path_size > 0 && (size_t)path_size < sizeof path);
    make_impulse(path);
    assert(nota_rhythm_voice_device_load_file(engine, track, 0, 0, NULL) == NOTA_ERR_INVALID_ARG);
    assert(nota_rhythm_voice_device_load_file(engine, track, 0, 0, path) == NOTA_OK);
    CALL(nota_rhythm_voice_device_load_file);
    int size = nota_rhythm_voice_device_get_state(engine, track, 0, 0, state, sizeof state);
    assert(size == 28 + 12 + 32 * 4);
    assert(memcmp(state + 16, "synthetic-ir", 12) == 0);
    CALL(nota_rhythm_voice_device_get_state);

    assert(nota_rhythm_voice_device_set_state(engine, track, 0, 0, NULL, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_rhythm_add_voice_device(engine, track, 1, 20) == 0);
    assert(nota_rhythm_voice_device_set_state(engine, track, 1, 0, state, size) == NOTA_OK);
    uint8_t other[512] = {0};
    assert(nota_rhythm_voice_device_get_state(engine, track, 1, 0, other, sizeof other) == size);
    assert(memcmp(other, state, (size_t)size) == 0);
    CALL(nota_rhythm_voice_device_set_state);

    char name[64] = {0};
    assert(nota_rhythm_voice_device_text(engine, track, 1, 0, 2, NULL, 0) == 12);
    assert(nota_rhythm_voice_device_text(engine, track, 1, 0, 2, name, 5) == 12);
    assert(strcmp(name, "synt") == 0);
    assert(nota_rhythm_voice_device_text(engine, track, 0, 0, 0, name, sizeof name) == 12);
    assert(strcmp(name, "synthetic-ir") == 0);
    CALL(nota_rhythm_voice_device_text);

    float peaks[2] = {-1.0f, -1.0f};
    assert(nota_rhythm_voice_device_layer_wave(engine, track, 0, 0, 0, NULL, 2) == 0);
    assert(nota_rhythm_voice_device_layer_wave(engine, track, 0, 0, 0, peaks, 2) == 2);
    assert(fabsf(peaks[0] - 1.0f) < 1e-6f && fabsf(peaks[1] - 1.0f/3.0f) < 1e-6f);

    assert(nota_rhythm_add_voice_device(engine, track, 2, 15) == 0);
    const uint32_t loop[] = {1, 48000, 2, 1, 1, 0, 0, 0, 0x3f000000, 0x3f800000, 0x3e800000, 0};
    assert(nota_rhythm_voice_device_set_state(engine, track, 2, 0, (const uint8_t *)loop, sizeof loop) == NOTA_OK);
    assert(nota_rhythm_voice_device_layer_wave(engine, track, 2, 0, 0, peaks, 2) == 2);
    assert(peaks[0] == 0.75f && peaks[1] == 0.125f);
    CALL(nota_rhythm_voice_device_layer_wave);

    nota_rhythm_voice_device_action(engine, track, 2, 0, 6, 0, 1.0f);
    nota_rhythm_voice_device_action(engine, track, 2, 0, 7, 0, -9.0f);
    assert(nota_rhythm_voice_device_get_state(engine, track, 2, 0, other, sizeof other) == sizeof loop);
    float gain;
    memcpy(&gain, other + 20, sizeof gain);
    assert(gain == -9.0f && other[24] == 1);
    CALL(nota_rhythm_voice_device_action);

    int meter_track = nota_engine_add_rhythm_track(engine);
    assert(meter_track > 0);
    assert(nota_rhythm_add_voice_device(engine, meter_track, 0, 4) == 0);
    nota_rhythm_set_voice_device_bypassed(engine, meter_track, 0, 0, 1);
    assert(nota_rhythm_add_voice_device(engine, meter_track, 0, 1) == 1);
    nota_rhythm_voice_device_param_set(engine, meter_track, 0, 1, 0, -60.0f);
    nota_rhythm_voice_device_param_set(engine, meter_track, 0, 1, 2, 0.1f);
    assert(nota_engine_set_offline_render(engine, 1, 48000.0) == NOTA_OK);
    assert(nota_track_note_on(engine, meter_track, 36, 0.9f) == NOTA_OK);
    float audio[512];
    assert(nota_engine_render_offline(engine, audio, 256) == NOTA_OK);
    float reduction = nota_rhythm_voice_device_gain_reduction(engine, meter_track, 0, 1);
    assert(reduction > 3.0f);
    assert(nota_rhythm_voice_device_gain_reduction(engine, meter_track, 4, 1) == 0.0f);
    CALL(nota_rhythm_voice_device_gain_reduction);
    float scope[14 + 3 * 2048] = {0};
    assert(nota_rhythm_voice_device_scope(engine, meter_track, 0, 1, scope, 13) == 0);
    assert(nota_rhythm_voice_device_scope(engine, meter_track, 0, 1, scope, 14) == 14);
    assert(nota_rhythm_voice_device_scope(engine, meter_track, 0, 1, scope, sizeof scope / sizeof scope[0])
        == sizeof scope / sizeof scope[0]);
    assert(scope[0] > 0.01f && scope[1] > 0.0f && scope[1] < scope[0]);
    assert(scope[2] > 0.0f && scope[3] > 0.0f && scope[4] == reduction);
    assert(scope[7] > 0.0f && scope[8] == 48000.0f && scope[10] == 0.0f && scope[13] == 1.0f);
    assert(scope[14 + 2 * 2048 - 1] > 3.0f);
    CALL(nota_rhythm_voice_device_scope);

    nota_engine_destroy(engine);
    return 0;
}
