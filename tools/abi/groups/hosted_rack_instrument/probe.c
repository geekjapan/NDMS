// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include "../../probe_paths.h"
#include <assert.h>
#ifdef _WIN32
#include <ndms/rack_instrument.h>
#else
#include <dlfcn.h>
#endif
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CALL(function) puts("call " #function)

#ifdef _WIN32
typedef NdmsRackInstrumentSelection Selection;
#else
typedef struct {
    uint64_t token;
    uint8_t digest[32];
} Selection;
#endif

int main(int argc, char **argv) {
    assert(argc == 2);
    const char *root = argv[1];
    const char *fixture = getenv("NDMS_TEST_VST3_INSTRUMENT");
    const char *worker = getenv("NDMS_TEST_HOSTED_WORKER");
    const char *id = "vst3:4e444d53544553544e4f544556335431";
    assert(probe_path_is_absolute(fixture) && probe_path_is_absolute(worker));
    char path[4096];
    int n = snprintf(path, sizeof(path), "%s/plugins.xml", root);
    assert(n > 0 && (size_t)n < sizeof(path));
    FILE *catalog_file = fopen(path, "wb");
    assert(catalog_file);
    assert(fprintf(catalog_file, "<KNOWNPLUGINS><PLUGIN name=\"NDMS Note Fixture\" isInstrument=\"1\" "
        "format=\"VST3\" manufacturer=\"NDMS\" file=\"%s\" notaId=\"%s\"/></KNOWNPLUGINS>",
        fixture, id) > 0 && fclose(catalog_file) == 0);
    assert(nota_set_data_dir(root) == NOTA_OK);
    NotaEngine *engine = nota_engine_create();
    int catalog = nota_pluginhost_index_of_id(id);
    assert(engine && catalog >= 0);
    int track = nota_engine_add_instrument_rack_track(engine);
    assert(track > 0);

    typedef int32_t (*Stage)(NotaEngine *, const char *, const char *, const char *, Selection *);
    typedef int32_t (*Approve)(NotaEngine *, const char *, const Selection *);
    typedef int32_t (*End)(NotaEngine *);
#ifdef _WIN32
    Stage stage = ndms_pluginhost_stage_rack_instrument;
    Approve approve = ndms_pluginhost_approve_rack_instrument;
    End cancel = ndms_pluginhost_cancel_rack_instrument_selection;
    End revoke = ndms_pluginhost_revoke_rack_instrument;
#else
    Stage stage = (Stage)dlsym(RTLD_DEFAULT, "ndms_pluginhost_stage_rack_instrument");
    Approve approve = (Approve)dlsym(RTLD_DEFAULT, "ndms_pluginhost_approve_rack_instrument");
    End cancel = (End)dlsym(RTLD_DEFAULT, "ndms_pluginhost_cancel_rack_instrument_selection");
    End revoke = (End)dlsym(RTLD_DEFAULT, "ndms_pluginhost_revoke_rack_instrument");
#endif
    if (stage) {
        assert(approve && cancel && revoke);
        Selection first, second;
        assert(nota_rack_add_plugin_instrument_chain(engine, track, catalog) == -1);
        assert(stage(engine, worker, "relative.vst3", id, &first) == NOTA_ERR_INVALID_ARG);
        assert(stage(engine, worker, fixture, id, &first) == NOTA_OK && first.token > 0);
        assert(nota_rack_add_plugin_instrument_chain(engine, track, catalog) == -1);
        assert(cancel(engine) == NOTA_OK);
        assert(approve(engine, id, &first) == NOTA_ERR_INVALID_ARG);
        assert(stage(engine, worker, fixture, id, &second) == NOTA_OK && second.token != first.token);
        assert(approve(engine, id, &first) == NOTA_ERR_INVALID_ARG);
        Selection forged = second;
        forged.digest[0] ^= 1;
        assert(approve(engine, id, &forged) == NOTA_ERR_INVALID_ARG);
        assert(approve(engine, "vst3:00000000000000000000000000000000", &second) == NOTA_ERR_INVALID_ARG);
        assert(approve(engine, id, &second) == NOTA_OK);
        assert(approve(engine, id, &second) == NOTA_ERR_INVALID_ARG);
    }

    assert(nota_rack_add_plugin_instrument_chain(engine, track, catalog) == 0);
    assert(nota_engine_plugin_loads_wait(engine, 5000) == 0);
    assert(strcmp(nota_rack_chain_instrument_plugin_id(engine, track, 0), id) == 0);
    CALL(nota_rack_add_plugin_instrument_chain);

    assert(nota_rack_chain_instrument_param_count(engine, track, 0) > 0);
    assert(nota_rack_chain_instrument_param_name(engine, track, 0, 0)[0] != '\0');
    nota_rack_chain_instrument_param_set(engine, track, 0, 0, 0.5f);
    assert(fabsf(nota_rack_chain_instrument_param_get(engine, track, 0, 0) - 0.5f) < 0.001f);
    int size = nota_rack_chain_instrument_get_state(engine, track, 0, NULL, 0);
    assert(size > 0 && size < 1024 * 1024);
    uint8_t *state = malloc((size_t)size);
    assert(state && nota_rack_chain_instrument_get_state(engine, track, 0, state, size) == size);
    nota_rack_chain_instrument_param_set(engine, track, 0, 0, 0.25f);
    assert(nota_rack_chain_instrument_set_state_undoable(engine, track, 0, state, size));
    assert(fabsf(nota_rack_chain_instrument_param_get(engine, track, 0, 0) - 0.5f) < 0.001f);
    free(state);

    int nested = nota_engine_add_instrument_rack_track(engine);
    assert(nested > 0 && nota_rack_add_chain(engine, nested, 4) == 0);
    assert(nota_rackdev_add_plugin_instrument_chain(engine, nested, -100000, catalog) == 0);
    assert(nota_engine_plugin_loads_wait(engine, 5000) == 0);
    assert(strcmp(nota_rackdev_chain_instrument_plugin_id(engine, nested, -100000, 0), id) == 0);
    CALL(nota_rackdev_add_plugin_instrument_chain);
    nota_rackdev_set_chain_trigger_note(engine, nested, -100000, 0, 60);

    for (int which = 0; which < 2; ++which) {
        int source = which == 0 ? track : nested;
        int clip = nota_track_add_midi_clip(engine, source, 0, 1);
        NotaNoteData note = {.pitch = 60, .start_beat = 0, .length_beats = 0.25, .velocity = 1};
        assert(clip == 0 && nota_clip_set_notes(engine, source, clip, &note, 1) == NOTA_OK);
    }
    nota_transport_seek(engine, 0.0);
    assert(nota_transport_play(engine) == NOTA_OK);
    float output[1024];
    assert(nota_engine_render_offline_at(engine, output, 512, 48000) == NOTA_OK);
    double sum = 0;
    for (size_t i = 128; i < sizeof(output) / sizeof(output[0]); ++i)
        sum += fabs(output[i]);
    assert(sum > 1.0);

    if (revoke) {
        assert(revoke(engine) == NOTA_OK);
        assert(nota_rack_add_plugin_instrument_chain(engine, track, catalog) == -1);
        assert(nota_engine_render_offline_at(engine, output, 512, 48000) != NOTA_OK);
    }
    nota_engine_destroy(engine);
    return 0;
}
