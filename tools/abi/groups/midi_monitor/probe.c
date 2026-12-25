/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"
#include <assert.h>
#include <math.h>
#include <stdio.h>

#define CALL(name) puts("call " #name)

static void route_cc(int variant, float depth, float *pcm) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    int track = nota_engine_add_instrument_track(engine);
    int nested_target = variant == 1 || variant == 2;
    int utility = nota_track_add_builtin_device(engine, track, nested_target ? 5 : 4);
    assert(track > 0 && utility == 0);
    int dest_chain = -1, dest_slot = -1;
    if (nested_target) {
        dest_chain = nota_rackdev_chain_count(engine, track, utility) > 0
            ? 0 : nota_rackdev_add_chain(engine, track, utility, -1);
        assert(dest_chain >= 0);
        dest_slot = nota_rackdev_add_chain_device(engine, track, utility, dest_chain, 4);
        assert(dest_slot == 0);
    }
    if (variant == 2) {
        int rack = nota_track_add_midi_effect(engine, track, 6);
        assert(rack == 0 && nota_midirack_chain_device_add(engine, track, rack, 0, 0) == 0);
        nota_midirack_set_thru(engine, track, rack, 0);
        nota_midirack_chain_device_param_set(engine, track, rack, 0, 0, 109, 127.0f);
        assert(nota_rack_chain_midi_set_cc_dest(engine, track, -1000, 0, 0,
            utility, dest_chain, dest_slot, 7, depth) == 0);
    } else if (variant == 3) {
        assert(nota_track_set_builtin_instrument(engine, track, 3) == NOTA_OK);
        int chain = nota_rack_add_chain(engine, track, 0);
        assert(chain >= 0 && nota_rack_chain_midi_add(engine, track, chain, 0) == 0);
        nota_rack_chain_midi_param_set(engine, track, chain, 0, 109, 127.0f);
        assert(nota_rack_chain_midi_set_cc_dest(engine, track, -1, chain, 0,
            utility, -1, -1, 7, depth) == 0);
    } else {
        int arp = nota_track_add_midi_effect(engine, track, 0);
        assert(arp == 0 && nota_midi_effect_set_param(engine, track, arp, 109, 127.0f) == NOTA_OK);
        nota_midi_effect_set_cc_dest(engine, track, arp, utility, 7);
        nota_midi_effect_set_cc_depth(engine, track, arp, depth);
        if (nested_target)
            assert(nota_midi_effect_set_cc_dest_path(engine, track, arp, dest_chain, dest_slot) == 0);
    }
    assert(nota_engine_set_offline_render(engine, 1, 48000) == NOTA_OK);
    assert(nota_track_note_on(engine, track, 61, 1.0f) == NOTA_OK);
    if (variant == 3)
        assert(nota_engine_render_device_block(engine, pcm, 128) == NOTA_OK);
    assert(nota_engine_render_device_block(engine, pcm, 128) == NOTA_OK);
    nota_engine_destroy(engine);
}

static void leaf_scopes(void) {
    for (int kind = 1; kind <= 5; ++kind) {
        if (kind == 4) continue;
        NotaEngine *engine = nota_engine_create();
        assert(engine);
        int track = nota_engine_add_instrument_track(engine);
        int effect = nota_track_add_midi_effect(engine, track, kind);
        assert(track > 0 && effect == 0);
        if (kind == 2) {
            assert(nota_midi_effect_set_param(engine, track, effect, 1, 9.0f) == NOTA_OK);
            assert(nota_midi_effect_set_param(engine, track, effect, 2, 12.0f) == NOTA_OK);
        } else if (kind == 3) {
            assert(nota_midi_effect_set_param(engine, track, effect, 2, 1.0f) == NOTA_OK);
            assert(nota_midi_effect_set_param(engine, track, effect, 3, 1.0f) == NOTA_OK);
        } else if (kind == 5) {
            assert(nota_midi_effect_set_param(engine, track, effect, 0, 0.0f) == NOTA_OK);
            assert(nota_midi_effect_set_param(engine, track, effect, 4, 0.0f) == NOTA_OK);
        }
        assert(nota_engine_set_offline_render(engine, 1, 48000) == NOTA_OK);
        assert(nota_track_note_on(engine, track, 60, 1.0f) == NOTA_OK);
        float pcm[256], scope[64];
        assert(nota_engine_render_device_block(engine, pcm, 128) == NOTA_OK);
        int count = nota_midi_effect_scope(engine, track, effect, scope, 64);
        if (kind == 1) {
            assert(count == 12 && scope[0] == 60 && scope[1] == 1 && scope[2] == 1 && scope[3] == 4);
            assert(scope[4] == 60 && scope[5] == 64 && scope[6] == 67 && scope[7] == 71);
            assert(nota_midi_effect_scope(engine, track, effect, scope, 6) == 6);
            assert(scope[3] == 1 && scope[4] == 60 && scope[5] == 127);
        } else if (kind == 2) {
            assert(count == 32 && scope[0] == 60 && scope[1] == 72 && scope[3] == 4095);
            assert(scope[7] == 1 && scope[8] == 1 && scope[20] == 1);
        } else if (kind == 3) {
            assert(count == 7 && scope[0] == 60 && scope[3] == 60 && scope[5] == 0 && scope[6] == 1);
            assert(fabsf(scope[4] - 1.0f / 256.0f) < 1e-6f);
        } else {
            assert(count == 21 && scope[4] == 60 && scope[5] == 60);
            assert(scope[10] == 1 && scope[15] == 60 && scope[16] == 60);
        }
        nota_engine_destroy(engine);
    }
}

