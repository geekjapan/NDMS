// SPDX-License-Identifier: AGPL-3.0-only

#define _POSIX_C_SOURCE 200809L
#include "../../probe_paths.h"
#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

#include "nota/nota_engine.h"

#define CHECK(expr) assert((expr) == NOTA_OK)
#define CALL(name) puts("call " #name)

static void write16(FILE *file, uint16_t value) {
    assert(fputc(value & 255, file) != EOF);
    assert(fputc(value >> 8, file) != EOF);
}

static void write32(FILE *file, uint32_t value) {
    write16(file, value & 65535);
    write16(file, value >> 16);
}

static void write_silent_wave(const char *path) {
    const uint32_t samples = 48000;
    FILE *file = probe_fopen(path, "wb");
    assert(file != NULL);
    assert(fwrite("RIFF", 1, 4, file) == 4);
    write32(file, 36 + samples * 2);
    assert(fwrite("WAVEfmt ", 1, 8, file) == 8);
    write32(file, 16);
    write16(file, 1);
    write16(file, 1);
    write32(file, 48000);
    write32(file, 96000);
    write16(file, 2);
    write16(file, 16);
    assert(fwrite("data", 1, 4, file) == 4);
    write32(file, samples * 2);
    const char zero[480] = {0};
    for (unsigned i = 0; i < 200; ++i) {
        assert(fwrite(zero, 1, sizeof zero, file) == sizeof zero);
    }
    assert(fclose(file) == 0);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    char path[4096];
    int length = snprintf(path, sizeof path, "%s/%s", argv[1], "無音プレビュー.wav");
    assert(length > 0 && (size_t)length < sizeof path);
    write_silent_wave(path);
    NotaEngine *engine = nota_engine_create();
    assert(engine != NULL);
    assert(nota_engine_is_running(engine) == 0);
    assert(nota_engine_sample_rate(engine) == 0.0);
    assert(nota_engine_cpu_load(engine) == 0.0f);
    assert(nota_engine_is_running(NULL) == 0);
    assert(nota_engine_sample_rate(NULL) == 0.0);
    assert(nota_engine_cpu_load(NULL) == 0.0f);
    assert(nota_engine_start(NULL) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_stop(NULL) == NOTA_ERR_INVALID_ARG);

    assert(nota_engine_set_frequency(engine, 0.0f) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_set_frequency(engine, NAN) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_set_frequency(engine, 20001.0f) == NOTA_ERR_INVALID_ARG);
    CHECK(nota_engine_set_frequency(engine, 880.0f));
    CALL(nota_engine_set_frequency);
    CHECK(nota_engine_set_test_tone(engine, 0));
    assert(nota_engine_set_test_tone(NULL, 1) == NOTA_ERR_INVALID_ARG);
    CALL(nota_engine_set_test_tone);

    assert(nota_engine_preview_file(engine, NULL) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_preview_file(engine, "/not-an-ndms-probe-file") == NOTA_ERR_UNKNOWN);
    CHECK(nota_engine_preview_file(engine, path));
    assert(nota_engine_preview_active(engine) == 1);
    assert(nota_engine_preview_position(engine) == 0.0);
    CALL(nota_engine_preview_file);
    CHECK(nota_engine_preview_file_at(engine, path, 0.25));
    assert(nota_engine_preview_position(engine) == 0.25);
    CHECK(nota_engine_set_preview_loop(engine, 1));
    CHECK(nota_engine_set_preview_gain(engine, 0.5f));
    assert(nota_engine_set_preview_gain(engine, NAN) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_set_preview_loop(NULL, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_set_preview_gain(NULL, 1.0f) == NOTA_ERR_INVALID_ARG);
    CALL(nota_engine_set_preview_gain);
    CALL(nota_engine_set_preview_loop);

    const int32_t before = nota_engine_xrun_count(engine);
    assert(nota_engine_xrun_selftest(engine) == 1);
    assert(nota_engine_xrun_count(engine) == before + 1);
    assert(nota_engine_xrun_count(NULL) == 0);
    assert(nota_engine_xrun_selftest(NULL) == 0);
    CALL(nota_engine_xrun_count);
    CALL(nota_engine_xrun_selftest);

    assert(nota_engine_graph_retire_selftest(engine) == 1);
    assert(nota_engine_graph_retire_selftest(NULL) == 0);
    CALL(nota_engine_graph_retire_selftest);

    assert(nota_engine_preview_selftest(engine) == 1);
    assert(nota_engine_preview_selftest(NULL) == 0);
    assert(nota_engine_preview_position(engine) == 0.25);
    CALL(nota_engine_preview_selftest);

    CHECK(nota_engine_start(engine)); // Empty project and a zero-valued file only.
    CHECK(nota_engine_start(engine));
    assert(nota_engine_is_running(engine) == 1);
    assert(nota_engine_sample_rate(engine) > 0.0);
    const struct timespec tick = {0, 5000000};
    for (unsigned i = 0; i < 200 && nota_engine_preview_position(engine) <= 0.25; ++i) {
        nanosleep(&tick, NULL);
    }
    assert(nota_engine_preview_active(engine) == 1);
    assert(nota_engine_preview_position(engine) > 0.25);
    assert(nota_engine_preview_position(engine) <= 1.0);
    const float cpu = nota_engine_cpu_load(engine);
    assert(isfinite(cpu) && cpu > 0.0f && cpu <= 1.0f);
    CALL(nota_engine_cpu_load);
    CALL(nota_engine_preview_file_at);
    CALL(nota_engine_preview_active);
    CALL(nota_engine_preview_position);
    CALL(nota_engine_start);

    CHECK(nota_engine_stop_preview(engine));
    assert(nota_engine_preview_active(engine) == 0);
    assert(nota_engine_stop_preview(NULL) == NOTA_ERR_INVALID_ARG);
    CALL(nota_engine_stop_preview);
    CHECK(nota_engine_stop(engine));
    CHECK(nota_engine_stop(engine));
    assert(nota_engine_is_running(engine) == 0);
    assert(nota_engine_sample_rate(engine) == 0.0);
    assert(nota_engine_cpu_load(engine) == 0.0f);
    CALL(nota_engine_is_running);
    CALL(nota_engine_sample_rate);
    CALL(nota_engine_stop);
    nota_engine_destroy(engine);
    return 0;
}
