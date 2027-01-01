// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include "../../probe_paths.h"
#if defined(__linux__) || defined(_WIN32)
#include <ndms/track_plugin.h>
#ifdef _WIN32
#include <direct.h>
#else
#include <sys/stat.h>
#endif
#endif

#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CALL(name) puts("call " #name)

extern NotaResult ndms_pluginhost_allow_stock_au(NotaEngine *engine, const char *trusted_worker);

static void fixture(const char *root, const char *name, const char *bytes) {
    char path[4096];
    const int length = snprintf(path, sizeof(path), "%s/%s", root, name);
    assert(length > 0 && (size_t)length < sizeof(path));
    FILE *file = fopen(path, "w");
    assert(file && fputs(bytes, file) >= 0 && fclose(file) == 0);
}

static int catalog_path(const char *format, const char *path) {
    for (int i = 0; i < nota_pluginhost_scan_path_count_for(format); i++) {
        const char *candidate = nota_pluginhost_scan_path_for(format, i);
        if (candidate && strcmp(candidate, path) == 0) return i;
    }
    return -1;
}

static int param_by_id(NotaEngine *engine, int track, int slot, const char *id) {
    const int count = nota_plugin_param_count(engine, track, slot);
    for (int parameter = 0; parameter < count; ++parameter)
        if (strcmp(nota_plugin_param_id(engine, track, slot, parameter), id) == 0)
            return parameter;
    return -1;
}

static void test_controls(NotaEngine *engine, int builtin) {
    assert(strcmp(nota_plugin_param_name(engine, builtin, -1, 0), "Wave") == 0);
    assert(nota_plugin_param_name(engine, builtin, -1, -1)[0] == '\0');
    CALL(nota_plugin_param_name);
    assert(nota_track_set_builtin_instrument(engine, builtin, 12) == NOTA_OK);
    CALL(nota_track_set_builtin_instrument);
    int bank = param_by_id(engine, builtin, -1, "bank");
    assert(bank >= 0 && nota_plugin_param_steps(engine, builtin, -1, bank) == 4);
    assert(nota_plugin_param_steps(engine, builtin, -1, -1) == 0);
    CALL(nota_plugin_param_steps);
    assert(strcmp(nota_plugin_param_text(engine, builtin, -1, bank), "A") == 0);
    assert(nota_plugin_param_set(engine, builtin, -1, bank, 0.67f) == NOTA_OK);
    assert(strcmp(nota_plugin_param_text(engine, builtin, -1, bank), "C") == 0);
    assert(nota_plugin_param_text(engine, builtin, -1, -1)[0] == '\0');
    CALL(nota_plugin_param_text);
    assert(strcmp(nota_plugin_param_step_text(engine, builtin, -1, bank, 3), "D") == 0);
    assert(nota_plugin_param_step_text(engine, builtin, -1, bank, 4)[0] == '\0');
    CALL(nota_plugin_param_step_text);
    assert(nota_plugin_last_touched_param(engine, builtin, -1) == -1);
    assert(nota_plugin_last_touched_param(NULL, builtin, -1) == -1);
    CALL(nota_plugin_last_touched_param);
    assert(nota_plugin_set_sleep_mode(engine, builtin, -1, NOTA_PLUGIN_SLEEP_NEVER) == NOTA_OK);
    assert(nota_plugin_set_sleep_mode(engine, builtin, -1, 77) == NOTA_ERR_INVALID_ARG);
    assert(nota_plugin_set_sleep_mode(engine, builtin, -2, 0) == NOTA_ERR_INVALID_ARG);
    CALL(nota_plugin_set_sleep_mode);
    assert(nota_plugin_sleep_mode(engine, builtin, -1) == NOTA_PLUGIN_SLEEP_NEVER);
    assert(nota_plugin_sleep_mode(engine, builtin, 900) == NOTA_PLUGIN_SLEEP_AUTO);
    CALL(nota_plugin_sleep_mode);
    assert(nota_plugin_set_sleep_mode(engine, builtin, -1, NOTA_PLUGIN_SLEEP_AUTO) == NOTA_OK);

    assert(nota_track_set_builtin_instrument(engine, builtin, 18) == NOTA_OK);
    assert(strcmp(nota_plugin_param_name(engine, builtin, -1, 165), "Lower A · Osc1 Wave") == 0);
    assert(strcmp(nota_plugin_param_text(engine, builtin, -1, 165), "50%") == 0);
    int route = param_by_id(engine, builtin, -1, "lo.m1.src");
    assert(route >= 0 && strcmp(nota_plugin_param_text(engine, builtin, -1, route), "Pressure") == 0);
    assert(nota_plugin_param_steps(engine, builtin, -1, route) == 0);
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

static double render(NotaEngine *engine, float frames[2048]) {
    nota_transport_seek(engine, 0.0);
    assert(nota_transport_play(engine) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, frames, 1024, 48000) == NOTA_OK);
    double sum = 0.0;
    for (int i = 512; i < 2048; ++i) sum += fabs(frames[i]);
    return sum;
}

