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

    printf("layout NotaCvRouteInfo %zu %zu", sizeof(NotaCvRouteInfo), _Alignof(NotaCvRouteInfo));
    FIELD(NotaCvRouteInfo, identity);
    FIELD(NotaCvRouteInfo, route);
    FIELD(NotaCvRouteInfo, base);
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

    const uint64_t identity = nota_routing_cv_id(engine, track, 0);
    assert(identity != 0 && nota_routing_cv_id(engine, track, 1) == 0);
    NotaCvRouteInfo info;
    assert(nota_routing_cv_info(engine, track, 0, &info) == 1 && info.identity == identity &&
        info.route.target_track == master && info.base == 0.625f);
    assert(nota_routing_cv_info(engine, track, 1, &info) == 0);
    float depth = 0.25f;
    int32_t mode = 12;
    assert(nota_routing_set_cv_live_settings(engine, track, identity, &depth, &mode) == 0);
    assert(nota_track_cv_link_depth(engine, track, 0) == -1.0f);
    mode = 2;
    assert(nota_routing_set_cv_live_settings(engine, track, identity, &depth, &mode) == 1);
    assert(nota_routing_cv_info(engine, track, 0, &info) == 1 && info.identity == identity &&
        info.route.depth == depth && info.route.mode == mode &&
        nota_engine_edit_count(engine) == edits);
    VERIFIED(nota_routing_set_cv_live_settings);
    VERIFIED(nota_routing_cv_info);
    VERIFIED(nota_routing_cv_id);

    int rack = nota_track_add_builtin_device(engine, master, 5);
    assert(rack == 1);
    int chain = nota_rackdev_add_chain(engine, master, rack, -1);
    assert(chain >= 0);
    int child = nota_rackdev_add_chain_device(engine, master, rack, chain, 4);
    assert(child == 0);
    route.target_device = rack;
    route.target_chain = chain;
    route.target_slot = child;
    assert(nota_routing_restore_cv(engine, track, &route, 0.75f) == 1);
    assert(nota_routing_cv_info(engine, track, 1, &info) == 1 &&
        info.identity != 0 && info.identity != identity && info.route.target_track == master &&
        info.route.target_device == rack && info.route.target_chain == chain &&
        info.route.target_slot == child && info.base == 0.75f);
    assert(nota_track_cv_link_path(engine, track, 1, &source_chain, &source_slot, &target_chain, &target_slot) == 0);
    assert(source_chain == -1 && source_slot == -1 && target_chain == chain && target_slot == child);
}

#define TOPOLOGY_HEADER(record) printf("layout " #record " %zu %zu", sizeof(record), _Alignof(record))
static void topology_layouts(void) {
    TOPOLOGY_HEADER(NotaCvEndpointIdentity);
    FIELD(NotaCvEndpointIdentity, track); FIELD(NotaCvEndpointIdentity, object);
    putchar('\n');
    TOPOLOGY_HEADER(NotaCvPortAddress);
    FIELD(NotaCvPortAddress, identity); FIELD(NotaCvPortAddress, track); FIELD(NotaCvPortAddress, rack);
    FIELD(NotaCvPortAddress, chain); FIELD(NotaCvPortAddress, slot); FIELD(NotaCvPortAddress, parameter);
    FIELD(NotaCvPortAddress, kind);
    putchar('\n');
    TOPOLOGY_HEADER(NotaCvTopologyLink);
    FIELD(NotaCvTopologyLink, source); FIELD(NotaCvTopologyLink, target); FIELD(NotaCvTopologyLink, identity);
    FIELD(NotaCvTopologyLink, index);
    putchar('\n');
    TOPOLOGY_HEADER(NotaModulatorEndpoint);
    FIELD(NotaModulatorEndpoint, identity); FIELD(NotaModulatorEndpoint, track_identity);
    FIELD(NotaModulatorEndpoint, track); FIELD(NotaModulatorEndpoint, id);
    putchar('\n');
    TOPOLOGY_HEADER(NotaCvTopologyModulator);
    FIELD(NotaCvTopologyModulator, endpoint); FIELD(NotaCvTopologyModulator, input_a);
    FIELD(NotaCvTopologyModulator, input_b); FIELD(NotaCvTopologyModulator, kind); FIELD(NotaCvTopologyModulator, inputs);
    putchar('\n');
    TOPOLOGY_HEADER(NotaCvTopologySize);
    FIELD(NotaCvTopologySize, links); FIELD(NotaCvTopologySize, modulators);
    putchar('\n');
    TOPOLOGY_HEADER(NotaModulatorInputEdit);
    FIELD(NotaModulatorInputEdit, target); FIELD(NotaModulatorInputEdit, expected);
    FIELD(NotaModulatorInputEdit, source); FIELD(NotaModulatorInputEdit, field);
    putchar('\n');
}

