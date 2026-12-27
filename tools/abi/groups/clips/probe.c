/* SPDX-License-Identifier: AGPL-3.0-only */
#include <nota/nota_engine.h>
#include "../../probe_paths.h"
#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define CALL(symbol) puts("call " #symbol)
#define EQ(a, b) assert(fabs((a) - (b)) < 1e-9)

static void four(FILE *file, uint32_t word) {
    for (unsigned step = 0; step < 32; step += 8) assert(fputc((word >> step) & 255, file) != EOF);
}

static void two(FILE *file, uint16_t word) {
    assert(fputc(word & 255, file) != EOF);
    assert(fputc(word >> 8, file) != EOF);
}

static void fixture(const char *path) {
    const unsigned frames = 4800;
    FILE *file = probe_fopen(path, "wb");
    assert(file);
    assert(fwrite("RIFF", 1, 4, file) == 4);
    four(file, 36 + frames * 4);
    assert(fwrite("WAVEfmt ", 1, 8, file) == 8);
    four(file, 16);
    two(file, 1);
    two(file, 2);
    four(file, 48000);
    four(file, 48000 * 4);
    two(file, 4);
    two(file, 16);
    assert(fwrite("data", 1, 4, file) == 4);
    four(file, frames * 4);
    for (unsigned i = 0; i < frames; ++i) {
        two(file, i == 320 || i == 1400 ? 16384 : 0);
        two(file, i == 320 ? (uint16_t)-8192 : 0);
    }
    assert(fclose(file) == 0);
}

static void layouts(void) {
    printf("layout NotaAudioClipInfo %zu %zu start_beat=%zu source_offset_frames=%zu length_frames=%zu gain=%zu sample_id=%zu pitch_semitones=%zu warp_enabled=%zu warp_mode=%zu warp_beats=%zu warp_play_start=%zu warp_play_end=%zu reversed=%zu\n",
        sizeof(NotaAudioClipInfo), _Alignof(NotaAudioClipInfo), offsetof(NotaAudioClipInfo,start_beat),
        offsetof(NotaAudioClipInfo,source_offset_frames), offsetof(NotaAudioClipInfo,length_frames),
        offsetof(NotaAudioClipInfo,gain), offsetof(NotaAudioClipInfo,sample_id), offsetof(NotaAudioClipInfo,pitch_semitones),
        offsetof(NotaAudioClipInfo,warp_enabled), offsetof(NotaAudioClipInfo,warp_mode), offsetof(NotaAudioClipInfo,warp_beats),
        offsetof(NotaAudioClipInfo,warp_play_start), offsetof(NotaAudioClipInfo,warp_play_end), offsetof(NotaAudioClipInfo,reversed));
    printf("layout NotaTakeInfo %zu %zu id=%zu number=%zu group=%zu reserved=%zu origin_beat=%zu start_beat=%zu length_beats=%zu source_offset_frames=%zu length_frames=%zu sample_id=%zu\n",
        sizeof(NotaTakeInfo), _Alignof(NotaTakeInfo), offsetof(NotaTakeInfo,id), offsetof(NotaTakeInfo,number),
        offsetof(NotaTakeInfo,group), offsetof(NotaTakeInfo,reserved), offsetof(NotaTakeInfo,origin_beat),
        offsetof(NotaTakeInfo,start_beat), offsetof(NotaTakeInfo,length_beats), offsetof(NotaTakeInfo,source_offset_frames),
        offsetof(NotaTakeInfo,length_frames), offsetof(NotaTakeInfo,sample_id));
    printf("layout NotaSampleInfo %zu %zu channels=%zu frames=%zu sample_rate=%zu\n",
        sizeof(NotaSampleInfo), _Alignof(NotaSampleInfo), offsetof(NotaSampleInfo,channels),
        offsetof(NotaSampleInfo,frames), offsetof(NotaSampleInfo,sample_rate));
}

