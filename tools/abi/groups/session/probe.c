// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include "../../probe_paths.h"
#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define PASS(name) printf("call " #name "\n")
#define LAYOUT(type) printf("layout " #type " %zu %zu", sizeof(type), _Alignof(type))
#define FIELD(type, field) printf(" " #field "=%zu", offsetof(type, field))

static void layouts(void) {
    LAYOUT(NotaSceneProps);
    FIELD(NotaSceneProps, color); FIELD(NotaSceneProps, tempo);
    FIELD(NotaSceneProps, sig_num); FIELD(NotaSceneProps, sig_den);
    FIELD(NotaSceneProps, follow); FIELD(NotaSceneProps, follow_beats); puts("");

    LAYOUT(NotaSessionClipProps);
    FIELD(NotaSessionClipProps, color); FIELD(NotaSessionClipProps, launch_mode);
    FIELD(NotaSessionClipProps, quant_beats); FIELD(NotaSessionClipProps, legato);
    FIELD(NotaSessionClipProps, loop); FIELD(NotaSessionClipProps, velocity_amount);
    FIELD(NotaSessionClipProps, follow_a); FIELD(NotaSessionClipProps, follow_b);
    FIELD(NotaSessionClipProps, chance_a); FIELD(NotaSessionClipProps, chance_b);
    FIELD(NotaSessionClipProps, follow_beats); FIELD(NotaSessionClipProps, jump_scene);
    FIELD(NotaSessionClipProps, follow_bypass); puts("");

    LAYOUT(NotaSlotTakeLength); FIELD(NotaSlotTakeLength, mode);
    FIELD(NotaSlotTakeLength, bars); FIELD(NotaSlotTakeLength, beats); puts("");

    LAYOUT(NotaSlotLandingRule); FIELD(NotaSlotLandingRule, action);
    FIELD(NotaSlotLandingRule, scene); FIELD(NotaSlotLandingRule, quant_beats); puts("");

    LAYOUT(NotaSessionAudioSlot);
    FIELD(NotaSessionAudioSlot, sample_id); FIELD(NotaSessionAudioSlot, length_beats);
    FIELD(NotaSessionAudioSlot, source_offset_frames); FIELD(NotaSessionAudioSlot, length_frames);
    FIELD(NotaSessionAudioSlot, gain); puts("");
}

static void put_u16(FILE* file, uint16_t value) {
    assert(fputc(value & 255, file) != EOF);
    assert(fputc(value >> 8, file) != EOF);
}

static void put_u32(FILE* file, uint32_t value) {
    put_u16(file, (uint16_t)value);
    put_u16(file, (uint16_t)(value >> 16));
}

static void wave(const char* path) {
    FILE* file = probe_fopen(path, "wb");
    assert(file);
    assert(fwrite("RIFF", 1, 4, file) == 4); put_u32(file, 36 + 960);
    assert(fwrite("WAVEfmt ", 1, 8, file) == 8); put_u32(file, 16);
    put_u16(file, 1); put_u16(file, 1); put_u32(file, 48000);
    put_u32(file, 96000); put_u16(file, 2); put_u16(file, 16);
    assert(fwrite("data", 1, 4, file) == 4); put_u32(file, 960);
    for (int i = 0; i < 480; i++) put_u16(file, i == 16 ? 16384 : 0);
    assert(fclose(file) == 0);
}

