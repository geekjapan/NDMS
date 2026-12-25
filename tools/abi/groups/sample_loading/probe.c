/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"
#include <assert.h>
#include <stddef.h>
#include <stdio.h>

#define VERIFIED(name) puts("call " #name)
#define FIELD(field) printf(" " #field "=%zu", offsetof(NotaStreamingStats, field))

static void wave(const char *path) {
    const unsigned char header[] = {
        'R','I','F','F', 36,2,0,0, 'W','A','V','E', 'f','m','t',' ',
        16,0,0,0, 1,0, 1,0, 128,187,0,0, 0,119,1,0, 2,0, 16,0,
        'd','a','t','a', 0,2,0,0
    };
    const unsigned char samples[512] = {0};
    FILE *out = fopen(path, "wb");
    assert(out);
    assert(fwrite(header, 1, sizeof(header), out) == sizeof(header));
    assert(fwrite(samples, 1, sizeof(samples), out) == sizeof(samples));
    assert(fclose(out) == 0);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    char path[4096];
    const int count = snprintf(path, sizeof(path), "%s/pcm.wav", argv[1]);
    assert(count > 0 && (size_t)count < sizeof(path));
    wave(path);

    NotaEngine *engine = nota_engine_create();
    assert(engine);
    assert(nota_engine_sample_load_policy(engine) == NOTA_SAMPLE_LOAD_AUTO);
    assert(nota_engine_stream_threshold_bytes(engine) == 16 * 1024 * 1024);
    assert(nota_engine_set_stream_threshold_bytes(engine, -1) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_set_stream_threshold_bytes(engine, 64) == NOTA_OK);
    assert(nota_engine_stream_threshold_bytes(engine) == 64);
    VERIFIED(nota_engine_set_stream_threshold_bytes);
    VERIFIED(nota_engine_stream_threshold_bytes);
    assert(nota_engine_set_sample_load_policy(engine, 99) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_set_sample_load_policy(engine, NOTA_SAMPLE_LOAD_MEMORY) == NOTA_OK);
    assert(nota_engine_sample_load_policy(engine) == NOTA_SAMPLE_LOAD_MEMORY);
    VERIFIED(nota_engine_set_sample_load_policy);
    VERIFIED(nota_engine_sample_load_policy);

    int track = nota_engine_add_audio_track(engine);
    assert(track > 0 && nota_track_add_audio_clip(engine, track, path, 0) == 0);
    NotaStreamingStats stats = {0};
    assert(nota_engine_streaming_stats(engine, NULL) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_streaming_stats(engine, &stats) == NOTA_OK);
    assert(stats.active_streams == 0 && stats.stream_threshold_bytes == 64);
    assert(stats.stream_cache_bytes == 0 && stats.resident_sample_bytes >= 1024);
    assert(stats.pages_faulted == 0 && stats.pages_served_async == 0
        && stats.pages_served_sync == 0 && stats.rt_underruns == 0);
    nota_engine_reset(engine);
    assert(nota_engine_streaming_stats(engine, &stats) == NOTA_OK);
    assert(stats.resident_sample_bytes == 0 && stats.stream_threshold_bytes == 64);
    VERIFIED(nota_engine_streaming_stats);

    printf("layout NotaStreamingStats %zu %zu", sizeof(NotaStreamingStats), _Alignof(NotaStreamingStats));
    FIELD(active_streams);
    FIELD(stream_threshold_bytes);
    FIELD(stream_cache_bytes);
    FIELD(resident_sample_bytes);
    FIELD(pages_faulted);
    FIELD(pages_served_async);
    FIELD(pages_served_sync);
    FIELD(rt_underruns);
    putchar('\n');
    nota_engine_destroy(engine);
}