static void clipboard(NotaEngine *engine, int32_t audio_track) {
    int32_t source = nota_engine_add_instrument_track(engine);
    int32_t dest = nota_engine_add_instrument_track(engine);
    assert(source > 0 && dest > 0);
    assert(nota_clip_clipboard_kind(NULL) == -1 && nota_clip_clipboard_kind(engine) == -1);
    assert(nota_track_add_midi_clip(engine, source, 4.0, 8.0) == 0);
    assert(nota_track_add_midi_clip(engine, dest, 8.0, 4.0) == 0);
    assert(nota_clip_set_name(engine, source, 0, "captured") == NOTA_OK);
    assert(nota_clip_restore_source_id(engine, source, 0, 91) == NOTA_OK);
    assert(nota_clip_set_arrangement_loop(engine, source, 0, 2.0, 4.0, -0.5, 8.0, 1) == NOTA_OK);
    const int32_t lane = nota_track_add_automation_lane(engine, source, 0, -1, -1);
    assert(lane >= 0);
    NotaAutomationPoint points[] = {{3.0, 0.1f, 0.0f}, {5.0, 0.5f, 0.2f}, {12.0, 0.7f, 0.0f}};
    assert(nota_track_automation_set_points(engine, source, lane, points, 3) == NOTA_OK);

    assert(nota_clip_copy(engine, source, 0) == NOTA_OK);
    assert(nota_clip_copy(engine, source, 9) == NOTA_ERR_INVALID_ARG);
    CALL(nota_clip_copy);
    assert(nota_clip_clipboard_kind(engine) == 1);
    CALL(nota_clip_clipboard_kind);
    assert(nota_clip_make_loop_occurrence_unique(engine, source, 0, 12.0) == -1);
    assert(nota_clip_make_loop_occurrence_unique(engine, source, 0, 7.0) == 1);
    NotaClipInfo info = {0};
    for (int i = 0; i < 3; ++i) {
        const double begins[] = {4.0, 6.5, 8.5};
        const double lengths[] = {2.5, 2.0, 3.5};
        assert(nota_track_get_clip_info(engine, source, i, &info) && info.kind == 1);
        EQ(info.start_beat, begins[i]);
        EQ(info.length_beats, lengths[i]);
        assert(nota_clip_source_id(engine, source, i) == (i == 1 ? 0 : 91));
    }
    CALL(nota_clip_make_loop_occurrence_unique);
    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(nota_clip_cut(engine, source, 0) == NOTA_OK);
    assert(nota_clip_cut(engine, source, 0) == NOTA_ERR_INVALID_ARG);
    assert(!nota_track_get_clip_info(engine, source, 0, &info));
    assert(nota_track_automation_get_points(engine, source, lane, points, 3) == 1 && points[0].beat == 3.0);
    CALL(nota_clip_cut);
    assert(nota_clip_paste(engine, audio_track, 8.0) == -1);
    assert(nota_clip_paste(engine, dest, NAN) == -1);
    assert(nota_clip_paste(engine, dest, 8.0) == 1);
    assert(nota_track_get_clip_info(engine, dest, 1, &info));
    EQ(info.start_beat, 12.0);
    EQ(info.length_beats, 8.0);
    assert(nota_track_automation_get_points(engine, dest, 0, points, 3) == 2);
    EQ(points[0].beat, 13.0);
    EQ(points[1].beat, 20.0);
    assert(points[0].value == 0.5f && points[0].curve == 0.2f);
    char name[32];
    assert(nota_clip_get_name(engine, dest, 1, name, sizeof name) == 8 && strcmp(name, "captured") == 0);
    assert(nota_clip_source_id(engine, dest, 1) == 0);
    CALL(nota_clip_paste);
}

static void verify_clip(NotaEngine *engine, int32_t track, int32_t clip, double start, double length) {
    NotaClipInfo info = {0};
    assert(nota_track_get_clip_info(engine, track, clip, &info) && info.kind == 1);
    EQ(info.start_beat, start);
    EQ(info.length_beats, length);
}

