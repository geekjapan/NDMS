/* SPDX-License-Identifier: AGPL-3.0-only */
#include <nota/nota_engine.h>
#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define OK(expression) assert((expression) == NOTA_OK)
#define CALL(symbol) puts("call " #symbol)

static void le(FILE *file, uint32_t value, unsigned bytes) {
    for (unsigned i = 0; i < bytes; ++i) assert(fputc((value >> (8 * i)) & 255, file) != EOF);
}

static void field(FILE *file, const char *value) {
    assert(fwrite(value, 1, strlen(value), file) == strlen(value));
}

static void wave(const char *path) {
    FILE *f = fopen(path, "wb");
    assert(f);
    field(f, "RIFF"); le(f, 36 + 2048 * 4, 4); field(f, "WAVEfmt ");
    le(f, 16, 4); le(f, 1, 2); le(f, 2, 2); le(f, 48000, 4);
    le(f, 192000, 4); le(f, 4, 2); le(f, 16, 2);
    field(f, "data"); le(f, 2048 * 4, 4);
    for (unsigned i = 0; i < 2048; ++i) {
        le(f, i == 128 ? 16384 : i == 1152 ? (uint16_t)-8192 : 0, 2);
        le(f, 0, 2);
    }
    assert(fclose(f) == 0);
}

static void section(NotaEngine *e, int index, double beat, const char *name) {
    assert(nota_engine_section_start(e, index) == beat);
    assert(nota_engine_section_length(e, index) == 1.0);
    assert(strcmp(nota_engine_section_name(e, index), name) == 0);
}

