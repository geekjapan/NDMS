// SPDX-License-Identifier: AGPL-3.0-only
#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CALL(name) puts("call " #name)
#define CHECK(name, expression) do { assert(expression); CALL(name); } while (0)
#define CLOSE(x, y) (fabsf((x) - (y)) <= 1.0e-6f)

int main(int argc, char** argv) {
    assert(argc == 2 && argv[1] != NULL);
    NotaEngine* e = nota_engine_create();
    assert(e != NULL);
    const int track = nota_engine_add_instrument_track(e);
    assert(track >= 0);
    const int mi = nota_track_add_midi_effect(e, track, 6);
    assert(mi >= 0);

    CHECK(nota_midirack_chain_count, nota_midirack_chain_count(e, track, mi) == 1 &&
        nota_midirack_chain_count(e, track, -1) == 0 && nota_midirack_chain_count(NULL, track, mi) == 0);
    CHECK(nota_midirack_remove_chain, !nota_midirack_remove_chain(e, track, mi, 0));
    CHECK(nota_midirack_add_chain, nota_midirack_add_chain(e, track, mi) == 1);
    nota_midirack_set_chain_name(e, track, mi, 1, "upper");
    CHECK(nota_midirack_chain_name, strcmp(nota_midirack_chain_name(e, track, mi, 1), "upper") == 0);
    CALL(nota_midirack_set_chain_name);

    nota_midirack_set_chain_zone(e, track, mi, 1, 75, 60, 40, 128);
    int kl, kh, vl, vh;
    nota_midirack_chain_zone(e, track, mi, 1, &kl, &kh, &vl, &vh);
    assert(kl == 60 && kh == 60 && vl == 40 && vh == 127);
    nota_midirack_chain_zone(NULL, track, mi, 1, NULL, &kh, NULL, &vh);
    assert(kh == 127 && vh == 127);
    CALL(nota_midirack_set_chain_zone);
    CALL(nota_midirack_chain_zone);
    nota_midirack_set_chain_select(e, track, mi, 1, 64, 127);
    nota_midirack_chain_select_range(e, track, mi, 1, &kl, &kh);
    assert(kl == 64 && kh == 127);
    CALL(nota_midirack_set_chain_select);
    CALL(nota_midirack_chain_select_range);

    nota_midirack_set_chain_transpose(e, track, mi, 1, -100);
    CHECK(nota_midirack_chain_transpose, nota_midirack_chain_transpose(e, track, mi, 1) == -48);
    CALL(nota_midirack_set_chain_transpose);
    nota_midirack_set_chain_vel_scale(e, track, mi, 1, 0.75f);
    CHECK(nota_midirack_chain_vel_scale, CLOSE(nota_midirack_chain_vel_scale(e, track, mi, 1), 0.75f));
    CALL(nota_midirack_set_chain_vel_scale);
    nota_midirack_set_chain_mute(e, track, mi, 1, 1);
    CHECK(nota_midirack_chain_mute, nota_midirack_chain_mute(e, track, mi, 1) == 1);
    CALL(nota_midirack_set_chain_mute);
    nota_midirack_set_chain_solo(e, track, mi, 1, 1);
    CHECK(nota_midirack_chain_solo, nota_midirack_chain_solo(e, track, mi, 1) == 1);
    CALL(nota_midirack_set_chain_solo);

    nota_midirack_set_mode(e, track, mi, 2);
    nota_midirack_set_mode(e, track, mi, 1);
    CHECK(nota_midirack_mode, nota_midirack_mode(e, track, mi) == 2);
    CALL(nota_midirack_set_mode);
    nota_midirack_set_selector(e, track, mi, 0.65f);
    CHECK(nota_midirack_selector, CLOSE(nota_midirack_selector(e, track, mi), 0.65f));
    CALL(nota_midirack_set_selector);
    nota_midirack_set_merge(e, track, mi, 0);
    CHECK(nota_midirack_merge, nota_midirack_merge(e, track, mi) == 0);
    CALL(nota_midirack_set_merge);
    nota_midirack_set_thru(e, track, mi, 0);
    CHECK(nota_midirack_thru, nota_midirack_thru(e, track, mi) == 0);
    CALL(nota_midirack_set_thru);

    CHECK(nota_midirack_chain_device_add, nota_midirack_chain_device_add(e, track, mi, 1, 6) < 0 &&
        nota_midirack_chain_device_add(e, track, mi, 1, 4) == 0 &&
        nota_midirack_chain_device_add(e, track, mi, 1, 2) == 1);
    CHECK(nota_midirack_chain_device_count, nota_midirack_chain_device_count(e, track, mi, 1) == 2);
    CHECK(nota_midirack_chain_device_kind, nota_midirack_chain_device_kind(e, track, mi, 1, 0) == 4 &&
        nota_midirack_chain_device_kind(e, track, mi, 1, 99) == -1);
    CHECK(nota_midirack_chain_device_name,
        strcmp(nota_midirack_chain_device_name(e, track, mi, 1, 0), "Nota Velocity") == 0);
    CHECK(nota_midirack_chain_device_param_count, nota_midirack_chain_device_param_count(e, track, mi, 1, 0) == 9);
    CHECK(nota_midirack_chain_device_param_name,
        strcmp(nota_midirack_chain_device_param_name(e, track, mi, 1, 0, 1), "Fixed") == 0);
    CHECK(nota_midirack_chain_device_param_min, CLOSE(nota_midirack_chain_device_param_min(e, track, mi, 1, 0, 1), 0.0f));
    CHECK(nota_midirack_chain_device_param_max, CLOSE(nota_midirack_chain_device_param_max(e, track, mi, 1, 0, 1), 1.0f));
    nota_midirack_chain_device_param_set(e, track, mi, 1, 0, 1, 0.45f);
    CHECK(nota_midirack_chain_device_param_get, CLOSE(nota_midirack_chain_device_param_get(e, track, mi, 1, 0, 1), 0.45f));
    CALL(nota_midirack_chain_device_param_set);
    nota_midirack_chain_device_set_bypassed(e, track, mi, 1, 0, 1);
    CHECK(nota_midirack_chain_device_bypassed, nota_midirack_chain_device_bypassed(e, track, mi, 1, 0) == 1);
    CALL(nota_midirack_chain_device_set_bypassed);

    nota_midirack_set_macro_name(e, track, mi, 0, "Strength");
    CHECK(nota_midirack_macro_name, strcmp(nota_midirack_macro_name(e, track, mi, 0), "Strength") == 0);
    CALL(nota_midirack_set_macro_name);
    CHECK(nota_midirack_add_macro_mapping,
        nota_midirack_add_macro_mapping(e, track, mi, 0, 1, 0, 1, 0.0f, 1.0f) == 0);
    nota_midirack_macro_set(e, track, mi, 0, 0.5f);
    CHECK(nota_midirack_macro_get, CLOSE(nota_midirack_macro_get(e, track, mi, 0), 0.5f));
    assert(CLOSE(nota_midirack_chain_device_param_get(e, track, mi, 1, 0, 1), 0.5f));
    CALL(nota_midirack_macro_set);
    CHECK(nota_midirack_set_mapping_curve, nota_midirack_set_mapping_curve(e, track, mi, 0, 1) == 1);
    CHECK(nota_midirack_set_mapping_range, nota_midirack_set_mapping_range(e, track, mi, 0, 0.25f, 0.75f) == 1);
    assert(CLOSE(nota_midirack_chain_device_param_get(e, track, mi, 1, 0, 1), 0.375f));
    CHECK(nota_midirack_mapping_count, nota_midirack_mapping_count(e, track, mi) == 1);

    int macro, chain, device, param, curve;
    float lo, hi;
    CHECK(nota_midirack_chain_device_move, nota_midirack_chain_device_move(e, track, mi, 1, 0, 1) == 1 &&
        nota_midirack_chain_device_kind(e, track, mi, 1, 1) == 4);
    CHECK(nota_midirack_mapping_info, nota_midirack_mapping_info(e, track, mi, 0, &macro, &chain,
        &device, &param, &lo, &hi, &curve) == 1 &&
        macro == 0 && chain == 1 && device == 1 && param == 1 &&
        CLOSE(lo, 0.25f) && CLOSE(hi, 0.75f) && curve == 1);
    CHECK(nota_midirack_duplicate_chain, nota_midirack_duplicate_chain(e, track, mi, 1) == 2 &&
        nota_midirack_mapping_count(e, track, mi) == 2);
    nota_midirack_set_chain_name(e, track, mi, 2, "copy");
    assert(strcmp(nota_midirack_chain_name(e, track, mi, 1), "upper") == 0);

    CHECK(nota_midirack_chain_device_remove,
        nota_midirack_chain_device_remove(e, track, mi, 2, 1) == 1 &&
        nota_midirack_chain_device_count(e, track, mi, 2) == 1 &&
        nota_midirack_mapping_count(e, track, mi) == 1);
    CHECK(nota_midirack_remove_mapping, nota_midirack_remove_mapping(e, track, mi, 0) == 1 &&
        nota_midirack_mapping_count(e, track, mi) == 0);
    assert(nota_midirack_remove_chain(e, track, mi, 2) == 1);

    CHECK(nota_midirack_checkpoint, nota_midirack_checkpoint(e, track, mi) == 1);
    nota_midirack_set_selector(e, track, mi, 0.1f);
    assert(CLOSE(nota_midirack_selector(e, track, mi), 0.1f));
    assert(nota_engine_undo(e) == 0);
    assert(CLOSE(nota_midirack_selector(e, track, mi), 0.65f));

    const int length = nota_midi_effect_get_state(e, track, mi, NULL, 0);
    assert(length > 8);
    uint8_t* data = malloc((size_t)length);
    assert(data != NULL);
    assert(nota_midi_effect_get_state(e, track, mi, data, length) == length);
    assert(memcmp(data, "NRK1", 4) == 0);
    const int copy = nota_track_add_midi_effect(e, track, 6);
    assert(copy > mi && nota_midi_effect_set_state(e, track, copy, data, length, 0) == 0);
    assert(nota_midirack_chain_count(e, track, copy) == 2);
    assert(strcmp(nota_midirack_chain_name(e, track, copy, 1), "upper") == 0);
    assert(nota_midi_effect_set_state(e, track, copy, data, length - 1, 0) != 0);
    assert(nota_midirack_chain_count(e, track, copy) == 2);
    free(data);

    const int instrument_rack = nota_engine_add_instrument_rack_track(e);
    assert(instrument_rack >= 0);
    int c = nota_rack_chain_count(e, instrument_rack) > 0 ? 0 : nota_rack_add_chain(e, instrument_rack, 0);
    assert(c >= 0);
    CHECK(nota_rack_chain_midi_add, nota_rack_chain_midi_add(e, instrument_rack, c, 6) < 0 &&
        nota_rack_chain_midi_add(e, instrument_rack, c, 4) == 0 &&
        nota_rack_chain_midi_add(e, instrument_rack, c, 2) == 1);
    CHECK(nota_rack_chain_midi_count, nota_rack_chain_midi_count(e, instrument_rack, c) == 2);
    CHECK(nota_rack_chain_midi_kind, nota_rack_chain_midi_kind(e, instrument_rack, c, 0) == 4);
    CHECK(nota_rack_chain_midi_name, strcmp(nota_rack_chain_midi_name(e, instrument_rack, c, 0), "Nota Velocity") == 0);
    CHECK(nota_rack_chain_midi_param_count, nota_rack_chain_midi_param_count(e, instrument_rack, c, 0) == 9);
    CHECK(nota_rack_chain_midi_param_name, strcmp(nota_rack_chain_midi_param_name(e, instrument_rack, c, 0, 1), "Fixed") == 0);
    CHECK(nota_rack_chain_midi_param_min, CLOSE(nota_rack_chain_midi_param_min(e, instrument_rack, c, 0, 1), 0.0f));
    CHECK(nota_rack_chain_midi_param_max, CLOSE(nota_rack_chain_midi_param_max(e, instrument_rack, c, 0, 1), 1.0f));
    nota_rack_chain_midi_param_set(e, instrument_rack, c, 0, 1, 0.35f);
    CHECK(nota_rack_chain_midi_param_get, CLOSE(nota_rack_chain_midi_param_get(e, instrument_rack, c, 0, 1), 0.35f));
    CALL(nota_rack_chain_midi_param_set);
    nota_rack_chain_midi_set_bypassed(e, instrument_rack, c, 0, 1);
    CHECK(nota_rack_chain_midi_bypassed, nota_rack_chain_midi_bypassed(e, instrument_rack, c, 0) == 1);
    CALL(nota_rack_chain_midi_set_bypassed);
    CHECK(nota_rack_chain_midi_move, nota_rack_chain_midi_move(e, instrument_rack, c, 0, 1) == 1 &&
        nota_rack_chain_midi_kind(e, instrument_rack, c, 1) == 4);
    CHECK(nota_rack_chain_midi_remove, nota_rack_chain_midi_remove(e, instrument_rack, c, 1) == 1 &&
        nota_rack_chain_midi_count(e, instrument_rack, c) == 1);

    CHECK(nota_midirack_chain_activity, nota_midirack_chain_activity(e, track, mi, 0) == 0.0f &&
        nota_midirack_chain_activity(e, track, mi, -1) == 0.0f);
    nota_engine_destroy(e);
    assert(nota_midirack_chain_count(e, track, mi) == 0);
    return 0;
}
