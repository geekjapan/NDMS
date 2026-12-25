/* SPDX-License-Identifier: AGPL-3.0-only */
#define _POSIX_C_SOURCE 200809L

#include <nota/nota_engine.h>
#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <time.h>

#define CALL(symbol) puts("call " #symbol)

static void word(FILE *file, uint32_t value, unsigned bytes) {
    for (unsigned i = 0; i < bytes; ++i) assert(fputc((value >> (i * 8)) & 255, file) != EOF);
}

static void fixture(const char *path) {
    const unsigned bytes = 96000 * 4;
    FILE *file = fopen(path, "wb");
    assert(file);
    assert(fwrite("RIFF", 1, 4, file) == 4);
    word(file, 36 + bytes, 4);
    assert(fwrite("WAVEfmt ", 1, 8, file) == 8);
    word(file, 16, 4);
    word(file, 1, 2);
    word(file, 2, 2);
    word(file, 48000, 4);
    word(file, 192000, 4);
    word(file, 4, 2);
    word(file, 16, 2);
    assert(fwrite("data", 1, 4, file) == 4);
    word(file, bytes, 4);
    for (unsigned frame = 0; frame < 96000; ++frame) {
        const unsigned impulse = frame == 4000 ? 16384 : frame == 10000 ? 8192 : 0;
        word(file, impulse, 2);
        word(file, impulse, 2);
    }
    assert(fclose(file) == 0);
}

static float listen(NotaEngine *engine, int frame) {
    float stereo[256], peak = 0;
    assert(nota_transport_seek(engine, 0) == NOTA_OK);
    assert(nota_transport_play(engine) == NOTA_OK);
    for (unsigned block = 0; block < 64; ++block) {
        assert(nota_engine_render_offline(engine, stereo, 128) == NOTA_OK);
        for (unsigned sample = 0; sample < 256; ++sample) {
            assert(isfinite(stereo[sample]));
            if (frame < 0 || 128 * (int)block + (int)sample / 2 == frame)
                peak = fmaxf(peak, fabsf(stereo[sample]));
        }
    }
    assert(nota_transport_stop(engine) == NOTA_OK);
    return peak;
}

int main(void) {
    fixture("deferred-impulses.wav");
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    assert(nota_engine_set_offline_render(engine, 1, 48000) == NOTA_OK);
    assert(nota_transport_set_bpm(engine, 120) == NOTA_OK);
    const int32_t track = nota_engine_add_audio_track(engine);
    assert(track > 0);
    assert(nota_track_add_audio_clip_ex(engine, track, "deferred-impulses.wav", 0, 0, 96000, 1) == 0);
    assert(nota_engine_warp_build_remaining(engine) == 0);
    nota_engine_set_defer_warp_build(engine, 1);
    CALL(nota_engine_set_defer_warp_build);
    const double source[] = {0, 96000};
    const double beats[] = {0, 4};
    assert(nota_clip_set_warp_markers(engine, track, 0, source, beats, 2) == NOTA_OK);
    assert(nota_clip_set_warp(engine, track, 0, 1, 5) == NOTA_OK);
    assert(nota_engine_warp_build_remaining(engine) == 96000);
    CALL(nota_engine_warp_build_remaining);
    assert(listen(engine, -1) == 0.0f);
    assert(nota_engine_warp_build_step(engine, 1) == 96000 - 16384);
    assert(nota_engine_warp_build_remaining(engine) == 96000 - 16384);
    assert(nota_engine_warp_build_step(engine, 20000) == 96000 - 16384 - 20000);
    assert(listen(engine, -1) == 0.0f);
    assert(nota_engine_warp_build_step(engine, 96000) == 0);
    CALL(nota_engine_warp_build_step);
    const float before = listen(engine, 4000);
    assert(before > 0.30f);
    const double edited_source[] = {0, 4000, 96000};
    const double edited_beats[] = {0, 0.25, 4};
    assert(nota_clip_set_warp_markers(engine, track, 0, edited_source, edited_beats, 3) == NOTA_OK);
    nota_engine_set_defer_warp_build(engine, 0);
    assert(nota_engine_warp_build_remaining(engine) == 96000);
    assert(listen(engine, 4000) == before);
    int64_t pending = nota_engine_warp_build_poll(engine);
    assert(pending > 0 && pending <= 96000);
    const struct timespec delay = {0, 1000000};
    for (unsigned attempt = 0; pending > 0 && attempt < 5000; ++attempt) {
        nanosleep(&delay, NULL);
        pending = nota_engine_warp_build_poll(engine);
    }
    assert(pending == 0 && nota_engine_warp_build_remaining(engine) == 0);
    CALL(nota_engine_warp_build_poll);
    assert(listen(engine, 4000) == 0.0f);
    assert(fabsf(listen(engine, 6000) - before) < 1e-6f);
    nota_engine_destroy(engine);
}
