// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    int track = nota_engine_add_sampler_instrument_track(engine);
    assert(track > 0);
    assert(nota_instrument_param_default(engine, track, 1) == 0.5f);
    assert(nota_plugin_param_set(engine, track, -1, 1, 0.25f) == NOTA_OK);
    assert(nota_plugin_param_get(engine, track, -1, 1) == 0.25f);
    assert(nota_instrument_param_default(engine, track, 1) == 0.5f);
    assert(nota_instrument_param_default(engine, track, -1) == 0.0f);
    puts("call nota_instrument_param_default");

    int source = nota_track_add_midi_effect(engine, track, 6);
    int copy = nota_track_add_midi_effect(engine, track, 6);
    assert(source == 0 && copy == 1);
    int original = nota_midirack_chain_count(engine, track, copy);
    int chain = nota_midirack_add_chain(engine, track, source);
    assert(chain >= 0);
    nota_midirack_set_chain_name(engine, track, source, chain, "source-state");
    int length = nota_midi_effect_get_state(engine, track, source, NULL, 0);
    assert(length >= 12);
    uint8_t *state = malloc((size_t)length);
    assert(state);
    assert(nota_midi_effect_get_state(engine, track, source, state, 4) == length);
    assert(memcmp(state, "NRK1", 4) == 0);
    assert(nota_midi_effect_get_state(engine, track, source, state, length) == length);
    puts("call nota_midi_effect_get_state");

    assert(nota_midi_effect_set_state(engine, track, copy, state, length, 1) == NOTA_OK);
    assert(nota_midirack_chain_count(engine, track, copy) == original + 1);
    assert(strcmp(nota_midirack_chain_name(engine, track, copy, chain), "source-state") == 0);
    assert(nota_midirack_chain_count(engine, track, copy) == original + 1);
    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(nota_midirack_chain_count(engine, track, copy) == original);
    puts("call nota_midi_effect_set_state");

    free(state);
    nota_engine_destroy(engine);
}
