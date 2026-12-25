// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

enum { RATE = 48000, SOURCE = 6000, BOUNCE = 24000 };

static int near(double a, double b) { return fabs(a - b) <= 1e-6; }

static void u16(FILE *out, unsigned value) {
    fputc(value & 255, out);
    fputc((value >> 8) & 255, out);
}

static void u32(FILE *out, unsigned value) {
    u16(out, value);
    u16(out, value >> 16);
}

static FILE *wave(const char *path, unsigned format, unsigned width, unsigned frames) {
    unsigned block = 2 * width;
    FILE *out = fopen(path, "wb");
    assert(out && fwrite("RIFF", 1, 4, out) == 4);
    u32(out, 36 + frames * block);
    assert(fwrite("WAVEfmt ", 1, 8, out) == 8);
    u32(out, 16);
    u16(out, format);
    u16(out, 2);
    u32(out, RATE);
    u32(out, RATE * block);
    u16(out, block);
    u16(out, 8 * width);
    assert(fwrite("data", 1, 4, out) == 4);
    u32(out, frames * block);
    return out;
}

static void path(const char *directory, const char *name, char out[4096]) {
    int length = snprintf(out, 4096, "%s/%s", directory, name);
    assert(length > 0 && length < 4096);
}

static void fixture(const char *name) {
    FILE *out = wave(name, 1, 2, SOURCE);
    for (int i = 0; i < SOURCE; ++i) {
        u16(out, i == 1000 ? 16384 : 0);
        u16(out, i == 1000 ? (unsigned)-8192 : 0);
    }
    assert(fclose(out) == 0);
}

static NotaEngine *engine(void) {
    NotaEngine *e = nota_engine_create();
    assert(e && nota_engine_set_offline_render(e, 1, RATE) == NOTA_OK);
    assert(nota_transport_set_bpm(e, 120) == NOTA_OK);
    return e;
}

static void render(NotaEngine *e, float pcm[BOUNCE * 2]) {
    assert(nota_transport_seek(e, 0) == NOTA_OK && nota_transport_play(e) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, pcm, BOUNCE, RATE) == NOTA_OK);
    assert(nota_transport_stop(e) == NOTA_OK);
    for (int i = 0; i < BOUNCE * 2; ++i) assert(isfinite(pcm[i]));
}

static void equal_pcm(const float *a, const float *b, int samples) {
    for (int i = 0; i < samples; ++i) {
        if (!near(a[i], b[i])) fprintf(stderr, "PCM mismatch frame %d, channel %d: %.8f / %.8f\n",
            i / 2, i % 2, a[i], b[i]);
        assert(near(a[i], b[i]));
    }
}

static void persist_as_wav(const char *filename, const float *pcm, unsigned frames) {
    FILE *out = wave(filename, 3, 4, frames);
    for (unsigned i = 0; i < frames * 2; ++i) {
        uint32_t bits;
        memcpy(&bits, &pcm[i], sizeof bits);
        u32(out, bits);
    }
    assert(fclose(out) == 0);
}

