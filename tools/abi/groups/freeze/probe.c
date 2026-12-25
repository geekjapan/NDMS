// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define EMIT(symbol) puts("call " #symbol)

enum { RATE = 48000, FRAMES = 6500 };

static int near(float a, float b) {
    return fabsf(a - b) < 0.00001f;
}

static void render(NotaEngine *engine, double from, float *output, int32_t frames) {
    assert(nota_transport_seek(engine, from) == NOTA_OK);
    assert(nota_transport_play(engine) == NOTA_OK);
    assert(nota_engine_render_offline(engine, output, frames) == NOTA_OK);
    assert(nota_transport_stop(engine) == NOTA_OK);
}

int main(int argc, char **argv) {
    (void)argv;
    assert(argc == 2);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    assert(nota_engine_set_offline_render(engine, 1, RATE) == NOTA_OK);
    assert(nota_transport_set_bpm(engine, 120.0) == NOTA_OK);
    int32_t track = nota_engine_add_audio_track(engine);
    int32_t other = nota_engine_add_audio_track(engine);
    assert(track > 0 && other > 0 && track != other);
    assert(nota_track_set_volume(engine, track, 0.25f) == NOTA_OK);
    assert(nota_track_set_volume(engine, other, 0.25f) == NOTA_OK);
    assert(nota_track_freeze_begin(NULL, track, 0.25) == 0);
    assert(nota_track_bounce_begin(engine, -1, 0.25) == 0);
    assert(nota_track_bounce_range_begin(engine, track, 1.0, 0.5) == 0);

    float input[FRAMES * 2] = {0};
    float output[FRAMES * 2] = {0};
    float captured[FRAMES * 2] = {0};
    input[2 * 2048] = 0.6f;
    input[2 * 2048 + 1] = -0.5f;
    input[2 * 5000 + 1] = 0.7f;
    assert(nota_track_paste_audio_frames(engine, track, NULL, FRAMES, 0.0, "") == -1);
    assert(nota_track_paste_audio_frames(engine, track, input, FRAMES, 0.0, "合成") == 0);
    render(engine, 0.0, output, FRAMES);
    assert(output[2 * 2048] > 0.05f && output[2 * 2048] < 0.18f);
    const float original = output[2 * 2048];
    const float retained = output[2 * 5000 + 1];

    assert(nota_track_bounce_begin(engine, track, 0.25) == 6000);
    render(engine, 0.0, output, 2000);
    assert(nota_track_freeze_take(engine, captured, 100) == 100);
    EMIT(nota_track_bounce_begin);
    assert(nota_track_bounce_range_begin(engine, track, 0.05, 0.25) == 4800);
    render(engine, 0.05, output, 4800);
    assert(nota_track_freeze_take(engine, captured, FRAMES) == 4800);
    assert(near(captured[2 * (2048 - 1200)], 0.6f));
    assert(near(captured[2 * (2048 - 1200) + 1], -0.5f));
    assert(nota_track_freeze_take(engine, captured, FRAMES) == 0);
    assert(nota_track_is_frozen(engine, track) == 0);
    EMIT(nota_track_bounce_range_begin);
    EMIT(nota_track_freeze_take);

    assert(nota_track_freeze_begin(engine, track, 0.25) == 102000);
    nota_track_freeze_cancel(engine);
    render(engine, 0.0, output, FRAMES);
    assert(nota_track_freeze_take(engine, captured, FRAMES) == 0);
    EMIT(nota_track_freeze_cancel);

    assert(nota_track_freeze_begin(engine, track, 0.25) == 102000);
    assert(nota_track_is_frozen(engine, track) == 0);
    render(engine, 0.0, output, FRAMES);
    nota_track_freeze_end(engine, track);
    assert(nota_track_is_frozen(engine, track) == 1);
    render(engine, 0.0, output, FRAMES);
    assert(near(output[2 * 2048], original));
    EMIT(nota_track_freeze_begin);
    EMIT(nota_track_freeze_end);
    EMIT(nota_track_is_frozen);

    int32_t size = nota_track_freeze_get_state(engine, track, NULL, 0);
    assert(size >= 16 + 102000 * 8);
    uint8_t *data = malloc((size_t)size);
    assert(data);
    uint8_t short_out[2] = {37, 37};
    assert(nota_track_freeze_get_state(engine, track, short_out, 2) == size);
    assert(short_out[0] == 37 && short_out[1] == 37);
    assert(nota_track_freeze_get_state(engine, track, data, size) == size);
    double spb;
    int64_t frames;
    memcpy(&spb, data, 8);
    memcpy(&frames, data + 8, 8);
    assert(spb == 24000.0 && frames == 102000);
    EMIT(nota_track_freeze_get_state);

    nota_track_unfreeze(engine, track);
    assert(nota_track_is_frozen(engine, track) == 0);
    assert(nota_track_freeze_get_state(engine, track, NULL, 0) == 0);
    EMIT(nota_track_unfreeze);

    float replacement[480 * 2] = {0};
    replacement[2 * 248] = -0.4f;
    assert(nota_track_paste_audio_frames(engine, track, replacement, 480, 0.075, NULL) == 2);
    render(engine, 0.0, output, FRAMES);
    assert(output[2 * 2048] < -0.02f);
    assert(near(output[2 * 5000 + 1], retained));
    EMIT(nota_track_paste_audio_frames);

    nota_track_freeze_set_state(engine, track, data, 16);
    assert(nota_track_is_frozen(engine, track) == 0);
    nota_track_freeze_set_state(engine, track, data, size);
    nota_track_freeze_set_state(engine, other, data, size);
    assert(nota_track_is_frozen(engine, track) == 1 && nota_track_is_frozen(engine, other) == 1);
    render(engine, 0.0, output, FRAMES);
    assert(near(output[2 * 2048], original * 2.0f));
    nota_track_unfreeze(engine, other);
    render(engine, 0.0, output, FRAMES);
    assert(near(output[2 * 2048], original));
    assert(near(output[2 * 5000 + 1], retained));
    EMIT(nota_track_freeze_set_state);

    free(data);
    nota_engine_destroy(engine);
    return 0;
}
