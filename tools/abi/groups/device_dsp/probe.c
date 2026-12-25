/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"
#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

#define VERIFIED(name) puts("call " #name)
#define FIELD(type, member) printf(" " #member "=%zu", offsetof(type, member))

static void spectrum(const char *directory) {
    static float mono[18432], output[4 * 256];
    uint32_t rng = 17;
    for (int i = 0; i < 18432; ++i) {
        rng = rng * 1664525u + 1013904223u;
        float noise = ((int32_t)(rng >> 16) - 32768) / 327680.0f;
        mono[i] = (i < 9000 ? 0.7f : 0.25f) * sinf(6.283185307f * 997.0f * (float)i / 48000.0f) + noise;
    }
    assert(nota_spectrum_analyze_offline(mono, 8191, 48000, 512, 0.01, output, 4) == 0);
    assert(nota_spectrum_analyze_offline(mono, 16383, 96000, 512, 0.01, output, 4) == 0);
    assert(nota_spectrum_analyze_offline(mono, 8192, 48000, 0, 0.01, output, 4) == 0);
    assert(nota_spectrum_analyze_offline(mono, 18432, 48000, 512, 0.025, output, 4) == 4);
    int peak = 0;
    for (int i = 0; i < 256; ++i) {
        assert(isfinite(output[i]));
        if (output[i] > output[peak]) peak = i;
    }
    assert(peak >= 143 && peak <= 147 && output[peak] > -6 && output[peak] < -2);
    char path[1024];
    assert(snprintf(path, sizeof path, "%s/synthetic-spectrum.f32le", directory) < (int)sizeof path);
    FILE *file = fopen(path, "wb");
    assert(file);
    assert(fwrite(output, sizeof(float), 4 * 256, file) == 4 * 256);
    assert(nota_spectrum_analyze_offline(mono, 18432, 96000, 512, 0.025, output, 4) == 4);
    assert(fwrite(output, sizeof(float), 4 * 256, file) == 4 * 256);
    assert(fclose(file) == 0);
    VERIFIED(nota_spectrum_analyze_offline);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    printf("layout NotaLfoPreviewPosition %zu %zu", sizeof(NotaLfoPreviewPosition), _Alignof(NotaLfoPreviewPosition));
    FIELD(NotaLfoPreviewPosition, phase); FIELD(NotaLfoPreviewPosition, value); putchar('\n');
    printf("layout NotaAutoFilterLfoPreview %zu %zu", sizeof(NotaAutoFilterLfoPreview), _Alignof(NotaAutoFilterLfoPreview));
    FIELD(NotaAutoFilterLfoPreview, cycles); FIELD(NotaAutoFilterLfoPreview, seconds);
    FIELD(NotaAutoFilterLfoPreview, amount); FIELD(NotaAutoFilterLfoPreview, position);
    FIELD(NotaAutoFilterLfoPreview, synced); FIELD(NotaAutoFilterLfoPreview, stereo); putchar('\n');
    spectrum(argv[1]);

    NotaEngine *e = nota_engine_create();
    assert(e);
    int track = nota_engine_add_instrument_track(e);
    assert(track > 0);
    int filter = nota_track_add_builtin_device(e, track, 7);
    int chorus = nota_track_add_builtin_device(e, track, 25);
    int phaser = nota_track_add_builtin_device(e, track, 24);
    int rack = nota_track_add_builtin_device(e, track, 5);
    int chain = nota_rackdev_add_chain(e, track, rack, -1);
    assert(filter == 0 && chorus == 1 && phaser == 2 && rack == 3 && chain >= 0);
    int child = nota_rackdev_add_chain_device(e, track, rack, chain, 25);
    assert(child >= 0);

    enum { count = 33 };
    float raw[count], left[count], right[count], voices[3 * count];
    NotaAutoFilterLfoPreview info = {0};
    info.position.phase = -7;
    assert(nota_auto_filter_lfo_preview(NULL, track, -1, -1, filter, 0, raw, left, right, count, &info) == 0);
    assert(info.position.phase == -7);
    assert(nota_device_set_param(e, track, filter, 16, 1.0f) == NOTA_OK);
    assert(nota_device_set_param(e, track, filter, 19, 1.0f) == NOTA_OK);
    assert(nota_device_set_param(e, track, filter, 10, 0.5f) == NOTA_OK);
    assert(nota_device_set_param(e, track, filter, 11, 0.0f) == NOTA_OK);
    assert(nota_device_set_param(e, track, filter, 20, 0.5f) == NOTA_OK);
    assert(nota_device_set_param(e, track, filter, 23, 0.0f) == NOTA_OK);
    assert(nota_device_set_param(e, track, filter, 24, 0.0f) == NOTA_OK);
    assert(nota_auto_filter_lfo_preview(e, track, -1, -1, filter, 0, raw, left, right, count, &info) == count);
    assert(info.cycles == 16 && info.seconds == 4 && info.synced && info.stereo && info.position.phase == -1);
    assert(fabsf(raw[0]) < 1e-6f && fabsf(left[0]) < 1e-6f && fabsf(right[0]-1.0f) < 1e-6f);
    assert(nota_auto_filter_lfo_preview(e, track, -1, -1, chorus, 0, raw, left, right, count, &info) == 0);
    VERIFIED(nota_auto_filter_lfo_preview);

    assert(nota_device_set_param(e, track, chorus, 1, 0.5f) == NOTA_OK);
    assert(nota_device_set_param(e, track, chorus, 6, 0.4f) == NOTA_OK);
    assert(nota_chorus_lfo_preview(e, track, -1, -1, chorus, 0, 0, voices, count) == 3);
    assert(fabsf(voices[0]-12.0f) < 1e-6f && fabsf(voices[1]-14.078461f) < 2e-6f);
    assert(nota_chorus_lfo_preview(e, track, -1, -1, chorus, 0, 1, voices, count) == 3);
    assert(voices[0] < 0 && voices[1] > 0);
    assert(nota_chorus_lfo_preview(e, track, rack, chain, child, 0, 0, voices, count) > 0);
    VERIFIED(nota_chorus_lfo_preview);

    assert(nota_device_set_param(e, track, phaser, 1, 0.5f) == NOTA_OK);
    assert(nota_device_set_param(e, track, phaser, 2, 0.5f) == NOTA_OK);
    float phase = -2.0f;
    assert(nota_stereo_lfo_preview(NULL, track, -1, -1, phaser, 0, left, right, count, &phase) == 0);
    assert(phase == -2.0f);
    assert(nota_stereo_lfo_preview(e, track, -1, -1, phaser, 0, left, right, count, &phase) == count);
    assert(fabsf(left[0]-500.0f) < 1e-3f && phase == 0 && left[0] == left[count-1]);
    assert(nota_stereo_lfo_preview(e, track, -1, -1, chorus, 0, left, right, count, &phase) == 0 && phase == -1);
    VERIFIED(nota_stereo_lfo_preview);

    int rhythm = nota_engine_add_instrument_track(e);
    assert(nota_track_set_builtin_instrument(e, rhythm, 12) == NOTA_OK);
    int rhythm_chorus = nota_rhythm_add_voice_device(e, rhythm, 0, 25);
    assert(rhythm_chorus >= 0);
    nota_rhythm_voice_device_param_set(e, rhythm, 0, rhythm_chorus, 1, 0.5f);
    nota_rhythm_voice_device_param_set(e, rhythm, 0, rhythm_chorus, 6, 0.4f);
    assert(nota_chorus_lfo_preview(e, rhythm, -1, -1, rhythm_chorus, 1, 0, voices, count) == 0);
    assert(nota_chorus_lfo_preview(e, rhythm, -1, 0, rhythm_chorus, 1, 0, voices, count) == 3);
    assert(fabsf(voices[0]-12.0f) < 1e-6f && fabsf(voices[1]-14.078461f) < 2e-6f);

    int arp = nota_track_add_midi_effect(e, track, 0);
    int chord = nota_track_add_midi_effect(e, track, 1);
    assert(arp == 0 && chord == 1 && nota_midi_effect_cc_dest_device(e, track, arp) == -2);
    nota_midi_effect_set_cc_dest(e, track, arp, rack, 3);
    assert(nota_midi_effect_cc_dest_device(e, track, arp) == rack);
    VERIFIED(nota_midi_effect_cc_dest_device);
    assert(nota_midi_effect_cc_dest_param(e, track, arp) == 3);
    VERIFIED(nota_midi_effect_cc_dest_param);
    VERIFIED(nota_midi_effect_set_cc_dest);
    assert(nota_midi_effect_cc_depth(e, track, arp) == 1 && nota_midi_effect_cc_depth(e, track, chord) == 0);
    nota_midi_effect_set_cc_depth(e, track, arp, -0.3f);
    assert(nota_midi_effect_cc_depth(e, track, arp) == 0);
    nota_midi_effect_set_cc_depth(e, track, arp, 0.35f);
    assert(nota_midi_effect_cc_depth(e, track, arp) == 0.35f);
    VERIFIED(nota_midi_effect_cc_depth);
    VERIFIED(nota_midi_effect_set_cc_depth);
    int out_chain = 0, out_slot = 0;
    assert(nota_midi_effect_cc_dest_path(e, track, arp, &out_chain, &out_slot) == 0 &&
        out_chain == -1 && out_slot == -1);
    assert(nota_midi_effect_set_cc_dest_path(e, track, arp, chain, child) == 0);
    assert(nota_midi_effect_set_cc_dest_path(e, track, arp, chain + 24, child) == -1);
    assert(nota_midi_effect_cc_dest_path(e, track, arp, &out_chain, &out_slot) == 0 &&
        out_chain == chain && out_slot == child);
    VERIFIED(nota_midi_effect_set_cc_dest_path);
    nota_midi_effect_set_cc_dest(e, track, arp, -2, -1);
    assert(nota_midi_effect_cc_dest_path(e, track, arp, &out_chain, &out_slot) == 0 &&
        out_chain == -1 && out_slot == -1);
    VERIFIED(nota_midi_effect_cc_dest_path);
    nota_engine_destroy(e);
}
