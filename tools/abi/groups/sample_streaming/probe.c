/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

static void u16(FILE *out, unsigned value) {
    fputc(value & 255, out);
    fputc((value >> 8) & 255, out);
}

static void u32(FILE *out, unsigned value) {
    u16(out, value & 65535);
    u16(out, value >> 16);
}

static void fixture(const char *path) {
    FILE *out = fopen(path, "wb");
    assert(out);
    assert(fwrite("RIFF", 1, 4, out) == 4);
    u32(out, 36 + 65536);
    assert(fwrite("WAVEfmt ", 1, 8, out) == 8);
    u32(out, 16);
    u16(out, 1);
    u16(out, 1);
    u32(out, 48000);
    u32(out, 96000);
    u16(out, 2);
    u16(out, 16);
    assert(fwrite("data", 1, 4, out) == 4);
    u32(out, 65536);
    for (int frame = 0; frame < 32768; ++frame)
        u16(out, 4096 + (frame % 1024));
    assert(fclose(out) == 0);
}

static NotaEngine *load(const char *path, int policy, int64_t *sample) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    assert(nota_engine_set_sample_load_policy(engine, policy) == NOTA_OK);
    assert(nota_engine_set_offline_render(engine, 1, 48000) == NOTA_OK);
    int track = nota_engine_add_audio_track(engine);
    assert(track > 0 && nota_track_add_audio_clip(engine, track, path, 0) == 0);
    NotaAudioClipInfo info = {0};
    assert(nota_track_get_audio_clip_info(engine, track, 0, &info) == 1);
    *sample = info.sample_id;
    assert(nota_transport_play(engine) == NOTA_OK);
    return engine;
}

int main(int argc, char **argv) {
    assert(argc == 2);
    char path[4096];
    int count = snprintf(path, sizeof(path), "%s/range-source.wav", argv[1]);
    assert(count > 0 && (size_t)count < sizeof(path));
    fixture(path);
    int64_t resident_id = 0, disk_id = 0;
    NotaEngine *resident = load(path, NOTA_SAMPLE_LOAD_MEMORY, &resident_id);
    NotaEngine *disk = load(path, NOTA_SAMPLE_LOAD_STREAM, &disk_id);
    assert(!nota_sample_is_streaming(resident, resident_id));
    assert(nota_sample_is_streaming(disk, disk_id));
    assert(nota_engine_set_sample_load_policy(disk, NOTA_SAMPLE_LOAD_MEMORY) == NOTA_OK);
    assert(nota_sample_is_streaming(disk, disk_id));
    puts("call nota_sample_is_streaming");

    float source[517];
    assert(nota_sample_read(disk, disk_id, source, 517) == 32768);
    for (int sample = 0; sample < 517; ++sample)
        assert(source[sample] == (4096 + sample) / 32768.0f);
    float expected[1024], actual[1024];
    for (int block = 0; block < 60; ++block) {
        assert(nota_engine_render_offline(resident, expected, 512) == NOTA_OK);
        assert(nota_engine_render_offline(disk, actual, 512) == NOTA_OK);
        assert(memcmp(expected, actual, sizeof(expected)) == 0);
        assert(actual[128] > 0.0f);
    }
    NotaStreamingStats stats = {0};
    assert(nota_engine_streaming_stats(disk, &stats) == NOTA_OK);
    assert(stats.active_streams == 1 && stats.stream_cache_bytes > 0);
    nota_engine_destroy(disk);
    nota_engine_destroy(resident);
}
