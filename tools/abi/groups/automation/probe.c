/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"
#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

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
    for (int i = 0; i < 1024; ++i) word(file, 8192);
    assert(fclose(file) == 0);
}

#define VERIFIED(name) puts("call " #name)
#define FIELD(record, field) printf(" " #field "=%zu", offsetof(record, field))

static void modulator_layout(void) {
    printf("layout NotaModulatorSettings %zu %zu", sizeof(NotaModulatorSettings), _Alignof(NotaModulatorSettings));
    FIELD(NotaModulatorSettings, waveform);
    FIELD(NotaModulatorSettings, tempo_sync);
    FIELD(NotaModulatorSettings, rate_hz);
    FIELD(NotaModulatorSettings, rate_sync_beats);
    FIELD(NotaModulatorSettings, depth);
    FIELD(NotaModulatorSettings, phase);
    FIELD(NotaModulatorSettings, attack);
    FIELD(NotaModulatorSettings, release);
    FIELD(NotaModulatorSettings, decay);
    FIELD(NotaModulatorSettings, sustain);
    FIELD(NotaModulatorSettings, math_offset);
    FIELD(NotaModulatorSettings, scope_window_ms);
    FIELD(NotaModulatorSettings, scope_sync);
    FIELD(NotaModulatorSettings, scope_window_beats);
    FIELD(NotaModulatorSettings, scope_zoom);
    FIELD(NotaModulatorSettings, scope_trigger);
    FIELD(NotaModulatorSettings, scope_height);
    putchar('\n');
    printf("layout NotaModulatorState %zu %zu", sizeof(NotaModulatorState), _Alignof(NotaModulatorState));
    FIELD(NotaModulatorState, id);
    FIELD(NotaModulatorState, kind);
    FIELD(NotaModulatorState, settings);
    FIELD(NotaModulatorState, input_a);
    FIELD(NotaModulatorState, input_b);
    putchar('\n');
}

static void restore_modulators(NotaEngine *engine, int track, int master) {
    modulator_layout();
    assert(nota_track_add_modulator(engine, -1, 0) == -1);
    int lfo = nota_track_add_modulator(engine, track, 0);
    assert(lfo == 1 && nota_track_add_modulator(engine, master, 0) == 1);
    VERIFIED(nota_track_add_modulator);
    NotaModulatorSettings settings = {.depth = 0.7f, .math_offset = 0.4f, .scope_window_ms = 25.0f,
        .scope_zoom = 3, .scope_height = 400.0f};
    int math = nota_track_restore_modulator(engine, track, 5, &settings);
    int scope = nota_track_restore_modulator(engine, track, 6, &settings);
    assert(math == 2 && scope == 3 && nota_track_restore_modulator(engine, track, 6, NULL) == -1);
    VERIFIED(nota_track_restore_modulator);
    assert(nota_track_modulator_count(engine, track) == 3 && nota_track_modulator_count(engine, master) == 1);
    VERIFIED(nota_track_modulator_count);
    assert(nota_track_modulator_id_at(NULL, track, 0) == 0);
    assert(nota_track_modulator_id_at(engine, track, 1) == math && nota_track_modulator_id_at(engine, track, 3) == -1);
    VERIFIED(nota_track_modulator_id_at);
    assert(nota_track_modulator_kind(engine, track, scope) == 6 && nota_track_modulator_kind(engine, master, scope) == -1);
    VERIFIED(nota_track_modulator_kind);
    assert(nota_routing_set_mod_input(engine, track, math, 10, math) == 0);
    assert(nota_routing_set_mod_input(engine, track, scope, 11, lfo) == 0);
    assert(nota_routing_set_mod_input(engine, track, math, 10, lfo) == 1);
    assert(nota_routing_set_mod_input(engine, track, scope, 10, math) == 1);
    uint64_t edits = nota_engine_edit_count(engine);
    assert(nota_routing_set_mod_input(engine, track, scope, 10, math) == 1);
    assert(nota_engine_edit_count(engine) == edits);
    VERIFIED(nota_routing_set_mod_input);
    assert(nota_track_modulator_set(engine, track, math, 4, 3.0f) == NOTA_OK);
    assert(nota_engine_edit_count(engine) == edits);
    VERIFIED(nota_track_modulator_set);
    assert(nota_track_modulator_get(engine, track, math, 4) == 2.0f &&
        nota_track_modulator_get(engine, track, math, 12) == settings.math_offset);
    VERIFIED(nota_track_modulator_get);
    NotaModulatorState state = {0};
    assert(nota_track_modulator_state(engine, track, 4, &state) == 0);
    assert(nota_track_modulator_state(engine, track, 1, &state) == 1 && state.id == math &&
        state.kind == 5 && state.input_a == lfo && state.input_b == -1 && state.settings.depth == 2.0f);
    assert(nota_track_modulator_state(engine, track, 2, &state) == 1 && state.id == scope &&
        state.kind == 6 && state.input_a == math && state.input_b == -1 &&
        state.settings.scope_window_ms == 50 && state.settings.scope_zoom == 4 && state.settings.scope_height == 320);
    VERIFIED(nota_track_modulator_state);
    assert(nota_track_remove_modulator(engine, track, scope) == NOTA_OK);
    assert(nota_track_remove_modulator(engine, track, scope) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_modulator_id_at(engine, track, 2) == -1);
    assert(nota_track_add_modulator(engine, track, 0) == 4);
    VERIFIED(nota_track_remove_modulator);
}

