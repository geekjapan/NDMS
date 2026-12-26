// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { RATE = 48000, FRAMES = 24000, QUARTER = 6000, BUCKETS = 4 };
#define CHECK(call, condition) do { \
    if (condition) puts("call " #call); \
    else fprintf(stderr, "MISMATCH " #call " at line %d: %s\n", __LINE__, #condition); \
} while (0)

static void write_u16(FILE *file, unsigned value) {
    fputc(value & 255, file);
    fputc((value >> 8) & 255, file);
}

static void write_u32(FILE *file, unsigned value) {
    write_u16(file, value);
    write_u16(file, value >> 16);
}

static void fixture(const char *directory, const char *name, int level, char path[4096]) {
    int size = snprintf(path, 4096, "%s/%s.wav", directory, name);
    assert(size > 0 && size < 4096);
    FILE *out = fopen(path, "wb");
    assert(out);
    assert(fwrite("RIFF", 1, 4, out) == 4);
    write_u32(out, 36 + FRAMES * 4);
    assert(fwrite("WAVEfmt ", 1, 8, out) == 8);
    write_u32(out, 16);
    write_u16(out, 1);
    write_u16(out, 2);
    write_u32(out, RATE);
    write_u32(out, RATE * 4);
    write_u16(out, 4);
    write_u16(out, 16);
    assert(fwrite("data", 1, 4, out) == 4);
    write_u32(out, FRAMES * 4);
    const int peaks[] = {16384, -8192, 12288, -16384};
    for (int frame = 0; frame < FRAMES; ++frame) {
        int left = level != 0 ? level : (frame % QUARTER == 1000 ? peaks[frame / QUARTER] : 0);
        write_u16(out, (unsigned)left);
        write_u16(out, (unsigned)(-left / 2));
    }
    assert(fclose(out) == 0);
}

static int near(double a, double b) { return fabs(a - b) <= 1e-6; }

static NotaEngine *engine(void) {
    NotaEngine *e = nota_engine_create();
    assert(e && nota_transport_set_bpm(e, 120) == NOTA_OK);
    return e;
}

static int32_t audio(NotaEngine *e, const char *file, int32_t offset, int32_t length) {
    int32_t track = nota_engine_add_audio_track(e);
    assert(track >= 0 && nota_track_add_audio_clip_ex(e, track, file, 0, offset, length, 1) == 0);
    return track;
}

static int clip_is(NotaEngine *e, int32_t track, int32_t clip, double start, double length) {
    NotaClipInfo info = {0};
    return nota_track_get_clip_info(e, track, clip, &info) == 1 &&
        near(info.start_beat, start) && near(info.length_beats, length);
}

static int has_clip(NotaEngine *e, int32_t track, double start, double length) {
    NotaClipInfo info = {0};
    for (int index = 0; nota_track_get_clip_info(e, track, index, &info) == 1; ++index)
        if (near(info.start_beat, start) && near(info.length_beats, length)) return 1;
    return 0;
}

static void render(NotaEngine *e, float *pcm) {
    assert(nota_transport_seek(e, 0) == NOTA_OK && nota_transport_play(e) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, pcm, FRAMES, RATE) == NOTA_OK);
    assert(nota_transport_stop(e) == NOTA_OK);
    for (int i = 0; i < FRAMES * 2; ++i) assert(isfinite(pcm[i]));
}

static int same_pcm(const float *a, const float *b) {
    for (int i = 0; i < FRAMES * 2; ++i) if (!near(a[i], b[i])) return 0;
    return 1;
}

static int full(const float *p) {
    return near(p[1], 0.125) && near(p[2], -0.0625) && near(p[5], 0.09375) && near(p[6], -0.125);
}

