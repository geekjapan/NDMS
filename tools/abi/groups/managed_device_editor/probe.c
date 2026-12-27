// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#ifndef _WIN32
#include <dlfcn.h>
#endif
#include <stdio.h>
#include <stdlib.h>

#define CALL(symbol) puts("call " #symbol)

#ifndef _WIN32
static const char stock_id[] = "au:aufx:lpas:appl";

static void test_editor(NotaEngine *engine, const char *worker) {
    typedef NotaResult (*Authorize)(NotaEngine *, const char *);
    Authorize authorize = (Authorize)dlsym(RTLD_DEFAULT, "ndms_pluginhost_allow_stock_au");
    assert(worker[0] == '/' && authorize);
    const int track = nota_engine_add_audio_track(engine);
    const int plugin = nota_pluginhost_index_of_id(stock_id);
    assert(track > 0 && plugin >= 0);
    assert(nota_track_add_effect_plugin(engine, track, plugin) < 0);
    assert(authorize(engine, worker) == NOTA_OK);
    const int slot = nota_track_add_effect_plugin(engine, track, plugin);
    assert(slot == 0 && nota_engine_plugin_loads_wait(engine, 7000) == 0);
    assert(nota_device_plugin_load_state(engine, track, slot) == 0);
    assert(nota_plugin_editor_is_open(engine, track, slot) == 0);
    assert(nota_plugin_open_editor(engine, track, slot) == NOTA_OK);
    assert(nota_plugin_editor_is_open(engine, track, slot) == 1);
    assert(nota_plugin_close_editor(engine, track, slot) == NOTA_OK);
    assert(nota_plugin_editor_is_open(engine, track, slot) == 0);
    assert(nota_device_plugin_load_state(engine, track, slot) == 0);
}
#endif

int main(int argc, char **argv) {
    assert(argc == 2);
#ifndef _WIN32
    const char *worker = getenv("NDMS_TEST_MANAGED_STOCK_EDITOR");
    if (worker) {
        FILE *catalog = fopen("plugins.xml", "wx");
        assert(catalog);
        assert(fputs("<KNOWNPLUGINS><PLUGIN name=\"AULowpass\" format=\"AudioUnit\" "
            "manufacturer=\"Apple\" notaId=\"au:aufx:lpas:appl\"/></KNOWNPLUGINS>", catalog) >= 0);
        assert(fclose(catalog) == 0);
    }
#endif
    assert(nota_set_data_dir(argv[1]) == NOTA_OK);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    assert(nota_instrument_param_default(NULL, -1, 1) == 0);
    const int sampler = nota_engine_add_sampler_instrument_track(engine);
    assert(sampler > 0 && nota_instrument_param_default(engine, sampler, 1) == 0.5f);
    assert(nota_plugin_param_set(engine, sampler, -1, 1, 0.25f) == NOTA_OK);
    assert(nota_plugin_param_get(engine, sampler, -1, 1) == 0.25f);
    assert(nota_instrument_param_default(engine, sampler, 1) == 0.5f);
    assert(nota_instrument_param_default(engine, sampler, -1) == 0);
    CALL(nota_instrument_param_default);

    assert(nota_plugin_open_editor(NULL, -1, -1) == NOTA_ERR_INVALID_ARG);
    assert(nota_plugin_close_editor(NULL, -1, -1) == NOTA_ERR_INVALID_ARG);
#ifndef _WIN32
    if (worker)
        test_editor(engine, worker);
#endif
    CALL(nota_plugin_open_editor);
    CALL(nota_plugin_close_editor);
    nota_engine_destroy(engine);
}