static void block_clipboard(NotaEngine *engine) {
    int32_t a = nota_engine_add_instrument_track(engine);
    int32_t b = nota_engine_add_instrument_track(engine);
    assert(nota_track_add_midi_clip(engine, a, 0, 2) == 0);
    assert(nota_track_add_midi_clip(engine, b, 1, 2) == 0);
    int32_t tracks[] = {a, b}, indices[] = {0, 0};
    int32_t out_track[2], out_clip[2];
    assert(nota_clips_block_count(engine) == 0);
    assert(nota_clips_block_copy(engine, NULL, indices, 2) == NOTA_ERR_INVALID_ARG);
    assert(nota_clips_block_copy(engine, tracks, indices, 2) == NOTA_OK);
    CALL(nota_clips_block_copy);
    assert(nota_clips_block_count(engine) == 2);
    CALL(nota_clips_block_count);
    assert(nota_clips_block_paste(engine, 0, -1) == 2);
    verify_clip(engine, a, 1, 2, 2);
    verify_clip(engine, b, 1, 3, 2);
    CALL(nota_clips_block_paste);
    assert(nota_clips_last_placed(engine, NULL, NULL, 0) == 2);
    assert(nota_clips_last_placed(engine, out_track, out_clip, 1) == 2);
    assert(out_track[0] == a && out_clip[0] == 1);
    assert(nota_clips_last_placed(engine, out_track, out_clip, 2) == 2);
    assert(out_track[1] == b && out_clip[1] == 1);
    assert(nota_clips_block_paste(engine, 0, INT32_MAX) == 0);
    assert(nota_clips_last_placed(engine, NULL, NULL, 0) == 2);
    CALL(nota_clips_last_placed);
    assert(nota_engine_undo(engine) == NOTA_OK);
    EQ(nota_clips_block_duplicate(engine, tracks, indices, 2), 3);
    verify_clip(engine, a, 1, 3, 2);
    verify_clip(engine, b, 1, 4, 2);
    CALL(nota_clips_block_duplicate);
    assert(nota_clips_block_cut(engine, tracks, indices, 2) == NOTA_OK);
    verify_clip(engine, a, 0, 3, 2);
    verify_clip(engine, b, 0, 4, 2);
    assert(nota_engine_undo(engine) == NOTA_OK);
    verify_clip(engine, a, 0, 0, 2);
    CALL(nota_clips_block_cut);
    assert(nota_clips_copy_range(engine, tracks, 1, 30, 40) == NOTA_ERR_INVALID_ARG);
    assert(nota_clips_copy_range(engine, tracks, 1, 0.5, 1.5) == NOTA_OK);
    assert(nota_clips_block_count(engine) == 1);
    assert(nota_clips_block_paste(engine, 3.5, -1) == 1);
    verify_clip(engine, a, 1, 3, 0.5);
    verify_clip(engine, a, 2, 4.5, 0.5);
    verify_clip(engine, a, 3, 3.5, 1);
    CALL(nota_clips_copy_range);
    assert(nota_clips_cut_range(engine, tracks, 1, 0.5, 1.5) == NOTA_OK);
    verify_clip(engine, a, 0, 0, 0.5);
    verify_clip(engine, a, 1, 1.5, 0.5);
    CALL(nota_clips_cut_range);

    double at[] = {1.0};
    assert(nota_clips_block_copy_at(engine, tracks, indices, tracks, at, 1) == NOTA_OK);
    assert(nota_clips_last_placed(engine, out_track, out_clip, 2) == 1);
    verify_clip(engine, a, out_clip[0], 1.0, 0.5);
    at[0] = 0.25;
    assert(nota_clips_block_copy_at(engine, tracks, indices, tracks, at, 1) == NOTA_ERR_INVALID_ARG);
    CALL(nota_clips_block_copy_at);
    at[0] = 6.0;
    assert(nota_clips_block_link_at(engine, tracks, indices, &b, at, 1) == NOTA_OK);
    assert(nota_clips_last_placed(engine, out_track, out_clip, 2) == 1 && out_track[0] == b);
    uint64_t shared = nota_clip_source_id(engine, a, 0);
    assert(shared && nota_clip_source_id(engine, b, out_clip[0]) == shared);
    verify_clip(engine, b, out_clip[0], 6, 0.5);
    CALL(nota_clips_block_link_at);

    at[0] = 7.0;
    assert(nota_clips_block_move(engine, tracks, indices, tracks, at, 1) == NOTA_OK);
    assert(nota_clips_last_placed(engine, out_track, out_clip, 2) == 1 && out_clip[0] == 0);
    verify_clip(engine, a, 0, 7, 0.5);
    assert(nota_clip_source_id(engine, a, 0) == shared);
    CALL(nota_clips_block_move);

    assert(nota_clips_to_session(engine, tracks, indices, 1, 8) == 8);
    assert(nota_session_scene_count(engine) >= 9);
    EQ(nota_session_slot_length(engine, a, 8), 0.5);
    CALL(nota_clips_to_session);
    assert(nota_clips_block_copy(engine, tracks, indices, 1) == NOTA_OK);
    assert(nota_clips_block_paste_to_session(engine, b, 9) == 9);
    EQ(nota_session_slot_length(engine, b, 9), 0.5);
    CALL(nota_clips_block_paste_to_session);
}

