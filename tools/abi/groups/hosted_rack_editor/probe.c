// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <dlfcn.h>
#include <libproc.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>

#define CALL(function) puts("call " #function)

typedef struct {
    uint64_t token;
    uint8_t digest[32];
} Selection;

static pid_t own_child(void) {
    pid_t children[4];
    int count = proc_listchildpids(getpid(), children, sizeof(children));
    assert(count == 0 || count == 1);
    return count == 0 ? 0 : children[0];
}

static pid_t opened(NotaEngine *engine, const char *label) {
    const struct timespec delay = {0, 5000000};
    for (int attempt = 0; attempt < 24; ++attempt) {
        pid_t before = own_child();
        uint64_t start = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        int changes = nota_engine_plugin_loads_service(engine);
        uint64_t elapsed_ms = (clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - start) / 1000000;
        if (changes != 0) {
            pid_t pid = own_child();
            int subsequent_changes = nota_engine_plugin_loads_service(engine);
            if (changes == 1 && pid > 0 && pid == before && subsequent_changes == 0 && own_child() == pid) return pid;
            fprintf(stderr, "%s: opening changes %d, owned worker before %d after %d, next changes %d, service ms %llu\n",
                label, changes, before, pid, subsequent_changes, (unsigned long long)elapsed_ms);
            abort();
        }
        nanosleep(&delay, NULL);
    }
    fprintf(stderr, "%s: no visible editor notification\n", label);
    abort();
}

static void retired(NotaEngine *engine, pid_t pid, const char *label) {
    int changes = nota_engine_plugin_loads_service(engine);
    pid_t remaining = own_child();
    if (changes == 1 && remaining == 0) {
        assert(nota_engine_plugin_loads_service(engine) == 0);
        return;
    }
    fprintf(stderr, "%s: removing target left worker %d, expected retirement of %d, changes %d\n",
        label, remaining, pid, changes);
    abort();
}

int main(int argc, char **argv) {
    assert(argc == 2);
    const char *worker = getenv("NDMS_TEST_VST3_GUI_WORKER");
    const char *artifact = getenv("NDMS_TEST_VST3_GUI_FIXTURE");
    const char *id = "vst3:4e444d53544553544e4f544556335431";
    assert(worker && worker[0] == '/' && artifact && artifact[0] == '/');

    char path[4096];
    int len = snprintf(path, sizeof(path), "%s/plugins.xml", argv[1]);
    assert(len > 0 && (size_t)len < sizeof(path));
    FILE *catalog = fopen(path, "wb");
    assert(catalog && fprintf(catalog,
        "<KNOWNPLUGINS>"
        "<PLUGIN name=\"AULowpass\" format=\"AudioUnit\" manufacturer=\"Apple\" notaId=\"au:aufx:lpas:appl\"/>"
        "<PLUGIN name=\"NDMS Editor Fixture\" format=\"VST3\" isInstrument=\"1\" file=\"%s\" notaId=\"%s\"/>"
        "</KNOWNPLUGINS>", artifact, id) > 0 && fclose(catalog) == 0);
    assert(nota_set_data_dir(argv[1]) == NOTA_OK);
    NotaEngine *engine = nota_engine_create();
    int effect = nota_pluginhost_index_of_id("au:aufx:lpas:appl");
    int instrument = nota_pluginhost_index_of_id(id);
    assert(engine && effect >= 0 && instrument >= 0);
    typedef NotaResult (*Grant)(NotaEngine *, const char *);
    typedef NotaResult (*Stage)(NotaEngine *, const char *, const char *, const char *, Selection *);
    typedef NotaResult (*Approve)(NotaEngine *, const char *, const Selection *);
    Grant grant = (Grant)dlsym(RTLD_DEFAULT, "ndms_pluginhost_allow_stock_au");
    Stage stage = (Stage)dlsym(RTLD_DEFAULT, "ndms_pluginhost_stage_rack_instrument");
    Approve approve = (Approve)dlsym(RTLD_DEFAULT, "ndms_pluginhost_approve_rack_instrument");
    Selection receipt;
    assert(grant && stage && approve);
    assert(grant(engine, worker) == NOTA_OK && stage(engine, worker, artifact, id, &receipt) == NOTA_OK &&
        approve(engine, id, &receipt) == NOTA_OK);

    int track = nota_engine_add_instrument_rack_track(engine);
    assert(track > 0 && nota_rack_add_chain(engine, track, 0) == 0);
    assert(nota_rack_add_plugin_chain_device(engine, track, 0, effect) == 0);
    assert(own_child() == 0);
    nota_rack_open_chain_device_editor(engine, track, 0, 0);
    pid_t worker_1 = opened(engine, "root effect");
    CALL(nota_rack_open_chain_device_editor);
    assert(nota_rack_remove_chain(engine, track, 0) == 1);
    retired(engine, worker_1, "root effect");

    int audio_track = nota_engine_add_audio_track(engine);
    int audio_rack = nota_track_add_builtin_device(engine, audio_track, 5);
    assert(audio_rack == 0 && nota_rackdev_add_plugin_chain_device(engine, audio_track, audio_rack, 0, effect) == 0);
    assert(own_child() == 0);
    nota_rackdev_open_chain_device_editor(engine, audio_track, audio_rack, 0, 0);
    pid_t worker_2 = opened(engine, "audio rack");
    CALL(nota_rackdev_open_chain_device_editor);
    assert(nota_rackdev_remove_chain_device(engine, audio_track, audio_rack, 0, 0) == 1);
    assert(nota_rackdev_chain_device_count(engine, audio_track, audio_rack, 0) == 0);
    retired(engine, worker_2, "audio rack");

    assert(nota_rack_add_plugin_instrument_chain(engine, track, instrument) == 0);
    assert(own_child() == 0);
    nota_rack_open_chain_instrument_editor(engine, track, 0);
    pid_t worker_3 = opened(engine, "root instrument");
    CALL(nota_rack_open_chain_instrument_editor);
    assert(nota_rack_remove_chain(engine, track, 0) == 1);
    retired(engine, worker_3, "root instrument");

    assert(nota_rack_add_chain(engine, track, 4) == 0);
    assert(nota_rackdev_add_plugin_instrument_chain(engine, track, -100000, instrument) == 0);
    assert(own_child() == 0);
    nota_rackdev_open_chain_instrument_editor(engine, track, -100000, 0);
    pid_t worker_4 = opened(engine, "nested pad");
    CALL(nota_rackdev_open_chain_instrument_editor);
    assert(nota_rackdev_remove_chain(engine, track, -100000, 0) == 1);
    retired(engine, worker_4, "nested pad");
    nota_engine_destroy(engine);
    return 0;
}
