/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define CALL(symbol) puts("call " #symbol)

static void u32(FILE *file, uint32_t value) {
    for (int i = 0; i < 4; ++i) fputc((value >> (8 * i)) & 255, file);
}

static void pcm_file(const char *path, int impulse) {
    FILE *file = fopen(path, "wb");
    assert(file);
    const int frames = impulse ? 1024 : 8192;
    assert(fwrite("RIFF", 1, 4, file) == 4);
    u32(file, 36 + 2 * frames);
    assert(fwrite("WAVEfmt ", 1, 8, file) == 8);
    u32(file, 16);
    u32(file, 1 | (1 << 16));
    u32(file, 48000);
    u32(file, 96000);
    u32(file, 2 | (16 << 16));
    assert(fwrite("data", 1, 4, file) == 4);
    u32(file, 2 * frames);
    for (int i = 0; i < frames; ++i) {
        const int pcm = impulse ? (i == 32 ? 24000 : i == 383 ? -12000 : 0)
            : (int)(27000.0 * sin(6.283185307179586 * 997.0 * i / 48000.0));
        fputc(pcm & 255, file);
        fputc(((uint32_t)pcm >> 8) & 255, file);
    }
    assert(fclose(file) == 0);
}

static void fusion_switches(const char *signal) {
    enum { FRAMES = 7168 };
    float dry[2 * FRAMES], pcm[2 * FRAMES];
    for (int path = 0; path < 3; ++path) {
        NotaEngine *engine = nota_engine_create();
        assert(engine);
        int track = nota_engine_add_audio_track(engine);
        assert(track > 0 && nota_track_add_audio_clip(engine, track, signal, 0.0) == 0);
        int strip = path == 2 ? nota_engine_master_track_id(engine) : track;
        if (path) {
            assert(nota_track_add_builtin_device(engine, strip, 29) == 0);
            const float initial[] = {0.5f, 0.5f, 0.5f, 0.0f, 4.0f / 14.0f, 0.0f};
            for (int i = 0; i < 6; ++i)
                assert(nota_device_set_param(engine, strip, 0, i, initial[i]) == NOTA_OK);
            assert(nota_device_param_flags(engine, strip, 0, 4) & NOTA_PARAM_CONFIG);
            assert(nota_device_param_flags(engine, strip, 0, 5) & NOTA_PARAM_CONFIG);
        }
        assert(nota_transport_play(engine) == NOTA_OK);
        if (!path) {
            assert(nota_engine_render_offline_at(engine, dry, FRAMES, 48000) == NOTA_OK);
        } else {
            assert(nota_engine_render_offline_at(engine, pcm, 1024, 48000) == NOTA_OK);
            assert(nota_device_set_param(engine, strip, 0, 4, 3.0f / 14.0f) == NOTA_OK);
            assert(nota_engine_render_offline_at(engine, pcm + 2 * 1024, 3072, 48000) == NOTA_OK);
            assert(nota_device_set_param(engine, strip, 0, 5, 1.0f) == NOTA_OK);
            assert(nota_engine_render_offline_at(engine, pcm + 2 * 4096, 3072, 48000) == NOTA_OK);
            for (int ch = 0; ch < 2; ++ch) {
                assert(fabsf(dry[2 * 1049 + ch]) > 0.01f);
                assert(fabsf(pcm[2 * 1075 + ch] - dry[2 * 1049 + ch]) < 1e-6f);
                assert(fabsf(pcm[2 * 5121 + ch] - dry[2 * 4352 + ch]) < 1e-6f);
            }
            for (int i = 2 * 6200; i < 2 * FRAMES; ++i)
                assert(fabsf(pcm[i] - dry[i - 2 * 1024]) < 1e-6f);
        }
        nota_engine_destroy(engine);
    }
}

int main(int argc, char **argv) {
    assert(argc == 2);
    char signal[512], ir[512], receipt[512];
    assert(snprintf(signal, sizeof signal, "%s/test-signal.wav", argv[1]) < (int)sizeof signal);
    assert(snprintf(ir, sizeof ir, "%s/test-ir.wav", argv[1]) < (int)sizeof ir);
    assert(snprintf(receipt, sizeof receipt, "%s/telemetry.f32le", argv[1]) < (int)sizeof receipt);
    FILE *measurements = fopen(receipt, "wb");
    assert(measurements);
    pcm_file(signal, 0);
    pcm_file(ir, 1);
    fusion_switches(signal);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    int track = nota_engine_add_audio_track(engine);
    assert(track > 0 && nota_track_add_audio_clip(engine, track, signal, 0.0) == 0);
    int compressor = nota_track_add_builtin_device(engine, track, 1);
    int pan = nota_track_add_builtin_device(engine, track, 9);
    assert(compressor == 0 && pan == 1);
    assert(nota_device_set_param(engine, track, compressor, 0, -36.0f) == NOTA_OK);
    assert(nota_device_set_param(engine, track, compressor, 1, 10.0f) == NOTA_OK);
    assert(nota_device_set_param(engine, track, compressor, 2, 0.1f) == NOTA_OK);
    assert(nota_device_set_param(engine, track, pan, 0, 1.0f) == NOTA_OK);
    assert(nota_device_set_param(engine, track, pan, 1, 0.8f) == NOTA_OK);
    assert(nota_device_set_param(engine, track, pan, 6, 0.0f) == NOTA_OK);
    assert(nota_engine_set_offline_render(engine, 1, 48000) == NOTA_OK);
    assert(nota_transport_play(engine) == NOTA_OK);
    float pcm[256], scope[64];
    for (int i = 0; i < 5; ++i)
        assert(nota_engine_render_device_block(engine, pcm, 128) == NOTA_OK);
    float peak = 0.0f;
    for (int i = 0; i < 256; ++i) peak = fmaxf(peak, fabsf(pcm[i]));
    assert(peak > 0.001f && peak < 0.4f);
    float gain = nota_device_gain_reduction(engine, track, compressor);
    assert(gain > 6.0f);
    assert(nota_device_gain_reduction(engine, track, -1) == 0.0f);
    CALL(nota_device_gain_reduction);
    assert(nota_device_scope(engine, track, pan, NULL, 64) == 0);
    assert(nota_device_scope(engine, track, pan, scope, 64) == 32);
    float phase = scope[6];
    assert(phase > 0.3f && scope[0] > -80.0f);
    CALL(nota_device_scope);
    nota_device_action(engine, track, pan, 0, 0, 0.0f);
    assert(nota_engine_render_device_block(engine, pcm, 128) == NOTA_OK);
    assert(nota_device_scope(engine, track, pan, scope, 64) == 32);
    assert(scope[6] >= 0.0f && scope[6] + 0.2f < phase);
    CALL(nota_device_action);
    const float metrics[] = {peak, gain, phase, scope[6]};
    assert(fwrite(metrics, sizeof(float), 4, measurements) == 4);
    assert(fwrite(pcm, sizeof(float), 256, measurements) == 256);
    char description[256];
    assert(nota_device_text(engine, track, pan, 0, description, sizeof description) > 0);
    assert(strstr(description, "40.00 Hz") && strstr(description, "amount 80 %"));
    assert(nota_device_text(engine, track, compressor, 0, description, sizeof description) > 0);
    const char *gr = strstr(description, " - GR ");
    float text_gain = 0.0f;
    assert(gr && sscanf(gr, " - GR %f dB", &text_gain) == 1);
    assert(text_gain > 6.0f);
    assert(fabsf(text_gain - nota_device_gain_reduction(engine, track, compressor)) <= 0.051f);
    assert(nota_track_remove_device(engine, track, compressor) == NOTA_OK);
    const int replacement = nota_track_add_builtin_device(engine, track, 1);
    assert(replacement == pan);
    assert(nota_device_text(engine, track, replacement, 0, description, sizeof description) > 0);
    assert(strstr(description, " - GR 0.0 dB"));
    nota_engine_destroy(engine);

    engine = nota_engine_create();
    assert(engine);
    track = nota_engine_add_audio_track(engine);
    int chamber = nota_track_add_builtin_device(engine, track, 20);
    assert(chamber == 0);
    assert(nota_device_load_file(engine, track, chamber, NULL) == NOTA_ERR_INVALID_ARG);
    assert(nota_device_load_file(engine, track, chamber, ir) == NOTA_OK);
    assert(nota_device_load_file(engine, track, 88, ir) == NOTA_ERR_UNKNOWN);
    CALL(nota_device_load_file);
    assert(nota_device_text(engine, track, chamber, 2, NULL, 0) == 7);
    char name[32];
    assert(nota_device_text(engine, track, chamber, 2, name, sizeof name) == 7);
    assert(strcmp(name, "test-ir") == 0);
    assert(nota_device_text(engine, track, chamber, 2, name, 5) == 7);
    assert(strcmp(name, "test") == 0);
    CALL(nota_device_text);
    float wave[128];
    assert(nota_device_layer_wave(engine, track, chamber, 0, wave, 128) == 128);
    float max_wave = 0.0f, min_wave = 1.0f;
    for (int i = 0; i < 128; ++i) {
        max_wave = fmaxf(max_wave, wave[i]);
        min_wave = fminf(min_wave, wave[i]);
    }
    assert(max_wave > 0.5f && min_wave < 0.05f);
    assert(nota_device_layer_wave(engine, track, chamber, 0, wave, 0) == 0);
    CALL(nota_device_layer_wave);
    assert(fwrite(wave, sizeof(float), 128, measurements) == 128);
    assert(fclose(measurements) == 0);
    nota_engine_destroy(engine);
    return 0;
}
