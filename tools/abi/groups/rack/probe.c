// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CALL(name) puts("call " #name)
#define TEST_CONTROL(setter, getter, value, expected) \
    do { setter(engine, track, 0, value); assert(fabsf((float)getter(engine, track, 0) - (float)(expected)) < 1e-5f); CALL(setter); CALL(getter); } while (0)
#define TEST_RACK(setter, getter, value, expected) \
    do { setter(engine, track, value); assert(fabsf((float)getter(engine, track) - (float)(expected)) < 1e-5f); CALL(setter); CALL(getter); } while (0)

static void write_impulse(const char *path) {
    static const unsigned char wav[] = {
        'R','I','F','F',44,0,0,0,'W','A','V','E',
        'f','m','t',' ',16,0,0,0, 1,0,1,0, 0x80,0xbb,0,0, 0,0x77,1,0, 2,0,16,0,
        'd','a','t','a',8,0,0,0, 0,0x40, 0,0, 0,0xe0, 0,0
    };
    FILE *file = fopen(path, "wb");
    assert(file);
    assert(fwrite(wav, sizeof wav, 1, file) == 1);
    assert(fclose(file) == 0);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    char path[4096];
    int n = snprintf(path, sizeof path, "%s/rack-input.wav", argv[1]);
    assert(n > 0 && (size_t)n < sizeof path);
    write_impulse(path);

    NotaEngine *engine = nota_engine_create();
    assert(engine);
    int track = nota_engine_add_instrument_rack_track(engine);
    assert(track > 0);
    assert(nota_engine_add_instrument_rack_track(NULL) == 0);
    CALL(nota_engine_add_instrument_rack_track);
    assert(nota_rack_chain_count(engine, track) == 0);
    assert(nota_rack_chain_count(engine, -1) == 0);
    assert(nota_rack_add_chain(engine, track, 0) == 0);
    assert(nota_rack_add_chain(engine, track, 3) == -1);
    CALL(nota_rack_add_chain);
    assert(nota_rack_chain_count(engine, track) == 1);
    CALL(nota_rack_chain_count);

    assert(nota_rack_chain_instrument_kind(engine, track, 0) == 0);
    assert(nota_rack_chain_instrument_kind(engine, track, 10) == -2);
    CALL(nota_rack_chain_instrument_kind);
    assert(strcmp(nota_rack_chain_instrument_name(engine, track, 0), "Nota Synth") == 0);
    assert(strcmp(nota_rack_chain_instrument_name(engine, track, 10), "") == 0);
    CALL(nota_rack_chain_instrument_name);
    assert(strcmp(nota_rack_chain_instrument_plugin_id(engine, track, 0), "") == 0);
    CALL(nota_rack_chain_instrument_plugin_id);
    assert(nota_rack_chain_instrument_param_count(engine, track, 0) == 20);
    CALL(nota_rack_chain_instrument_param_count);
    assert(strcmp(nota_rack_chain_instrument_param_name(engine, track, 0, 0), "Wave") == 0);
    CALL(nota_rack_chain_instrument_param_name);
    assert(strcmp(nota_rack_chain_instrument_param_id(engine, track, 0, 0), "wave") == 0);
    CALL(nota_rack_chain_instrument_param_id);
    assert(nota_rack_chain_instrument_param_default(engine, track, 0, 0) == 0.0f);
    CALL(nota_rack_chain_instrument_param_default);

    int bytes = nota_rack_chain_instrument_get_state(engine, track, 0, NULL, 0);
    assert(bytes == 20 * (int)sizeof(float));
    uint8_t old[80], state[80];
    assert(nota_rack_chain_instrument_get_state(engine, track, 0, old, sizeof old) == bytes);
    memset(state, 0xA5, sizeof state);
    assert(nota_rack_chain_instrument_get_state(engine, track, 0, state, sizeof state - 1) == bytes);
    for (size_t i = 0; i < sizeof state; ++i) assert(state[i] == 0xA5);
    CALL(nota_rack_chain_instrument_get_state);
    nota_rack_chain_instrument_param_set(engine, track, 0, 0, 0.75f);
    nota_rack_chain_instrument_param_set(engine, track, 0, 0, NAN);
    assert(nota_rack_chain_instrument_param_get(engine, track, 0, 0) == 0.75f);
    CALL(nota_rack_chain_instrument_param_set);
    CALL(nota_rack_chain_instrument_param_get);
    assert(nota_rack_chain_instrument_set_state_undoable(engine, track, 0, NULL, 80) == 0);
    assert(nota_rack_chain_instrument_set_state_undoable(engine, track, 0, old, bytes - 1) == 0);
    assert(nota_rack_chain_instrument_set_state_undoable(engine, track, 0, old, bytes) == 1);
    assert(nota_rack_chain_instrument_param_get(engine, track, 0, 0) == 0.0f);
    CALL(nota_rack_chain_instrument_set_state_undoable);
    nota_rack_chain_instrument_param_set(engine, track, 0, 0, 0.25f);
    assert(nota_rack_chain_instrument_record_state_undo(engine, track, 0, old, bytes) == 1);
    assert(nota_rack_chain_instrument_param_get(engine, track, 0, 0) == 0.25f);
    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(nota_rack_chain_instrument_param_get(engine, track, 0, 0) == 0.0f);
    CALL(nota_rack_chain_instrument_record_state_undo);

    nota_rack_set_chain_name(engine, track, 0, "合成");
    assert(strcmp(nota_rack_chain_name(engine, track, 0), "合成") == 0);
    const char invalid[] = { (char)0xff, 0 };
    nota_rack_set_chain_name(engine, track, 0, invalid);
    assert(strcmp(nota_rack_chain_name(engine, track, 0), "合成") == 0);
    CALL(nota_rack_set_chain_name);
    CALL(nota_rack_chain_name);

    TEST_CONTROL(nota_rack_set_chain_gain, nota_rack_chain_gain, 0.8f, 0.8f);
    TEST_CONTROL(nota_rack_set_chain_pan, nota_rack_chain_pan, -0.25f, -0.25f);
    TEST_CONTROL(nota_rack_set_chain_mute, nota_rack_chain_mute, 1, 1);
    TEST_CONTROL(nota_rack_set_chain_solo, nota_rack_chain_solo, 1, 1);
    TEST_RACK(nota_rack_set_volume, nota_rack_volume, 0.7f, 0.7f);
    TEST_RACK(nota_rack_set_glide, nota_rack_glide, 0.3f, 0.3f);
    TEST_RACK(nota_rack_set_mono, nota_rack_mono, 1, 1);
    int kl, kh, vl, vh;
    nota_rack_set_chain_zone(engine, track, 0, 60, 50, -10, 137);
    nota_rack_chain_zone(engine, track, 0, &kl, &kh, &vl, &vh);
    assert(kl == 50 && kh == 50 && vl == 0 && vh == 127);
    CALL(nota_rack_set_chain_zone);
    CALL(nota_rack_chain_zone);

    assert(nota_rack_add_chain_device(engine, track, 0, 4) == 0);
    assert(nota_rack_add_chain_device(engine, track, 0, 5) == -1);
    assert(nota_rack_add_chain_device(engine, track, 0, 1) == 1);
    CALL(nota_rack_add_chain_device);
    assert(nota_rack_chain_device_count(engine, track, 0) == 2);
    CALL(nota_rack_chain_device_count);
    assert(nota_rack_chain_device_builtin_kind(engine, track, 0, 0) == 4);
    CALL(nota_rack_chain_device_builtin_kind);
    assert(strcmp(nota_rack_chain_device_name(engine, track, 0, 0), "Nota Utility") == 0);
    CALL(nota_rack_chain_device_name);
    assert(nota_rack_chain_device_param_count(engine, track, 0, 0) == 18);
    CALL(nota_rack_chain_device_param_count);
    assert(strlen(nota_rack_chain_device_param_name(engine, track, 0, 0, 0)) > 0);
    CALL(nota_rack_chain_device_param_name);
    assert(nota_rack_chain_device_param_min(engine, track, 0, 0, 0) < -7.0f);
    CALL(nota_rack_chain_device_param_min);
    assert(nota_rack_chain_device_param_max(engine, track, 0, 0, 0) > 0.0f);
    CALL(nota_rack_chain_device_param_max);
    nota_rack_chain_device_param_set(engine, track, 0, 0, 0, -7);
    assert(nota_rack_chain_device_param_get(engine, track, 0, 0, 0) == -7.0f);
    CALL(nota_rack_chain_device_param_set);
    CALL(nota_rack_chain_device_param_get);
    nota_rack_set_chain_device_bypassed(engine, track, 0, 0, 1);
    assert(nota_rack_chain_device_bypassed(engine, track, 0, 0) == 1);
    CALL(nota_rack_set_chain_device_bypassed);
    CALL(nota_rack_chain_device_bypassed);

    nota_rack_set_macro_name(engine, track, 0, "Output");
    assert(strcmp(nota_rack_macro_name(engine, track, 0), "Output") == 0);
    CALL(nota_rack_set_macro_name);
    CALL(nota_rack_macro_name);
    assert(nota_rack_add_macro_mapping(engine, track, 0, 0, 0, 0, -12, 0) == 0);
    assert(nota_rack_add_macro_mapping(engine, track, 8, 0, 0, 0, -12, 0) == -1);
    CALL(nota_rack_add_macro_mapping);
    nota_rack_macro_set(engine, track, 0, 0.5f);
    assert(nota_rack_macro_get(engine, track, 0) == 0.5f);
    assert(nota_rack_chain_device_param_get(engine, track, 0, 0, 0) == -6.0f);
    CALL(nota_rack_macro_set);
    CALL(nota_rack_macro_get);
    assert(nota_rack_set_mapping_range(engine, track, 0, -8, 0) == 1);
    assert(nota_rack_chain_device_param_get(engine, track, 0, 0, 0) == -4.0f);
    CALL(nota_rack_set_mapping_range);
    assert(nota_rack_set_mapping_curve(engine, track, 0, 1) == 1);
    assert(nota_rack_mapping_curve(engine, track, 0) == 1);
    assert(nota_rack_chain_device_param_get(engine, track, 0, 0, 0) == -6.0f);
    CALL(nota_rack_set_mapping_curve);
    CALL(nota_rack_mapping_curve);
    assert(nota_rack_move_chain_device(engine, track, 0, 0, 1) == 1);
    assert(nota_rack_chain_device_builtin_kind(engine, track, 0, 1) == 4);
    CALL(nota_rack_move_chain_device);
    int mi, mc, md, mp;
    float lo, hi;
    assert(nota_rack_mapping_info(engine, track, 0, &mi, &mc, &md, &mp, &lo, &hi) == 1);
    assert(mi == 0 && mc == 0 && md == 1 && mp == 0 && lo == -8.0f && hi == 0.0f);
    assert(nota_rack_mapping_info(engine, track, -1, NULL, NULL, NULL, NULL, NULL, NULL) == 0);
    CALL(nota_rack_mapping_info);
    assert(nota_rack_duplicate_chain(engine, track, 0) == 1);
    assert(nota_rack_mapping_count(engine, track) == 2);
    nota_rack_set_chain_name(engine, track, 1, "copy");
    assert(strcmp(nota_rack_chain_name(engine, track, 0), "合成") == 0);
    CALL(nota_rack_duplicate_chain);
    CALL(nota_rack_mapping_count);
    assert(nota_rack_remove_chain_device(engine, track, 1, 1) == 1);
    assert(nota_rack_mapping_count(engine, track) == 1);
    CALL(nota_rack_remove_chain_device);
    assert(nota_rack_remove_mapping(engine, track, 0) == 1);
    assert(nota_rack_mapping_count(engine, track) == 0);
    CALL(nota_rack_remove_mapping);
    assert(nota_rack_set_chain_instrument(engine, track, 1, 2) == 1);
    assert(nota_rack_chain_instrument_kind(engine, track, 1) == 2);
    CALL(nota_rack_set_chain_instrument);
    assert(nota_rack_remove_chain(engine, track, 1) == 1);
    assert(nota_rack_chain_count(engine, track) == 1);
    CALL(nota_rack_remove_chain);

    track = nota_engine_add_drum_rack_track(engine);
    assert(track > 0 && nota_rack_chain_count(engine, track) == 0);
    CALL(nota_engine_add_drum_rack_track);
    assert(nota_rack_add_sampler_chain(engine, track, path, 36, 1) == 0);
    assert(nota_rack_add_sampler_chain(engine, track, NULL, 36, 0) == -1);
    CALL(nota_rack_add_sampler_chain);
    TEST_CONTROL(nota_rack_set_chain_trigger_note, nota_rack_chain_trigger_note, 36, 36);
    TEST_CONTROL(nota_rack_set_chain_choke, nota_rack_chain_choke, 2, 2);
    TEST_CONTROL(nota_rack_set_chain_tune, nota_rack_chain_tune, 12, 12);
    TEST_CONTROL(nota_rack_set_chain_decay, nota_rack_chain_decay, 0.6f, 0.6f);
    TEST_RACK(nota_rack_set_swing, nota_rack_swing, 0.4f, 0.4f);
    TEST_RACK(nota_rack_set_humanize, nota_rack_humanize, 0.2f, 0.2f);
    NotaSamplerInfo sampler;
    assert(nota_rack_chain_sampler_info(engine, track, 0, &sampler) == 1);
    assert(sampler.root_note == 36 && sampler.loop == 1 && sampler.sample_id > 0);
    const int64_t id = sampler.sample_id;
    assert(nota_rack_set_chain_sampler_root(engine, track, 0, 37) == 1);
    assert(nota_rack_chain_sampler_info(engine, track, 0, &sampler) == 1);
    assert(sampler.root_note == 37 && sampler.loop == 1 && sampler.sample_id == id);
    CALL(nota_rack_set_chain_sampler_root);
    assert(nota_rack_set_chain_sampler_sample(engine, track, 0, path, 38) == 1);
    assert(nota_rack_chain_sampler_info(engine, track, 0, &sampler) == 1);
    assert(sampler.root_note == 38 && sampler.loop == 0 && sampler.sample_id > 0);
    CALL(nota_rack_set_chain_sampler_sample);
    assert(nota_rack_chain_sampler_info(engine, track, 0, NULL) == 0);
    CALL(nota_rack_chain_sampler_info);
    printf("layout NotaSamplerInfo %zu %zu sample_id=%zu root_note=%zu loop=%zu\n",
        sizeof(NotaSamplerInfo), _Alignof(NotaSamplerInfo), offsetof(NotaSamplerInfo, sample_id),
        offsetof(NotaSamplerInfo, root_note), offsetof(NotaSamplerInfo, loop));
    assert(nota_rack_chain_meter(engine, track, 0) == 0.0f);
    assert(nota_rack_chain_meter(engine, track, -1) == 0.0f);
    CALL(nota_rack_chain_meter);
    assert(nota_rack_chain_sampler_play_position(engine, track, 0) == -1.0f);
    assert(nota_rack_chain_sampler_play_position(engine, track, -1) == -1.0f);
    CALL(nota_rack_chain_sampler_play_position);
    nota_engine_destroy(engine);
    assert(nota_rack_chain_count(engine, track) == 0);
    return 0;
}