static void waveform(const char *file) {
    NotaEngine *e = engine();
    int32_t track = audio(e, file, QUARTER, QUARTER * 2);
    float peaks[BUCKETS * 2 + 1] = {0}, rms[BUCKETS] = {0};
    double rate = 0;
    float mono[1002] = {0};
    mono[1001] = 123;
    int size = nota_clip_audio_mono(e, track, 0, NULL, 0, &rate);
    int written = nota_clip_audio_mono(e, track, 0, mono, 1001, &rate);
    CHECK(nota_clip_audio_mono, size == QUARTER * 2 && written == 1001 && rate == RATE &&
        near(mono[1000], -0.0625) && mono[1001] == 123 &&
        nota_clip_audio_mono(e, track, -1, NULL, 0, NULL) == 0);

    peaks[BUCKETS * 2] = 123;
    int bins = nota_clip_get_peaks(e, track, 0, peaks, 2);
    CHECK(nota_clip_get_peaks, bins == 2 && near(peaks[0], -0.0625) && near(peaks[3], 0.09375) &&
        nota_clip_get_peaks(e, track, -1, peaks, 2) == 0);
    bins = nota_clip_get_source_peaks(e, track, 0, peaks, BUCKETS);
    CHECK(nota_clip_get_source_peaks, bins == BUCKETS && full(peaks) && peaks[BUCKETS * 2] == 123 &&
        nota_clip_get_source_peaks(e, track, -1, peaks, BUCKETS) == 0);
    bins = nota_clip_get_source_peaks_range(e, track, 0, QUARTER * 3, FRAMES, peaks, 1);
    CHECK(nota_clip_get_source_peaks_range, bins == 1 && near(peaks[0], -0.125) && near(peaks[1], 0) &&
        nota_clip_get_source_peaks_range(e, track, -1, 0, 1, peaks, 1) == 0);
    bins = nota_clip_get_levels(e, track, 0, NOTA_CLIP_LEVELS_SOURCE | NOTA_CLIP_LEVELS_LEFT,
                                0, 0, peaks, rms, BUCKETS);
    CHECK(nota_clip_get_levels, bins == BUCKETS && near(peaks[1], 0.5) && near(peaks[6], -0.5) &&
        near(rms[0], 0.5 / sqrt(QUARTER)) && near(rms[3], rms[0]) &&
        nota_clip_get_levels(e, track, -1, NOTA_CLIP_LEVELS_SOURCE, 0, 0, peaks, rms, BUCKETS) == 0);

    int32_t warped = audio(e, file, 0, FRAMES);
    assert(nota_clip_set_warp(e, warped, 0, 1, 5) == NOTA_OK);
    assert(nota_clip_set_warp_length(e, warped, 0, 1) == NOTA_OK);
    double frames[] = {0, FRAMES}, beats[] = {0, 1};
    assert(nota_clip_set_warp_markers(e, warped, 0, frames, beats, 2) == NOTA_OK);
    bins = nota_clip_get_warp_full_peaks(e, warped, 0, peaks, BUCKETS);
    CHECK(nota_clip_get_warp_full_peaks, bins == BUCKETS && full(peaks) &&
        nota_clip_get_warp_full_peaks(e, warped, -1, peaks, BUCKETS) == 0);
    bins = nota_clip_get_warp_peaks_range(e, warped, 0, 0.25, 0.5, peaks, 1);
    CHECK(nota_clip_get_warp_peaks_range, bins == 1 && near(peaks[0], -0.0625) && near(peaks[1], 0) &&
        nota_clip_get_warp_peaks_range(e, warped, -1, 0, 1, peaks, BUCKETS) == 0);

    NotaRetainedAudioTiming timing = {0, 120, 0, 0.5};
    assert(nota_clip_restore_retained_audio_timing(e, warped, 0, &timing, NULL, 0) == NOTA_OK);
    bins = nota_clip_retained_warp_peaks(e, warped, 0, 0, 1, peaks, BUCKETS, rms);
    fprintf(stderr, "OBS retained %d %.8g %.8g %.8g %.8g rms %.8g\n",
        bins, peaks[1], peaks[2], peaks[5], peaks[6], rms[0]);
    CHECK(nota_clip_retained_warp_peaks, bins == BUCKETS && full(peaks) &&
        rms[0] > 0 && isfinite(rms[0]) &&
        nota_clip_retained_warp_peaks(e, warped, -1, 0, 1, peaks, BUCKETS, rms) == 0);
    nota_engine_destroy(e);
}

