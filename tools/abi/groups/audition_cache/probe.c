/* SPDX-License-Identifier: AGPL-3.0-only */
#include <nota/nota_engine.h>
#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>

#define CALL(symbol) puts("call " #symbol)

static void word(FILE *file, uint32_t value, unsigned bytes) {
    for (unsigned i = 0; i < bytes; ++i) assert(fputc((value >> (i * 8)) & 255, file) != EOF);
}

static void fixture(const char *path) {
    const unsigned frames = 4800;
    FILE *file = fopen(path, "wb");
    assert(file);
    assert(fwrite("RIFF", 1, 4, file) == 4);
    word(file, 36 + frames * 4, 4);
    assert(fwrite("WAVEfmt ", 1, 8, file) == 8);
    word(file, 16, 4);
    word(file, 1, 2);
    word(file, 2, 2);
    word(file, 48000, 4);
    word(file, 192000, 4);
    word(file, 4, 2);
    word(file, 16, 2);
    assert(fwrite("data", 1, 4, file) == 4);
    word(file, frames * 4, 4);
    for (unsigned i = 0; i < frames; ++i) {
        word(file, 8192, 2);
        word(file, 16384, 2);
    }
    assert(fclose(file) == 0);
}

int main(void) {
    fixture("preview-pulse.wav");
    NotaEngine *engine = nota_engine_create();
    NotaEngine *other = nota_engine_create();
    NotaAudition *rig = nota_audition_create(48000);
    assert(engine && other && rig);
    assert(nota_engine_audition_store(engine, rig, "empty") == NOTA_OK);
    assert(nota_engine_audition_cached(engine, "empty") == 0);
    assert(nota_engine_audition_store(engine, NULL, "invalid") == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_preview_cached_at(engine, "missing", 0) == 0);
    assert(nota_audition_set_source_file(rig, "preview-pulse.wav", 0.1));
    assert(nota_audition_render(rig, NULL, 0, 120, 0.2, 0, 0) >= 4800);
    float scope[4097];
    scope[4096] = 8.0f;
    assert(nota_engine_preview_scope(engine, scope, 4097) == 4096);
    for (unsigned i = 0; i < 4096; ++i) assert(scope[i] == 0.0f);
    assert(scope[4096] == 8.0f);
    CALL(nota_engine_preview_scope);

    char key[32];
    for (int i = 0; i < 32; ++i) {
        assert(snprintf(key, sizeof(key), "試聴-%d", i) > 0);
        assert(nota_engine_audition_store(engine, rig, key) == NOTA_OK);
    }
    CALL(nota_engine_audition_store);
    assert(nota_engine_audition_cached(engine, "試聴-0"));
    assert(!nota_engine_audition_cached(other, "試聴-0"));
    CALL(nota_engine_audition_cached);
    assert(nota_engine_preview_cached_at(engine, "試聴-0", 0.01));
    assert(nota_engine_preview_active(engine));
    assert(fabs(nota_engine_preview_position(engine) - 0.01) < 1e-9);
    CALL(nota_engine_preview_cached_at);
    float device[256];
    assert(nota_engine_render_device_block(engine, device, 128) == NOTA_OK);
    assert(nota_engine_preview_scope(engine, scope, 128) == 128);
    assert(scope[127] > 0.01f);
    assert(fabsf(scope[127] - (device[254] + device[255]) * 0.5f) < 1e-6f);
    assert(nota_engine_preview_position(engine) > 0.01);
    assert(nota_engine_audition_store(engine, rig, "new") == NOTA_OK);
    assert(nota_engine_audition_cached(engine, "試聴-0"));
    assert(!nota_engine_audition_cached(engine, "試聴-1"));
    nota_audition_destroy(rig);
    assert(nota_engine_preview_cached_at(engine, "new", -1));
    assert(nota_engine_preview_position(engine) == 0.0);
    assert(nota_engine_stop_preview(engine) == NOTA_OK);
    assert(!nota_engine_preview_active(engine));
    nota_engine_destroy(other);
    nota_engine_destroy(engine);
}
