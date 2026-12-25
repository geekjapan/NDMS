// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <dlfcn.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CALL(function) puts("call " #function)
#define NEAR(a, b) (fabsf((a) - (b)) < 0.001f)

static void fixture(const char *root, const char *name, const char *contents) {
    char path[4096];
    int len = snprintf(path, sizeof(path), "%s/%s", root, name);
    assert(len > 0 && (size_t)len < sizeof(path));
    FILE *file = fopen(path, "wb");
    assert(file && fputs(contents, file) >= 0 && fclose(file) == 0);
}

static void waveform(const char *root, char path[4096]) {
    const int length = snprintf(path, 4096, "%s/stock-test.wav", root);
    assert(length > 0 && length < 4096);
    FILE *file = fopen(path, "wb");
    assert(file);
    const unsigned char header[] = {
        'R','I','F','F',0x24,0x20,0,0,'W','A','V','E',
        'f','m','t',' ',16,0,0,0,1,0,1,0,0x80,0xbb,0,0,0,0x77,1,0,2,0,16,0,
        'd','a','t','a',0,0x20,0,0
    };
    assert(fwrite(header, 1, sizeof(header), file) == sizeof(header));
    for (int i = 0; i < 4096; ++i) {
        const unsigned char sample[] = {0, i % 2 ? 0xe0 : 0x20};
        assert(fwrite(sample, 1, sizeof(sample), file) == sizeof(sample));
    }
    assert(fclose(file) == 0);
}

static double energy(NotaEngine *engine) {
    float frames[2 * 1024] = {0};
    nota_transport_seek(engine, 0.0);
    assert(nota_transport_play(engine) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, frames, 1024, 48000) == NOTA_OK);
    double sum = 0.0;
    for (int i = 512; i < 2048; ++i) sum += fabs(frames[i]);
    return sum;
}

int main(int argc, char **argv) {
    assert(argc == 2);
    const char *root = argv[1];
    const char *worker = getenv("NDMS_P29_STOCK_HOST");

    fixture(root, "plugins.xml", "<KNOWNPLUGINS>"
        "<PLUGIN name=\"AULowpass\" descriptiveName=\"AULowpass\" format=\"AudioUnit\" manufacturer=\"Apple\" "
        "category=\"Effect\" file=\"AudioUnit:Effects/aufx,lpas,appl\" notaId=\"au:aufx:lpas:appl\"/>"
        "<PLUGIN name=\"Synthetic Denial\" format=\"VST3\" file=\"/synthetic/NeverOpen.vst3\" "
        "notaId=\"Synthetic-Deny\"/>"
        "</KNOWNPLUGINS>");
    assert(nota_set_data_dir(root) == NOTA_OK);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    const int catalog = nota_pluginhost_index_of_id("au:aufx:lpas:appl");
    const int denied = nota_pluginhost_index_of_id("Synthetic-Deny");
    assert(catalog >= 0);
    const int track = nota_engine_add_audio_track(engine);
    const int rack = nota_track_add_builtin_device(engine, track, 5);
    assert(track > 0 && rack == 0 && nota_rackdev_chain_count(engine, track, rack) >= 1);

    typedef NotaResult (*AllowStock)(NotaEngine *, const char *);
    AllowStock grant = (AllowStock)dlsym(RTLD_DEFAULT, "ndms_pluginhost_allow_stock_au");
    if (grant) {
        assert(worker && worker[0] == '/');
        assert(nota_rackdev_add_plugin_chain_device(engine, track, rack, 0, catalog) == -1);
        assert(grant(engine, worker) == NOTA_OK);
        assert(denied >= 0 && nota_rackdev_add_plugin_chain_device(engine, track, rack, 0, denied) == -1);
    }
    assert(nota_rackdev_add_plugin_chain_device(engine, track, rack, 999, catalog) == -1);
    assert(nota_rackdev_add_plugin_chain_device(engine, track, rack, 0, -1) == -1);
    const int slot = nota_rackdev_add_plugin_chain_device(engine, track, rack, 0, catalog);
    assert(slot == 0 && nota_rackdev_chain_device_builtin_kind(engine, track, rack, 0, slot) == -1);
    CALL(nota_rackdev_add_plugin_chain_device);

    assert(nota_engine_plugin_loads_wait(engine, 5000) == 0);
    const int count = nota_rackdev_chain_device_plugin_param_count(engine, track, rack, 0, slot);
    assert(count >= 2 && nota_rackdev_chain_device_plugin_param_count(engine, track, rack, 0, 500) == 0);
    CALL(nota_rackdev_chain_device_plugin_param_count);
    int cutoff = -1;
    for (int i = 0; i < count; ++i) {
        const char *name = nota_rackdev_chain_device_plugin_param_name(engine, track, rack, 0, slot, i);
        if (strstr(name, "Cutoff") != NULL || strstr(name, "cutoff") != NULL) cutoff = i;
    }
    assert(cutoff >= 0 && nota_rackdev_chain_device_plugin_param_name(engine, track, rack, 0, slot, count)[0] == '\0');
    CALL(nota_rackdev_chain_device_plugin_param_name);
    assert(nota_rackdev_chain_device_plugin_param_set(engine, track, rack, 0, slot, count, 0.1f) == NOTA_ERR_INVALID_ARG);
    assert(nota_rackdev_chain_device_plugin_param_set(engine, track, rack, 0, slot, cutoff, NAN) == NOTA_ERR_INVALID_ARG);
    assert(nota_rackdev_chain_device_plugin_param_set(engine, track, rack, 0, slot, cutoff, 0.01f) == NOTA_OK);
    assert(NEAR(nota_rackdev_chain_device_plugin_param_get(engine, track, rack, 0, slot, cutoff), 0.01f));
    CALL(nota_rackdev_chain_device_plugin_param_set);
    CALL(nota_rackdev_chain_device_plugin_param_get);

    const int state_len = nota_rackdev_chain_device_get_state(engine, track, rack, 0, slot, NULL, 0);
    assert(state_len > 0 && state_len <= 32 * 1024);
    uint8_t *state = malloc((size_t)state_len);
    assert(state && nota_rackdev_chain_device_get_state(engine, track, rack, 0, slot, state, state_len) == state_len);
    assert(nota_rackdev_chain_device_plugin_param_set(engine, track, rack, 0, slot, cutoff, 0.25f) == NOTA_OK);
    assert(nota_rackdev_chain_device_set_state(engine, track, rack, 0, slot, state, state_len) == NOTA_OK);
    assert(NEAR(nota_rackdev_chain_device_plugin_param_get(engine, track, rack, 0, slot, cutoff), 0.01f));
    free(state);

    char path[4096];
    waveform(root, path);
    assert(nota_track_add_audio_clip(engine, track, path, 0.0) == 0);
    const double wet = energy(engine);
    nota_rackdev_set_chain_device_bypassed(engine, track, rack, 0, slot, 1);
    const double dry = energy(engine);
    assert(dry > 10.0 && wet < dry * 0.1);

    const int ir = nota_engine_add_instrument_rack_track(engine);
    assert(ir > 0 && nota_rack_add_chain(engine, ir, 0) == 0);
    assert(nota_rack_add_plugin_chain_device(engine, ir, 0, catalog) == 0);
    assert(nota_engine_plugin_loads_wait(engine, 5000) == 0);
    assert(nota_rackdev_chain_device_plugin_param_count(engine, ir, -1, 0, 0) == count);
    CALL(nota_rack_add_plugin_chain_device);
    nota_engine_destroy(engine);
    return 0;
}
