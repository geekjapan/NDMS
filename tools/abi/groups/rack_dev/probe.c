// SPDX-License-Identifier: AGPL-3.0-only
// Nota v8 fixture adapted from tests/Nota.SmokeTest/Fixtures/racks-v8/effect.bin.

#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CALL(function) puts("call " #function)
#define CLOSE(a, b) (fabsf((a) - (b)) < 1e-6f)

static const uint8_t rack_v8[396];

static void check_sampler_rack(NotaEngine *engine, const char *scratch) {
    const int32_t instrument_track = nota_engine_add_instrument_track(engine);
    assert(instrument_track > 0);
    assert(nota_track_set_builtin_instrument(engine, instrument_track, 3) == NOTA_OK);
    int32_t chain = nota_rackdev_add_chain(engine, instrument_track, -1, 0);
    assert(chain >= 0);
    assert(strcmp(nota_rackdev_chain_instrument_name(engine, instrument_track, -1, chain), "Nota Synth") == 0);
    CALL(nota_rackdev_chain_instrument_name);
    assert(nota_rackdev_chain_instrument_param_count(engine, instrument_track, -1, chain) == 20);
    CALL(nota_rackdev_chain_instrument_param_count);
    assert(strcmp(nota_rackdev_chain_instrument_param_id(engine, instrument_track, -1, chain, 0), "wave") == 0);
    CALL(nota_rackdev_chain_instrument_param_id);
    assert(strlen(nota_rackdev_chain_instrument_param_name(engine, instrument_track, -1, chain, 0)) > 0);
    CALL(nota_rackdev_chain_instrument_param_name);
    assert(CLOSE(nota_rackdev_chain_instrument_param_default(engine, instrument_track, -1, chain, 0), 0.0f));
    CALL(nota_rackdev_chain_instrument_param_default);
    nota_rackdev_chain_instrument_param_set(engine, instrument_track, -1, chain, 0, 0.5f);
    assert(CLOSE(nota_rackdev_chain_instrument_param_get(engine, instrument_track, -1, chain, 0), 0.5f));
    CALL(nota_rackdev_chain_instrument_param_set);
    CALL(nota_rackdev_chain_instrument_param_get);
    uint8_t state[80] = {0};
    assert(nota_rackdev_chain_instrument_get_state(engine, instrument_track, -1, chain, state, sizeof(state)) == 80);
    assert(state[2] == 0x00 && state[3] == 0x3f);
    CALL(nota_rackdev_chain_instrument_get_state);
    assert(nota_rackdev_chain_instrument_set_state_undoable(engine, instrument_track, -1, chain, state, sizeof(state)));
    assert(!nota_rackdev_chain_instrument_set_state_undoable(engine, instrument_track, -1, chain, NULL, 1));
    CALL(nota_rackdev_chain_instrument_set_state_undoable);

    static const uint8_t impulse[] = {
        'R', 'I', 'F', 'F', 52, 0, 0, 0, 'W', 'A', 'V', 'E',
        'f', 'm', 't', ' ', 16, 0, 0, 0, 1, 0, 1, 0, 0x80, 0xbb, 0, 0,
        0x00, 0x77, 0x01, 0, 2, 0, 16, 0,
        'd', 'a', 't', 'a', 16, 0, 0, 0,
        0x00, 0x40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    };
    char path[2048];
    const int length = snprintf(path, sizeof(path), "%s/impulse.wav", scratch);
    assert(length > 0 && (size_t)length < sizeof(path));
    FILE *out = fopen(path, "wb");
    assert(out && fwrite(impulse, 1, sizeof(impulse), out) == sizeof(impulse));
    assert(fclose(out) == 0);

    int32_t pad = nota_rackdev_add_sampler_chain(engine, instrument_track, -1, path, 52, 1);
    assert(pad >= 0 && nota_rackdev_chain_instrument_kind(engine, instrument_track, -1, pad) == 1);
    CALL(nota_rackdev_add_sampler_chain);
    NotaSamplerInfo info;
    assert(nota_rackdev_chain_sampler_info(engine, instrument_track, -1, pad, &info));
    assert(info.sample_id > 0 && info.root_note == 52 && info.loop == 1);
    CALL(nota_rackdev_chain_sampler_info);
    const int64_t sample = info.sample_id;
    assert(nota_rackdev_set_chain_sampler_root(engine, instrument_track, -1, pad, 71));
    assert(nota_rackdev_chain_sampler_info(engine, instrument_track, -1, pad, &info));
    assert(info.sample_id == sample && info.root_note == 71 && info.loop == 1);
    CALL(nota_rackdev_set_chain_sampler_root);
    assert(nota_rackdev_set_chain_sampler_sample(engine, instrument_track, -1, pad, path, 64));
    assert(nota_rackdev_chain_sampler_info(engine, instrument_track, -1, pad, &info));
    assert(info.sample_id == sample && info.root_note == 64 && info.loop == 0);
    CALL(nota_rackdev_set_chain_sampler_sample);
    printf("layout NotaSamplerInfo %zu %zu sample_id=%zu root_note=%zu loop=%zu\n",
        sizeof(NotaSamplerInfo), _Alignof(NotaSamplerInfo), offsetof(NotaSamplerInfo, sample_id),
        offsetof(NotaSamplerInfo, root_note), offsetof(NotaSamplerInfo, loop));
}