static void audio_occurrence(NotaEngine *engine, const char *path) {
    int32_t source = nota_engine_add_audio_track(engine);
    int32_t destination = nota_engine_add_audio_track(engine);
    assert(nota_track_add_audio_clip_ex(engine, source, path, 5.0, 0.0, 0, 0.5f) == 0);
    assert(nota_clip_set_arrangement_loop(engine, source, 0, 0.0, 0.125, 0.03125, 1.0, 1) == NOTA_OK);
    assert(nota_clip_make_loop_occurrence_unique(engine, source, 0, 5.2) == 1);
    NotaClipInfo info = {0};
    double start, end, phase;
    assert(nota_track_get_clip_info(engine, source, 1, &info) && info.kind == 0);
    EQ(info.start_beat, 5.09375);
    EQ(info.length_beats, 0.125);
    assert(nota_clip_get_arrangement_loop(engine, source, 1, &start, &end, &phase));
    EQ(start, 0.0);
    EQ(end, 0.125);
    EQ(phase, 0.0);
    int32_t fades;
    assert(nota_clip_audio_loop_timing(engine, source, 1, &start, &end, &fades));
    EQ(start, 0.09375);
    EQ(end, 1.0);
    assert(fades == 3);
    uint64_t group = nota_clip_source_id(engine, source, 0);
    assert(group && !nota_clip_source_id(engine, source, 1) && nota_clip_source_id(engine, source, 2) == group);
    assert(nota_clip_copy(engine, source, 1) == NOTA_OK);
    assert(nota_clip_clipboard_kind(engine) == 0);
    assert(nota_clip_paste(engine, destination, 7.0) == 0);
    NotaAudioClipInfo audio = {0};
    assert(nota_track_get_audio_clip_info(engine, destination, 0, &audio) && audio.gain == 0.5f);
    EQ(audio.start_beat, 7.0);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    char path[1024];
    int len = snprintf(path, sizeof path, "%s/波形.wav", argv[1]);
    assert(len > 0 && (size_t)len < sizeof path);
    fixture(path);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    int32_t track = nota_engine_add_audio_track(engine);
    int32_t target = nota_engine_add_audio_track(engine);
    assert(track > 0 && target > 0);
    int32_t take = nota_track_restore_take(engine, track, path, 2, 9, 0.0, 256, 1024);
    assert(take > 0 && nota_track_restore_take(engine, track, NULL, 3, 9, 0, 0, 0) == -1);
    CALL(nota_track_restore_take);
    assert(nota_track_take_count(engine, track) == 1 && nota_track_take_count(engine, -1) == 0);
    CALL(nota_track_take_count);
    NotaTakeInfo info = {0};
    assert(nota_track_take_info(engine, track, 1, &info) == 0);
    assert(nota_track_take_info(engine, track, 0, &info) == 1);
    assert(info.id == take && info.number == 2 && info.group == 9 && info.reserved == 0);
    assert(info.origin_beat == 0.0 && info.source_offset_frames == 256.0 && info.length_frames == 1024);
    EQ(info.start_beat, 256.0 / 24000.0);
    EQ(info.length_beats, 1024.0 / 24000.0);
    CALL(nota_track_take_info);

    assert(nota_track_add_audio_clip_ex(engine, track, path, 0, 4801, 0, 1) == -1);
    assert(nota_track_add_audio_clip_ex(engine, track, path, 0.0, 256, 1024, 0.5f) == 0);
    CALL(nota_track_add_audio_clip_ex);
    NotaAudioClipInfo audio = {0};
    assert(nota_track_get_audio_clip_info(engine, track, 0, &audio) == 1);
    assert(audio.source_offset_frames == 256 && audio.length_frames == 1024 && audio.gain == 0.5f);
    assert(nota_track_get_audio_clip_info(engine, track, -1, &audio) == 0 && audio.length_frames == 1024);
    CALL(nota_track_get_audio_clip_info);
    assert(nota_clip_set_take_id(engine, track, 0, take) == NOTA_OK);
    assert(nota_track_get_audio_clip_info(engine, track, 0, &audio) == 1 && audio.sample_id == info.sample_id);
    CALL(nota_clip_set_take_id);
    assert(nota_clip_take_id(engine, track, 0) == take && nota_clip_take_id(engine, track, 44) == 0);
    CALL(nota_clip_take_id);
    NotaSampleInfo sample = {0};
    assert(nota_sample_get_info(engine, audio.sample_id, &sample) == 1);
    assert(sample.frames == 4800 && sample.channels == 2 && sample.sample_rate == 48000);
    assert(nota_sample_get_info(engine, -1, &sample) == 0);
    CALL(nota_sample_get_info);
    float pcm[650];
    assert(nota_sample_read(engine, audio.sample_id, NULL, 0) == 9600);
    assert(nota_sample_read(engine, audio.sample_id, pcm, 650) == 9600);
    assert(pcm[640] == 0.5f && pcm[641] == -0.25f && pcm[642] == 0.0f);
    CALL(nota_sample_read);
    float peaks[8];
    assert(nota_track_take_peaks(engine, track, 0, peaks, 4) == 4);
    assert(peaks[0] == 0.0f && peaks[1] == 0.125f && peaks[2] == 0.0f && peaks[3] == 0.0f);
    CALL(nota_track_take_peaks);

    assert(nota_track_take_delete(engine, track, take) == NOTA_OK);
    assert(nota_track_take_count(engine, track) == 0 && nota_clip_take_id(engine, track, 0) == 0);
    assert(nota_track_take_delete(engine, track, take) == NOTA_ERR_INVALID_ARG);
    CALL(nota_track_take_delete);
    assert(nota_clip_set_name(engine, track, 0, "独立クリップ") == NOTA_OK);
    assert(nota_clip_set_name(engine, track, 0, "\xff") == NOTA_ERR_INVALID_ARG);
    CALL(nota_clip_set_name);
    char name[64];
    assert(nota_clip_get_name(engine, track, 0, NULL, 0) == strlen("独立クリップ"));
    assert(nota_clip_get_name(engine, track, 0, name, sizeof name) == strlen("独立クリップ"));
    assert(strcmp(name, "独立クリップ") == 0);
    CALL(nota_clip_get_name);
    assert(nota_clip_set_active(engine, track, 0, 0) == NOTA_OK);
    NotaClipInfo clip = {0};
    assert(nota_track_get_clip_info(engine, track, 0, &clip) == 1 && clip.active == 0);
    assert(nota_clip_set_active(engine, track, 0, 1) == NOTA_OK);
    CALL(nota_clip_set_active);
    assert(nota_clip_set_gain(engine, track, 0, NAN) == NOTA_ERR_INVALID_ARG);
    assert(nota_clip_set_gain(engine, track, 0, 0.25f) == NOTA_OK);
    assert(nota_track_get_audio_clip_info(engine, track, 0, &audio) && audio.gain == 0.25f);
    CALL(nota_clip_set_gain);
    assert(nota_clip_set_pitch(engine, track, 0, 12.0f) == NOTA_OK);
    assert(nota_track_get_audio_clip_info(engine, track, 0, &audio) && audio.pitch_semitones == 12.0f);
    CALL(nota_clip_set_pitch);
    assert(nota_clip_set_reverse(engine, track, 0, 1) == NOTA_OK);
    assert(nota_track_get_audio_clip_info(engine, track, 0, &audio) && audio.reversed == 1);
    CALL(nota_clip_set_reverse);
    assert(nota_clip_set_source_region(engine, track, 0, -30.0, 30) == NOTA_OK);
    assert(nota_track_get_audio_clip_info(engine, track, 0, &audio) && audio.source_offset_frames == 0 && audio.length_frames == 256);
    CALL(nota_clip_set_source_region);
    assert(nota_clip_restore_source_id(engine, track, 0, UINT64_C(9223372036854775999)) == NOTA_OK);
    assert(nota_clip_source_id(engine, track, 0) == UINT64_C(9223372036854775999));
    CALL(nota_clip_restore_source_id);
    CALL(nota_clip_source_id);
    assert(nota_clip_make_unique(engine, track, 0) == NOTA_OK && nota_clip_source_id(engine, track, 0) == 0);
    CALL(nota_clip_make_unique);

    assert(nota_clip_set_arrangement_loop(engine, track, 0, 0.1, 0.2, -0.05, 0.6, 0) == NOTA_OK);
    assert(nota_clip_set_arrangement_loop(engine, track, 0, 0.1, 0.09, 0, 0.6, 0) == NOTA_ERR_INVALID_ARG);
    CALL(nota_clip_set_arrangement_loop);
    double a,b,offset;
    assert(nota_clip_get_arrangement_loop(engine, track, 0, &a, &b, &offset) == 1 && a == 0.1 && b == 0.2 && offset == -0.05);
    CALL(nota_clip_get_arrangement_loop);
    assert(nota_clip_restore_audio_loop_timing(engine, track, 0, 0.125, 0.5, 7) == NOTA_OK);
    CALL(nota_clip_restore_audio_loop_timing);
    int32_t fades;
    assert(nota_clip_audio_loop_timing(engine, track, 0, &offset, &b, &fades) == 1 && offset == 0.125 && b == 0.5 && fades == 3);
    CALL(nota_clip_audio_loop_timing);
    assert(nota_clip_clear_arrangement_loop(engine, track, 0, 0) == NOTA_OK);
    assert(!nota_clip_get_arrangement_loop(engine, track, 0, &a, &b, &offset));
    assert(!nota_clip_audio_loop_timing(engine, track, 0, &offset, &b, &fades));
    CALL(nota_clip_clear_arrangement_loop);

    const double src[] = { 0.0, 128.0, 256.0 }, beat[] = { 0.0, 0.25, 0.5 };
    assert(nota_clip_set_warp_markers(engine, track, 0, src, beat, 3) == NOTA_OK);
    assert(nota_clip_set_warp_markers(engine, track, 0, NULL, beat, 3) == NOTA_ERR_INVALID_ARG);
    CALL(nota_clip_set_warp_markers);
    double marker[3];
    assert(nota_clip_get_warp_markers(engine, track, 0, NULL, NULL, 0) == 3);
    assert(nota_clip_get_warp_markers(engine, track, 0, marker, NULL, 3) == 3 && marker[1] == 128.0);
    CALL(nota_clip_get_warp_markers);
    assert(nota_clip_set_warp(engine, track, 0, 1, 5) == NOTA_OK);
    assert(nota_track_get_audio_clip_info(engine, track, 0, &audio) && audio.warp_enabled && audio.warp_mode == 5);
    CALL(nota_clip_set_warp);
    assert(nota_clip_set_warp_length(engine, track, 0, 0.75) == NOTA_OK);
    assert(nota_track_get_audio_clip_info(engine, track, 0, &audio) && audio.warp_beats == 0.75);
    CALL(nota_clip_set_warp_length);
    assert(nota_clip_set_warp_trim(engine, track, 0, 0.125, 0.5) == NOTA_OK);
    assert(nota_track_get_audio_clip_info(engine, track, 0, &audio) && audio.warp_play_start == 0.125 && audio.warp_play_end == 0.5);
    CALL(nota_clip_set_warp_trim);
    assert(nota_clip_move(engine, track, 0, 3.0) == NOTA_OK);
    assert(nota_track_get_audio_clip_info(engine, track, 0, &audio) && audio.start_beat == 3.0);
    CALL(nota_clip_move);
    assert(nota_clip_move_to_track(engine, track, 0, target, 1.0) == NOTA_OK);
    assert(nota_track_get_audio_clip_info(engine, target, 0, &audio) && audio.start_beat == 1.0);
    assert(nota_track_get_audio_clip_info(engine, track, 0, &audio) == 0);
    CALL(nota_clip_move_to_track);
    assert(nota_clip_duplicate(engine, target, 0) == 1);
    assert(nota_track_get_audio_clip_info(engine, target, 1, &audio) && audio.start_beat == 1.375);
    CALL(nota_clip_duplicate);
    assert(nota_clip_delete(engine, target, 1) == NOTA_OK);
    assert(nota_track_get_audio_clip_info(engine, target, 1, &audio) == 0);
    CALL(nota_clip_delete);
    clipboard(engine, target);
    block_clipboard(engine);
    audio_occurrence(engine, path);
    nota_engine_destroy(engine);
    layouts();
    return 0;
}
