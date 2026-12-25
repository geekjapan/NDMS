/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stdio.h>

static void render(NotaEngine *engine, int blocks) {
    float pcm[512];
    for (int i = 0; i < blocks; ++i)
        assert(nota_engine_render_device_block(engine, pcm, 256) == NOTA_OK);
    float peak = 0.0f;
    for (int i = 0; i < 512; ++i) peak = fmaxf(peak, fabsf(pcm[i]));
    assert(peak > 1e-5f);
}

static void check_cpu(NotaEngine *engine, int track, int timed) {
    float scope[32];
    assert(nota_device_scope(engine, track, 0, scope, 32) == 14);
    assert(isfinite(scope[11]));
    assert(timed ? scope[11] > 0.0f : scope[11] == 0.0f);
    assert(nota_device_scope(engine, track, 1, scope, 32) == 32);
    assert(isfinite(scope[20]));
    assert(timed ? scope[20] > 0.0f : scope[20] == 0.0f);
}

int main(void) {
    NotaEngine *engine = nota_engine_create();
    NotaEngine *other = nota_engine_create();
    assert(engine && other);
    assert(nota_engine_device_telemetry(NULL) == 0);
    assert(nota_engine_device_telemetry(engine) == 0);
    assert(nota_engine_set_device_telemetry(NULL, 0) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_set_device_telemetry(engine, -1) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_set_device_telemetry(engine, 3) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_device_telemetry(engine) == 0);

    int track = nota_engine_add_instrument_track(engine);
    assert(track > 0);
    assert(nota_track_add_builtin_device(engine, track, 1) == 0);
    assert(nota_track_add_builtin_device(engine, track, 9) == 1);
    assert(nota_engine_set_offline_render(engine, 1, 48000) == NOTA_OK);
    assert(nota_track_note_on(engine, track, 60, 1.0f) == NOTA_OK);
    render(engine, 8);
    check_cpu(engine, track, 0);
    render(engine, 8);
    check_cpu(engine, track, 1);
    render(engine, 575);
    check_cpu(engine, track, 0);

    assert(nota_engine_set_device_telemetry(engine, 1) == NOTA_OK);
    assert(nota_engine_device_telemetry(engine) == 1);
    assert(nota_engine_device_telemetry(other) == 0);
    render(engine, 8);
    check_cpu(engine, track, 0);
    assert(nota_engine_set_device_telemetry(engine, 2) == NOTA_OK);
    render(engine, 8);
    check_cpu(engine, track, 1);
    assert(nota_engine_set_device_telemetry(engine, 1) == NOTA_OK);
    assert(nota_engine_set_device_telemetry(engine, 2) == NOTA_OK);
    check_cpu(engine, track, 0);
    render(engine, 8);
    check_cpu(engine, track, 1);
    assert(nota_engine_set_device_telemetry(engine, 99) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_device_telemetry(engine) == 2);
    assert(nota_engine_set_device_telemetry(engine, 0) == NOTA_OK);
    assert(nota_engine_device_telemetry(engine) == 0);

    assert(nota_engine_set_device_telemetry(other, 2) == NOTA_OK);
    int next = nota_engine_add_instrument_track(other);
    assert(next > 0);
    assert(nota_track_add_builtin_device(other, next, 1) == 0);
    assert(nota_track_add_builtin_device(other, next, 9) == 1);
    int rack = nota_track_add_builtin_device(other, next, 5);
    assert(rack == 2);
    assert(nota_rackdev_chain_count(other, next, rack) > 0);
    assert(nota_rackdev_add_chain_device(other, next, rack, 0, 1) == 0);
    assert(nota_engine_set_offline_render(other, 1, 48000) == NOTA_OK);
    assert(nota_track_note_on(other, next, 61, 1.0f) == NOTA_OK);
    render(other, 8);
    check_cpu(other, next, 1);
    float nested[32];
    assert(nota_rackdev_chain_device_scope(other, next, rack, 0, 0, nested, 32) == 14);
    assert(isfinite(nested[11]) && nested[11] > 0.0f);
    assert(nota_engine_set_device_telemetry(other, 1) == NOTA_OK);
    assert(nota_rackdev_chain_device_scope(other, next, rack, 0, 0, nested, 32) == 14);
    assert(nested[11] == 0.0f);
    assert(nota_engine_device_telemetry(engine) == 0);
    puts("call nota_engine_set_device_telemetry");
    puts("call nota_engine_device_telemetry");
    nota_engine_destroy(other);
    nota_engine_destroy(engine);
    return 0;
}