int main(int argc, char **argv) {
    assert(argc == 2);
    NotaEngine *engine = nota_engine_create();
    assert(engine != NULL);
    int32_t track = nota_engine_add_audio_track(engine);
    int32_t rack = nota_track_add_builtin_device(engine, track, 5);
    assert(track > 0 && rack == 0);
    nota_device_set_state(engine, track, rack, rack_v8, (int32_t)sizeof(rack_v8));
    assert(nota_rackdev_chain_count(engine, track, rack) == 2);
    assert(nota_rackdev_chain_count(engine, -999, rack) == 0);
    CALL(nota_rackdev_chain_count);
    assert(nota_rackdev_mode(engine, track, rack) == 2);
    assert(CLOSE(nota_rackdev_chain_select(engine, track, rack), 0.3f));
    assert(CLOSE(nota_rackdev_volume(engine, track, rack), 0.9f));
    assert(CLOSE(nota_rackdev_drywet(engine, track, rack), 0.7f));
    assert(nota_rackdev_pdc(engine, track, rack));
    int32_t zone_lo = -1, zone_hi = -1;
    nota_rackdev_chain_zone(engine, track, rack, 0, &zone_lo, &zone_hi);
    assert(zone_lo == 0 && zone_hi == 63);
    assert(strcmp(nota_rackdev_macro_name(engine, track, rack, 0), "Tone") == 0);
    CALL(nota_rackdev_macro_name);
    assert(nota_rackdev_mapping_count(engine, track, rack) == 1);
    assert(nota_rackdev_mapping_curve(engine, track, rack, 0) == 3);
    assert(nota_rackdev_chain_device_count(engine, track, rack, 0) == 1);
    assert(nota_rackdev_chain_device_builtin_kind(engine, track, rack, 0, 0) == 4);
    CALL(nota_rackdev_chain_device_builtin_kind);
    assert(strcmp(nota_rackdev_chain_device_name(engine, track, rack, 0, 0), "Nota Utility") == 0);
    CALL(nota_rackdev_chain_device_name);
    assert(nota_rackdev_chain_device_param_count(engine, track, rack, 0, 0) > 10);
    CALL(nota_rackdev_chain_device_param_count);
    assert(strcmp(nota_rackdev_chain_device_param_name(engine, track, rack, 0, 0, 0), "Gain") == 0);
    CALL(nota_rackdev_chain_device_param_name);
    assert(CLOSE(nota_rackdev_chain_device_param_min(engine, track, rack, 0, 0, 0), -24.0f));
    assert(CLOSE(nota_rackdev_chain_device_param_max(engine, track, rack, 0, 0, 0), 24.0f));
    CALL(nota_rackdev_chain_device_param_min);
    CALL(nota_rackdev_chain_device_param_max);
    assert(CLOSE(nota_rackdev_chain_device_param_get(engine, track, rack, 0, 0, 0), -6.0f));
    int32_t chain = nota_rackdev_add_chain(engine, track, rack, -1);
    assert(chain == 2 && nota_rackdev_add_chain(engine, track, rack, 0) == -1);
    CALL(nota_rackdev_add_chain);
    assert(nota_rackdev_chain_instrument_kind(engine, track, rack, chain) == -1);
    assert(nota_rackdev_chain_instrument_kind(engine, track, rack, -1) == -2);
    CALL(nota_rackdev_chain_instrument_kind);
    assert(nota_rackdev_add_chain_device(engine, track, rack, chain, 4) == 0);
    assert(nota_rackdev_add_chain_device(engine, track, rack, chain, 5) == -1);
    CALL(nota_rackdev_add_chain_device);
    nota_rackdev_chain_device_param_set(engine, track, rack, chain, 0, 0, 200.0f);
    assert(CLOSE(nota_rackdev_chain_device_param_get(engine, track, rack, chain, 0, 0), 24.0f));
    nota_rackdev_chain_device_param_set(engine, track, rack, chain, 0, 0, NAN);
    assert(CLOSE(nota_rackdev_chain_device_param_get(engine, track, rack, chain, 0, 0), 24.0f));
    CALL(nota_rackdev_chain_device_param_get);
    CALL(nota_rackdev_chain_device_param_set);

    nota_rackdev_set_chain_device_bypassed(engine, track, rack, chain, 0, 1);
    assert(nota_rackdev_chain_device_bypassed(engine, track, rack, chain, 0) == 1);
    CALL(nota_rackdev_set_chain_device_bypassed);
    CALL(nota_rackdev_chain_device_bypassed);
    assert(nota_rackdev_chain_device_duplicate(engine, track, rack, chain, 0) == 1);
    assert(nota_rackdev_chain_device_count(engine, track, rack, chain) == 2);
    assert(nota_rackdev_chain_device_bypassed(engine, track, rack, chain, 1));
    CALL(nota_rackdev_chain_device_duplicate);
    nota_rackdev_set_chain_device_bypassed(engine, track, rack, chain, 1, 0);
    assert(nota_rackdev_move_chain_device(engine, track, rack, chain, 1, 0) == 1);
    assert(!nota_rackdev_chain_device_bypassed(engine, track, rack, chain, 0));
    CALL(nota_rackdev_move_chain_device);
    assert(nota_rackdev_remove_chain_device(engine, track, rack, chain, 0) == 1);
    assert(nota_rackdev_chain_device_count(engine, track, rack, chain) == 1);
    assert(nota_rackdev_chain_device_bypassed(engine, track, rack, chain, 0));
    CALL(nota_rackdev_remove_chain_device);
    CALL(nota_rackdev_chain_device_count);

    int32_t mapping = nota_rackdev_add_macro_mapping(engine, track, rack, 1, chain, 0, 0, -12.0f, 12.0f);
    assert(mapping == 1);
    CALL(nota_rackdev_add_macro_mapping);
    assert(nota_rackdev_set_mapping_curve(engine, track, rack, mapping, 2));
    assert(nota_rackdev_mapping_curve(engine, track, rack, mapping) == 2);
    CALL(nota_rackdev_set_mapping_curve);
    CALL(nota_rackdev_mapping_curve);
    assert(nota_rackdev_set_mapping_range(engine, track, rack, mapping, -8.0f, 8.0f));
    float lo = 0.0f, hi = 0.0f;
    int32_t macro = -1, dst_chain = -1, slot = -1, param = -1;
    assert(nota_rackdev_mapping_info(engine, track, rack, mapping, &macro, &dst_chain, &slot, &param, &lo, &hi));
    assert(macro == 1 && dst_chain == chain && slot == 0 && param == 0 && CLOSE(lo, -8.f) && CLOSE(hi, 8.f));
    CALL(nota_rackdev_mapping_info);
    CALL(nota_rackdev_set_mapping_range);
    nota_rackdev_macro_set(engine, track, rack, 1, 0.25f);
    assert(CLOSE(nota_rackdev_macro_get(engine, track, rack, 1), 0.25f));
    assert(CLOSE(nota_rackdev_chain_device_param_get(engine, track, rack, chain, 0, 0), 0.0f));
    CALL(nota_rackdev_macro_get);
    CALL(nota_rackdev_macro_set);
    assert(nota_rackdev_remove_mapping(engine, track, rack, mapping));
    assert(nota_rackdev_mapping_count(engine, track, rack) == 1);
    CALL(nota_rackdev_remove_mapping);
    CALL(nota_rackdev_mapping_count);

    nota_rackdev_set_chain_name(engine, track, rack, chain, "チェーン");
    assert(strcmp(nota_rackdev_chain_name(engine, track, rack, chain), "チェーン") == 0);
    CALL(nota_rackdev_set_chain_name);
    CALL(nota_rackdev_chain_name);
    nota_rackdev_set_macro_name(engine, track, rack, 1, "幅");
    assert(strcmp(nota_rackdev_macro_name(engine, track, rack, 1), "幅") == 0);
    CALL(nota_rackdev_set_macro_name);
    nota_rackdev_set_chain_gain(engine, track, rack, chain, 0.75f);
    assert(CLOSE(nota_rackdev_chain_gain(engine, track, rack, chain), 0.75f));
    CALL(nota_rackdev_set_chain_gain);
    CALL(nota_rackdev_chain_gain);
    nota_rackdev_set_chain_pan(engine, track, rack, chain, -4.0f);
    assert(CLOSE(nota_rackdev_chain_pan(engine, track, rack, chain), -1.0f));
    CALL(nota_rackdev_set_chain_pan);
    CALL(nota_rackdev_chain_pan);
    nota_rackdev_set_chain_zone(engine, track, rack, chain, 32, 55);
    nota_rackdev_chain_zone(engine, track, rack, chain, &zone_lo, &zone_hi);
    assert(zone_lo == 32 && zone_hi == 55);
    CALL(nota_rackdev_set_chain_zone);
    CALL(nota_rackdev_chain_zone);
    nota_rackdev_set_chain_mute(engine, track, rack, chain, 1);
    assert(nota_rackdev_chain_mute(engine, track, rack, chain));
    CALL(nota_rackdev_set_chain_mute);
    CALL(nota_rackdev_chain_mute);
    nota_rackdev_set_chain_solo(engine, track, rack, chain, 1);
    assert(nota_rackdev_chain_solo(engine, track, rack, chain));
    CALL(nota_rackdev_set_chain_solo);
    CALL(nota_rackdev_chain_solo);

    int32_t copy = nota_rackdev_duplicate_chain(engine, track, rack, chain);
    assert(copy == 3 && nota_rackdev_chain_count(engine, track, rack) == 4);
    assert(strcmp(nota_rackdev_chain_name(engine, track, rack, copy), "チェーン") == 0);
    CALL(nota_rackdev_duplicate_chain);
    assert(nota_rackdev_remove_chain(engine, track, rack, chain));
    assert(nota_rackdev_chain_count(engine, track, rack) == 3);
    assert(strcmp(nota_rackdev_chain_name(engine, track, rack, chain), "チェーン") == 0);
    CALL(nota_rackdev_remove_chain);

    nota_rackdev_set_mode(engine, track, rack, 1);
    assert(nota_rackdev_mode(engine, track, rack) == 1);
    CALL(nota_rackdev_set_mode);
    CALL(nota_rackdev_mode);
    nota_rackdev_set_volume(engine, track, rack, 0.625f);
    assert(CLOSE(nota_rackdev_volume(engine, track, rack), 0.625f));
    CALL(nota_rackdev_set_volume);
    CALL(nota_rackdev_volume);
    nota_rackdev_set_drywet(engine, track, rack, 0.375f);
    assert(CLOSE(nota_rackdev_drywet(engine, track, rack), 0.375f));
    CALL(nota_rackdev_set_drywet);
    CALL(nota_rackdev_drywet);
    nota_rackdev_set_chain_select(engine, track, rack, 0.125f);
    assert(CLOSE(nota_rackdev_chain_select(engine, track, rack), 0.125f));
    CALL(nota_rackdev_set_chain_select);
    CALL(nota_rackdev_chain_select);
    nota_rackdev_set_sel_follow(engine, track, rack, 1);
    assert(nota_rackdev_sel_follow(engine, track, rack));
    CALL(nota_rackdev_set_sel_follow);
    CALL(nota_rackdev_sel_follow);
    nota_rackdev_set_pdc(engine, track, rack, 0);
    assert(!nota_rackdev_pdc(engine, track, rack));
    CALL(nota_rackdev_set_pdc);
    CALL(nota_rackdev_pdc);
    int32_t size = nota_device_get_state(engine, track, rack, NULL, 0);
    assert(size > 8);
    uint8_t *bytes = malloc((size_t)size);
    assert(bytes);
    assert(nota_device_get_state(engine, track, rack, bytes, size) == size);
    assert(memcmp(bytes, "NRK1", 4) == 0);
    int32_t restored = nota_track_add_builtin_device(engine, track, 5);
    assert(restored == 1);
    nota_device_set_state(engine, track, restored, bytes, size);
    free(bytes);
    assert(nota_rackdev_chain_count(engine, track, restored) == 3);
    assert(nota_rackdev_mode(engine, track, restored) == 1);
    assert(CLOSE(nota_rackdev_volume(engine, track, restored), 0.625f));
    assert(strcmp(nota_rackdev_chain_name(engine, track, restored, 2), "チェーン") == 0);
    check_sampler_rack(engine, argv[1]);
    nota_engine_destroy(engine);
    return 0;
}

