/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"
#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdio.h>

#define FIELD(field) printf(" " #field "=%zu", offsetof(NotaStereoMeasure, field))

static void word(FILE *file, unsigned value) {
    fputc(value & 255, file);
    fputc((value >> 8) & 255, file);
}

static void little32(FILE *file, unsigned value) {
    word(file, value & 65535);
    word(file, value >> 16);
}

static void wave(const char *path, unsigned left, unsigned right) {
    FILE *file = fopen(path, "wb");
    assert(file);
    assert(fwrite("RIFF", 1, 4, file) == 4);
    little32(file, 36 + 65536 * 4);
    assert(fwrite("WAVEfmt ", 1, 8, file) == 8);
    little32(file, 16);
    word(file, 1);
    word(file, 2);
    little32(file, 48000);
    little32(file, 192000);
    word(file, 4);
    word(file, 16);
    assert(fwrite("data", 1, 4, file) == 4);
    little32(file, 65536 * 4);
    for (int i = 0; i < 65536; ++i) {
        word(file, left);
        word(file, right);
    }
    assert(fclose(file) == 0);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    char mono_path[4096], anti_path[4096];
    int n = snprintf(mono_path, sizeof(mono_path), "%s/center.wav", argv[1]);
    assert(n > 0 && (size_t)n < sizeof(mono_path));
    n = snprintf(anti_path, sizeof(anti_path), "%s/anti.wav", argv[1]);
    assert(n > 0 && (size_t)n < sizeof(anti_path));
    wave(mono_path, 16384, 16384);
    wave(anti_path, 8192, 57344);

    NotaEngine *engine = nota_engine_create();
    assert(engine);
    assert(nota_engine_set_render_threads(engine, 0) == NOTA_OK);
    assert(nota_engine_render_threads(engine) == 0);
    assert(nota_engine_render_threads_cpu_seconds(engine) == 0);
    puts("call nota_engine_set_render_threads");
    puts("call nota_engine_render_threads");
    puts("call nota_engine_render_threads_cpu_seconds");
    double cpu = 123.0;
    assert(nota_engine_audio_thread_cpu_seconds(engine, &cpu, 0) == 0 && cpu == 123.0);
    assert(nota_engine_audio_thread_cpu_seconds(engine, &cpu, 1) == 1 && isnan(cpu));
    puts("call nota_engine_audio_thread_cpu_seconds");
    assert(nota_engine_set_render_threads(engine, 2) == NOTA_OK);
    assert(nota_engine_render_threads(engine) == 2);
    double workers[] = {-2.0, -2.0, -2.0, -2.0};
    assert(nota_engine_audio_thread_cpu_seconds(engine, workers, 2) == 0);
    assert(workers[0] == -2 && workers[1] == -2 && workers[2] == -2);
    assert(nota_engine_set_offline_render(engine, 1, 48000) == NOTA_OK);
    int mono = nota_engine_add_audio_track(engine);
    int anti = nota_engine_add_audio_track(engine);
    assert(mono > 0 && anti > 0);
    assert(nota_engine_add_group_track(engine) > 0);
    int ret = nota_engine_add_return_track(engine);
    assert(ret > 0);
    assert(nota_track_add_audio_clip(engine, mono, mono_path, 0) == 0);
    assert(nota_track_add_audio_clip(engine, anti, anti_path, 0) == 0);
    NotaStereoMeasure rows[5] = {0};
    rows[4].track_id = -10;
    assert(nota_engine_stereo_measures(engine, NULL, 0) == 4);
    assert(nota_engine_stereo_measures(engine, rows, 1) == 4);
    assert(rows[0].track_id == mono && rows[0].level_db == -200.0f);
    assert(nota_transport_play(engine) == NOTA_OK);
    float output[256];
    for (int block = 0; block < 420; ++block)
        assert(nota_engine_render_offline(engine, output, 128) == NOTA_OK);
    assert(nota_engine_audio_thread_cpu_seconds(engine, workers, 3) == 3);
    assert(isnan(workers[0]) && workers[1] >= 0 && workers[2] >= 0 && workers[3] == -2);
    assert(nota_engine_stereo_measures(engine, rows, 5) == 4);
    assert(rows[0].track_id == mono && rows[1].track_id == anti && rows[2].track_id == ret);
    assert(rows[3].track_id == nota_engine_master_track_id(engine) && rows[4].track_id == -10);
    assert(fabsf(rows[0].level_db - (-9.136731f)) < 0.002f);
    assert(fabsf(rows[0].balance) < 0.01f && rows[0].width < 0.01f && rows[0].correlation > 0.99f);
    assert(rows[1].width == 1.0f && rows[1].correlation < -0.99f);
    assert(rows[2].level_db == -200.0f && rows[3].balance < -0.3f);
#ifdef _WIN32
    // A short render can finish before Windows reports a tick of worker CPU time.
    for (int pass = 0; pass < 16 && nota_engine_render_threads_cpu_seconds(engine) == 0.0; ++pass) {
        assert(nota_transport_seek(engine, 0.0) == NOTA_OK);
        for (int block = 0; block < 420; ++block)
            assert(nota_engine_render_offline(engine, output, 128) == NOTA_OK);
    }
#endif
    assert(nota_engine_render_threads_cpu_seconds(engine) > 0);
    puts("call nota_engine_stereo_measures");
    printf("layout NotaStereoMeasure %zu %zu", sizeof(NotaStereoMeasure), _Alignof(NotaStereoMeasure));
    FIELD(track_id);
    FIELD(level_db);
    FIELD(balance);
    FIELD(width);
    FIELD(correlation);
    putchar('\n');
    assert(nota_engine_can_undo(engine));
    assert(nota_engine_set_master_volume(engine, 0.75f) == NOTA_OK);
    assert(nota_engine_mix_undo_selftest(engine) == 1);
    assert(!nota_engine_can_undo(engine) && !nota_engine_can_redo(engine));
    assert(nota_engine_master_volume(engine) == 0.75f);
    puts("call nota_engine_mix_undo_selftest");
    nota_engine_destroy(engine);
}