static float scene_velocity(const char* path, float velocity, int stop) {
    NotaEngine* e = nota_engine_create();
    assert(e && nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    const int track = nota_engine_add_audio_track(e);
    assert(track > 0 && nota_session_add_audio_clip(e, track, 0, path, 0.03125, 0, 480, 1.0f));
    assert(nota_session_set_launch_quant(e, 0.03125) == NOTA_OK);
    NotaSessionClipProps clip;
    assert(nota_session_get_clip_props(e, track, 0, &clip));
    clip.velocity_amount = 0.5f;
    assert(nota_session_set_clip_props(e, track, 0, &clip) == NOTA_OK);
    assert(nota_session_launch_slot_vel(e, track, 0, velocity) == NOTA_OK);
    float output[2 * 481];
    assert(nota_engine_render_offline_at(e, output, 270, 48000) == NOTA_OK);
    const float sample = output[2 * 16];
    if (stop) {
        assert(!nota_arrangement_active(e));
        assert(nota_session_stop_scene(e, 0) == NOTA_OK);
        assert(nota_engine_render_offline_at(e, output, 479, 48000) == NOTA_OK);
        assert(nota_session_playing_slot(e, track) == 0);
        assert(nota_engine_render_offline_at(e, output, 2, 48000) == NOTA_OK);
        assert(nota_session_playing_slot(e, track) < 0 && !nota_arrangement_active(e));
    }
    nota_engine_destroy(e);
    return sample;
}

static void scene_signature(void) {
    NotaEngine* e = nota_engine_create();
    assert(e && nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    const int track = nota_engine_add_instrument_track(e);
    assert(track > 0 && nota_session_add_midi_clip(e, track, 0, 4.0) == NOTA_OK);
    assert(nota_transport_set_metronome(e, 1) == NOTA_OK);
    assert(nota_session_set_launch_quant(e, 0) == NOTA_OK);
    const NotaSceneProps props = {.color = -1, .sig_num = 7, .sig_den = 8};
    assert(nota_session_set_scene_props(e, 0, &props) == NOTA_OK);
    assert(nota_session_launch_scene(e, 0) == NOTA_OK);
    float output[2 * 12128];
    assert(nota_engine_render_offline_at(e, output, 12128, 48000) == NOTA_OK);
    assert(nota_engine_poll(e) == NOTA_OK);
    double bpm = -1.0;
    int numerator = 0, denominator = 0;
    assert(nota_session_take_scene_tempo(e, &bpm, &numerator, &denominator));
    assert(bpm == 0.0 && numerator == 7 && denominator == 8);
    assert(!nota_session_take_scene_tempo(e, &bpm, &numerator, &denominator));
    assert(fabsf(output[2 * 12001] - 0.06521777f) < 1e-7f);
    nota_engine_destroy(e);
}

static void capture(void) {
    NotaEngine* e = nota_engine_create();
    assert(e);
    assert(nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    assert(nota_session_set_launch_quant(e, 0) == NOTA_OK);
    const int first = nota_engine_add_audio_track(e);
    const int second = nota_engine_add_audio_track(e);
    assert(first > 0 && second > 0);
    assert(nota_track_set_input(e, first, 0, 1) == NOTA_OK);
    assert(nota_track_set_input(e, second, 1, 1) == NOTA_OK);
    nota_engine_set_test_input_device(e, 2);
    assert(nota_session_record_scene(e, 0) == 0);
    assert(nota_track_set_armed(e, first, 1) == NOTA_OK);
    assert(nota_session_record_scene(e, 0) == first);
    int track = 0;
    int scene = -1;
    double elapsed = -1;
    assert(nota_session_record_target(e, &track, &scene, &elapsed));
    assert(track == first && scene == 0 && elapsed == 0.0);
    assert(nota_session_slot_state(e, first, 0) == 4);
    PASS(nota_session_record_scene);
    PASS(nota_session_record_target);

    assert(nota_session_record_slot(e, second, 1) == NOTA_OK);
    assert(nota_session_slot_state(e, second, 1) == 4);
    float input[2048];
    for (int i = 0; i < 2048; i += 2) {
        input[i] = 0.375f;
        input[i + 1] = -0.25f;
    }
    nota_engine_input_block_test(e, input, 1024, 2);
    assert(nota_engine_poll(e) == NOTA_OK);
    float cursor[2];
    assert(nota_engine_render_offline_at(e, cursor, 1, 48000) == NOTA_OK);
    assert(nota_session_stop_record_slot(e, first) == NOTA_OK);
    assert(nota_session_record_target(e, &track, &scene, &elapsed));
    assert(track == second && scene == 1 && elapsed > 0);
    NotaSessionAudioSlot slot;
    NotaSampleInfo sample;
    assert(nota_session_get_audio_slot(e, first, 0, &slot));
    assert(nota_sample_get_info(e, slot.sample_id, &sample) && sample.frames == 1024 && sample.channels == 1);
    float peaks[2];
    assert(nota_session_slot_peaks(e, first, 0, peaks, 1) == 1);
    assert(peaks[0] == 0.375f && peaks[1] == 0.375f);
    PASS(nota_session_record_slot);
    PASS(nota_session_stop_record_slot);
    assert(nota_session_stop_record(e) == NOTA_OK);
    assert(!nota_session_record_target(e, &track, &scene, &elapsed));
    assert(nota_session_get_audio_slot(e, second, 1, &slot));
    assert(nota_sample_get_info(e, slot.sample_id, &sample) && sample.frames == 1024 && sample.channels == 1);
    assert(nota_session_slot_peaks(e, second, 1, peaks, 1) == 1);
    assert(peaks[0] == -0.25f && peaks[1] == -0.25f);
    PASS(nota_session_stop_record);
    assert(nota_session_audio_record_selftest(e));
    PASS(nota_session_audio_record_selftest);
    nota_engine_destroy(e);
}

static void scene_tempo(void) {
    NotaEngine* e = nota_engine_create();
    assert(e);
    assert(nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    const int midi = nota_engine_add_instrument_track(e);
    assert(midi > 0 && nota_session_add_midi_clip(e, midi, 1, 4.0) == NOTA_OK);
    assert(nota_session_set_launch_quant(e, 0) == NOTA_OK);
    NotaSceneProps scene = {.tempo = 137};
    assert(nota_session_set_scene_props(e, 1, &scene) == NOTA_OK);
    assert(nota_session_launch_scene(e, 1) == NOTA_OK);
    double tempo = 0;
    int beats = -1, unit = -1;
    float output[256];
    assert(nota_engine_render_offline_at(e, output, 128, 48000) == NOTA_OK);
    assert(nota_engine_poll(e) == NOTA_OK);
    assert(nota_session_take_scene_tempo(e, &tempo, &beats, &unit));
    assert(tempo == 137 && beats == 0 && unit == 0);
    assert(!nota_session_take_scene_tempo(e, &tempo, &beats, &unit));
    PASS(nota_session_take_scene_tempo);
    nota_engine_destroy(e);
}

static void midi_take(void) {
    NotaEngine* e = nota_engine_create();
    assert(e);
    assert(nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    assert(nota_session_set_launch_quant(e, 0) == NOTA_OK);
    int track = nota_engine_add_instrument_track(e);
    assert(track > 0);
    assert(nota_session_record_slot(e, track, 2) == NOTA_OK);
    float output[2048];
    assert(nota_engine_render_offline_at(e, output, 1, 48000) == NOTA_OK);
    assert(nota_engine_note_on(e, 53, 0.75f) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, output, 1024, 48000) == NOTA_OK);
    assert(nota_engine_note_off(e, 53) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, output, 1, 48000) == NOTA_OK);
    assert(nota_engine_poll(e) == NOTA_OK);
    assert(nota_session_stop_record(e) == NOTA_OK);
    NotaNoteData note;
    assert(nota_session_get_notes(e, track, 2, &note, 1) == 1);
    assert(note.pitch == 53 && note.length_beats > 0.02 && note.length_beats < 0.08);
    assert(!nota_arrangement_active(e));
    nota_engine_destroy(e);
}

static void resample(const char* path) {
    NotaEngine* e = nota_engine_create();
    assert(e);
    assert(nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    const int source = nota_engine_add_audio_track(e);
    const int target = nota_engine_add_audio_track(e);
    assert(source > 0 && target > 0);
    assert(nota_track_add_audio_clip(e, source, path, 0) == 0);
    assert(nota_track_set_volume(e, source, 0.5f) == NOTA_OK);
    assert(nota_track_set_record_input(e, target, source) == NOTA_OK);
    assert(nota_track_set_armed(e, target, 1) == NOTA_OK);
    assert(nota_engine_set_recording(e, 1) == NOTA_OK);
    assert(nota_engine_record_start_status(e) == 0 && nota_engine_audio_record_track(e) == target);
    float output[1024];
    assert(nota_engine_render_offline_at(e, output, 512, 48000) == NOTA_OK);
    assert(nota_engine_poll(e) == NOTA_OK);
    assert(nota_engine_set_recording(e, 0) == NOTA_OK);
    NotaAudioClipInfo clip;
    assert(nota_track_get_audio_clip_info(e, target, 0, &clip));
    float take[1024];
    assert(nota_sample_read(e, clip.sample_id, take, 1024) == 1024);
    assert(fabsf(take[32] - output[32]) < 0.00001f && take[32] > 0.01f);
    assert(take[32] == take[33]);
    assert(take[30] == 0 && take[34] == 0);
    nota_engine_destroy(e);
}

static void scene_clock_probe(const char* folder) {
    char path[1024];
    assert(snprintf(path, sizeof path, "%s/session-clock.wav", folder) < (int)sizeof path);
    scene_signature();
    wave(path);
    const float full_velocity = scene_velocity(path, 1.0f, 0);
    const float half_velocity = scene_velocity(path, 0.0f, 1);
    assert(full_velocity > 0.0f && fabsf(half_velocity * 2.0f - full_velocity) < 1e-7f);
    fprintf(stderr, "session clock: 7/8 click, %.9g/%.9g slot velocity, stop at frame 750\n",
        half_velocity, full_velocity);
    assert(!remove(path));
}

static void group_slot_cancel(void) {
    NotaEngine* e = nota_engine_create();
    assert(e && nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    const int outer = nota_engine_add_group_track(e);
    const int inner = nota_engine_add_group_track(e);
    const int direct = nota_engine_add_instrument_track(e);
    const int nested = nota_engine_add_instrument_track(e);
    const int outside = nota_engine_add_instrument_track(e);
    assert(outer > 0 && inner > 0 && direct > 0 && nested > 0 && outside > 0);
    assert(nota_engine_set_track_group(e, inner, outer) == NOTA_OK);
    assert(nota_engine_set_track_group(e, direct, outer) == NOTA_OK);
    assert(nota_engine_set_track_group(e, nested, inner) == NOTA_OK);
    assert(nota_session_add_midi_clip(e, direct, 0, 1.0) == NOTA_OK);
    assert(nota_session_add_midi_clip(e, nested, 0, 1.0) == NOTA_OK);
    assert(nota_session_add_midi_clip(e, outside, 0, 1.0) == NOTA_OK);
    assert(nota_session_launch_slot(e, direct, 0) == NOTA_OK);
    assert(nota_session_launch_slot(e, nested, 0) == NOTA_OK);
    assert(nota_session_launch_slot(e, outside, 0) == NOTA_OK);
    assert(nota_session_slot_launch_queued(e, outer, 0));
    assert(nota_session_slot_launch_queued(e, inner, 0));
    assert(nota_session_cancel_slot_launch(e, outer, 1) == NOTA_ERR_UNKNOWN);
    assert(nota_session_cancel_slot_launch(e, outer, 0) == NOTA_OK);
    assert(!nota_session_slot_launch_queued(e, direct, 0));
    assert(!nota_session_slot_launch_queued(e, nested, 0));
    assert(nota_session_slot_launch_queued(e, outside, 0));
    assert(nota_session_cancel_slot_launch(e, outer, 0) == NOTA_ERR_UNKNOWN);
    nota_engine_destroy(e);
}

int main(int argc, char** argv) {
    assert(argc == 2 || (argc == 3 && !strcmp(argv[2], "--clock-only")));
    assert(nota_set_data_dir(argv[1]) == NOTA_OK);
    scene_clock_probe(argv[1]);
    if (argc == 3) return 0;
    capture();
    scene_tempo();
    midi_take();
    group_slot_cancel();
    NotaEngine* e = nota_engine_create();
    assert(e);
    assert(nota_session_scene_count(e) == 8 && nota_session_scene_count(NULL) == 0);
    assert(nota_session_remove_scene(e, -1) == NOTA_ERR_INVALID_ARG);
    assert(nota_session_remove_scene(e, 7) == NOTA_OK);
    assert(nota_session_add_scene(e) == 7);
    assert(nota_session_add_scene(e) == 8 && nota_session_scene_count(e) == 9);
    PASS(nota_session_scene_count); PASS(nota_session_remove_scene); PASS(nota_session_add_scene);

    assert(nota_session_set_launch_quant(e, -0.25) == NOTA_OK);
    assert(nota_session_get_launch_quant(e) == 0.0);
    assert(nota_session_set_launch_quant(e, NAN) == NOTA_ERR_INVALID_ARG);
    assert(nota_session_set_follow(e, 0) == NOTA_OK && !nota_session_get_follow(e));
    assert(nota_session_set_follow(e, 1) == NOTA_OK && nota_session_get_follow(e));
    assert(nota_session_set_record_length(e, 8) == NOTA_OK && nota_session_get_record_length(e) == 8);
    PASS(nota_session_set_launch_quant); PASS(nota_session_get_launch_quant);
    PASS(nota_session_set_follow); PASS(nota_session_get_follow);
    PASS(nota_session_set_record_length); PASS(nota_session_get_record_length);

    const char* name = "場面の桜";
    NotaSceneProps scene = {.color = 4, .tempo = 132, .sig_num = 7, .sig_den = 8, .follow_beats = 8};
    assert(nota_session_set_scene_name(e, 8, name) == NOTA_OK);
    assert(nota_session_set_scene_name(e, 8, "\xff") == NOTA_ERR_INVALID_ARG);
    assert(nota_session_set_scene_props(e, 8, &scene) == NOTA_OK);
    assert(!nota_session_get_scene_props(e, 9, &scene));
    assert(nota_session_get_scene_props(e, 8, &scene) && scene.color == 4 && scene.tempo == 132);
    assert(scene.sig_num == 7 && scene.sig_den == 8 && scene.follow_beats == 8);
    char text[64];
    assert(nota_session_get_scene_name(e, 8, NULL, 0) == (int)strlen(name));
    assert(nota_session_get_scene_name(e, 8, text, 1) == (int)strlen(name) && !text[0]);
    assert(nota_session_get_scene_name(e, 8, text, sizeof text) == (int)strlen(name) && !strcmp(text, name));
    PASS(nota_session_set_scene_name); PASS(nota_session_get_scene_name);
    PASS(nota_session_set_scene_props); PASS(nota_session_get_scene_props);

    assert(nota_session_insert_scene(e, 8) == 8);
    assert(nota_session_duplicate_scene(e, 9) == 10);
    assert(nota_session_move_scene(e, 10, 0) == NOTA_OK);
    assert(nota_session_get_scene_name(e, 0, text, sizeof text) == (int)strlen(name) && !strcmp(text, name));
    assert(nota_session_remove_scene(e, 0) == NOTA_OK);
    assert(nota_session_remove_scene(e, 9) == NOTA_OK);
    PASS(nota_session_insert_scene); PASS(nota_session_duplicate_scene); PASS(nota_session_move_scene);

    int midi = nota_engine_add_instrument_track(e);
    int audio = nota_engine_add_audio_track(e);
    assert(midi > 0 && audio > 0 && midi != audio);
    assert(nota_session_add_midi_clip(e, audio, 0, 4) == NOTA_ERR_INVALID_ARG);
    assert(nota_session_add_midi_clip(e, midi, 0, 4) == NOTA_OK);
    assert(nota_session_add_midi_clip(e, midi, 1, 4) == NOTA_OK);
    assert(nota_session_slot_state(e, midi, 0) == 1);
    assert(nota_session_slot_length(e, midi, 0) == 4.0);
    assert(nota_session_set_slot_length(e, midi, 0, 3.5) == NOTA_OK && nota_session_slot_length(e, midi, 0) == 3.5);
    PASS(nota_session_add_midi_clip); PASS(nota_session_slot_length); PASS(nota_session_set_slot_length);

    const NotaNoteData note = {.pitch = 60, .start_beat = 0, .length_beats = 0.125, .velocity = 1};
    NotaNoteData got;
    assert(nota_session_set_notes(e, midi, 0, NULL, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_session_set_notes(e, midi, 0, &note, 1) == NOTA_OK);
    assert(nota_session_note_count(e, midi, 0) == 1);
    assert(nota_session_get_notes(e, midi, 0, &got, 1) == 1);
    assert(got.pitch == 60 && got.start_beat == 0 && got.length_beats == 0.125 && got.velocity == 1 && got.expr_id == 0);
    PASS(nota_session_set_notes); PASS(nota_session_note_count); PASS(nota_session_get_notes);

    const NotaSessionClipProps set = {
        .color = 3, .launch_mode = 1, .quant_beats = -1, .loop = 1, .chance_a = 100, .follow_beats = 3.5
    };
    NotaSessionClipProps props;
    assert(nota_session_set_clip_props(e, midi, 0, &set) == NOTA_OK);
    assert(nota_session_get_clip_props(e, midi, 0, &props) && props.color == 3 && props.launch_mode == 1);
    assert(props.quant_beats == -1 && props.loop == 1 && props.chance_a == 100 && props.follow_beats == 3.5);
    PASS(nota_session_set_clip_props); PASS(nota_session_get_clip_props);

    assert(nota_session_set_clip_name(e, midi, 0, "テイク") == NOTA_OK);
    assert(nota_session_get_clip_name(e, midi, 0, text, sizeof text) == (int)strlen("テイク"));
    assert(!strcmp(text, "テイク"));
    PASS(nota_session_set_clip_name); PASS(nota_session_get_clip_name);

    assert(nota_session_set_slot_stop_button(e, midi, 2, 0) == NOTA_OK);
    assert(!nota_session_get_slot_stop_button(e, midi, 2));
    assert(nota_session_get_slot_stop_button(e, midi, 3));
    PASS(nota_session_set_slot_stop_button); PASS(nota_session_get_slot_stop_button);

    NotaSlotTakeLength take = {.mode = 2, .bars = 2, .beats = 1};
    assert(nota_session_set_slot_take_length(e, midi, 0, &take) == NOTA_OK);
    assert(nota_session_get_slot_take_length(e, midi, 0, &take) && take.mode == 2 && take.bars == 2 && take.beats == 1);
    assert(nota_session_slot_take_beats(e, midi, 0) == 9);
    PASS(nota_session_set_slot_take_length); PASS(nota_session_get_slot_take_length); PASS(nota_session_slot_take_beats);

    NotaSlotLandingRule rule = {.action = 2, .scene = 2, .quant_beats = 0.5};
    assert(nota_session_set_slot_landing_rule(e, midi, 0, &rule) == NOTA_OK);
    assert(nota_session_get_slot_landing_rule(e, midi, 0, &rule) && rule.scene == 2 && rule.quant_beats == 0.5);
    PASS(nota_session_set_slot_landing_rule); PASS(nota_session_get_slot_landing_rule);
    assert(nota_session_copy_slot(e, midi, 0, midi, 1) == NOTA_OK && nota_session_note_count(e, midi, 1) == 1);
    assert(nota_session_copy_slot(e, midi, 0, audio, 1) == NOTA_ERR_INVALID_ARG);
    PASS(nota_session_copy_slot);
    assert(nota_session_slot_to_arrangement(e, midi, 0, 2) == 0);
    assert(nota_session_from_arrangement(e, midi, 0, 3) == NOTA_OK && nota_session_note_count(e, midi, 3) == 1);
    PASS(nota_session_slot_to_arrangement); PASS(nota_session_from_arrangement);

    char path[1024];
    assert(snprintf(path, sizeof path, "%s/桜.wav", argv[1]) < (int)sizeof path);
    wave(path);
    resample(path);
    assert(nota_session_add_audio_clip(e, audio, 4, path, 0.02, 4, 400, 0.5f));
    assert(nota_session_add_audio_file(e, audio, 5, path));
    NotaSessionAudioSlot info;
    assert(nota_session_get_audio_slot(e, audio, 4, &info));
    assert(info.sample_id > 0 && info.length_beats == 0.02 && info.source_offset_frames == 4);
    assert(info.length_frames == 400 && info.gain == 0.5f);
    PASS(nota_session_add_audio_clip); PASS(nota_session_add_audio_file); PASS(nota_session_get_audio_slot);
    assert(nota_session_set_slot_gain(e, audio, 4, 0.75f) == NOTA_OK && nota_session_slot_gain(e, audio, 4) == 0.75f);
    PASS(nota_session_set_slot_gain); PASS(nota_session_slot_gain);
    assert(nota_session_slot_to_arrangement(e, audio, 4, 0) == 0);
    assert(nota_session_audio_from_arrangement(e, audio, 0, 6) == NOTA_OK);
    assert(nota_session_get_audio_slot(e, audio, 6, &info) && info.gain == 0.75f && info.source_offset_frames == 4);
    PASS(nota_session_audio_from_arrangement);
    float peaks[4];
    assert(nota_session_slot_peaks(e, audio, 4, peaks, 2) == 2);
    assert(peaks[0] == 0 && peaks[1] == 0.5f && peaks[2] == 0 && peaks[3] == 0);
    assert(nota_session_slot_peaks(e, audio, -1, peaks, 2) == 0);
    PASS(nota_session_slot_peaks);

    // Row 8 was used for the metadata round trip and is no longer needed.
    assert(nota_session_remove_scene(e, 8) == NOTA_OK);
    assert(nota_engine_set_offline_render(e, 1, 48000) == NOTA_OK);
    assert(nota_session_launch_slot(e, midi, 0) == NOTA_OK);
    assert(nota_session_slot_launch_queued(e, midi, 0));
    assert(nota_session_slot_state(e, midi, 0) == 2);
    assert(nota_session_cancel_slot_launch(e, midi, 0) == NOTA_OK);
    assert(!nota_session_slot_launch_queued(e, midi, 0));
    PASS(nota_session_launch_slot); PASS(nota_session_slot_launch_queued); PASS(nota_session_cancel_slot_launch);

    assert(nota_session_launch_scene(e, 0) == NOTA_OK && nota_session_scene_queued(e, 0));
    assert(nota_session_cancel_scene_launch(e, 0) == NOTA_OK && !nota_session_scene_queued(e, 0));
    PASS(nota_session_launch_scene); PASS(nota_session_scene_queued); PASS(nota_session_cancel_scene_launch);

    assert(nota_session_launch_slot_vel(e, midi, 0, 1.0f) == NOTA_OK);
    float output[256];
    assert(nota_engine_render_offline_at(e, output, 128, 48000) == NOTA_OK);
    assert(nota_session_playing_slot(e, midi) == 0 && nota_session_slot_state(e, midi, 0) == 3);
    assert(nota_session_release_slot(e, midi, 0) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, output, 128, 48000) == NOTA_OK);
    assert(nota_session_playing_slot(e, midi) < 0);
    PASS(nota_session_launch_slot_vel); PASS(nota_session_playing_slot); PASS(nota_session_release_slot); PASS(nota_session_slot_state);

    assert(nota_session_launch_slot(e, midi, 0) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, output, 128, 48000) == NOTA_OK);
    assert(nota_session_stop_slot(e, midi) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, output, 128, 48000) == NOTA_OK);
    assert(nota_session_playing_slot(e, midi) < 0);
    PASS(nota_session_stop_slot);

    assert(nota_session_launch_scene(e, 0) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, output, 128, 48000) == NOTA_OK);
    assert(nota_session_stop_scene(e, 0) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, output, 128, 48000) == NOTA_OK);
    assert(nota_session_playing_slot(e, midi) < 0);
    PASS(nota_session_stop_scene);

    assert(nota_session_launch_slot(e, midi, 0) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, output, 128, 48000) == NOTA_OK);
    assert(nota_session_playing_slot(e, midi) == 0);
    assert(nota_session_slot_position(e, midi) > 0);
    PASS(nota_session_slot_position);
    assert(nota_session_capture_scene(e, -1) == -1);
    assert(nota_session_capture_scene(e, 7) == 7);
    assert(nota_session_note_count(e, midi, 7) == 1 && nota_session_slot_length(e, midi, 7) == 3.5);
    assert(nota_session_get_clip_name(e, midi, 7, text, sizeof text) == (int)strlen("テイク"));
    assert(!strcmp(text, "テイク"));
    PASS(nota_session_capture_scene);
    assert(nota_session_back_to_arrangement(e) == NOTA_OK);
    PASS(nota_session_back_to_arrangement);
    assert(nota_arrangement_active(e));
    assert(nota_session_launch_slot(e, midi, 0) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, output, 128, 48000) == NOTA_OK);
    assert(nota_session_playing_slot(e, midi) == 0);
    assert(nota_session_track_back_to_arrangement(e, midi) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, output, 128, 48000) == NOTA_OK);
    assert(nota_session_playing_slot(e, midi) < 0 && nota_arrangement_active(e));
    PASS(nota_arrangement_active);
    PASS(nota_session_track_back_to_arrangement);
    assert(nota_session_launch_slot(e, midi, 0) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, output, 128, 48000) == NOTA_OK);
    assert(nota_session_playing_slot(e, midi) == 0);
    assert(nota_session_stop_all(e) == NOTA_OK);
    assert(nota_engine_render_offline_at(e, output, 128, 48000) == NOTA_OK);
    assert(nota_session_playing_slot(e, midi) < 0 && nota_arrangement_active(e));
    PASS(nota_session_stop_all);

    assert(nota_session_clear_slot(e, midi, 0) == NOTA_OK && !nota_session_slot_state(e, midi, 0));
    assert(nota_session_clear_slot(e, midi, 0) == NOTA_ERR_INVALID_ARG);
    nota_engine_reset(e);
    assert(nota_session_add_midi_clip(e, midi, 0, 4) == NOTA_ERR_INVALID_ARG);
    PASS(nota_session_clear_slot);
    nota_engine_destroy(e);
    layouts();
    return 0;
}
