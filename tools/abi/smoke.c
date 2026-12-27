/* SPDX-License-Identifier: AGPL-3.0-only */
#ifndef __APPLE__
#define _POSIX_C_SOURCE 200809L
#endif
#include <nota/nota_engine.h>
#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

#define OFFSET(record, field, expected) _Static_assert(offsetof(record, field) == expected, #field)
_Static_assert(sizeof(NotaResult) == 4, "result type");
_Static_assert(sizeof(NotaTrackInfo) == 36 && _Alignof(NotaTrackInfo) == 4, "track summary");
OFFSET(NotaTrackInfo, id, 0);
OFFSET(NotaTrackInfo, type, 4);
OFFSET(NotaTrackInfo, clip_count, 8);
OFFSET(NotaTrackInfo, muted, 12);
OFFSET(NotaTrackInfo, soloed, 16);
OFFSET(NotaTrackInfo, armed, 20);
OFFSET(NotaTrackInfo, volume, 24);
OFFSET(NotaTrackInfo, pan, 28);
OFFSET(NotaTrackInfo, group_id, 32);
_Static_assert(sizeof(NotaClipInfo) == 24 && _Alignof(NotaClipInfo) == 8, "clip geometry");
OFFSET(NotaClipInfo, start_beat, 0);
OFFSET(NotaClipInfo, length_beats, 8);
OFFSET(NotaClipInfo, kind, 16);
OFFSET(NotaClipInfo, active, 20);
_Static_assert(sizeof(NotaMixTarget) == 16 && _Alignof(NotaMixTarget) == 4, "mix target");
OFFSET(NotaMixTarget, kind, 0);
OFFSET(NotaMixTarget, track_id, 4);
OFFSET(NotaMixTarget, device_index, 8);
OFFSET(NotaMixTarget, param_index, 12);

static void pcm_file(const char *path, const float *pcm, size_t samples) {
    FILE *file = fopen(path, "wb");
    assert(file);
    assert(fwrite(pcm, sizeof(float), samples, file) == samples);
    assert(fclose(file) == 0);
}

static void encoded_files(const char *flac, const char *mp3, const char *partial, const float *pcm) {
    assert(nota_encoder_open_flac(flac, 48000, 32, 0) == NULL);
    assert(nota_encoder_open_mp3(mp3, 96000, 320) == NULL);
    NotaEncoder *lossless = nota_encoder_open_flac(flac, 48000, 24, 0);
    NotaEncoder *lossy = nota_encoder_open_mp3(mp3, 48000, 320);
    assert(lossless && lossy);
    assert(nota_encoder_write(lossless, pcm, 4096) == NOTA_OK);
    assert(nota_encoder_write(lossless, pcm + 8192, 4096) == NOTA_OK);
    assert(nota_encoder_write(lossy, pcm, 4096) == NOTA_OK);
    assert(nota_encoder_write(lossy, pcm + 8192, 4096) == NOTA_OK);
    assert(nota_encoder_close(lossless) == NOTA_OK);
    assert(nota_encoder_close(lossy) == NOTA_OK);
    assert(nota_encoder_close(NULL) == NOTA_ERR_INVALID_ARG);
    NotaEncoder *discarded = nota_encoder_open_flac(partial, 48000, 16, 0);
    assert(discarded);
    nota_encoder_discard(discarded);
    nota_encoder_discard(NULL);
}

