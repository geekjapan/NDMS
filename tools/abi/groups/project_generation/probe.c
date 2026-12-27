// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <stdio.h>

#define CALL(name) puts("call " #name)

typedef struct {
    int32_t track;
    int32_t master;
    NotaCvRouteInfo route;
    NotaCvTopologyLink link;
    NotaModulatorInputEdit input;
} ProjectRouting;

static ProjectRouting project(NotaEngine *engine, float volume) {
    ProjectRouting fixture = {0};
    fixture.track = nota_engine_add_audio_track(engine);
    fixture.master = nota_engine_master_track_id(engine);
    assert(fixture.track > 0 && fixture.master != fixture.track);
    assert(nota_track_set_volume(engine, fixture.track, volume) == NOTA_OK);
    const int32_t lfo = nota_track_add_modulator(engine, fixture.track, 0);
    const int32_t math = nota_track_add_modulator(engine, fixture.track, 5);
    const int32_t eq = nota_track_add_builtin_device(engine, fixture.master, 0);
    assert(lfo > 0 && math > 0 && lfo != math && eq == 0);
    assert(nota_track_add_cv_link_to(engine, fixture.track, lfo, fixture.master, eq, 0) == 0);
    const uint64_t identity = nota_routing_cv_id(engine, fixture.track, 0);
    const float depth = 0.25f;
    assert(nota_routing_set_cv_live_settings(engine, fixture.track, identity, &depth, NULL) == 1);
    assert(nota_routing_cv_info(engine, fixture.track, 0, &fixture.route) == 1 && fixture.route.route.depth == depth);

    NotaCvTopologySize size;
    NotaCvTopologyModulator modulators[2] = {0};
    nota_routing_cv_topology(engine, &fixture.link, 1, modulators, 2, &size);
    assert(size.links == 1 && size.modulators == 2);
    assert(fixture.link.identity != 0 && fixture.link.identity == fixture.route.identity);
    assert(fixture.link.source.track == fixture.track && fixture.link.source.slot == lfo);
    assert(fixture.link.target.track == fixture.master && fixture.link.target.slot == eq);
    assert(fixture.link.source.identity.track && fixture.link.source.identity.object &&
        fixture.link.target.identity.track && fixture.link.target.identity.object);

    fixture.input.field = 10;
    nota_routing_mod_input(engine, fixture.track, math, fixture.input.field, &fixture.input.expected);
    assert(fixture.input.expected.id == -1 && fixture.input.expected.identity == 0);
    for (int i = 0; i < size.modulators; ++i) {
        const NotaModulatorEndpoint endpoint = modulators[i].endpoint;
        assert(endpoint.track == fixture.track && endpoint.track_identity && endpoint.identity);
        if (endpoint.id == lfo) fixture.input.source = endpoint;
        if (endpoint.id == math) fixture.input.target = endpoint;
    }
    assert(fixture.input.source.id == lfo && fixture.input.target.id == math);
    return fixture;
}

int main(void) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    const ProjectRouting old = project(engine, 0.75f);
    nota_engine_reset(engine);
    assert(nota_engine_track_count(engine) == 0);
    const ProjectRouting fresh = project(engine, 0.5f);

    assert(fresh.track == old.track && fresh.master == old.master);
    assert(fresh.input.source.id == old.input.source.id && fresh.input.target.id == old.input.target.id);
    assert(fresh.link.target.slot == old.link.target.slot);
    assert(fresh.link.source.identity.track != old.link.source.identity.track);
    assert(fresh.link.target.identity.track != old.link.target.identity.track);

    const uint64_t before = nota_engine_edit_count(engine);
    NotaCvRoute pending = old.route.route;
    pending.depth = 0.375f;
    assert(nota_routing_edit_cv(engine, old.track, old.route.identity, &pending,
        &old.link.source.identity, &old.link.target.identity, &old.route.route) == NOTA_CV_STALE);
    assert(nota_routing_edit_cv(engine, fresh.track, fresh.route.identity, &pending,
        &old.link.source.identity, &fresh.link.target.identity, &fresh.route.route) == NOTA_CV_STALE);
    assert(nota_routing_edit_cv(engine, fresh.track, fresh.route.identity, &pending,
        &fresh.link.source.identity, &old.link.target.identity, &fresh.route.route) == NOTA_CV_STALE);
    assert(nota_routing_edit_cv(engine, fresh.track, old.route.identity, &pending,
        &fresh.link.source.identity, &fresh.link.target.identity, &fresh.route.route) == NOTA_CV_STALE);
    assert(nota_routing_set_cv_live_settings(engine, old.track, old.route.identity, &pending.depth, NULL) == 0);
    assert(nota_routing_remove_cv(engine, old.track, old.route.identity) == 0);

    assert(nota_routing_edit_mod_input(engine, old.track, &old.input) == NOTA_MOD_INPUT_STALE);
    NotaModulatorInputEdit pending_input = fresh.input;
    pending_input.source = old.input.source;
    assert(nota_routing_edit_mod_input(engine, fresh.track, &pending_input) == NOTA_MOD_INPUT_STALE);
    pending_input = fresh.input;
    pending_input.target = old.input.target;
    assert(nota_routing_edit_mod_input(engine, fresh.track, &pending_input) == NOTA_MOD_INPUT_STALE);

    NotaCvRouteInfo current;
    assert(nota_track_cv_link_count(engine, fresh.track) == 1);
    assert(nota_routing_cv_info(engine, fresh.track, 0, &current) == 1);
    assert(current.identity == fresh.route.identity && current.route.depth == fresh.route.route.depth &&
        current.route.mode == fresh.route.route.mode && current.base == fresh.route.base);
    NotaModulatorEndpoint input;
    nota_routing_mod_input(engine, fresh.track, fresh.input.target.id, fresh.input.field, &input);
    assert(input.id == fresh.input.expected.id && input.identity == fresh.input.expected.identity);
    NotaTrackInfo track;
    assert(nota_engine_get_track_info(engine, 0, &track) == 1 && track.id == fresh.track && track.volume == 0.5f);
    assert(nota_engine_edit_count(engine) == before);

    assert(nota_routing_edit_cv(engine, fresh.track, fresh.route.identity, &pending,
        &fresh.link.source.identity, &fresh.link.target.identity, &fresh.route.route) == NOTA_CV_CHANGED);
    assert(nota_routing_cv_info(engine, fresh.track, 0, &current) == 1 && current.route.depth == pending.depth);
    assert(nota_routing_edit_mod_input(engine, fresh.track, &fresh.input) == NOTA_MOD_INPUT_CHANGED);
    nota_routing_mod_input(engine, fresh.track, fresh.input.target.id, fresh.input.field, &input);
    assert(input.id == fresh.input.source.id && input.identity == fresh.input.source.identity &&
        input.track == fresh.track && input.track_identity == fresh.input.source.track_identity);

    nota_engine_destroy(engine);
    CALL(nota_engine_reset);
    CALL(nota_routing_cv_topology);
    CALL(nota_routing_cv_info);
    CALL(nota_routing_edit_cv);
    CALL(nota_routing_set_cv_live_settings);
    CALL(nota_routing_remove_cv);
    CALL(nota_routing_mod_input);
    CALL(nota_routing_edit_mod_input);
    return 0;
}