int main(void) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    int track = nota_engine_add_instrument_track(engine);
    int arp = nota_track_add_midi_effect(engine, track, 0);
    int velocity = nota_track_add_midi_effect(engine, track, 4);
    assert(track > 0 && arp == 0 && velocity == 1);
    assert(nota_midi_effect_set_param(engine, track, velocity, 4, 2.0f) == NOTA_OK);
    assert(nota_midi_effect_set_param(engine, track, velocity, 1, 0.5f) == NOTA_OK);
    assert(nota_engine_set_offline_render(engine, 1, 48000) == NOTA_OK);
    float pcm[256], scope[36];
    assert(nota_midi_effect_last_in(engine, track, velocity) == -1);
    assert(nota_midi_effect_last_out(engine, track, velocity) == -1);
    assert(nota_track_note_on(engine, track, 61, 1.0f) == NOTA_OK);
    assert(nota_engine_render_device_block(engine, pcm, 128) == NOTA_OK);
    assert(nota_midi_effect_last_in(engine, track, velocity) > 0);
    assert(nota_midi_effect_last_out(engine, track, velocity) == 64);
    CALL(nota_midi_effect_last_in);
    CALL(nota_midi_effect_last_out);
    assert(nota_midi_effect_scope(engine, track, velocity, scope, 25) == 25);
    assert(scope[24] == 1.0f && fabsf(scope[23] - 64.0f / 127.0f) < 1e-6f);
    assert(nota_midi_effect_scope(engine, track, arp, scope, 36) == 5);
    assert(scope[0] == 0 && scope[1] == 0 && scope[2] == 1 && scope[3] == 1 && scope[4] == 61);
    CALL(nota_midi_effect_scope);
    for (int i = 0; i < 52; ++i)
        assert(nota_engine_render_device_block(engine, pcm, 128) == NOTA_OK);
    assert(nota_midi_effect_scope(engine, track, arp, scope, 36) == 5 && scope[1] >= 1);
    nota_midi_effect_command(engine, track, arp, 1);
    assert(nota_engine_render_device_block(engine, pcm, 128) == NOTA_OK);
    assert(nota_midi_effect_scope(engine, track, arp, scope, 36) == 5 && scope[1] == 0);
    CALL(nota_midi_effect_command);
    nota_engine_destroy(engine);

    leaf_scopes();
    for (int variant = 0; variant < 4; ++variant) {
        float dry[256], wet[256], peak = 0.0f;
        route_cc(variant, 0.25f, dry);
        route_cc(variant, 0.75f, wet);
        for (int i = 0; i < 256; i += 2) {
            peak = fmaxf(peak, fabsf(dry[i]));
            assert(fabsf(dry[i] + wet[i]) < 2e-6f);
            assert(fabsf(dry[i + 1] - wet[i + 1]) < 2e-6f);
        }
        assert(peak > 1e-4f);
    }
    CALL(nota_midi_effect_set_cc_dest);
    CALL(nota_midi_effect_set_cc_depth);
    return 0;
}
