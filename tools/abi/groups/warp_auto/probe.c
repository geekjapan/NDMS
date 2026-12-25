/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"
#include <assert.h>
#include <math.h>
#include <stdio.h>

static void word(FILE *file, unsigned value) {
    fputc(value & 255, file);
    fputc((value >> 8) & 255, file);
}

static void little32(FILE *file, unsigned value) {
    word(file, value & 65535);
    word(file, value >> 16);
}

static void fixture(const char *path) {
    FILE *file = fopen(path, "wb");
    assert(file);
    assert(fwrite("RIFF", 1, 4, file) == 4);
    little32(file, 36 + 64000);
    assert(fwrite("WAVEfmt ", 1, 8, file) == 8);
    little32(file, 16);
    word(file, 1);
    word(file, 1);
    little32(file, 8000);
    little32(file, 16000);
    word(file, 2);
    word(file, 16);
    assert(fwrite("data", 1, 4, file) == 4);
    little32(file, 64000);
    for (int frame = 0; frame < 32000; ++frame)
        word(file, (frame + 3200) % 4000 < 40 ? 24000 : 0);
    assert(fclose(file) == 0);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    char path[4096];
    int count = snprintf(path, sizeof(path), "%s/tempo-pulses.wav", argv[1]);
    assert(count > 0 && (size_t)count < sizeof(path));
    fixture(path);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    int track = nota_engine_add_audio_track(engine);
    assert(track > 0 && nota_track_add_audio_clip(engine, track, path, 0) == 0);
    assert(nota_clip_auto_warp(engine, track, 9) == 0);
    assert(nota_clip_beat_warp(engine, -1, 0) == 0);
    double source[258], beats[258];
    assert(fabs(nota_clip_auto_warp(engine, track, 0) - 120) <= 0.5);
    assert(nota_clip_get_warp_markers(engine, track, 0, source, beats, 258) == 2);
    assert(source[0] == 0 && source[1] == 32000 && beats[0] == 0 && beats[1] == 8);
    puts("call nota_clip_auto_warp");
    assert(fabs(nota_clip_beat_warp(engine, track, 0) - 120) <= 0.5);
    count = nota_clip_get_warp_markers(engine, track, 0, source, beats, 258);
    assert(count > 2 && source[0] == 0 && source[count - 1] == 32000 && beats[count - 1] == 8);
    for (int marker = 1; marker < count; ++marker) {
        assert(source[marker] > source[marker - 1] && beats[marker] > beats[marker - 1]);
        assert(beats[marker] * 4 == round(beats[marker] * 4));
    }
    puts("call nota_clip_beat_warp");
    nota_engine_destroy(engine);
}