static void impulse(NotaEngine *e, double beat, int sign) {
    float samples[512 * 2] = {0};
    OK(nota_transport_seek(e, beat));
    OK(nota_transport_play(e));
    OK(nota_engine_render_offline_at(e, samples, 512, 48000));
    OK(nota_transport_stop(e));
    float peak = 0;
    for (unsigned i = 0; i < 512; ++i) {
        const float value = samples[2 * i];
        if (fabsf(value) > fabsf(peak)) peak = value;
    }
    assert(sign > 0 ? peak > 0.1f : sign < 0 ? peak < -0.1f : fabsf(peak) < 1e-6f);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    char path[4096];
    const int length = snprintf(path, sizeof path, "%s/sections.wav", argv[1]);
    assert(length > 0 && (size_t)length < sizeof path);
    wave(path);
    NotaEngine *e = nota_engine_create();
    assert(e);
    static const NotaSection sections[] = {{0, 1, "Verse"}, {1, 1, "Bridge"}};
    const int track = nota_engine_add_audio_track(e);
    assert(track > 0);
    assert(nota_track_add_audio_clip_ex(e, track, path, 0.25, 0, 1024, 1.0f) == 0);
    assert(nota_track_add_audio_clip_ex(e, track, path, 1.25, 1024, 1024, 1.0f) == 1);
    OK(nota_engine_set_sections(e, sections, 2, 0));
    impulse(e, 0.25, 1);
    impulse(e, 1.25, -1);

    assert(nota_section_move(e, 0, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_section_move(e, 0, 3) == NOTA_ERR_INVALID_ARG);
    OK(nota_section_move(e, 0, 2));
    section(e, 0, 0, "Bridge");
    section(e, 1, 1, "Verse");
    impulse(e, 0.25, -1);
    impulse(e, 1.25, 1);
    OK(nota_engine_undo(e));
    section(e, 0, 0, "Verse");
    impulse(e, 0.25, 1);
    CALL(nota_section_move);

    assert(nota_section_duplicate_with_content(e, -1) == NOTA_ERR_INVALID_ARG);
    OK(nota_section_duplicate_with_content(e, 0));
    assert(nota_engine_section_count(e) == 3);
    section(e, 0, 0, "Verse");
    section(e, 1, 1, "Verse");
    section(e, 2, 2, "Bridge");
    impulse(e, 1.25, 1);
    impulse(e, 2.25, -1);
    OK(nota_engine_undo(e));
    assert(nota_engine_section_count(e) == 2);
    CALL(nota_section_duplicate_with_content);

    assert(nota_section_delete_with_content(e, 2) == NOTA_ERR_INVALID_ARG);
    OK(nota_section_delete_with_content(e, 0));
    assert(nota_engine_section_count(e) == 1);
    section(e, 0, 0, "Bridge");
    impulse(e, 0.25, -1);
    impulse(e, 1.25, 0);
    OK(nota_engine_undo(e));
    assert(nota_engine_section_count(e) == 2);
    CALL(nota_section_delete_with_content);

    assert(nota_arrangement_insert_time(e, 0, 0, 0) == NOTA_ERR_INVALID_ARG);
    assert(nota_arrangement_insert_time(e, 0.5, 1, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_arrangement_insert_time(e, 10, 1, 0) == NOTA_ERR_INVALID_ARG);
    OK(nota_arrangement_insert_time(e, 1, 1, 0));
    section(e, 1, 1, "Bridge");
    impulse(e, 0.25, 1);
    impulse(e, 1.25, 0);
    impulse(e, 2.25, -1);
    OK(nota_engine_undo(e));
    OK(nota_arrangement_insert_time(e, 1, 1, 1));
    assert(nota_engine_section_count(e) == 2);
    section(e, 1, 1, "Bridge");
    impulse(e, 1.25, 1);
    impulse(e, 2.25, -1);
    OK(nota_engine_undo(e));
    impulse(e, 1.25, -1);
    const int spanning = nota_engine_add_audio_track(e);
    assert(nota_track_add_audio_clip_ex(e, spanning, path, 9.0, 0, 2048, 1.0f) == 0);
    const double cut = 9.0 + 1024.0 / 24000.0;
    OK(nota_arrangement_insert_time(e, cut, 0.25, 0));
    NotaAudioClipInfo slice = {0};
    assert(nota_track_get_audio_clip_info(e, spanning, 0, &slice) && slice.length_frames == 1024);
    assert(nota_track_get_audio_clip_info(e, spanning, 1, &slice) && slice.length_frames == 1024);
    assert(fabs(slice.source_offset_frames - 1024.0) < 1e-6);
    assert(fabs(slice.start_beat - cut - 0.25) < 1e-9);
    impulse(e, 9.0, 1);
    impulse(e, cut, 0);
    impulse(e, cut + 0.25, -1);
    OK(nota_engine_undo(e));
    assert(!nota_track_get_audio_clip_info(e, spanning, 1, &slice));
    CALL(nota_arrangement_insert_time);

    const int dest = nota_engine_add_audio_track(e);
    assert(dest > track);
    assert(nota_track_add_audio_clip_ex(e, dest, path, 4.01, 0, 1024, 1.0f) == 0);
    assert(nota_session_add_audio_clip(e, track, 1, path, 1, 0, 1024, 1.0f));
    assert(nota_session_add_audio_clip(e, track, 3, path, 1, 1024, 1024, 1.0f));
    const int32_t picks[] = {track, track, track, track};
    const int32_t scenes[] = {3, 1, 3, 2};
    assert(nota_session_slots_to_arrangement(e, picks, scenes, 4, 4.0, dest) == 2);
    const double landing = 4.01 + 1024.0 / 24000.0;
    NotaAudioClipInfo info = {0};
    assert(nota_track_get_audio_clip_info(e, dest, 1, &info) && info.source_offset_frames == 0);
    assert(fabs(info.start_beat - landing) < 1e-9);
    assert(nota_track_get_audio_clip_info(e, dest, 2, &info) && info.source_offset_frames == 1024);
    assert(fabs(info.start_beat - landing - 1024.0 / 24000.0) < 1e-9);
    impulse(e, landing, 1);
    impulse(e, landing + 1024.0 / 24000.0, -1);
    int32_t placed_tracks[2], placed_indices[2];
    assert(nota_clips_last_placed(e, placed_tracks, placed_indices, 2) == 2);
    assert(placed_tracks[0] == dest && placed_tracks[1] == dest);
    assert(placed_indices[0] == 1 && placed_indices[1] == 2);
    OK(nota_engine_undo(e));
    assert(!nota_track_get_audio_clip_info(e, dest, 1, &info));
    const int midi = nota_engine_add_instrument_track(e);
    assert(nota_session_slots_to_arrangement(e, picks, scenes, 4, 0, midi) == 0);
    assert(nota_clips_last_placed(e, NULL, NULL, 0) == 0);

    OK(nota_session_add_midi_clip(e, midi, 2, 2.0));
    const int32_t midi_pick[] = {midi}, midi_scene[] = {2};
    assert(nota_session_slots_to_arrangement(e, midi_pick, midi_scene, 1, 7.0, -1) == 1);
    NotaClipInfo midi_info = {0};
    assert(nota_track_get_clip_info(e, midi, 0, &midi_info) && midi_info.kind == 1);
    assert(midi_info.start_beat == 7.0 && midi_info.length_beats == 2.0);
    CALL(nota_session_slots_to_arrangement);
    nota_engine_destroy(e);
}