static void test_hosted(const char *root, const char *worker) {
#if defined(__linux__) || defined(_WIN32)
    const char *artifact = getenv("NDMS_ABI_EFFECT_FIXTURE");
    const char *id = "vst3:4e444d53544553544741494e56335431";
    char hosted[4096], path[4096];
    int length = snprintf(hosted, sizeof(hosted), "%s/hosted", root);
    assert(length > 0 && (size_t)length < sizeof(hosted));
#ifdef _WIN32
    assert(_mkdir(hosted) == 0);
#else
    assert(mkdir(hosted, 0700) == 0);
#endif
    length = snprintf(path, sizeof(path), "%s/plugins.xml", hosted);
    assert(length > 0 && (size_t)length < sizeof(path));
    FILE *catalog = fopen(path, "wx");
    assert(probe_path_is_absolute(worker) && probe_path_is_absolute(artifact) && catalog);
    assert(fprintf(catalog, "<KNOWNPLUGINS><PLUGIN name=\"NDMS Gain\" format=\"VST3\" "
        "file=\"%s\" notaId=\"%s\"/></KNOWNPLUGINS>", artifact, id) > 0);
    assert(fclose(catalog) == 0);
    assert(nota_set_data_dir(hosted) == NOTA_OK);
    const float attenuation = 0.0625f;
#else
    const char *id = "au:aufx:lpas:appl";
    const float attenuation = 0.01f;
#endif
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    const int index = nota_pluginhost_index_of_id(id);
    int track = nota_engine_add_audio_track(engine);
    assert(track > 0 && index >= 0);
    assert(nota_track_add_effect_plugin(engine, track, index) < 0);
#if defined(__linux__) || defined(_WIN32)
    NdmsTrackEffectSelection selection;
    assert(ndms_pluginhost_stage_track_effect(engine, "relative-worker", artifact, id, &selection) == NOTA_ERR_INVALID_ARG);
    assert(ndms_pluginhost_stage_track_effect(engine, worker, artifact, id, &selection) == NOTA_OK);
    assert(selection.token > 0 && nota_track_add_effect_plugin(engine, track, index) < 0);
    assert(ndms_pluginhost_approve_track_effect(engine, id, &selection) == NOTA_OK);
#else
    assert(ndms_pluginhost_allow_stock_au(engine, "relative-worker") == NOTA_ERR_INVALID_ARG);
    assert(ndms_pluginhost_allow_stock_au(engine, worker) == NOTA_OK);
#endif

    char wave[4096];
    waveform(root, wave);
    assert(nota_track_add_audio_clip(engine, track, wave, 0.0) == 0);
    const int slot = nota_track_add_effect_plugin(engine, track, index);
    assert(slot == 0 && nota_device_plugin_load_state(engine, track, slot) == 2);
    assert(nota_device_plugin_load_action(engine, track, slot, 9) == NOTA_ERR_INVALID_ARG);
    assert(nota_device_plugin_load_action(engine, track, slot, 2) == NOTA_OK);
    assert(nota_device_plugin_load_state(engine, track, slot) == 4);
    assert(nota_device_plugin_load_reason_code(engine, track, slot) == 3);
    assert(nota_device_plugin_load_action(engine, track, slot, 3) == NOTA_OK);
    CALL(nota_device_plugin_load_action);
    assert(nota_engine_plugin_loads_wait(engine, 5000) == 0);
    CALL(nota_engine_plugin_loads_wait);
    assert(nota_engine_plugin_loads_service(engine) == 0);
    CALL(nota_engine_plugin_loads_service);
    assert(nota_device_plugin_load_state(engine, track, slot) == 0);
#if defined(__linux__) || defined(_WIN32)
    assert(nota_plugin_param_count(engine, track, slot) == 1);
    assert(strcmp(nota_plugin_param_name(engine, track, slot, 0), "Linear gain") == 0);
    assert(strcmp(nota_plugin_param_text(engine, track, slot, 0), "50 %") == 0);
#else
    assert(nota_plugin_param_count(engine, track, slot) == 2);
    assert(strstr(nota_plugin_param_name(engine, track, slot, 0), "Cutoff"));
    assert(nota_plugin_param_text(engine, track, slot, 0)[0] != '\0');
#endif
    assert(nota_plugin_param_steps(engine, track, slot, 0) == 0);
    assert(nota_plugin_param_set(engine, track, slot, 0, attenuation) == NOTA_OK);
    assert(fabsf(nota_plugin_param_get(engine, track, slot, 0) - attenuation) < 0.001f);
    const int state_len = nota_plugin_get_state(engine, track, slot, NULL, 0);
    assert(state_len > 0 && state_len <= 32 * 1024);
    unsigned char *state = malloc((size_t)state_len);
    assert(state && nota_plugin_get_state(engine, track, slot, state, state_len) == state_len);
    assert(nota_plugin_param_set(engine, track, slot, 0, 0.25f) == NOTA_OK);
    assert(nota_plugin_set_state(engine, track, slot, state, state_len) == NOTA_OK);
    assert(fabsf(nota_plugin_param_get(engine, track, slot, 0) - attenuation) < 0.001f);
    free(state);
    assert(nota_plugin_last_touched_param(engine, track, slot) == -1);
    assert(nota_plugin_editor_is_open(engine, track, slot) == 0);
    CALL(nota_plugin_editor_is_open);
    assert(nota_plugin_close_editor(engine, track, slot) == NOTA_OK);
    CALL(nota_plugin_close_editor);
    assert(nota_plugin_open_editor(engine, track, slot + 100) == NOTA_ERR_INVALID_ARG);
    CALL(nota_plugin_open_editor);

    float wet_pcm[2048] = {0}, dry_pcm[2048] = {0};
    const double wet = render(engine, wet_pcm);
    assert(nota_track_set_device_bypassed(engine, track, slot, 1) == NOTA_OK);
    const double dry = render(engine, dry_pcm);
    assert(dry > 10.0 && wet < dry * 0.1);
#if defined(__linux__) || defined(_WIN32)
    for (int i = 512; i < 2048; ++i)
        assert(wet_pcm[i] == dry_pcm[i] * attenuation);
    fprintf(stderr, "VST3 Gain rendered wet %.9g dry %.9g\n", wet, dry);
#else
    fprintf(stderr, "stock AU rendered wet %.9g dry %.9g\n", wet, dry);
#endif
    nota_engine_reset(engine);
    track = nota_engine_add_audio_track(engine);
    assert(nota_track_add_effect_plugin(engine, track, index) < 0);
    CALL(nota_engine_reset);
    nota_engine_destroy(engine);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    const char *root = argv[1];
#if defined(__linux__) || defined(_WIN32)
    const char *worker = getenv("NDMS_TEST_HOSTED_WORKER");
#else
    const char *worker = getenv("NDMS_P29_STOCK_HOST");
#endif
    fixture(root, "plugin-loading.txt", "Synthetic-Plugin-ID\nSynthetic Plugin\n");
    fixture(root, "plugins-froze-nota.txt", "Synthetic-Instrument-ID\n");
    fixture(root, "plugins.xml",
        "<KNOWNPLUGINS>"
        "<PLUGIN name=\"Synthetic Plugin\" format=\"VST3\" manufacturer=\"Example\" "
        "category=\"Test\" file=\"/synthetic/Probe.vst3\" notaId=\"Synthetic-Plugin-ID\"/>"
        "<PLUGIN name=\"Synthetic Instrument\" format=\"VST3\" isInstrument=\"1\" "
        "file=\"/synthetic/ProbeInstrument.vst3\" notaId=\"Synthetic-Instrument-ID\"/>"
        "<PLUGIN name=\"AULowpass\" format=\"AudioUnit\" manufacturer=\"Apple\" "
        "category=\"Effect\" notaId=\"au:aufx:lpas:appl\"/>"
        "</KNOWNPLUGINS>");
    assert(nota_set_data_dir(root) == NOTA_OK);
    CALL(nota_set_data_dir);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    CALL(nota_engine_create);
    nota_pluginhost_autoload_scope(1);
    nota_pluginhost_autoload_scope(1);
    nota_pluginhost_autoload_scope(0);

    const char *notice = nota_pluginhost_frozen_notice();
    assert(notice && strcmp(notice, "Synthetic Plugin") == 0);
    notice = nota_pluginhost_frozen_notice();
    assert(notice && notice[0] == '\0');
    CALL(nota_pluginhost_frozen_notice);

    assert(nota_pluginhost_plugin_count() == 3);
    CALL(nota_pluginhost_plugin_count);
    const int effect = nota_pluginhost_index_of_id("Synthetic-Plugin-ID");
    const int synth = nota_pluginhost_index_of_id("Synthetic-Instrument-ID");
    assert(effect == 0 && synth == 1 && nota_pluginhost_index_of_id("missing") == -1);
    CALL(nota_pluginhost_index_of_id);
    assert(strcmp(nota_pluginhost_plugin_id(effect), "Synthetic-Plugin-ID") == 0);
    assert(nota_pluginhost_plugin_id(-1) == NULL);
    CALL(nota_pluginhost_plugin_id);
    assert(strstr(nota_pluginhost_plugin_desc(effect), "Synthetic Plugin | VST3 | fx | Example"));
    CALL(nota_pluginhost_plugin_desc);

    NotaPluginCatalogEntry entry;
    assert(nota_pluginhost_plugin_entry(effect, &entry) == NOTA_OK);
    assert(strcmp(entry.identifier, "Synthetic-Plugin-ID") == 0);
    assert(strcmp(entry.name, "Synthetic Plugin") == 0);
    assert(strcmp(entry.vendor, "Example") == 0);
    assert(strcmp(entry.format, "VST3") == 0);
    assert(strcmp(entry.category, "Test") == 0 && entry.is_instrument == 0);
    assert(nota_pluginhost_plugin_entry(-1, &entry) == NOTA_ERR_INVALID_ARG);
    assert(entry.identifier == NULL && entry.is_instrument == 0);
    CALL(nota_pluginhost_plugin_entry);
    printf("layout NotaPluginCatalogEntry %zu %zu identifier=%zu name=%zu format=%zu vendor=%zu category=%zu is_instrument=%zu\n",
        sizeof(entry), _Alignof(NotaPluginCatalogEntry), offsetof(NotaPluginCatalogEntry, identifier),
        offsetof(NotaPluginCatalogEntry, name), offsetof(NotaPluginCatalogEntry, format),
        offsetof(NotaPluginCatalogEntry, vendor), offsetof(NotaPluginCatalogEntry, category),
        offsetof(NotaPluginCatalogEntry, is_instrument));

    const int track = nota_engine_add_plugin_instrument_track(engine, synth);
    assert(track > 0);
    CALL(nota_engine_add_plugin_instrument_track);
    assert(strcmp(nota_track_instrument_plugin_id(engine, track), "Synthetic-Instrument-ID") == 0);
    CALL(nota_track_instrument_plugin_id);
    assert(nota_track_set_instrument_plugin(engine, track, synth) == NOTA_OK);
    CALL(nota_track_set_instrument_plugin);
    const int slot = nota_track_add_effect_plugin(engine, track, effect);
    assert(slot == 0);
    CALL(nota_track_add_effect_plugin);
    assert(strcmp(nota_track_device_plugin_id(engine, track, slot), "Synthetic-Plugin-ID") == 0);
    CALL(nota_track_device_plugin_id);
    assert(nota_device_plugin_load_state(engine, track, slot) == 4);
    CALL(nota_device_plugin_load_state);
    assert(nota_device_plugin_load_reason_code(engine, track, slot) == 5);
    CALL(nota_device_plugin_load_reason_code);
    assert(nota_device_plugin_load_reason_arg(engine, track, slot) != NULL);
    CALL(nota_device_plugin_load_reason_arg);

    nota_pluginhost_autoload_scope(0);
    nota_pluginhost_autoload_scope(0);
    CALL(nota_pluginhost_autoload_scope);

    uint8_t installed[] = {0x91, 0x02, 0xff};
    uint8_t captured[3] = {0};
    assert(nota_plugin_set_state(engine, track, slot, installed, 3) == NOTA_OK);
    CALL(nota_plugin_set_state);
    assert(nota_plugin_get_state(engine, track, slot, NULL, 0) == 3);
    assert(nota_plugin_get_state(engine, track, slot, captured, 2) == 3);
    assert(captured[0] == 0 && captured[1] == 0 && captured[2] == 0);
    CALL(nota_plugin_get_state);
    assert(nota_plugin_get_state_without_previews(engine, track, slot, captured, 3) == 3);
    assert(memcmp(installed, captured, 3) == 0);
    CALL(nota_plugin_get_state_without_previews);
    assert(nota_plugin_preview_set(engine, track, slot, installed, 3) == NOTA_OK);
    assert(nota_plugin_preview_set(engine, track, slot, installed, -1) == NOTA_ERR_INVALID_ARG);
    CALL(nota_plugin_preview_set);
    assert(nota_plugin_preview_serial(engine, track, slot) != 0);
    CALL(nota_plugin_preview_serial);
    assert(nota_plugin_preview_get(engine, track, slot, captured, 3) == 3);
    assert(memcmp(installed, captured, 3) == 0);
    CALL(nota_plugin_preview_get);

    const int builtin = nota_engine_add_instrument_track(engine);
    assert(builtin > 0);
    CALL(nota_engine_add_instrument_track);
    assert(nota_plugin_param_count(engine, builtin, -1) > 1);
    CALL(nota_plugin_param_count);
    assert(strcmp(nota_plugin_param_id(engine, builtin, -1, 0), "wave") == 0);
    CALL(nota_plugin_param_id);
    assert(nota_plugin_param_index_from_v1(engine, builtin, -1, 2) == 2);
    CALL(nota_plugin_param_index_from_v1);
    assert(nota_plugin_param_default(engine, builtin, -1, 0) == 0.0f);
    CALL(nota_plugin_param_default);
    assert(nota_plugin_param_set(engine, builtin, -1, 0, 0.5f) == NOTA_OK);
    CALL(nota_plugin_param_set);
    assert(nota_plugin_param_get(engine, builtin, -1, 0) == 0.5f);
    CALL(nota_plugin_param_get);
    test_controls(engine, builtin);

    const char *formats[] = {
        "VST3",
#ifdef __APPLE__
        "AudioUnit",
#endif
        "VST2"
    };
    int format_count = (int)(sizeof formats / sizeof formats[0]);
    assert(nota_pluginhost_format_count() == format_count);
    CALL(nota_pluginhost_format_count);
    for (int i = 0; i < format_count; i++) {
        const char *id = nota_pluginhost_format_id(i);
        assert(id && strcmp(id, formats[i]) == 0);
    }
    assert(!nota_pluginhost_format_id(-1) && !nota_pluginhost_format_id(format_count));
    CALL(nota_pluginhost_format_id);
#ifdef __APPLE__
    assert(strcmp(nota_pluginhost_format_display_name("AudioUnit"), "Audio Unit") == 0);
#else
    assert(!nota_pluginhost_format_display_name("AudioUnit"));
#endif
    assert(strcmp(nota_pluginhost_format_display_name("VST3"), "VST3") == 0);
    assert(strcmp(nota_pluginhost_format_display_name("VST2"), "VST2") == 0);
    assert(!nota_pluginhost_format_display_name(NULL));
    CALL(nota_pluginhost_format_display_name);
    assert(nota_pluginhost_format_is_file_based("VST3") == 1);
    assert(nota_pluginhost_format_is_file_based("AudioUnit") == 0);
    CALL(nota_pluginhost_format_is_file_based);
    assert(nota_pluginhost_default_scan_path_count("VST3") > 0);
    CALL(nota_pluginhost_default_scan_path_count);
    assert(nota_pluginhost_default_scan_path("VST3", 0) != NULL);
    CALL(nota_pluginhost_default_scan_path);
    assert(nota_pluginhost_add_scan_path_for("VST2", root) == NOTA_OK);
    CALL(nota_pluginhost_add_scan_path_for);
    int index = catalog_path("VST2", root);
    assert(index >= 0);
    CALL(nota_pluginhost_scan_path_count_for);
    CALL(nota_pluginhost_scan_path_for);
    assert(nota_pluginhost_remove_scan_path_for("VST2", index) == NOTA_OK);
    CALL(nota_pluginhost_remove_scan_path_for);
    assert(nota_pluginhost_is_scan_path_removed_for("VST2", root) == 1);
    CALL(nota_pluginhost_is_scan_path_removed_for);
    assert(nota_pluginhost_add_scan_path(root) == NOTA_OK);
    CALL(nota_pluginhost_add_scan_path);
    index = -1;
    for (int i = 0; i < nota_pluginhost_scan_path_count(); i++) {
        const char *path = nota_pluginhost_scan_path(i);
        if (path && strcmp(path, root) == 0) index = i;
    }
    assert(index >= 0);
    CALL(nota_pluginhost_scan_path_count);
    CALL(nota_pluginhost_scan_path);
    assert(nota_pluginhost_remove_scan_path(index) == NOTA_OK);
    CALL(nota_pluginhost_remove_scan_path);
    assert(nota_pluginhost_is_scan_path_removed(root) == 1);
    CALL(nota_pluginhost_is_scan_path_removed);
    char standard[4096];
    assert(snprintf(standard, sizeof(standard), "%s", nota_pluginhost_default_scan_path("VST3", 0)) > 0);
    assert(nota_pluginhost_remove_scan_path(catalog_path("VST3",standard)) == NOTA_OK);
    assert(nota_pluginhost_restore_default_scan_paths("VST3") == 1);
    assert(catalog_path("VST3",standard) >= 0 && nota_pluginhost_is_scan_path_removed(standard) == 0);
    CALL(nota_pluginhost_restore_default_scan_paths);
    assert(nota_pluginhost_scan(NULL) < 0);
    CALL(nota_pluginhost_scan);
    assert(nota_pluginhost_scan_ex(NULL, root, 0) < 0);
    CALL(nota_pluginhost_scan_ex);
    int done = -1, total = -1;
    assert(nota_pluginhost_scan_progress(&done, &total) == 0 && done == 0 && total == 0);
    CALL(nota_pluginhost_scan_progress);
    assert(nota_pluginhost_scan_current()[0] == '\0');
    CALL(nota_pluginhost_scan_current);
    assert(nota_pluginhost_scan_failed_count() == 0);
    CALL(nota_pluginhost_scan_failed_count);
    assert(nota_pluginhost_pump() == 0);
    CALL(nota_pluginhost_pump);

    nota_editor_keys_push('a', 1);
    nota_editor_keys_push('a', 0);
    int32_t keys[2];
    uint8_t press[2];
    assert(nota_editor_keys_drain(keys, press, 2) == 2);
    assert(keys[0] == 'A' && keys[1] == 'A' && press[0] == 1 && press[1] == 0);
    assert(nota_editor_keys_drain(keys, press, 2) == 0);
    CALL(nota_editor_keys_push);
    CALL(nota_editor_keys_drain);
    nota_engine_destroy(engine);
    CALL(nota_engine_destroy);
    if (worker && *worker) test_hosted(root, worker);
}