static void cv_topology(NotaEngine *engine, int source, int master, int idx) {
    topology_layouts();
    NotaCvTopologySize required;
    NotaCvTopologyLink links[16] = {0};
    NotaCvTopologyModulator modulators[16] = {0};
    nota_routing_cv_topology(engine, links, 0, modulators, 16, &required);
    assert(required.links > 1 && required.links <= 16 &&
        required.modulators > 1 && required.modulators <= 16 && modulators[0].endpoint.identity == 0);
    nota_routing_cv_topology(engine, links, 16, modulators, 16, &required);
    uint64_t identity = nota_routing_cv_id(engine, source, idx);
    const NotaCvTopologyLink *routed = NULL;
    for (int i = 0; i < required.links; ++i)
        if (links[i].identity == identity) routed = &links[i];
    assert(routed && routed->index == idx && routed->source.track == source && routed->source.kind == 5 &&
        routed->target.track == master && routed->target.kind == 1 && routed->target.parameter == 1);
    VERIFIED(nota_routing_cv_topology);
    uint8_t ports[32] = {0};
    int count = nota_routing_cv_parameter_ports(engine, &routed->target, 0, NULL, 0);
    assert(count > 15 && count <= 32 && nota_routing_cv_parameter_ports(engine, &routed->target, 0, ports, 32) == count);
    assert(ports[0] == 3 && ports[15] == 0);
    NotaCvPortAddress stale = routed->target;
    stale.identity.object = 0;
    assert(nota_routing_cv_parameter_ports(engine, &stale, 0, ports, 32) == 0);
    VERIFIED(nota_routing_cv_parameter_ports);
    NotaCvRouteInfo info;
    assert(nota_routing_cv_info(engine, source, idx, &info) == 1);
    NotaCvRoute route = info.route;
    route.depth = 0.375f;
    assert(nota_routing_edit_cv(engine, source, identity, &route, &routed->source.identity,
        &stale.identity, &info.route) == NOTA_CV_STALE);
    assert(nota_routing_edit_cv(engine, source, identity, &route, &routed->source.identity,
        &routed->target.identity, &info.route) == NOTA_CV_CHANGED);
    assert(nota_routing_edit_cv(engine, source, identity, &route, &routed->source.identity,
        &routed->target.identity, &route) == NOTA_CV_UNCHANGED);
    assert(nota_routing_cv_info(engine, source, idx, &info) == 1 && info.identity == identity &&
        info.route.depth == 0.375f);
    VERIFIED(nota_routing_edit_cv);

    NotaModulatorEndpoint input;
    nota_routing_mod_input(engine, source, 2, 10, &input);
    assert(input.track == source && input.id == 1 && input.identity != 0 && input.track_identity != 0);
    VERIFIED(nota_routing_mod_input);
    NotaModulatorInputEdit edit = {.expected=input,.field=10,.source={0,0,-1,-1}};
    for (int i = 0; i < required.modulators; ++i)
        if (modulators[i].endpoint.track == source && modulators[i].endpoint.id == 2)
            edit.target = modulators[i].endpoint;
    assert(edit.target.identity != 0 && nota_routing_edit_mod_input(engine, source, &edit) == NOTA_MOD_INPUT_CHANGED);
    assert(nota_routing_edit_mod_input(engine, source, &edit) == NOTA_MOD_INPUT_STALE);
    nota_routing_mod_input(engine, source, 2, 10, &input);
    assert(input.identity == 0 && input.track == -1 && input.id == -1);
    VERIFIED(nota_routing_edit_mod_input);
}

