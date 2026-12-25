/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"
#include <assert.h>
#include <stdio.h>

int main(void) {
    assert(nota_engine_tempo_lane_selftest(NULL) == -1);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    assert(nota_transport_set_bpm(engine, 133.0) == NOTA_OK);
    assert(nota_transport_seek(engine, 4.0) == NOTA_OK);
    double beat = nota_transport_position_beats(engine);
    int result = nota_engine_tempo_lane_selftest(engine);
    if (result != 0) fprintf(stderr, "Tempo lane selftest failed at check %d\n", result);
    assert(result == 0);
    assert(nota_transport_position_beats(engine) == beat);
    assert(nota_transport_bpm(engine) == 133.0);
    assert(nota_engine_tempo_automated(engine) == 0);
    puts("call nota_engine_tempo_lane_selftest");
    assert(nota_engine_midi_ctl_selftest(NULL) == -1);
    result = nota_engine_midi_ctl_selftest(engine);
    if (result != 0) fprintf(stderr, "MIDI controller selftest failed at check %d\n", result);
    assert(result == 0);
    assert(nota_transport_position_beats(engine) == beat);
    puts("call nota_engine_midi_ctl_selftest");
    assert(nota_engine_timed_events_selftest(NULL) == 0);
    assert(nota_engine_timed_events_selftest(engine) == 1);
    assert(nota_transport_position_beats(engine) == beat);
    puts("call nota_engine_timed_events_selftest");
    assert(nota_engine_articulation_selftest(NULL) == -1);
    result = nota_engine_articulation_selftest(engine);
    if (result != 0) fprintf(stderr, "Articulation selftest failed at check %d\n", result);
    assert(result == 0);
    assert(nota_transport_position_beats(engine) == beat);
    assert(nota_transport_bpm(engine) == 133.0);
    puts("call nota_engine_articulation_selftest");
    nota_engine_destroy(engine);
    return 0;
}
