// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define RECEIPT(name) puts("call " #name)

int main(void) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    const int32_t track = nota_engine_add_audio_track(engine);
    assert(track > 0);
    assert(nota_track_device_count(engine, track) == 0);
    assert(nota_track_add_builtin_device(engine, track, 4) == 0);
    assert(nota_track_add_builtin_device(engine, track, 0) == 1);
    assert(nota_track_add_builtin_device(engine, track, 999) == -1);
    RECEIPT(nota_track_add_builtin_device);
    assert(nota_track_device_count(engine, track) == 2);
    assert(nota_track_device_count(engine, -55) == 0);
    RECEIPT(nota_track_device_count);
    assert(nota_track_device_builtin_kind(engine, track, 0) == 4);
    assert(nota_track_device_builtin_kind(engine, track, 1) == 0);
    assert(nota_track_device_builtin_kind(engine, track, 2) == -1);
    RECEIPT(nota_track_device_builtin_kind);
    assert(strcmp(nota_device_name(engine, track, 0), "Nota Utility") == 0);
    assert(strcmp(nota_device_name(engine, track, 2), "") == 0);
    RECEIPT(nota_device_name);
    assert(nota_device_param_count(engine, track, 0) == 18);
    RECEIPT(nota_device_param_count);
    assert(strcmp(nota_device_param_name(engine, track, 0, 2), "Width") == 0);
    RECEIPT(nota_device_param_name);
    assert(nota_device_param_min(engine, track, 0, 0) == -24.f);
    RECEIPT(nota_device_param_min);
    assert(nota_device_param_max(engine, track, 0, 0) == 24.f);
    RECEIPT(nota_device_param_max);
    assert(nota_device_param_default(engine, track, 0, 2) == 100.f);
    RECEIPT(nota_device_param_default);
    assert(nota_builtin_device_param_default(engine, 4, 2) == 100.f);
    RECEIPT(nota_builtin_device_param_default);
    assert(nota_device_param_flags(engine, track, 1, 64) == NOTA_PARAM_CONFIG);
    RECEIPT(nota_device_param_flags);
    assert(nota_builtin_device_param_flags(engine, 0, 64) == NOTA_PARAM_CONFIG);
    RECEIPT(nota_builtin_device_param_flags);
    assert(nota_device_set_param(engine, track, 0, 0, 100.f) == NOTA_OK);
    assert(nota_device_get_param(engine, track, 0, 0) == 24.f);
    assert(nota_device_set_param(engine, track, 0, 0, NAN) == NOTA_OK);
    assert(nota_device_get_param(engine, track, 0, 0) == 24.f);
    assert(nota_device_set_param(NULL, track, 0, 0, 0.f) == NOTA_ERR_INVALID_ARG);
    RECEIPT(nota_device_set_param);
    RECEIPT(nota_device_get_param);

    assert(nota_track_set_device_bypassed(engine, track, 0, 1) == NOTA_OK);
    assert(nota_track_device_bypassed(engine, track, 0) == 1);
    RECEIPT(nota_track_set_device_bypassed);
    RECEIPT(nota_track_device_bypassed);
    nota_track_set_device_folded(engine, track, 0, 1);
    assert(nota_track_device_folded(engine, track, 0) == 1);
    RECEIPT(nota_track_set_device_folded);
    RECEIPT(nota_track_device_folded);

    uint8_t blob[128];
    char label[32];
    assert(nota_eq_set_band_text(engine, track, 1, 0, "  Voice\t EQ  ", "line 1\nline 2") == 1);
    assert(nota_eq_set_band_text(engine, track, 1, 0, "  Voice\t EQ  ", "line 1\nline 2") == 0);
    assert(nota_eq_band_text(engine, track, 1, 0, 0, label, sizeof label) == 9);
    assert(strcmp(label, "Voice  EQ") == 0);
    assert(nota_eq_band_text(engine, track, 1, 0, 1, label, 5) == 13);
    assert(strcmp(label, "line") == 0);
    RECEIPT(nota_eq_set_band_text);
    RECEIPT(nota_eq_band_text);
    int32_t size = nota_device_get_state(engine, track, 1, NULL, 0);
    assert(size > 0 && size <= (int32_t)sizeof blob);
    blob[0] = 0x77;
    assert(nota_device_get_state(engine, track, 1, blob, 1) == size);
    assert(blob[0] == 0x77);
    assert(nota_device_get_state(engine, track, 1, blob, sizeof blob) == size);
    assert(memcmp(blob, "NEQ1", 4) == 0);
    RECEIPT(nota_device_get_state);
    assert(nota_track_add_builtin_device(engine, track, 0) == 2);
    nota_device_set_state(engine, track, 2, blob, size);
    assert(nota_eq_band_text(engine, track, 2, 0, 0, label, sizeof label) == 9);
    assert(strcmp(label, "Voice  EQ") == 0);
    RECEIPT(nota_device_set_state);
    assert(nota_track_move_device(engine, track, 2, 0) == NOTA_OK);
    assert(nota_track_device_builtin_kind(engine, track, 0) == 0);
    assert(nota_track_move_device(engine, track, 0, 100) == NOTA_OK);
    assert(nota_track_device_builtin_kind(engine, track, 2) == 0);
    assert(nota_track_move_device(engine, track, 100, 0) == NOTA_ERR_INVALID_ARG);
    RECEIPT(nota_track_move_device);
    assert(nota_track_remove_device(engine, track, 2) == NOTA_OK);
    assert(nota_track_remove_device(engine, track, 100) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_device_count(engine, track) == 2);
    RECEIPT(nota_track_remove_device);

    const int32_t source_track = nota_engine_add_audio_track(engine);
    const int32_t compressor = nota_track_add_builtin_device(engine, track, 1);
    assert(source_track > 0 && compressor == 2);
    assert(nota_device_accepts_sidechain(engine, track, compressor) == 1);
    assert(nota_device_accepts_sidechain(engine, track, 0) == 0);
    RECEIPT(nota_device_accepts_sidechain);
    assert(nota_sidechain_route_capacity(engine) == 16);
    RECEIPT(nota_sidechain_route_capacity);
    assert(nota_sidechain_routes_free(engine) == 16);
    nota_device_set_sidechain_source(engine, track, compressor, source_track);
    assert(nota_device_sidechain_source(engine, track, compressor) == source_track);
    RECEIPT(nota_device_set_sidechain_source);
    RECEIPT(nota_device_sidechain_source);
    assert(nota_sidechain_routes_free(engine) == 15);
    RECEIPT(nota_sidechain_routes_free);
    assert(nota_sidechain_route_in_use(engine, source_track, -1) == 1);
    RECEIPT(nota_sidechain_route_in_use);
    assert(nota_device_set_sidechain_key(engine, track, compressor, source_track, 4) == -1);
    assert(nota_device_set_sidechain_key(engine, track, compressor, source_track, -1) == 0);
    RECEIPT(nota_device_set_sidechain_key);
    int32_t key_track = -1;
    int32_t part = -2;
    assert(nota_device_sidechain_key(engine, track, compressor, &key_track, &part) == 0);
    assert(key_track == source_track && part == -1);
    RECEIPT(nota_device_sidechain_key);
    nota_device_set_sidechain_gain(engine, track, compressor, -9.f);
    assert(nota_device_sidechain_gain(engine, track, compressor) == -9.f);
    RECEIPT(nota_device_set_sidechain_gain);
    RECEIPT(nota_device_sidechain_gain);
    nota_device_set_sidechain_mix(engine, track, compressor, .4f);
    assert(nota_device_sidechain_mix(engine, track, compressor) == .4f);
    RECEIPT(nota_device_set_sidechain_mix);
    RECEIPT(nota_device_sidechain_mix);
    nota_device_set_sidechain_tap_pre(engine, track, compressor, 99);
    assert(nota_device_sidechain_tap_pre(engine, track, compressor) == 1);
    RECEIPT(nota_device_set_sidechain_tap_pre);
    RECEIPT(nota_device_sidechain_tap_pre);

    const int32_t instrument = nota_engine_add_empty_instrument_track(engine);
    assert(instrument > 0 && nota_track_instrument_kind(engine, instrument) == -2);
    assert(nota_track_set_builtin_instrument(engine, instrument, 0) == NOTA_OK);
    assert(nota_track_instrument_kind(engine, instrument) == 0);
    assert(nota_track_set_builtin_instrument(engine, instrument, 999) == NOTA_ERR_UNKNOWN);
    RECEIPT(nota_track_set_builtin_instrument);
    assert(nota_track_instrument_supports_mpe(engine, instrument) == 1);
    RECEIPT(nota_track_instrument_supports_mpe);
    assert(nota_midi_effect_kind(engine, instrument, 0) == -1);
    assert(nota_track_add_midi_effect(engine, instrument, 4) == 0);
    assert(nota_track_add_midi_effect(engine, instrument, 1) == 1);
    assert(nota_track_add_midi_effect(engine, instrument, 999) == -1);
    RECEIPT(nota_track_add_midi_effect);
    assert(nota_track_midi_effect_count(engine, instrument) == 2);
    RECEIPT(nota_track_midi_effect_count);
    assert(nota_midi_effect_kind(engine, instrument, 0) == 4);
    RECEIPT(nota_midi_effect_kind);
    assert(strcmp(nota_midi_effect_name(engine, instrument, 0), "Nota Velocity") == 0);
    RECEIPT(nota_midi_effect_name);
    assert(nota_midi_effect_param_count(engine, instrument, 0) == 9);
    RECEIPT(nota_midi_effect_param_count);
    assert(strcmp(nota_midi_effect_param_name(engine, instrument, 0, 0), "Drive") == 0);
    RECEIPT(nota_midi_effect_param_name);
    assert(nota_midi_effect_param_min(engine, instrument, 0, 0) == .25f);
    RECEIPT(nota_midi_effect_param_min);
    assert(nota_midi_effect_param_max(engine, instrument, 0, 0) == 4.f);
    RECEIPT(nota_midi_effect_param_max);
    assert(nota_midi_effect_param_default(engine, instrument, 0, 0) == 1.f);
    RECEIPT(nota_midi_effect_param_default);
    assert(nota_midi_effect_set_param(engine, instrument, 0, 0, 40.f) == NOTA_OK);
    assert(nota_midi_effect_get_param(engine, instrument, 0, 0) == 40.f);
    RECEIPT(nota_midi_effect_set_param);
    RECEIPT(nota_midi_effect_get_param);
    nota_midi_effect_set_bypassed(engine, instrument, 0, 1);
    assert(nota_midi_effect_bypassed(engine, instrument, 0) == 1);
    RECEIPT(nota_midi_effect_set_bypassed);
    RECEIPT(nota_midi_effect_bypassed);
    nota_midi_effect_set_folded(engine, instrument, 0, 1);
    assert(nota_midi_effect_folded(engine, instrument, 0) == 1);
    RECEIPT(nota_midi_effect_set_folded);
    RECEIPT(nota_midi_effect_folded);
    assert(nota_track_move_midi_effect(engine, instrument, 0, 99) == NOTA_OK);
    assert(nota_midi_effect_kind(engine, instrument, 1) == 4);
    RECEIPT(nota_track_move_midi_effect);
    assert(nota_track_remove_midi_effect(engine, instrument, 1) == NOTA_OK);
    assert(nota_track_midi_effect_count(engine, instrument) == 1);
    RECEIPT(nota_track_remove_midi_effect);
    assert(nota_track_clear_instrument(engine, instrument) == NOTA_OK);
    assert(nota_track_instrument_kind(engine, instrument) == -2);
    RECEIPT(nota_track_clear_instrument);
    RECEIPT(nota_track_instrument_kind);

    nota_engine_destroy(engine);
    return 0;
}