static void edit_cv_routes(NotaEngine *engine, int source, int master) {
    const int fx = nota_track_add_builtin_device(engine, source, 4);
    assert(fx == 0);
    int idx = nota_track_add_cv_link(engine, source, 1, fx, 0);
    assert(idx >= 0);
    VERIFIED(nota_track_add_cv_link);
    assert(nota_track_add_cv_link_to(engine, source, 1, master, 0, 0) == -1);
    assert(nota_track_add_cv_link_to(engine, source, 2, master, 0, 0) >= 0);
    VERIFIED(nota_track_add_cv_link_to);
    int second = nota_track_add_cv_link_to_target(engine, source, 4, 0, master, 0, 0);
    assert(second >= 0);
    VERIFIED(nota_track_add_cv_link_to_target);
    assert(nota_track_add_cv_link_from_param(engine, source, fx, 0, master, 0, 0) >= 0);
    VERIFIED(nota_track_add_cv_link_from_param);
    assert(nota_track_add_cv_link_from_param_target(engine, source, fx, 1, 0, master, 0, 0) >= 0);
    VERIFIED(nota_track_add_cv_link_from_param_target);
    assert(nota_track_add_nested_cv_link(engine, source, 0, 1, -1, -1, -1, -1, 0, master, 1, nota_rackdev_chain_count(engine, master, 1) - 1, 0, 0) >= 0);
    VERIFIED(nota_track_add_nested_cv_link);

    NotaCvRouteInfo prior, current;
    assert(nota_routing_cv_info(engine, source, idx, &prior) == 1);
    assert(nota_routing_cv_info(engine, source, second, &current) == 1);
    assert(nota_routing_set_cv(engine, source, prior.identity, &current.route) == -2);
    NotaCvRoute route = prior.route;
    route.target_track = master;
    route.target_device = 0;
    route.target_param = 1;
    route.mode = 2;
    route.depth = -0.5f;
    assert(nota_track_set_cv_link_base(engine, source, idx, -6.0f) == NOTA_OK);
    assert(nota_routing_set_cv(engine, source, prior.identity, &route) == idx);
    assert(nota_routing_cv_info(engine, source, idx, &current) == 1 &&
        current.identity == prior.identity && current.route.target_track == master &&
        current.route.target_param == 1 && current.route.depth == -0.5f);
    assert(fabsf(nota_device_get_param(engine, source, fx, 0) + 6.0f) < 1e-6f);
    assert(nota_routing_set_cv(engine, source, 0, &route) == idx);
    VERIFIED(nota_routing_set_cv);
    cv_topology(engine, source, master, idx);
    int chain = nota_rackdev_chain_count(engine, master, 1) - 1;
    int lane = nota_track_add_nested_automation_lane(engine, master, 2, 1, chain, 0, 0, NULL);
    assert(lane >= 0 && nota_track_add_nested_automation_lane(engine, master, 2, 1, chain, 0, 0, NULL) == lane);
    int observed_chain = -1, observed_slot = -1;
    assert(nota_track_automation_lane_path(engine, master, lane, &observed_chain, &observed_slot) == NOTA_OK &&
        observed_chain == chain && observed_slot == 0);
    assert(nota_track_add_nested_automation_lane(engine, master, 0, 1, chain, 0, 0, NULL) == -1);
    VERIFIED(nota_track_add_nested_automation_lane);
    assert(nota_routing_remove_cv(engine, source, prior.identity) == 1);
    assert(nota_routing_remove_cv(engine, source, prior.identity) == 0);
    VERIFIED(nota_routing_remove_cv);
    assert(nota_track_remove_cv_link(engine, source, 0) == NOTA_OK);
    assert(nota_track_remove_cv_link(engine, source, -1) == NOTA_ERR_INVALID_ARG);
    VERIFIED(nota_track_remove_cv_link);
}

