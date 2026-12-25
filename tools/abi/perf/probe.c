// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <time.h>

enum { QUERIES = 10000, FRAMES = 8192, BLOCK = 128, RATE = 48000 };

static uint64_t now(void) {
    return clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
}

static uint64_t query(NotaEngine *engine, int track) {
    int matches = 0;
    const uint64_t start = now();
    for (int i = 0; i < QUERIES; ++i) {
        NotaTrackInfo info;
        matches += nota_engine_get_track_info(engine, 0, &info) == 1
            && info.id == track && info.type == 0 && info.clip_count == 1
            && info.volume == 0.5f && info.pan == 0;
    }
    const uint64_t elapsed = now() - start;
    assert(matches == QUERIES);
    return elapsed;
}

static uint64_t render(NotaEngine *engine, float *pcm, int cold) {
    const uint64_t start = now();
    if (cold)
        assert(nota_engine_set_offline_render(engine, 1, RATE) == NOTA_OK);
    assert(nota_transport_seek(engine, 0) == NOTA_OK);
    if (cold)
        assert(nota_transport_play(engine) == NOTA_OK);
    for (int frame = 0; frame < FRAMES; frame += BLOCK) {
        assert(nota_engine_render_offline(engine, pcm + frame * 2, BLOCK) == NOTA_OK);
    }
    const uint64_t elapsed = now() - start;
    assert(nota_engine_is_running(engine) == 0);
    assert(nota_engine_render_threads(engine) == 0 && nota_transport_is_playing(engine) == 1);
    assert(fabs(nota_transport_position_beats(engine) - 2.0 * FRAMES / RATE) < 1e-7);
    return elapsed;
}

static void write_pcm(const char *name, const float *pcm) {
    FILE *stream = fopen(name, "wbx");
    assert(stream);
    assert(fwrite(pcm, sizeof(*pcm), FRAMES * 2, stream) == FRAMES * 2);
    assert(fclose(stream) == 0);
}

int main(int argc, char **argv) {
    assert(argc == 5);
    assert(nota_set_data_dir(argv[2]) == NOTA_OK);
    NotaEngine *engine = nota_engine_create();
    assert(engine && nota_engine_is_running(engine) == 0);
    assert(nota_engine_set_render_threads(engine, 0) == NOTA_OK);
    assert(nota_engine_render_threads(engine) == 0);
    assert(nota_transport_set_bpm(engine, 120) == NOTA_OK);
    const int track = nota_engine_add_audio_track(engine);
    assert(track > 0 && nota_engine_track_count(engine) == 1);
    assert(nota_track_set_volume(engine, track, 0.5f) == NOTA_OK);
    assert(nota_track_set_pan(engine, track, 0) == NOTA_OK);
    assert(nota_track_add_audio_clip(engine, track, argv[1], 0) == 0);

    float cold[FRAMES * 2] = {0};
    float warm[FRAMES * 2] = {0};
    const uint64_t query_cold = query(engine, track);
    const uint64_t query_warm = query(engine, track);
    const uint64_t render_cold = render(engine, cold, 1);
    const uint64_t render_warm = render(engine, warm, 0);
    assert(nota_transport_stop(engine) == NOTA_OK);
    // The original applies its queued stop on the next block.
    float stopped[BLOCK * 2];
    assert(nota_engine_render_offline(engine, stopped, BLOCK) == NOTA_OK);
    assert(nota_transport_is_playing(engine) == 0);
    nota_engine_destroy(engine);

    write_pcm(argv[3], cold);
    write_pcm(argv[4], warm);
    printf("{\"mode\":\"offline_serial\",\"threads\":0,\"rate\":48000,"
           "\"block\":128,\"frames\":8192,\"channels\":2,\"query_count\":10000,"
           "\"query_cold_ns\":%llu,\"query_warm_ns\":%llu,"
           "\"render_cold_ns\":%llu,\"render_warm_ns\":%llu}\n",
           (unsigned long long)query_cold, (unsigned long long)query_warm,
           (unsigned long long)render_cold, (unsigned long long)render_warm);
}