static void history(NotaEngine *engine, int32_t track, const char *name) {
    nota_engine_clear_undo_history(engine);
    assert(nota_engine_undo(engine) == NOTA_ERR_UNKNOWN);
    uint64_t edits = nota_engine_edit_count(engine);
    nota_engine_undo_group_begin(engine);
    assert(nota_track_set_name(engine, track, "first") == NOTA_OK);
    nota_engine_undo_group_begin(engine);
    assert(nota_track_set_name(engine, track, "second") == NOTA_OK);
    assert(nota_engine_undo_group_cancel(engine) == 0);
    nota_engine_undo_group_end(engine);
    assert(nota_engine_edit_count(engine) == edits + 2 && nota_engine_can_undo(engine));
    assert(nota_engine_undo(engine) == NOTA_OK && !nota_engine_can_undo(engine));
    char current[64];
    nota_track_get_name(engine, track, current, sizeof current);
    assert(strcmp(current, name) == 0 && nota_engine_can_redo(engine));
    nota_engine_undo_group_begin(engine);
    assert(nota_track_set_name(engine, track, "cancel") == NOTA_OK);
    assert(!nota_engine_can_redo(engine) && nota_engine_undo_group_cancel(engine));
    uint64_t unchanged = nota_engine_edit_count(engine);
    nota_engine_undo_group_begin(engine);
    nota_engine_undo_group_begin(engine);
    assert(nota_engine_undo_group_cancel(engine) == 0);
    assert(nota_engine_undo_group_cancel(engine) == 1);
    assert(nota_engine_undo_group_cancel(engine) == 0);
    assert(nota_engine_edit_count(engine) == unchanged && !nota_engine_can_undo(engine));
    assert(nota_engine_can_redo(engine) && nota_engine_redo(engine) == NOTA_OK);
    nota_track_get_name(engine, track, current, sizeof current);
    assert(strcmp(current, "second") == 0 && !nota_engine_can_redo(engine));
    nota_engine_history_suspend(engine);
    nota_engine_history_suspend(engine);
    nota_engine_history_resume(engine);
    assert(nota_track_set_name(engine, track, "suspended") == NOTA_OK);
    nota_engine_history_resume(engine);
    assert(nota_engine_edit_count(engine) == edits + 3);
    nota_engine_clear_undo_history(engine);
    assert(!nota_engine_can_undo(engine) && !nota_engine_can_redo(engine));
    NotaMixTarget target = {NOTA_MIX_TRACK_VOLUME, track, -1, -1};
    int gesture = nota_mix_gesture_begin(engine, &target, 1);
    assert(gesture > 0);
    assert(nota_track_set_volume(engine, track, 0.7f) == NOTA_OK);
    nota_mix_gesture_end(engine, gesture);
    assert(nota_engine_edit_count(engine) == edits + 3);
    NotaTrackInfo info;
    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(nota_engine_get_track_info(engine, 0, &info) == 1 && info.volume == 0.5f);
    assert(nota_engine_redo(engine) == NOTA_OK);
    assert(nota_engine_get_track_info(engine, 0, &info) == 1 && info.volume == 0.7f);
}

static uint64_t monotonic_ns(void) {
#ifdef __APPLE__
    return clock_gettime_nsec_np(CLOCK_MONOTONIC);
#else
    struct timespec value;
    assert(clock_gettime(CLOCK_MONOTONIC, &value) == 0);
    return (uint64_t)value.tv_sec * UINT64_C(1000000000) + (uint64_t)value.tv_nsec;
#endif
}