static void write_automation(const char *path) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    const int track = nota_engine_add_audio_track(engine);
    assert(nota_track_add_audio_clip(engine, track, path, 0) == 0);
    const int lane = nota_track_add_automation_lane(engine, track, 0, -1, -1);
    assert(lane == 0);
    const NotaAutomationPoint initial = {0, 0.5f, 0};
    assert(nota_track_automation_set_points(engine, track, lane, &initial, 1) == NOTA_OK);
    assert(nota_transport_play(engine) == NOTA_OK);
    float automated[1024], touched[1024], resumed[1024];
    assert(nota_engine_render_offline_at(engine, automated, 512, 48000) == NOTA_OK);
    assert(nota_transport_seek(engine, 0) == NOTA_OK);
    nota_track_begin_automation_write(engine, track, 0, -1, -1, "", 0);
    nota_track_end_automation_write(engine, track, 0, -1, -1, "");
    assert(nota_engine_automation_overridden(engine) == 1);
    VERIFIED(nota_engine_automation_overridden);
    assert(nota_engine_automation_override_count(engine) == 1);
    VERIFIED(nota_engine_automation_override_count);
    int actual_track = -1, actual_lane = -1;
    assert(nota_engine_automation_override_at(engine, 0, &actual_track, &actual_lane) == 1);
    assert(actual_track == track && actual_lane == lane);
    assert(nota_engine_automation_override_at(engine, 1, NULL, NULL) == 0);
    VERIFIED(nota_engine_automation_override_at);
    assert(nota_track_set_volume(engine, track, 1.0f) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, touched, 512, 48000) == NOTA_OK);
    assert(touched[700] > 0.1f && fabsf(0.5f * touched[700] - automated[700]) < 1e-6f);
    assert(nota_track_reenable_automation_lane(engine, track, lane) == 1);
    assert(nota_track_reenable_automation_lane(engine, track, lane) == 0);
    VERIFIED(nota_track_reenable_automation_lane);
    assert(nota_transport_seek(engine, 0) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, resumed, 512, 48000) == NOTA_OK);
    assert(fabsf(resumed[700] - automated[700]) < 1e-6f);
    nota_track_begin_automation_write(engine, track, 0, -1, -1, NULL, 0);
    nota_engine_reenable_automation(engine);
    assert(nota_engine_automation_override_count(engine) == 0);
    VERIFIED(nota_engine_reenable_automation);

    nota_engine_set_automation_record(engine, 1);
    assert(nota_engine_automation_record(engine) == 1);
    VERIFIED(nota_engine_set_automation_record);
    const double click_beat = nota_transport_position_beats(engine);
    assert(nota_transport_seek(engine, 0.02) == NOTA_OK);
    assert(nota_transport_position_beats(engine) == click_beat && fabs(click_beat - 0.02) > 0.0001);
    nota_track_begin_automation_write(engine, track, 0, -1, -1, "", 0);
    assert(nota_track_set_volume(engine, track, 0.75f) == NOTA_OK);
    nota_track_end_automation_write(engine, track, 0, -1, -1, "");
    NotaAutomationPoint points[8];
    int count = nota_track_automation_get_points(engine, track, lane, points, 8);
    assert(count == 3 && fabs(points[1].beat - click_beat) < 0.0001 &&
        points[1].beat == points[2].beat && points[1].value == 0.5f && points[2].value == 0.75f);
    VERIFIED(nota_track_begin_automation_write);
    VERIFIED(nota_track_end_automation_write);

    nota_track_begin_automation_write(engine, track, 1, -1, -1, "", 1);
    assert(nota_track_set_pan(engine, track, 0.33f) == NOTA_OK);
    nota_track_end_automation_write(engine, track, 1, -1, -1, "");
    assert(nota_transport_seek(engine, 0.03) == NOTA_OK);
    assert(nota_engine_poll(engine) == NOTA_OK);
    assert(nota_track_automation_get_points(engine, track, 1, points, 8) == 1);
    assert(fabsf(points[0].value - 0.33f) < 1e-6f);
    assert(nota_transport_stop(engine) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, resumed, 512, 48000) == NOTA_OK);
    assert(nota_engine_poll(engine) == NOTA_OK);
    assert(nota_track_automation_get_points(engine, track, 1, points, 8) == 1);
    nota_engine_set_automation_record(engine, 0);
    assert(nota_engine_automation_record(engine) == 0);
    VERIFIED(nota_engine_automation_record);
    nota_engine_destroy(engine);
}