static const uint8_t rack_v8[396] = {
    0x4e, 0x52, 0x4b, 0x31, 0x08, 0x00, 0x00, 0x00, 0xcd, 0xcc, 0xcc, 0x3e, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x66, 0x66, 0x66, 0x3f, 0x00, 0x00, 0x00, 0x00,
    0x04, 0x00, 0x00, 0x00, 0x54, 0x6f, 0x6e, 0x65, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
    0x33, 0x33, 0x33, 0x3f, 0x01, 0x9a, 0x99, 0x99, 0x3e, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x40, 0xc1, 0x00, 0x00, 0x40, 0x41, 0x03, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x80, 0x3f, 0x9a, 0x99, 0x99, 0xbe, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00,
    0x7f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00,
    0x00, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc8,
    0x42, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x42, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x60, 0xc1, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0xbf, 0x33, 0x33, 0x33, 0x3f, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x7f, 0x00, 0x00, 0x00, 0x1e,
    0x00, 0x00, 0x00, 0x7f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x80, 0x3f, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x80, 0x3f, 0xcd, 0xcc, 0x4c, 0x3f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xb7, 0x62, 0xdf, 0x3e, 0x6f, 0xf0, 0xe5, 0x3e,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3f, 0x00, 0x00, 0x80, 0x3f,
};
