// SPDX-License-Identifier: AGPL-3.0-only
#include "nota/nota_engine.h"
#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdio.h>

#define VERIFIED(name) puts("call " #name)
#define LAYOUT(type, fields, ...) printf("layout " #type " %zu %zu " fields "\n", sizeof(type), _Alignof(type), __VA_ARGS__)
#define FIELD(type, name) offsetof(type, name)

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
    little32(file, 36 + 2048);
    assert(fwrite("WAVEfmt ", 1, 8, file) == 8);
    little32(file, 16);
    word(file, 1);
    word(file, 1);
    little32(file, 48000);
    little32(file, 96000);
    word(file, 2);
    word(file, 16);
    assert(fwrite("data", 1, 4, file) == 4);
    little32(file, 2048);
    for (int i = 0; i < 1024; ++i) word(file, i == 512 ? 8192 : 0);
    assert(fclose(file) == 0);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    LAYOUT(NotaNoteData, "pitch=%zu start_beat=%zu length_beats=%zu velocity=%zu expr_id=%zu articulation_id=%zu muted=%zu",
        FIELD(NotaNoteData, pitch), FIELD(NotaNoteData, start_beat), FIELD(NotaNoteData, length_beats),
        FIELD(NotaNoteData, velocity), FIELD(NotaNoteData, expr_id), FIELD(NotaNoteData, articulation_id), FIELD(NotaNoteData, muted));
    LAYOUT(NotaExprPoint, "dim=%zu beat=%zu value=%zu",
        FIELD(NotaExprPoint, dim), FIELD(NotaExprPoint, beat), FIELD(NotaExprPoint, value));
    LAYOUT(NotaClipAdsr, "attack_beats=%zu decay_beats=%zu release_beats=%zu sustain=%zu attack_curve=%zu decay_curve=%zu release_curve=%zu",
        FIELD(NotaClipAdsr, attack_beats), FIELD(NotaClipAdsr, decay_beats), FIELD(NotaClipAdsr, release_beats), FIELD(NotaClipAdsr, sustain),
        FIELD(NotaClipAdsr, attack_curve), FIELD(NotaClipAdsr, decay_curve), FIELD(NotaClipAdsr, release_curve));
    LAYOUT(NotaRetainedAudioTiming, "original_start_beat=%zu flat_bpm=%zu start_seconds=%zu end_seconds=%zu",
        FIELD(NotaRetainedAudioTiming, original_start_beat), FIELD(NotaRetainedAudioTiming, flat_bpm),
        FIELD(NotaRetainedAudioTiming, start_seconds), FIELD(NotaRetainedAudioTiming, end_seconds));

    NotaEngine *e = nota_engine_create();
    assert(e);
    int midi = nota_engine_add_instrument_track(e);
    int audio = nota_engine_add_audio_track(e);
    assert(midi > 0 && audio > 0);
    assert(nota_track_add_midi_clip(e, audio, 0.0, 2.0) == -1);
    int clip = nota_track_add_midi_clip(e, midi, 0.25, 2.0);
    assert(clip == 0);
    VERIFIED(nota_track_add_midi_clip);

    NotaExprPoint expr[] = {{1, 0.5f, 2.0f}, {0, 0.25f, 0.5f}, {0, -1.0f, -100.0f}, {3, 0.0f, 0.7f}};
    assert(nota_note_expr_create(e, NULL, 0) == 0);
    int curve = nota_note_expr_create(e, expr, 4);
    assert(curve > 0);
    VERIFIED(nota_note_expr_create);
    NotaExprPoint points[4];
    assert(nota_note_expr_points(e, curve, NULL, 0) == 3);
    assert(nota_note_expr_points(e, curve, points, 2) == 2);
    assert(points[0].dim == 0 && points[0].beat == 0.0f && points[0].value == -96.0f);
    assert(points[1].dim == 0 && points[1].beat == 0.25f && points[1].value == 0.5f);
    assert(nota_note_expr_points(e, -1, points, 4) == 0);

    NotaNoteData notes[] = {{60, -0.25, 0.5, 0.75f, curve, 4, 0}, {64, 0.25, 1.0, 0.25f, 0, 0, 1}};
    assert(nota_clip_set_notes(e, midi, clip, NULL, 2) == NOTA_ERR_INVALID_ARG);
    assert(nota_clip_set_notes(e, midi, clip, notes, 2) == NOTA_OK);
    VERIFIED(nota_clip_set_notes);
    assert(nota_clip_note_count(e, midi, clip) == 2 && nota_clip_note_count(e, midi, 99) == 0);
    VERIFIED(nota_clip_note_count);
    NotaNoteData out[2];
    assert(nota_clip_get_notes(e, midi, clip, NULL, 2) == 0);
    assert(nota_clip_get_notes(e, midi, clip, out, 1) == 1 && out[0].expr_id == curve);
    assert(nota_clip_get_notes(e, midi, clip, out, 2) == 2);
    assert(out[0].pitch == 60 && out[0].start_beat == -0.25 && out[0].articulation_id == 4);
    assert(out[1].pitch == 64 && out[1].muted == 1 && out[1].length_beats == 1.0);
    VERIFIED(nota_clip_get_notes);
    notes[0].pitch = 62;
    assert(nota_clip_set_notes_live(e, midi, clip, notes, 2) == NOTA_OK);
    assert(nota_clip_get_notes(e, midi, clip, out, 2) == 2 && out[0].pitch == 62 && out[0].expr_id == curve);
    VERIFIED(nota_clip_set_notes_live);
    assert(nota_track_set_armed(e, midi, 1) == NOTA_OK);
    NotaTrackInfo track;
    assert(nota_engine_get_track_info(e, 0, &track) == 1 && track.id == midi && track.armed == 1);
    assert(nota_track_set_armed(e, midi, 0) == NOTA_OK);
    assert(nota_engine_get_track_info(e, 0, &track) == 1 && track.id == midi && track.armed == 0);
    VERIFIED(nota_track_set_armed);

    NotaAutomationPoint input[] = {{1.0, 0.8f, 0.3f}, {0.0, 0.2f, 0.0f}};
    NotaAutomationPoint output[2];
    assert(nota_midi_clip_env_set(e, audio, clip, 2, input, 2) == NOTA_ERR_INVALID_ARG);
    assert(nota_midi_clip_env_set(e, midi, clip, 0, input, 2) == NOTA_OK);
    assert(nota_midi_clip_env_set(e, midi, clip, 1, input, 1) == NOTA_OK);
    VERIFIED(nota_midi_clip_env_set);
    assert(nota_midi_clip_env_get(e, midi, clip, 0, NULL, 0) == 2);
    assert(nota_midi_clip_env_get(e, midi, clip, 0, output, 1) == 1 && output[0].beat == 0.0);
    assert(nota_midi_clip_env_get(e, midi, clip, 1, output, 1) == 1 && output[0].curve == 0.3f);
    VERIFIED(nota_midi_clip_env_get);

    NotaAutomationPoint controller[] = {{0.5, 2.0f, 3.0f}, {-0.25, .4f, .2f}, {0.5, -2.0f, 0.1f}};
    assert(nota_midi_clip_ctl_set(e, midi, clip, 6, controller, 3) == NOTA_ERR_INVALID_ARG);
    assert(nota_midi_clip_ctl_set(e, midi, clip, 128, controller, 3) == NOTA_OK);
    VERIFIED(nota_midi_clip_ctl_set);
    assert(nota_midi_clip_ctl_get(e, midi, clip, 128, NULL, 0) == 2);
    assert(nota_midi_clip_ctl_get(e, midi, clip, 128, output, 2) == 2 && output[0].beat == -0.25);
    assert(output[1].beat == 0.5 && output[1].value == -1.0f && output[1].curve == 0.1f);
    VERIFIED(nota_midi_clip_ctl_get);

    int scene = nota_session_insert_scene(e, 0);
    assert(scene == 0);
    assert(nota_session_add_midi_clip(e, midi, scene, 2.0) == NOTA_OK);
    assert(nota_session_ctl_set(e, midi, scene, 74, input, 2) == NOTA_OK);
    assert(nota_session_ctl_set(e, midi, scene, 1, input, 1) == NOTA_OK);
    assert(nota_session_ctl_set(e, midi, scene, 38, input, 1) == NOTA_ERR_INVALID_ARG);
    VERIFIED(nota_session_ctl_set);
    int indices[2];
    assert(nota_session_ctl_list(e, midi, scene, NULL, 0) == 2);
    assert(nota_session_ctl_list(e, midi, scene, indices, 2) == 2 && indices[0] == 1 && indices[1] == 74);
    VERIFIED(nota_session_ctl_list);
    assert(nota_session_ctl_get(e, midi, scene, 74, output, 1) == 1 && output[0].value == 0.2f);
    assert(nota_session_ctl_get(e, midi, scene, 73, NULL, 0) == 0);
    VERIFIED(nota_session_ctl_get);

    char path[4096];
    int n = snprintf(path, sizeof(path), "%s/impulse.wav", argv[1]);
    assert(n > 0 && n < (int)sizeof(path));
    fixture(path);
    int ac = nota_track_add_audio_clip(e, audio, path, 0.0);
    assert(ac == 0);
    NotaClipAdsr envelope;
    assert(nota_clip_get_adsr(e, audio, ac, &envelope) == 1 && envelope.sustain == 1.0f);
    NotaClipAdsr set = {-2, 0.25, 0.5, 1.5f, 0.2f, 1.5f, -0.4f};
    assert(nota_clip_set_adsr(e, midi, clip, &set) == NOTA_ERR_INVALID_ARG);
    assert(nota_clip_set_adsr(e, audio, ac, &set) == NOTA_OK);
    VERIFIED(nota_clip_set_adsr);
    assert(nota_clip_get_adsr(e, audio, ac, &envelope) == 1);
    assert(envelope.attack_beats == 0.0 && envelope.attack_curve == 0.0f && envelope.decay_curve == 1.0f);
    assert(envelope.release_beats == 0.5 && envelope.release_curve == -0.4f && envelope.sustain == 1.0f);
    VERIFIED(nota_clip_get_adsr);

    assert(nota_clip_volume_env_set(e, audio, ac, input, 2) == NOTA_OK);
    VERIFIED(nota_clip_volume_env_set);
    assert(nota_clip_volume_env_get(e, audio, ac, output, 1) == 1 && output[0].beat == 0.0);
    VERIFIED(nota_clip_volume_env_get);
    assert(nota_clip_pan_env_set(e, audio, ac, input, 1) == NOTA_OK);
    VERIFIED(nota_clip_pan_env_set);
    assert(nota_clip_pan_env_get(e, audio, ac, output, 1) == 1 && output[0].curve == 0.3f);
    VERIFIED(nota_clip_pan_env_get);

    assert(nota_engine_split_fades(e) == 1);
    nota_engine_set_split_fades(e, 0);
    assert(nota_engine_split_fades(e) == 0);
    VERIFIED(nota_engine_set_split_fades);
    VERIFIED(nota_engine_split_fades);
    assert(nota_engine_automation_lock(e) == 0);
    nota_engine_set_automation_lock(e, 1);
    assert(nota_engine_automation_lock(e) == 1);
    VERIFIED(nota_engine_set_automation_lock);
    VERIFIED(nota_engine_automation_lock);

    nota_engine_reset(e);
    assert(nota_note_expr_points(e, curve, NULL, 0) == 3);
    VERIFIED(nota_note_expr_points);

    int retained_track = nota_engine_add_audio_track(e);
    int retained_clip = nota_track_add_audio_clip(e, retained_track, path, 1.0);
    assert(retained_track > 0 && retained_clip == 0);
    NotaRetainedAudioTiming restored;
    assert(nota_clip_get_retained_audio_timing(e, retained_track, retained_clip, &restored, NULL, 0) == -1);
    NotaRetainedAudioTiming saved = {2.0, 120.0, 0.05, 0.05 + 1024.0 / 48000.0};
    NotaAutomationPoint saved_tempo[] = {{1.0, 110.0f, 0.0f}, {1.0, 150.0f, 0.2f}, {4.0, 140.0f, 0.0f}};
    assert(nota_clip_restore_retained_audio_timing(e, retained_track, retained_clip, &saved, NULL, 3)
        == NOTA_ERR_INVALID_ARG);
    assert(nota_clip_restore_retained_audio_timing(e, retained_track, retained_clip, &saved, saved_tempo, 3)
        == NOTA_OK);
    assert(nota_clip_get_retained_audio_timing(e, retained_track, retained_clip, &restored, NULL, 0) == 4);
    assert(restored.original_start_beat == saved.original_start_beat && restored.flat_bpm == saved.flat_bpm);
    assert(restored.start_seconds == saved.start_seconds && restored.end_seconds == saved.end_seconds);
    assert(nota_clip_get_retained_audio_timing(e, retained_track, retained_clip, &restored, output, 2) == 2);
    assert(output[0].beat == 0.0 && output[0].value == 110.0f);
    assert(output[1].beat == 1.0 && output[1].value == 110.0f);
    assert(nota_transport_seek(e, 0.0) == NOTA_OK && nota_transport_play(e) == NOTA_OK);
    float rendered[8192] = {0};
    assert(nota_engine_render_offline_at(e, rendered, 4096, 48000.0) == NOTA_OK);
    for (int i = 0; i < 4096; ++i) {
        if (i == 2912)
            assert(rendered[2*i] > 0.1f && rendered[2*i+1] > 0.1f);
        else
            assert(rendered[2*i] == 0.0f && rendered[2*i+1] == 0.0f);
    }
    VERIFIED(nota_clip_restore_retained_audio_timing);
    VERIFIED(nota_clip_get_retained_audio_timing);
    nota_engine_destroy(e);
    return 0;
}
