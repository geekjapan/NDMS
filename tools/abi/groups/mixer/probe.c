/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"
#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

#define CALL(name) puts("call " #name)

static int near(float a, float b) {
    return fabsf(a - b) < 0.00001f;
}

static void little(FILE *file, uint32_t value, int bytes) {
    for (int i = 0; i < bytes; ++i) assert(fputc((int)((value >> (8 * i)) & 255), file) != EOF);
}

static void fixture(const char *path) {
    FILE *file = fopen(path, "wb");
    assert(file);
    assert(fwrite("RIFF", 1, 4, file) == 4);
    little(file, 36 + 4096 * 4, 4);
    assert(fwrite("WAVEfmt ", 1, 8, file) == 8);
    little(file, 16, 4);
    little(file, 1, 2);
    little(file, 2, 2);
    little(file, 48000, 4);
    little(file, 48000 * 4, 4);
    little(file, 4, 2);
    little(file, 16, 2);
    assert(fwrite("data", 1, 4, file) == 4);
    little(file, 4096 * 4, 4);
    for (int frame = 0; frame < 4096; ++frame) {
        little(file, 16384, 2);
        little(file, 4096, 2);
    }
    assert(fclose(file) == 0);
}

static void check_silent_buffers(NotaEngine *engine) {
    const int sizes[] = {1, 127, 128, 511, 512, 513, 1025};
    float main_bus[2 * 1025 + 2], cue[2 * 1025 + 2];
    for (size_t i = 0; i < sizeof sizes / sizeof *sizes; ++i) {
        const int frames = sizes[i], end = 2 * frames + 1;
        for (int j = 0; j <= end; ++j) main_bus[j] = cue[j] = 5.f;
        assert(nota_engine_render_device_block_cue(engine, main_bus + 1, cue + 1, frames) == NOTA_OK);
        assert(main_bus[0] == 5.f && main_bus[end] == 5.f && cue[0] == 5.f && cue[end] == 5.f);
        for (int j = 1; j < end; ++j) {
            assert(main_bus[j] == 0.f && cue[j] == 0.f);
            main_bus[j] = 5.f;
        }
        assert(nota_engine_render_offline(engine, main_bus + 1, frames) == NOTA_OK);
        assert(main_bus[0] == 5.f && main_bus[end] == 5.f);
        for (int j = 1; j < end; ++j) assert(main_bus[j] == 0.f);
    }
}