static void imports(const char *directory) {
    char original[4096], moved[4096];
    path(directory, "import.wav", original);
    path(directory, "import-moved.wav", moved);
    fixture(original);
    NotaEngine *e = engine();
    int track = nota_engine_add_audio_track(e);
    assert(track >= 0);
    NotaAudioImport *job = nota_audio_import_open(original);
    assert(job && nota_track_add_imported_clip(e, track, job, 0.125) == -1);
    assert(nota_audio_import_step(job, 91) > 0 && nota_track_add_imported_clip(e, track, job, 0.125) == -1);
    int step;
    do { step = nota_audio_import_step(job, 1024); } while (step > 0);
    assert(step == 0);
    assert(rename(original, moved) == 0);
    assert(nota_track_add_imported_clip(e, track, NULL, 0) == -1);
    assert(nota_track_add_imported_clip(e, -1, job, 0) == -1);
    assert(nota_track_add_imported_clip(e, track, job, 0.125) == 0);
    assert(nota_track_add_imported_clip(e, track, job, 0.625) == 1);
    NotaEngine *pickup = engine();
    int early_track = nota_engine_add_audio_track(pickup);
    NotaAudioClipInfo early = {0};
    float early_pcm[BOUNCE * 2];
    assert(early_track >= 0 && nota_track_add_imported_clip(pickup, early_track, job, -0.01) == 0);
    assert(nota_track_get_audio_clip_info(pickup, early_track, 0, &early) && near(early.start_beat, -0.01));
    render(pickup, early_pcm);
    assert(near(early_pcm[1520], 0.35355339));
    nota_engine_destroy(pickup);
    nota_audio_import_close(job);
    assert(remove(moved) == 0);
    NotaAudioClipInfo a = {0}, b = {0};
    assert(nota_track_get_audio_clip_info(e, track, 0, &a) && nota_track_get_audio_clip_info(e, track, 1, &b));
    assert(a.sample_id == b.sample_id && a.source_offset_frames == 0 && near(a.start_beat, 0.125));
    float pcm[BOUNCE * 2], replay[BOUNCE * 2];
    render(e, pcm);
    assert(near(pcm[8000], 0.35355339) && near(pcm[8001], -0.17677669) && near(pcm[32000], pcm[8000]));
    assert(nota_engine_undo(e) == NOTA_OK && !nota_track_get_audio_clip_info(e, track, 1, &b));
    assert(nota_engine_redo(e) == NOTA_OK && nota_track_get_audio_clip_info(e, track, 1, &b));
    render(e, replay);
    equal_pcm(pcm, replay, BOUNCE * 2);
    nota_engine_destroy(e);
    puts("call nota_track_add_imported_clip");
}