static void editing(const char *file, const char *level) {
    NotaEngine *e = engine();
    int32_t track = audio(e, file, QUARTER, QUARTER * 2);
    NotaAudioClipInfo info = {0};
    NotaResult result = nota_clip_resize_audio(e, track, 0, 0, 0.75);
    int exists = nota_track_get_audio_clip_info(e, track, 0, &info);
    CHECK(nota_clip_resize_audio, result == NOTA_OK && exists && !info.warp_enabled &&
        info.source_offset_frames == QUARTER && info.length_frames == 18000 &&
        nota_clip_resize_audio(e, track, -1, 0, 1) == NOTA_ERR_INVALID_ARG);

    track = audio(e, file, 0, FRAMES);
    result = nota_clip_stretch_audio(e, track, 0, 2, 2);
    exists = nota_track_get_audio_clip_info(e, track, 0, &info);
    CHECK(nota_clip_stretch_audio, result == NOTA_OK && exists && info.warp_enabled &&
        clip_is(e, track, 0, 2, 2) && nota_clip_stretch_audio(e, track, -1, 1, 2) == NOTA_ERR_INVALID_ARG);

    track = nota_engine_add_empty_instrument_track(e);
    assert(track >= 0 && nota_track_add_midi_clip(e, track, 0, 2) == 0);
    NotaNoteData note = {.pitch = 60, .velocity = 0.5f, .start_beat = 0.5, .length_beats = 0.25};
    NotaExprPoint curve[] = {{0, .125f, .75f}, {9, 1.f, 1234.f}};
    note.expr_id = nota_note_expr_create(e, curve, 2);
    assert(note.expr_id > 0);
    NotaNoteData pair[] = {note, note};
    pair[1].pitch = 62;
    assert(nota_clip_set_notes(e, track, 0, pair, 2) == NOTA_OK);
    result = nota_clip_stretch_midi(e, track, 0, 1, 4);
    NotaNoteData shifted[2] = {0};
    int count = nota_clip_get_notes(e, track, 0, shifted, 2);
    CHECK(nota_clip_stretch_midi, result == NOTA_OK && clip_is(e, track, 0, 1, 4) && count == 2 &&
        near(shifted[0].start_beat, 1) && near(shifted[0].length_beats, 0.5) &&
        shifted[0].expr_id != note.expr_id && shifted[0].expr_id == shifted[1].expr_id &&
        nota_note_expr_points(e, shifted[0].expr_id, curve, 2) == 2 &&
        near(curve[0].beat, .25) && near(curve[1].beat, 1.0) && near(curve[1].value, 1234) &&
        nota_note_expr_points(e, note.expr_id, curve, 2) == 2 && near(curve[0].beat, .125) &&
        nota_clip_stretch_midi(e, track, -1, 0, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_undo(e) == NOTA_OK && nota_clip_get_notes(e, track, 0, shifted, 2) == 2);
    assert(shifted[0].expr_id == note.expr_id && shifted[1].expr_id == note.expr_id);

    track = nota_engine_add_empty_instrument_track(e);
    assert(track >= 0 && nota_track_add_midi_clip(e, track, 0, 4) == 0);
    result = nota_clip_trim(e, track, 0, 1, 2);
    CHECK(nota_clip_trim, result == NOTA_OK && clip_is(e, track, 0, 1, 2) &&
        nota_clip_trim(e, track, -1, 1, 2) == NOTA_ERR_INVALID_ARG);
    int right = nota_clip_split(e, track, 0, 2);
    CHECK(nota_clip_split, right == 1 && clip_is(e, track, 0, 1, 1) && clip_is(e, track, 1, 2, 1) &&
        nota_clip_split(e, track, 0, 5) == -1);

    NotaAutomationPoint point = {0.25, 0.4f, 0};
    assert(nota_midi_clip_ctl_set(e, track, 0, 74, &point, 1) == NOTA_OK);
    assert(nota_midi_clip_ctl_set(e, track, 0, 1, &point, 1) == NOTA_OK);
    int32_t controls[] = {-1, -1, 123};
    int query = nota_midi_clip_ctl_list(e, track, 0, NULL, 0);
    int listed = nota_midi_clip_ctl_list(e, track, 0, controls, 2);
    CHECK(nota_midi_clip_ctl_list, query == 2 && listed == 2 && controls[0] == 1 && controls[1] == 74 &&
        controls[2] == 123 && nota_midi_clip_ctl_list(e, track, -1, controls, 2) == 0);

    int32_t a = nota_engine_add_empty_instrument_track(e);
    int32_t b = nota_engine_add_empty_instrument_track(e);
    assert(a >= 0 && b >= 0);
    assert(nota_track_add_midi_clip(e, a, 0, 4) == 0 && nota_track_add_midi_clip(e, b, 0, 4) == 0);
    int32_t tracks[] = {a, b};
    result = nota_clips_split_range(e, tracks, 2, 1, 3);
    CHECK(nota_clips_split_range, result == NOTA_OK && clip_is(e, a, 0, 0, 1) &&
        clip_is(e, a, 1, 1, 2) && clip_is(e, b, 2, 3, 1) &&
        nota_clips_split_range(e, tracks, 2, 5, 6) == NOTA_ERR_INVALID_ARG);
    result = nota_clips_delete_range(e, tracks, 2, 1, 3);
    CHECK(nota_clips_delete_range, result == NOTA_OK && clip_is(e, a, 0, 0, 1) && clip_is(e, b, 1, 3, 1) &&
        nota_clips_delete_range(e, tracks, 2, 1, 3) == NOTA_ERR_INVALID_ARG);
    double span = nota_clips_duplicate_range(e, tracks, 2, 0, 1);
    double absent = nota_clips_duplicate_range(e, tracks, 2, 8, 9);
    int copied_a = has_clip(e, a, 1, 1), copied_b = has_clip(e, b, 1, 1);
    int32_t recorded_audio = audio(e, file, 0, FRAMES);
    int32_t empty = nota_engine_add_empty_instrument_track(e);
    int32_t mixed[] = {a, recorded_audio, empty};
    double mixed_span = nota_clips_duplicate_range(e, mixed, 3, 0.25, 0.75);
    int copied_audio = 0;
    for (int index = 0; index < 4; ++index) {
        NotaAudioClipInfo info = {0};
        if (clip_is(e, recorded_audio, index, 0.75, 0.5) &&
            nota_track_get_audio_clip_info(e, recorded_audio, index, &info) == 1 &&
            info.source_offset_frames == QUARTER && info.length_frames == QUARTER * 2)
            copied_audio = 1;
    }
    fprintf(stderr, "OBS duplicate %.8g %d %d absent %.8g\n", span,
        copied_a, copied_b, absent);
    CHECK(nota_clips_duplicate_range, near(span, 1) && copied_a &&
        copied_b && absent == -1 && near(mixed_span, 0.5) &&
        has_clip(e, a, 0.75, 0.5) && copied_audio && !has_clip(e, empty, 0.75, 0.5));
    nota_engine_destroy(e);

    e = engine();
    track = audio(e, level, 0, FRAMES);
    nota_engine_set_split_fades(e, 0);
    right = nota_clip_split(e, track, 0, 0.5);
    assert(right >= 0);
    float before[FRAMES * 2], after[FRAMES * 2];
    render(e, before);
    int32_t first = 0;
    result = nota_clips_fade_splits(e, &track, &first, 1);
    render(e, after);
    fprintf(stderr, "OBS fades %d %.8g %.8g %.8g %.8g\n", result,
        before[FRAMES - 20], after[FRAMES - 20], before[FRAMES + 20], after[FRAMES + 20]);
    CHECK(nota_clips_fade_splits, result == NOTA_OK && fabsf(before[FRAMES - 20]) > fabsf(after[FRAMES - 20]) &&
        fabsf(before[FRAMES + 20]) > fabsf(after[FRAMES + 20]) && near(before[2000], after[2000]) &&
        nota_clips_fade_splits(e, &track, &first, 0) == NOTA_ERR_INVALID_ARG);
    nota_engine_destroy(e);
}

static void takes(const char *directory, const char *file, const char *level) {
    NotaEngine *e = engine();
    int32_t track = audio(e, level, 0, FRAMES / 2);
    assert(nota_track_add_audio_clip_ex(e, track, level, 0.5, FRAMES / 2, FRAMES / 2, 1) == 1);
    assert(nota_track_add_audio_clip_ex(e, track, level, 2, 0, FRAMES / 2, 1) == 2);
    int32_t edges[] = {2, 1, 3};
    NotaResult result = nota_track_restore_joined_edges(e, track, edges, 3);
    int32_t first = nota_clip_joined_edges(e, track, 0), second = nota_clip_joined_edges(e, track, 1);
    int32_t separated = nota_clip_joined_edges(e, track, 2);
    float joined[FRAMES * 2];
    render(e, joined);
    CHECK(nota_track_restore_joined_edges, result == NOTA_OK && first == 2 && second == 1 && separated == 0 &&
        nota_track_restore_joined_edges(e, track, NULL, 1) == NOTA_ERR_INVALID_ARG);
    CHECK(nota_clip_joined_edges, first == 2 && second == 1 && separated == 0 &&
        nota_clip_joined_edges(e, track, -1) == 0 && fabsf(joined[FRAMES]) > 0.15f &&
        near(joined[FRAMES - 2], joined[FRAMES]));
    nota_engine_destroy(e);

    e = engine();
    track = audio(e, level, 0, FRAMES);
    int32_t original = nota_track_restore_take(e, track, level, 1, 1, 0, 0, FRAMES);
    int32_t alternative = nota_track_restore_take(e, track, file, 2, 1, 0, 0, FRAMES);
    assert(original > 0 && alternative > 0 && original != alternative);
    assert(nota_clip_set_take_id(e, track, 0, original) == NOTA_OK);
    NotaResult outside = nota_track_take_comp(e, track, alternative, 2, 3);
    NotaResult substituted = nota_track_take_comp(e, track, alternative, 0.25, 0.75);
    float comp[FRAMES * 2], flat[FRAMES * 2];
    render(e, comp);
    fprintf(stderr, "OBS comp %.8g %.8g %.8g %.8g\n", comp[2000], comp[14000], comp[26000], comp[38000]);
    int audible = comp[2000] > 0 && comp[14000] < 0 && comp[26000] > 0 && comp[38000] > 0;
    CHECK(nota_track_take_comp, outside == NOTA_ERR_INVALID_ARG && substituted == NOTA_OK && audible);
    result = nota_track_takes_flatten(e, track);
    render(e, flat);
    char pcm_path[4096];
    int path_length = snprintf(pcm_path, sizeof pcm_path, "%s/flatten.f32le", directory);
    assert(path_length > 0 && (size_t)path_length < sizeof pcm_path);
    FILE *pcm = fopen(pcm_path, "wb");
    assert(pcm && fwrite(flat, sizeof *flat, FRAMES * 2, pcm) == FRAMES * 2);
    assert(fclose(pcm) == 0);
    fprintf(stderr, "OBS flatten %d count %d same %d\n",
        result, nota_track_take_count(e, track), same_pcm(comp, flat));
    CHECK(nota_track_takes_flatten, result == NOTA_OK && nota_track_take_count(e, track) == 0 &&
        audible && same_pcm(comp, flat) && nota_track_takes_flatten(e, track) == NOTA_ERR_INVALID_ARG);
    nota_engine_destroy(e);

    e = engine();
    track = nota_engine_add_audio_track(e);
    assert(nota_engine_set_offline_render(e, 1, RATE) == NOTA_OK);
    assert(track >= 0 && nota_transport_set_loop(e, 1, 0, 0.25) == NOTA_OK);
    float capture[QUARTER * 4] = {0};
    for (int i = 0; i < QUARTER; ++i) {
        capture[2 * i] = 0.25f;
        capture[2 * (i + QUARTER)] = -0.5f;
    }
    int recorded = nota_take_record_test(e, track, capture, QUARTER * 2, 0);
    int take_count = nota_track_take_count(e, track);
    int64_t lengths[4] = {-1, -1, -1, -1};
    for (int i = 0; i < take_count && i < 4; ++i) {
        NotaTakeInfo row = {0};
        if (nota_track_take_info(e, track, i, &row)) lengths[i] = row.length_frames;
    }
    fprintf(stderr, "OBS record exact boundary %d takes %d lengths %lld %lld %lld %lld\n",
        recorded, take_count, (long long)lengths[0], (long long)lengths[1],
        (long long)lengths[2], (long long)lengths[3]);
    NotaTakeInfo take = {0};
    int read = nota_track_take_info(e, track, 1, &take);
    CHECK(nota_take_record_test, recorded == 1 && take_count == 2 &&
        lengths[0] == QUARTER && read == 1 && take.length_frames == QUARTER &&
        nota_take_record_test(e, -1, capture, QUARTER, 0) == 0);
    nota_engine_destroy(e);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    char file[4096], level[4096];
    fixture(argv[1], "impulses", 0, file);
    fixture(argv[1], "constant", 8192, level);
    waveform(file);
    editing(file, level);
    takes(argv[1], file, level);
}
