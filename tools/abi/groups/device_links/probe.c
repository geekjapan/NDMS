// SPDX-License-Identifier: AGPL-3.0-only
#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>

#define CALL(name) puts("call " #name)
#define NEAR(a, b) (fabsf((a) - (b)) < 0.00001f)

int main(int argc, char **argv) {
    (void)argc;
    (void)argv;
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    const int32_t source = nota_engine_add_drum_rack_track(engine);
    const int32_t track = nota_engine_add_audio_track(engine);
    const int32_t destination = nota_engine_add_audio_track(engine);
    assert(source > 0 && track > 0 && destination > 0);
    int32_t pad = nota_rack_add_chain(engine, source, 0);
    assert(pad >= 0);
    assert(nota_track_add_builtin_device(engine, track, 1) == 0);
    nota_device_set_sidechain_source(engine, track, 0, source);
    assert(nota_device_sidechain_source(engine, track, 0) == source);

    assert(nota_track_copy_device(engine, track, -1) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_copy_device(engine, track, 0) == NOTA_OK);
    CALL(nota_track_copy_device);
    assert(nota_device_clipboard_kind(engine) == 1);
    assert(nota_device_clipboard_count(engine) == 1);
    assert(nota_device_clipboard_sidechain(engine) == 1);
    CALL(nota_device_clipboard_sidechain);
    assert(nota_track_paste_device(engine, destination, -1) == 0);
    assert(nota_device_sidechain_source(engine, destination, 0) == source);
    CALL(nota_track_paste_device);
    assert(nota_track_duplicate_device(engine, destination, 0) == 1);
    assert(nota_track_device_count(engine, destination) == 2);
    CALL(nota_track_duplicate_device);

    assert(nota_track_wrap_device_in_rack(engine, track, 0) == 0);
    CALL(nota_track_wrap_device_in_rack);
    assert(nota_rack_chain_accepts_sidechain(engine, track, 0, 0, 0) == 1);
    assert(nota_rack_chain_accepts_sidechain(engine, track, 0, 0, -1) == 0);
    CALL(nota_rack_chain_accepts_sidechain);
    int32_t key = -1, pre = -1;
    float gain = 0.0f, mix = 0.0f;
    assert(nota_rack_chain_sidechain(engine, track, 0, 0, 0, &key, &pre, &gain, &mix) == 0);
    assert(key == source && pre == 0 && NEAR(gain, 0.0f) && NEAR(mix, 1.0f));
    assert(nota_rack_chain_sidechain(engine, track, 0, 1, 0, &key, NULL, NULL, NULL) == -1);
    CALL(nota_rack_chain_sidechain);
    assert(nota_rack_chain_set_sidechain(engine, track, 0, 0, 0, source, 1, -4.0f, 0.5f) == 0);
    CALL(nota_rack_chain_set_sidechain);
    int32_t part = -2;
    assert(nota_rack_chain_sidechain_part(engine, track, 0, 0, 0, &part) == 0 && part == -1);
    assert(nota_rack_chain_set_sidechain_part(engine, track, 0, 0, 0, pad) == 0);
    CALL(nota_rack_chain_set_sidechain_part);
    assert(nota_rack_chain_sidechain_part(engine, track, 0, 0, 0, &part) == 0 && part == pad);
    CALL(nota_rack_chain_sidechain_part);
    assert(nota_rack_chain_set_sidechain_key(engine, track, 0, 0, 0, source, pad, 0, -6.0f, 0.25f) == 0);
    assert(nota_rack_chain_set_sidechain_key(engine, track, 0, 0, 0, source, 1000, 1, 0.0f, 1.0f) == -1);
    assert(nota_rack_chain_sidechain(engine, track, 0, 0, 0, &key, &pre, &gain, &mix) == 0);
    assert(key == source && pre == 0 && NEAR(gain, -6.0f) && NEAR(mix, 0.25f));
    CALL(nota_rack_chain_set_sidechain_key);
    assert(nota_track_unwrap_rack(engine, track, 0) == 1);
    assert(nota_device_sidechain_source(engine, track, 0) == source);
    CALL(nota_track_unwrap_rack);

    int32_t inst = nota_engine_add_instrument_track(engine);
    int32_t clone = nota_engine_add_empty_instrument_track(engine);
    assert(inst > 0 && clone > 0);
    assert(nota_track_add_midi_effect(engine, inst, 0) == 0);
    assert(nota_track_copy_midi_effect(engine, inst, 0) == NOTA_OK);
    CALL(nota_track_copy_midi_effect);
    assert(nota_device_clipboard_kind(engine) == 2);
    assert(nota_track_paste_midi_effect(engine, track, 0) == -1);
    assert(nota_track_paste_midi_effect(engine, clone, -1) == 0);
    CALL(nota_track_paste_midi_effect);
    assert(nota_track_duplicate_midi_effect(engine, clone, 0) == 1);
    assert(nota_track_midi_effect_count(engine, clone) == 2);
    CALL(nota_track_duplicate_midi_effect);

    assert(nota_track_copy_instrument(engine, inst) == 1);
    CALL(nota_track_copy_instrument);
    assert(nota_device_clipboard_kind(engine) == 3);
    assert(nota_track_paste_instrument(engine, track) == -2);
    assert(nota_track_paste_instrument(engine, clone) == 0);
    CALL(nota_track_paste_instrument);
    assert(nota_track_add_builtin_device(engine, inst, 4) == 0);
    assert(nota_track_group_devices(engine, inst, 0, 1, 0, 0, 1) == -3);
    assert(nota_track_group_devices(engine, inst, 0, 1, 1, 0, 1) == -1);
    assert(nota_rack_chain_count(engine, inst) == 1);
    assert(nota_rack_chain_midi_count(engine, inst, 0) == 1);
    CALL(nota_track_group_devices);
    int32_t cc_device = -2, cc_chain = -2, cc_slot = -2, cc_param = -2;
    float depth = 0.0f;
    assert(nota_rack_chain_midi_set_cc_dest(engine, inst, -1, 0, 0, -1, 0, 0, 0, 0.5f) == 0);
    CALL(nota_rack_chain_midi_set_cc_dest);
    assert(nota_rack_chain_midi_cc_dest(engine, inst, -1, 0, 0, &cc_device, &cc_chain, &cc_slot, &cc_param, &depth) == 0);
    assert(cc_device == -1 && cc_chain == 0 && cc_slot == 0 && cc_param == 0 && NEAR(depth, 0.5f));
    assert(nota_rack_chain_midi_cc_dest(engine, inst, -1, 0, 2, &cc_device, NULL, NULL, NULL, NULL) == -1);
    CALL(nota_rack_chain_midi_cc_dest);
    int32_t flags = -1;
    assert(nota_track_ungroup_rack(engine, inst, 2, 0, &flags) == 3 && flags == 0);
    assert(nota_track_group_devices(engine, inst, 0, 1, 1, 0, 1) == -1);
    assert(nota_rack_chain_midi_cc_dest(engine, inst, -1, 0, 0, &cc_device, &cc_chain, &cc_slot, &cc_param, &depth) == 0);
    assert(cc_device == -1 && cc_chain == 0 && cc_slot == 0 && cc_param == 0 && NEAR(depth, 0.5f));
    assert(nota_track_ungroup_rack(engine, inst, 2, 0, &flags) == 3);
    CALL(nota_track_ungroup_rack);

    int32_t index = 0;
    assert(nota_track_copy_devices(engine, inst, &index, 1, 1, &index, 1) == 3);
    CALL(nota_track_copy_devices);
    assert(nota_device_clipboard_kind(engine) == 4);
    CALL(nota_device_clipboard_kind);
    assert(nota_device_clipboard_count(engine) == 3);
    CALL(nota_device_clipboard_count);
    int32_t skipped = -1;
    assert(nota_track_paste_devices(engine, destination, -1, -1, &skipped) == 1 && skipped == 2);
    assert(nota_track_device_count(engine, destination) == 3);
    CALL(nota_track_paste_devices);
    assert(nota_track_transfer_device(engine, destination, 0, 0, source, -1, 0, &flags) == 0);
    assert(flags == 1 && nota_device_sidechain_source(engine, source, 0) == -1);
    assert(nota_track_device_count(engine, destination) == 2);
    assert(nota_track_transfer_device(engine, source, 0, 0, source, -1, 0, &flags) == -1 && flags == 0);
    const int32_t transfer_from = nota_engine_add_physical_synth_track(engine);
    const int32_t transfer_to = nota_engine_add_empty_instrument_track(engine);
    const int32_t before = nota_engine_track_count(engine);
    assert(transfer_from > 0 && transfer_to > 0);
    assert(nota_track_transfer_device(engine, transfer_from, 2, 0, transfer_to, -1, 0, &flags) == 0);
    assert(flags == 4 && nota_engine_track_count(engine) == before - 1);
    assert(nota_track_instrument_kind(engine, transfer_to) == 2);
    CALL(nota_track_transfer_device);
    nota_engine_destroy(engine);
    return 0;
}