int main(int argc, char **argv) {
    assert(argc == 2);
    char path[4096];
    int len = snprintf(path, sizeof path, "%s/stereo.wav", argv[1]);
    assert(len > 0 && (size_t)len < sizeof path);
    fixture(path);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    assert(nota_engine_pan_law(NULL) == NOTA_PAN_LAW_BALANCE);
    assert(nota_engine_pan_law(engine) == NOTA_PAN_LAW_BALANCE);
    assert(nota_engine_set_pan_law(engine, NOTA_PAN_LAW_STEREO, 0) == NOTA_OK);
    assert(!nota_engine_can_undo(engine));
    assert(nota_engine_set_pan_law(engine, 2, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_pan_law(engine) == NOTA_PAN_LAW_STEREO);
    assert(nota_engine_set_pan_law(engine, NOTA_PAN_LAW_STEREO, 1) == NOTA_OK);
    assert(!nota_engine_can_undo(engine));
    assert(nota_engine_set_pan_law(engine, NOTA_PAN_LAW_BALANCE, 1) == NOTA_OK);
    assert(nota_engine_can_undo(engine) && nota_engine_undo(engine) == NOTA_OK);
    assert(nota_engine_pan_law(engine) == NOTA_PAN_LAW_STEREO);
    CALL(nota_engine_set_pan_law);
    CALL(nota_engine_pan_law);
    assert(nota_engine_cue_volume(NULL) == 0.f && nota_engine_cue_volume(engine) == 1.f);
    assert(nota_engine_set_cue_volume(engine, 3.f) == NOTA_OK);
    assert(nota_engine_cue_volume(engine) == 2.f);
    assert(nota_engine_set_cue_volume(engine, NAN) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_cue_volume(engine) == 2.f);
    assert(nota_engine_set_cue_volume(engine, 0.75f) == NOTA_OK);
    assert(nota_engine_cue_volume(engine) == 0.75f);
    CALL(nota_engine_set_cue_volume);
    CALL(nota_engine_cue_volume);
    assert(nota_engine_set_master_pan(engine, -3.f) == NOTA_OK);
    assert(nota_engine_master_pan(engine) == -1.f);
    assert(nota_engine_set_master_pan(engine, INFINITY) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_master_pan(engine) == -1.f && nota_engine_master_pan(NULL) == 0.f);
    assert(nota_engine_set_master_pan(engine, 0.f) == NOTA_OK);
    CALL(nota_engine_set_master_pan);
    CALL(nota_engine_master_pan);
    assert(nota_engine_master_volume(NULL) == 1.f && nota_engine_master_volume(engine) == 1.f);
    assert(nota_engine_set_master_volume(engine, 5.f) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_master_volume(engine) == 1.f);
    assert(nota_engine_set_master_volume(engine, 0.5f) == NOTA_OK);
    assert(nota_engine_master_volume(engine) == 0.5f);
    CALL(nota_engine_set_master_volume);
    CALL(nota_engine_master_volume);

    int track = nota_engine_add_audio_track(engine);
    int silent = nota_engine_add_audio_track(engine);
    assert(track > 0 && silent > track);
    assert(nota_track_add_audio_clip(engine, track, path, 0.0) == 0);
    assert(nota_track_set_cue(engine, track, 1) == NOTA_OK);
    assert(nota_engine_set_offline_render(engine, 1, 48000) == NOTA_OK);
    assert(nota_transport_play(engine) == NOTA_OK);
    float pcm[1024], cue_pcm[1024];
    assert(nota_engine_render_device_block_cue(engine, pcm, cue_pcm, 512) == NOTA_OK);
    assert(nota_engine_render_device_block_cue(engine, pcm, cue_pcm, 512) == NOTA_OK);

    NotaMeter meter, master, cue, invalid = {.peak_l = -1.f};
    assert(nota_engine_track_meter(engine, track, &meter) == 1);
    assert(nota_engine_track_meter(engine, -1, &invalid) == 0 && invalid.peak_l == 0.f);
    assert(nota_engine_track_meter(engine, track, NULL) == 0);
    assert(meter.peak_l > 0.f && meter.peak_l > meter.peak_r && near(meter.peak_l, meter.rms_l));
    CALL(nota_engine_track_meter);
    NotaTrackMeterEntry entry[2] = {{0}, {.track_id = -7}};
    assert(nota_engine_read_track_meters(engine, NULL, 2) == 2);
    assert(nota_engine_read_track_meters(engine, entry, -1) == 2);
    assert(nota_engine_read_track_meters(engine, entry, 1) == 2);
    assert(entry[0].track_id == track && near(entry[0].meter.rms_l, meter.rms_l));
    assert(entry[1].track_id == -7);
    CALL(nota_engine_read_track_meters);
    assert(nota_engine_master_meter(engine, &master) == NOTA_OK);
    assert(nota_engine_master_meter(engine, NULL) == NOTA_ERR_INVALID_ARG);
    assert(near(master.peak_l, meter.peak_l * 0.5f) && near(master.rms_l, pcm[0]));
    CALL(nota_engine_master_meter);
    assert(nota_engine_cue_meter(engine, &cue) == NOTA_OK);
    assert(nota_engine_cue_meter(NULL, &cue) == NOTA_ERR_INVALID_ARG);
    assert(near(cue.peak_l, 0.375f) && near(cue.rms_r, 0.09375f) && near(cue_pcm[0], cue.peak_l));
    CALL(nota_engine_cue_meter);

    assert(nota_track_set_mute(engine, track, 1) == NOTA_OK);
    assert(nota_engine_render_device_block_cue(engine, pcm, cue_pcm, 512) == NOTA_OK);
    assert(nota_engine_render_device_block_cue(engine, pcm, cue_pcm, 512) == NOTA_OK);
    assert(nota_engine_track_meter(engine, track, &meter) == 1 && meter.peak_l == 0.f);
    assert(nota_engine_master_meter(engine, &master) == NOTA_OK && master.peak_l == 0.f);
    assert(nota_engine_cue_meter(engine, &cue) == NOTA_OK && near(cue.peak_l, 0.375f));
    assert(nota_track_set_mute(engine, track, 0) == NOTA_OK);
    assert(nota_track_set_pan(engine, track, 1.f) == NOTA_OK);
    assert(nota_engine_set_pan_law(engine, NOTA_PAN_LAW_BALANCE, 0) == NOTA_OK);
    assert(nota_engine_render_device_block_cue(engine, pcm, cue_pcm, 512) == NOTA_OK);
    float balance = pcm[1];
    assert(nota_engine_set_pan_law(engine, NOTA_PAN_LAW_STEREO, 1) == NOTA_OK);
    assert(nota_engine_render_device_block_cue(engine, pcm, cue_pcm, 512) == NOTA_OK);
    assert(near(pcm[1], balance) && pcm[401] > balance && pcm[1023] > pcm[401]);
    assert(nota_engine_set_pan_law(engine, NOTA_PAN_LAW_BALANCE, 0) == NOTA_OK);
    assert(nota_engine_render_device_block_cue(engine, pcm, cue_pcm, 512) == NOTA_OK);
    assert(near(pcm[1], balance));

    nota_engine_reset(engine);
    assert(nota_engine_track_meter(engine, track, &meter) == 0);
    assert(nota_engine_read_track_meters(engine, NULL, 0) == 0);
    assert(nota_transport_play(engine) == NOTA_OK);
    assert(nota_engine_render_device_block_cue(engine, pcm, cue_pcm, 512) == NOTA_OK);
    assert(nota_engine_master_meter(engine, &master) == NOTA_OK && master.peak_l == 0.f);
    check_silent_buffers(engine);
    assert(nota_engine_master_automation_selftest(NULL) == -1);
    int selftest = nota_engine_master_automation_selftest(engine);
    if (selftest != 0) fprintf(stderr, "master automation selftest failed at check %d\n", selftest);
    assert(selftest == 0);
    assert(nota_engine_read_track_meters(engine, NULL, 0) == 0);
    CALL(nota_engine_master_automation_selftest);
    nota_engine_destroy(engine);
    assert(nota_engine_set_master_pan(engine, 0.f) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_master_meter(engine, &master) == NOTA_ERR_INVALID_ARG);

    printf("layout NotaMeter %zu %zu peak_l=%zu peak_r=%zu rms_l=%zu rms_r=%zu\n",
           sizeof(NotaMeter), _Alignof(NotaMeter), offsetof(NotaMeter, peak_l),
           offsetof(NotaMeter, peak_r), offsetof(NotaMeter, rms_l), offsetof(NotaMeter, rms_r));
    printf("layout NotaTrackMeterEntry %zu %zu track_id=%zu meter=%zu\n",
           sizeof(NotaTrackMeterEntry), _Alignof(NotaTrackMeterEntry),
           offsetof(NotaTrackMeterEntry, track_id), offsetof(NotaTrackMeterEntry, meter));
    return 0;
}
