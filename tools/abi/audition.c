/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"
#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

_Static_assert(sizeof(NotaAuditionNote) == 24, "ABI size");
_Static_assert(_Alignof(NotaAuditionNote) == 8, "ABI alignment");
_Static_assert(offsetof(NotaAuditionNote, start_beat) == 0, "ABI start");
_Static_assert(offsetof(NotaAuditionNote, length_beats) == 8, "ABI length");
_Static_assert(offsetof(NotaAuditionNote, pitch) == 16, "ABI pitch");
_Static_assert(offsetof(NotaAuditionNote, velocity) == 20, "ABI velocity");

static void peaks(const char *name, NotaAudition *rig, int64_t frames, float low, float high) {
    float values[128];
    const int count = nota_audition_peaks(rig, values, 64);
    assert(count == 64 && frames == 3168);
    assert(fabs(nota_audition_seconds(rig) * 48000.0 - (double)frames) < 1e-6);
    float min = 0.0f, max = 0.0f;
    for (int i = 0; i < count * 2; ++i) {
        min = fminf(min, values[i]); max = fmaxf(max, values[i]);
    }
    assert(fabsf(min - low) < 1e-6f && fabsf(max - high) < 1e-6f);
    printf("%s %lld %.9g %.9g\n", name, (long long)frames, min, max);
}

static void escape_path(const char *path, char *out, size_t capacity) {
    size_t written = 0;
    for (const unsigned char *at = (const unsigned char *)path; *at; ++at) {
        if (*at == ' ' || *at == '%' || *at == '\n' || *at == '\r') {
            assert(written + 3 < capacity);
            assert(snprintf(out + written, capacity - written, "%%%02X", (unsigned int)*at) == 3);
            written += 3;
        } else {
            assert(written + 1 < capacity);
            out[written++] = (char)*at;
        }
    }
    out[written] = 0;
}

int main(int argc, char **argv) {
    assert(argc == 2);
    const char *wav = argv[1];
    assert(nota_audition_seconds(NULL) == 0.0);
    assert(nota_audition_set_instrument(NULL, 0) == 0);
    assert(nota_audition_add_device(NULL, 4) == -1);
    assert(nota_audition_render(NULL, NULL, 0, 120, 1, 1, 0) == -1);
    nota_audition_destroy(NULL);
    NotaAudition *source = nota_audition_create(48000);
    assert(source);
    assert(nota_audition_set_source_file(source, wav, 0.25) == 1);
    assert(nota_audition_render(source, NULL, 1, 120, 0, 1, 0) == -1);
    int64_t frames = nota_audition_render(source, NULL, 0, 120, 0, 0.4, 0);
    peaks("source", source, frames, -0.25f, 0.5f);

    NotaAudition *mix = nota_audition_create(48000);
    assert(mix && nota_audition_add_source_from(mix, source, 0.5) == 1);
    assert(nota_audition_cache_source(mix, "audition-probe-source", 0.6f) == 1);
    NotaAudition *cache = nota_audition_create(48000);
    assert(cache && nota_audition_use_cached_source(cache, "none") == 0);
    assert(nota_audition_use_cached_source(cache, "audition-probe-source") == 1);
    assert(nota_audition_add_device(cache, 4) == 0);
    assert(nota_audition_device_param(cache, 0, "invalid", 0.0f) == 0);
    assert(nota_audition_device_param(cache, 0, "Gain", -3.0f) == 1);
    frames = nota_audition_render(cache, NULL, 0, 120, 0, 0.4, 0);
    peaks("cache-effect", cache, frames, -0.212383732f, 0.424767464f);
    nota_audition_cancel(cache);
    assert(nota_audition_render(cache, NULL, 0, 120, 0, 1, 0) == -1);
    assert(nota_audition_seconds(cache) > 0.0);

    NotaAudition *kit = nota_audition_create(48000);
    assert(kit && nota_audition_use_kit(kit) == 1);
    assert(nota_audition_kit_add_pad(kit, 60, wav, 0.5f, -0.25f, 1) == 0);
    assert(nota_audition_kit_pad_add_device(kit, 0, 4) == 0);
    assert(nota_audition_kit_pad_device_param(kit, 0, 0, "Gain", -3.0f) == 1);
    assert(nota_audition_add_midi_effect(kit, 4) == 0);
    assert(nota_audition_midi_param(kit, 0, "Drive", 1.0f) == 1);
    NotaAuditionNote note = {0, 0.25, 60, 1.0f};
    frames = nota_audition_render(kit, &note, 1, 120, 0.5, 0.4, NOTA_AUDITION_ROLLING);
    peaks("kit-midi-effect", kit, frames, -0.0663699135f, 0.176986441f);

    NotaAudition *instrument = nota_audition_create(48000);
    assert(instrument && nota_audition_set_instrument(instrument, 1) == 1);
    assert(nota_audition_set_sampler_sample(instrument, wav, 60) == 1);
    assert(nota_audition_instrument_param(instrument, "volume", 0.5f) == 1);
    assert(nota_audition_instrument_state(instrument, NULL, 0) == 1);
    frames = nota_audition_render(instrument, &note, 1, 120, 0.5, 0.4, 0);
    peaks("sampler", instrument, frames, -0.0883883461f, 0.176776692f);

    NotaAudition *mosaic = nota_audition_create(48000);
    char escaped[4096];
    char program[4096];
    escape_path(wav, escaped, sizeof(escaped));
    int size = snprintf(program, sizeof(program), "mosaic 1\nfile %s\ngroup\nzone f=0 root=60\n", escaped);
    assert(size > 0 && size < (int)sizeof(program));
    assert(mosaic && nota_audition_set_instrument(mosaic, 17) == 1);
    assert(nota_audition_set_mosaic_program(mosaic, program) == 1);
    frames = nota_audition_render(mosaic, &note, 1, 120, 0.5, 0.4, 0);
    peaks("mosaic", mosaic, frames, -0.139653593f, 0.279307187f);

    nota_audition_destroy(mosaic);
    nota_audition_destroy(instrument);
    nota_audition_destroy(kit);
    nota_audition_destroy(cache);
    nota_audition_destroy(mix);
    nota_audition_destroy(source);
    return 0;
}
