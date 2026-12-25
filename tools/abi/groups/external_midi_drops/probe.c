// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <stdio.h>

int main(void) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    int track = nota_engine_add_external_midi_track(engine);
    assert(track > 0);
    assert(nota_external_midi_status(engine, track) == 0);
    assert(nota_external_midi_dropped(engine, track) == 0);
    assert(nota_external_midi_dropped(engine, -1) == 0);
    assert(nota_external_midi_dropped(NULL, track) == 0);
    puts("call nota_external_midi_dropped");
    nota_engine_destroy(engine);
}