static void read_scope(void) {
    printf("layout NotaScopeTraceInfo %zu %zu", sizeof(NotaScopeTraceInfo), _Alignof(NotaScopeTraceInfo));
    FIELD(NotaScopeTraceInfo, window_seconds);
    FIELD(NotaScopeTraceInfo, count);
    FIELD(NotaScopeTraceInfo, zoom);
    FIELD(NotaScopeTraceInfo, triggered);
    putchar('\n');
    NotaEngine* engine = nota_engine_create();
    assert(engine);
    assert(nota_scope_history_capacity() == 8192);
    VERIFIED(nota_scope_history_capacity);
    int track = nota_engine_add_audio_track(engine);
    int macro = nota_track_add_modulator(engine, track, 4);
    int scope = nota_track_add_modulator(engine, track, 6);
    assert(macro > 0 && scope > 0);
    assert(nota_track_modulator_set(engine, track, macro, 4, 0.75f) == NOTA_OK);
    assert(nota_routing_set_mod_input(engine, track, scope, 10, macro) == 1);
    assert(nota_track_modulator_value(engine, track, macro) == 0.75f);
    assert(nota_track_modulator_value(engine, track, scope) == 0.0f);
    assert(nota_track_modulator_set(engine, track, scope, 13, 250.0f) == NOTA_OK);
    assert(nota_track_modulator_set(engine, track, scope, 17, 1.0f) == NOTA_OK);
    float values[8], dts[8], stereo[1024];
    assert(nota_track_modulator_scope(engine, track, scope, values, 8) == 0);
    assert(nota_transport_play(engine) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, stereo, 512, 48000) == NOTA_OK);
    assert(nota_track_modulator_value(engine, track, scope) == 0.75f);
    VERIFIED(nota_track_modulator_value);
    int count = nota_track_modulator_scope(engine, track, scope, values, 8);
    assert(count > 0 && values[count - 1] == 0.75f);
    VERIFIED(nota_track_modulator_scope);
    int timed = nota_track_modulator_scope_timed(engine, track, scope, values, dts, 8);
    assert(timed == count && values[timed - 1] == 0.75f && dts[timed - 1] > 0.0f);
    VERIFIED(nota_track_modulator_scope_timed);
    const float held[] = {-1.0f, 0.5f, 1.0f, -0.5f, 0.5f, -1.0f, 1.0f};
    const float held_dts[] = {0.125f, 0.125f, 0.125f, 0.125f, 0.125f, 0.125f, 0.125f};
    double x[8];
    NotaScopeTraceInfo info;
    nota_track_modulator_scope_trace(engine, track, scope, x, values, 8, held, held_dts, 7, &info);
    assert(info.window_seconds == 0.25 && info.count == 4 && info.zoom == 1 && info.triggered);
    assert(x[0] == -0.25 && x[3] == 1.25 && values[0] == -0.5f && values[3] == 1.0f);
    nota_track_modulator_scope_trace(engine, track, scope, NULL, NULL, 0, NULL, NULL, -1, &info);
    assert(info.window_seconds == 0.25 && info.count == 0 && info.zoom == 1 && !info.triggered);
    VERIFIED(nota_track_modulator_scope_trace);
    nota_engine_destroy(engine);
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
    edit_cv_routes(engine, track, master);
    nota_engine_destroy(engine);
    write_automation(path);
    read_scope();
    NotaEngine *diagnostics = nota_engine_create();
    assert(diagnostics);
    assert(nota_engine_automation_selftest(diagnostics) == 1);
    VERIFIED(nota_engine_automation_selftest);
    assert(nota_engine_automation_curve_selftest(diagnostics) == 1);
    VERIFIED(nota_engine_automation_curve_selftest);
    assert(nota_engine_automation_device_remap_selftest(diagnostics) == 1);
    VERIFIED(nota_engine_automation_device_remap_selftest);
    assert(nota_engine_automation_write_selftest(diagnostics) == 1);
    VERIFIED(nota_engine_automation_write_selftest);
    assert(nota_engine_modulation_selftest(diagnostics) == 1);
    VERIFIED(nota_engine_modulation_selftest);
    assert(nota_engine_rack_selftest(diagnostics) == 1);
    VERIFIED(nota_engine_rack_selftest);
    nota_engine_destroy(diagnostics);
}