int main(int argc, char **argv) {
    assert(argc == 7);
    assert(strstr(nota_engine_version(), "-ndms"));
    assert(nota_set_data_dir(argv[3]) == NOTA_OK);
    assert(strcmp(nota_get_data_dir(), argv[3]) == 0);
    assert(nota_set_data_dir("\xff") == NOTA_ERR_INVALID_ARG);
    assert(strcmp(nota_get_data_dir(), argv[3]) == 0);
    NotaEngine *engine = nota_engine_create();
    assert(engine && nota_engine_master_track_id(engine) == 1000000);
    assert(nota_engine_track_count(engine) == 0);
    int track = nota_engine_add_audio_track(engine);
    assert(track > 0 && nota_engine_track_count(engine) == 1);
    const char *name = "さくらのトラック";
    assert(nota_track_set_name(engine, track, name) == NOTA_OK);
    char buffer[64];
    int length = nota_track_get_name(engine, track, NULL, 0);
    assert(length == (int)strlen(name));
    assert(nota_track_get_name(engine, track, buffer, sizeof buffer) == length);
    assert(strcmp(buffer, name) == 0);
    assert(nota_track_get_name(engine, track, buffer, 4) == length);
    assert(buffer[3] == '\0');
    assert(nota_track_set_volume(engine, track, 0.5f) == NOTA_OK);
    assert(nota_track_set_volume(engine, track, NAN) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_set_pan(engine, track, 0.0f) == NOTA_OK);
    assert(nota_track_add_audio_clip(engine, track, NULL, 0.0) == -1);
    assert(nota_track_add_audio_clip(engine, track, argv[1], 0.0) == 0);
    NotaTrackInfo info;
    assert(nota_engine_get_track_info(engine, -1, &info) == 0);
    assert(nota_engine_get_track_info(engine, 0, &info) == 1);
    assert(info.id == track && info.type == 0 && info.clip_count == 1);
    assert(info.volume == 0.5f && info.pan == 0.0f && info.group_id == -1);
    NotaClipInfo clip;
    assert(nota_track_get_clip_info(engine, track, 0, &clip) == 1);
    assert(clip.start_beat == 0.0 && fabs(clip.length_beats - 0.2) < 1e-12);
    assert(clip.kind == 0 && clip.active == 1);
    assert(nota_transport_bpm(engine) == 120.0);
    assert(nota_engine_tempo_automated(engine) == 0);
    assert(nota_transport_set_bpm(engine, 90.0) == NOTA_OK);
    assert(nota_transport_set_bpm(engine, NAN) == NOTA_ERR_INVALID_ARG);
    assert(nota_transport_bpm(engine) == 90.0);
    assert(fabs(nota_tempo_beat_to_seconds(engine, 3.0) - 2.0) < 1e-12);
    assert(fabs(nota_tempo_seconds_to_beat(engine, 2.0) - 3.0) < 1e-12);
    assert(nota_tempo_bpm_at(engine, 100.0) == 90.0);
    assert(nota_transport_set_bpm(engine, 120.0) == NOTA_OK);
    assert(nota_transport_seek(engine, NAN) == NOTA_ERR_INVALID_ARG);
    assert(nota_transport_seek(engine, 0.0) == NOTA_OK);
    assert(nota_transport_position_beats(engine) == 0.0);
    assert(nota_engine_set_offline_render(engine, 1, NAN) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_set_offline_render(engine, 1, 48000) == NOTA_OK);
    assert(nota_track_set_mute_before_solo(engine, track, 1) == NOTA_OK);
    assert(nota_track_get_mute_before_solo(engine, track) == 1);
    assert(nota_track_set_solo(engine, track, 1) == NOTA_OK);
    assert(nota_engine_get_track_info(engine, 0, &info) == 1 && info.soloed == 1);
    assert(nota_track_set_solo(engine, track, 0) == NOTA_OK);
    assert(nota_track_set_mute(engine, track, 1) == NOTA_OK);
    assert(nota_transport_play(engine) == NOTA_OK);
    assert(nota_transport_is_playing(engine) == 0);

    float pcm[8192 * 2];
    assert(nota_engine_render_offline(engine, NULL, 128) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_render_offline(engine, pcm, 0) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_render_offline(engine, pcm, 1024) == NOTA_OK);
    assert(nota_transport_is_playing(engine) == 1);
    for (int index = 0; index < 2048; ++index) assert(pcm[index] == 0.0f);
    assert(nota_track_set_mute(engine, track, 0) == NOTA_OK);
    assert(nota_transport_seek(engine, 0.0) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, pcm, 128, 48000) == NOTA_OK);
    for (int offset = 128; offset < 8192; offset += 128)
        assert(nota_engine_render_offline(engine, pcm + offset * 2, 128) == NOTA_OK);
    assert(nota_transport_position_beats(engine) > 0.34);
    assert(nota_transport_stop(engine) == NOTA_OK);
    assert(nota_transport_is_playing(engine) == 1);
    float stopped[2];
    assert(nota_engine_render_offline(engine, stopped, 1) == NOTA_OK);
    assert(nota_transport_is_playing(engine) == 0);
    pcm_file(argv[2], pcm, sizeof pcm / sizeof pcm[0]);
    encoded_files(argv[4], argv[5], argv[6], pcm);
    assert(nota_transport_seek(engine, 0.0) == NOTA_OK && nota_transport_play(engine) == NOTA_OK);
    float main[2048];
    float cue[2048];
    assert(nota_engine_render_device_block_cue(engine, main, cue, 1024) == NOTA_OK);
    assert(memcmp(main, pcm, sizeof main) == 0);
    for (int i = 0; i < 2048; i++) assert(cue[i] == 0.0f);
    assert(nota_transport_seek(engine, 0.0) == NOTA_OK);
    assert(nota_engine_render_device_block(engine, main, 1024) == NOTA_OK);
    assert(memcmp(main, pcm, sizeof main) == 0);
    assert(nota_transport_stop(engine) == NOTA_OK);
    history(engine, track, name);

    uint64_t start = monotonic_ns();
    int count = 0;
    for (int i = 0; i < 10000; i++) count += nota_engine_get_track_info(engine, 0, &info);
    printf("track_info_10000_ns=%llu\n", (unsigned long long)(monotonic_ns() - start));
    assert(count == 10000);
    assert(nota_engine_remove_track(engine, track) == NOTA_OK);
    assert(nota_engine_track_count(engine) == 0);
    int previous = nota_engine_add_audio_track(engine);
    nota_engine_reset(engine);
    int current = nota_engine_add_audio_track(engine);
    assert(current != previous && nota_track_set_name(engine, previous, name) == NOTA_ERR_INVALID_ARG);
    nota_engine_destroy(engine);
    assert(nota_transport_play(engine) == NOTA_ERR_INVALID_ARG);
    nota_engine_destroy(engine);
    return 0;
}