static void restore_cv(NotaEngine *engine, int track, int master) {
    printf("layout NotaCvRoute %zu %zu", sizeof(NotaCvRoute), _Alignof(NotaCvRoute));
    FIELD(NotaCvRoute, source_kind);
    FIELD(NotaCvRoute, source_mod);
    FIELD(NotaCvRoute, source_device);
    FIELD(NotaCvRoute, source_chain);
    FIELD(NotaCvRoute, source_slot);
    FIELD(NotaCvRoute, source_param);
    FIELD(NotaCvRoute, target_kind);
    FIELD(NotaCvRoute, target_track);
    FIELD(NotaCvRoute, target_device);
    FIELD(NotaCvRoute, target_chain);
    FIELD(NotaCvRoute, target_slot);
    FIELD(NotaCvRoute, target_param);
    FIELD(NotaCvRoute, depth);
    FIELD(NotaCvRoute, mode);
    putchar('\n');

    int effect = nota_track_add_builtin_device(engine, master, 4);
    assert(effect == 0);
    NotaCvRoute route = {.source_kind = 0, .source_mod = 1, .source_device = -1,
        .source_chain = -1, .source_slot = -1, .source_param = -1, .target_kind = 0,
        .target_track = master, .target_device = effect, .target_chain = -1, .target_slot = -1,
        .target_param = 0, .depth = 1.5f, .mode = 2};
    assert(nota_routing_restore_cv(engine, track, NULL, 0.375f) == 0);
    assert(nota_routing_restore_cv(engine, track, &route, 0.375f) == 1);
    assert(nota_routing_restore_cv(engine, track, &route, 0.375f) == 0);
    NotaCvRoute invalid = route;
    invalid.target_param = 100000;
    assert(nota_routing_restore_cv(engine, track, &invalid, 0.375f) == 0);
    VERIFIED(nota_routing_restore_cv);
    assert(nota_track_cv_link_count(engine, track) == 1 && nota_track_cv_link_count(engine, master) == 0);
    VERIFIED(nota_track_cv_link_count);
    assert(nota_track_cv_link_source_kind(engine, track, 0) == 0);
    VERIFIED(nota_track_cv_link_source_kind);
    assert(nota_track_cv_link_source(engine, track, 0) == 1);
    VERIFIED(nota_track_cv_link_source);
    assert(nota_track_cv_link_source_device(engine, track, 0) == -1);
    VERIFIED(nota_track_cv_link_source_device);
    assert(nota_track_cv_link_source_param(engine, track, 0) == -1);
    VERIFIED(nota_track_cv_link_source_param);
    assert(nota_track_cv_link_target_kind(engine, track, 0) == 0);
    VERIFIED(nota_track_cv_link_target_kind);
    assert(nota_track_cv_link_target_track(engine, track, 0) == master);
    VERIFIED(nota_track_cv_link_target_track);
    assert(nota_track_cv_link_device(engine, track, 0) == effect);
    VERIFIED(nota_track_cv_link_device);
    assert(nota_track_cv_link_param(engine, track, 0) == 0);
    VERIFIED(nota_track_cv_link_param);
    int source_chain = 0, source_slot = 0, target_chain = 0, target_slot = 0;
    assert(nota_track_cv_link_path(engine, track, 0, &source_chain, &source_slot, &target_chain, &target_slot) == 0);
    assert(source_chain == -1 && source_slot == -1 && target_chain == -1 && target_slot == -1);
    assert(nota_track_cv_link_path(engine, track, 1, NULL, NULL, NULL, NULL) == -1);
    VERIFIED(nota_track_cv_link_path);
    assert(nota_track_device_param_modulated(engine, master, effect, 0) == 1);
    assert(nota_track_device_param_modulated(engine, track, effect, 0) == 0);
    VERIFIED(nota_track_device_param_modulated);
    assert(nota_track_param_modulated(engine, 0, master, effect, 0) == 1);
    assert(nota_track_param_modulated(engine, 1, master, effect, 0) == 0);
    VERIFIED(nota_track_param_modulated);

    assert(nota_track_cv_link_depth(engine, track, 0) == 1.0f);
    assert(nota_track_cv_link_mode(engine, track, 0) == 2);
    assert(nota_track_cv_link_base(engine, track, 0) == 0.375f);
    uint64_t edits = nota_engine_edit_count(engine);
    assert(nota_track_set_cv_link_depth(engine, track, 0, -2.0f) == NOTA_OK);
    assert(nota_track_cv_link_depth(engine, track, 0) == -1.0f);
    VERIFIED(nota_track_set_cv_link_depth);
    VERIFIED(nota_track_cv_link_depth);
    assert(nota_track_set_cv_link_mode(engine, track, 0, 1) == NOTA_OK);
    assert(nota_track_cv_link_mode(engine, track, 0) == 1);
    VERIFIED(nota_track_set_cv_link_mode);
    VERIFIED(nota_track_cv_link_mode);
    assert(nota_track_set_cv_link_base(engine, track, 0, 0.625f) == NOTA_OK);
    assert(nota_track_cv_link_base(engine, track, 0) == 0.625f);
    assert(nota_engine_edit_count(engine) == edits);
    VERIFIED(nota_track_set_cv_link_base);
    VERIFIED(nota_track_cv_link_base);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    printf("layout NotaAutomationPoint %zu %zu beat=%zu value=%zu curve=%zu\n",
        sizeof(NotaAutomationPoint), _Alignof(NotaAutomationPoint), offsetof(NotaAutomationPoint, beat),
        offsetof(NotaAutomationPoint, value), offsetof(NotaAutomationPoint, curve));

    NotaEngine *engine = nota_engine_create();
    assert(engine);
    int master = nota_engine_master_track_id(engine);
    int track = nota_engine_add_audio_track(engine);
    assert(master > 0 && track > 0);
    assert(nota_track_add_automation_lane(engine, track, 6, -1, -1) < 0);
    assert(nota_track_add_automation_lane(engine, master, 0, -1, -1) < 0);
    assert(nota_track_add_automation_lane(engine, master, 7, -1, 64) < 0);

    int tempo = nota_track_add_automation_lane(engine, master, 6, -1, -1);
    assert(tempo == 0 && nota_track_add_automation_lane(engine, master, 6, 23, 23) == tempo);
    assert(nota_track_automation_lane_count(engine, master) == 1);
    assert(nota_track_automation_lane_count(engine, -1) == 0);
    VERIFIED(nota_track_automation_lane_count);
    const NotaAutomationPoint tempos[] = {{1.0, 180.0f, 0.0f}, {-1.0, 120.0f, 0.0f},
                                          {1.0, 320.0f, 0.25f}};
    assert(nota_track_automation_set_points(engine, master, tempo, tempos, 3) == NOTA_OK);
    assert(nota_tempo_bpm_at(engine, 0.5) == 150.0 && nota_tempo_bpm_at(engine, 1.0) == 300.0);
    int kind = -2, device = -2, parameter = -2, point_count = -1;
    assert(nota_track_automation_lane_info(engine, master, tempo, &kind, &device, &parameter, &point_count) == NOTA_OK);
    assert(kind == 6 && device == -1 && parameter == -1 && point_count == 3);
    assert(nota_track_automation_lane_info(engine, master, tempo + 1, NULL, NULL, NULL, NULL) == NOTA_ERR_INVALID_ARG);
    VERIFIED(nota_track_automation_lane_info);
    assert(nota_track_automation_lane_path(engine, master, tempo, &device, &parameter) == NOTA_OK);
    assert(device == -1 && parameter == -1);
    VERIFIED(nota_track_automation_lane_path);

    NotaAutomationPoint points[3];
    memset(points, 0, sizeof points);
    assert(nota_track_automation_get_points(engine, master, tempo, NULL, 0) == 3);
    assert(nota_track_automation_get_points(engine, master, tempo, points, 2) == 2);
    assert(points[0].beat == 0 && points[0].value == 120 && points[1].beat == 1 && points[1].value == 180);
    assert(nota_track_automation_get_points(engine, master, tempo, points, 3) == 3);
    assert(points[2].beat == 1 && points[2].value == 300 && points[2].curve == 0.25f);
    VERIFIED(nota_track_automation_get_points);
    assert(nota_track_automation_set_points(engine, master, tempo, NULL, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_automation_set_points(engine, master, tempo, NULL, -1) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_automation_set_points(engine, master, tempo, (NotaAutomationPoint[]){{0, NAN, 0}}, 1)
        == NOTA_ERR_INVALID_ARG);
    assert(nota_tempo_bpm_at(engine, 1.0) == 300.0);

    char path[4096];
    int length = snprintf(path, sizeof path, "%s/synthetic.wav", argv[1]);
    assert(length > 0 && (size_t)length < sizeof path);
    fixture(path);
    assert(nota_track_add_audio_clip(engine, track, path, 0.0) == 0);

    int volume = nota_track_add_automation_lane(engine, track, 0, -1, -1);
    int pan = nota_track_add_automation_lane(engine, master, 1, -1, -1);
    assert(volume == 0 && pan == 1);
    VERIFIED(nota_track_add_automation_lane);
    assert(strcmp(nota_track_automation_lane_param_id(engine, master, pan), "") == 0);
    VERIFIED(nota_track_automation_lane_param_id);
    assert(nota_track_add_plugin_automation_lane(engine, -1, -1, "test-id") < 0);
    VERIFIED(nota_track_add_plugin_automation_lane);
    const NotaAutomationPoint half = {0, 0.5f, 0};
    const NotaAutomationPoint unity = {0, 1.0f, 0};
    assert(nota_track_automation_set_points(engine, track, volume, &half, 1) == NOTA_OK);
    VERIFIED(nota_track_automation_set_points);
    assert(nota_engine_master_volume_automation_set(engine, &half, 1) == NOTA_OK);
    VERIFIED(nota_engine_master_volume_automation_set);

    assert(nota_transport_seek(engine, 0.0) == NOTA_OK);
    assert(nota_transport_play(engine) == NOTA_OK);

    float attenuated[1024], dry[1024];
    assert(nota_engine_render_offline_at(engine, attenuated, 512, 48000) == NOTA_OK);

    uint64_t edits = nota_engine_edit_count(engine);
    assert(nota_track_automation_set_points_live(engine, track, volume, &unity, 1) == NOTA_OK);
    VERIFIED(nota_track_automation_set_points_live);
    assert(nota_engine_master_volume_automation_set_live(engine, &unity, 1) == NOTA_OK);
    VERIFIED(nota_engine_master_volume_automation_set_live);
    assert(nota_engine_edit_count(engine) == edits);
    assert(nota_engine_master_volume_automation_count(engine) == 1);
    VERIFIED(nota_engine_master_volume_automation_count);
    assert(nota_engine_master_volume_automation_get(engine, NULL, 0) == 1);
    assert(nota_engine_master_volume_automation_get(engine, points, 3) == 1 && points[0].value == 1.0f);
    VERIFIED(nota_engine_master_volume_automation_get);

    assert(nota_transport_seek(engine, 0.0) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, dry, 512, 48000) == NOTA_OK);
    assert(dry[700] > 0.1f && fabsf(dry[700] * 0.25f - attenuated[700]) < 1e-6f);

    assert(nota_track_remove_automation_lane(engine, track, volume) == NOTA_OK);
    assert(nota_track_remove_automation_lane(engine, track, volume) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_automation_lane_count(engine, track) == 0);
    VERIFIED(nota_track_remove_automation_lane);
    assert(nota_track_remove_automation_lane(engine, master, tempo) == NOTA_OK);
    assert(nota_track_automation_lane_info(engine, master, 0, &kind, NULL, NULL, NULL) == NOTA_OK && kind == 1);
    assert(nota_tempo_bpm_at(engine, 0.0) == nota_tempo_bpm_at(engine, 1.0));
    restore_modulators(engine, track, master);
    restore_cv(engine, track, master);
    nota_engine_destroy(engine);
}