static void consolidate(const char *directory) {
    char filename[4096], saved[4096];
    path(directory, "clip.wav", filename);
    path(directory, "bounce.wav", saved);
    fixture(filename);
    NotaEngine *e = engine();
    int audio = nota_engine_add_audio_track(e);
    int midi = nota_engine_add_empty_instrument_track(e);
    int empty = nota_engine_add_audio_track(e);
    assert(audio >= 0 && midi >= 0 && empty >= 0);
    assert(nota_track_add_audio_clip_ex(e, audio, filename, 0.125, 0, SOURCE, 0.5) == 0);
    assert(nota_track_add_audio_clip_ex(e, audio, filename, 0.625, 0, SOURCE, 1) == 1);
    assert(nota_clip_set_name(e, audio, 0, "first audio") == NOTA_OK);
    assert(nota_track_add_midi_clip(e, midi, 0, 0.5) == 0);
    assert(nota_track_add_midi_clip(e, midi, 0.75, 0.5) == 1);
    assert(nota_track_add_midi_clip(e, midi, 1.5, 0.25) == 2);
    NotaNoteData first = {.pitch = 60, .velocity = 0.8f, .start_beat = 0.125, .length_beats = 0.25};
    NotaNoteData second = {.pitch = 65, .velocity = 0.75f, .start_beat = 0.125, .length_beats = 0.25};
    NotaAutomationPoint envelope = {.beat = 0, .value = 0.5f};
    NotaAutomationPoint sustain = {.beat = 0.125, .value = 1.0f};
    assert(nota_clip_set_notes(e, midi, 0, &first, 1) == NOTA_OK);
    assert(nota_clip_set_notes(e, midi, 1, &second, 1) == NOTA_OK);
    assert(nota_midi_clip_env_set(e, midi, 0, 0, &envelope, 1) == NOTA_OK);
    assert(nota_midi_clip_ctl_set(e, midi, 0, 64, &sustain, 1) == NOTA_OK);

    int32_t tracks[] = {midi, empty, audio};
    assert(nota_clips_consolidate_range(e, tracks, 3, 2, 3) == NOTA_ERR_INVALID_ARG);
    assert(nota_clips_consolidate_range(e, tracks, 3, 1, 1) == NOTA_ERR_INVALID_ARG);
    float before[BOUNCE * 2], after[BOUNCE * 2], baked[BOUNCE * 2];
    render(e, before);
    assert(nota_clips_consolidate_range(e, tracks, 3, -0.5, 1) == NOTA_OK);
    int32_t ids[2], clips[2];
    NotaClipInfo info = {0};
    assert(nota_clips_last_placed(e, ids, clips, 2) == 2 &&
        ids[0] == audio && clips[0] == 0 && ids[1] == midi && clips[1] == 2);
    assert(!nota_track_get_clip_info(e, empty, 0, &info));
    assert(nota_track_get_clip_info(e, midi, 0, &info) && near(info.start_beat, 1) && near(info.length_beats, 0.25));
    assert(nota_track_get_clip_info(e, midi, 2, &info) && near(info.start_beat, 0) && near(info.length_beats, 1));
    NotaNoteData notes[2] = {0};
    assert(nota_clip_get_notes(e, midi, 2, notes, 2) == 2);
    assert(notes[0].pitch == 60 && near(notes[0].velocity, 0.4));
    assert(notes[1].pitch == 65 && near(notes[1].start_beat, 0.875) && near(notes[1].length_beats, 0.125));
    NotaAutomationPoint points[4] = {0};
    assert(nota_midi_clip_ctl_get(e, midi, 2, 64, points, 4) == 2 &&
        near(points[0].beat, 0.125) && near(points[0].value, 1) && near(points[1].beat, 0.5) && near(points[1].value, 0));
    NotaAudioClipInfo sample = {0};
    char name[32];
    assert(nota_clip_get_name(e, audio, 0, name, sizeof name) > 0 && strcmp(name, "first audio") == 0);
    assert(nota_track_get_audio_clip_info(e, audio, 0, &sample) && sample.length_frames == BOUNCE && !sample.warp_enabled);
    assert(nota_sample_read(e, sample.sample_id, baked, BOUNCE * 2) == BOUNCE * 2);
    assert(near(baked[8000], 0.25) && near(baked[8001], -0.125) && near(baked[32000], 0.5) && near(baked[20000], 0));
    render(e, after);
    equal_pcm(before, after, BOUNCE * 2);
    assert(nota_engine_undo(e) == NOTA_OK && nota_track_get_audio_clip_info(e, audio, 1, &sample));
    assert(nota_engine_redo(e) == NOTA_OK && !nota_track_get_audio_clip_info(e, audio, 1, &sample));
    render(e, after);
    equal_pcm(before, after, BOUNCE * 2);
    persist_as_wav(saved, baked, BOUNCE);
    nota_engine_destroy(e);

    e = engine();
    audio = nota_engine_add_audio_track(e);
    assert(audio >= 0 && nota_track_add_audio_clip_ex(e, audio, saved, 0, 0, BOUNCE, 1) == 0);
    render(e, after);
    equal_pcm(before, after, BOUNCE * 2);
    nota_engine_destroy(e);
}

static void warped(const char *directory) {
    char filename[4096];
    path(directory, "warp.wav", filename);
    fixture(filename);
    NotaEngine *e = engine();
    int32_t track = nota_engine_add_audio_track(e);
    assert(track >= 0 && nota_track_add_audio_clip_ex(e, track, filename, 0.125, 0, SOURCE, 1) == 0);
    assert(nota_clip_set_warp(e, track, 0, 1, 5) == NOTA_OK);
    assert(nota_clip_set_warp_length(e, track, 0, 0.25) == NOTA_OK);
    double frames[] = {0, SOURCE}, beats[] = {0, 0.25};
    assert(nota_clip_set_warp_markers(e, track, 0, frames, beats, 2) == NOTA_OK);
    float before[BOUNCE * 2], after[BOUNCE * 2];
    render(e, before);
    assert(nota_clips_consolidate_range(e, &track, 1, 0, 0.5) == NOTA_OK);
    NotaAudioClipInfo sample = {0};
    assert(nota_track_get_audio_clip_info(e, track, 0, &sample) && sample.warp_enabled &&
        sample.warp_mode == 5 && near(sample.warp_beats, 0.5) && sample.length_frames == BOUNCE / 2);
    render(e, after);
    equal_pcm(before, after, BOUNCE * 2);
    nota_engine_destroy(e);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    imports(argv[1]);
    consolidate(argv[1]);
    warped(argv[1]);
    puts("call nota_clips_consolidate_range");
}
