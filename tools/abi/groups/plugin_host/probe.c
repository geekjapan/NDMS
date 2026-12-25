// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define CALL(name) puts("call " #name)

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

int main(int argc, char **argv) {
    assert(argc == 2);
    const char *root = argv[1];
    fixture(root, "plugin-loading.txt", "Synthetic-Plugin-ID\nSynthetic Plugin\n");
    fixture(root, "plugins-froze-nota.txt", "Synthetic-Instrument-ID\n");
    fixture(root, "plugins.xml",
        "<KNOWNPLUGINS>"
        "<PLUGIN name=\"Synthetic Plugin\" format=\"VST3\" manufacturer=\"Example\" "
        "category=\"Test\" file=\"/synthetic/Probe.vst3\" notaId=\"Synthetic-Plugin-ID\"/>"
        "<PLUGIN name=\"Synthetic Instrument\" format=\"VST3\" isInstrument=\"1\" "
        "file=\"/synthetic/ProbeInstrument.vst3\" notaId=\"Synthetic-Instrument-ID\"/>"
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

    assert(nota_pluginhost_plugin_count() == 2);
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

    assert(nota_pluginhost_format_count() == 3);
    CALL(nota_pluginhost_format_count);
    assert(nota_pluginhost_format_id(0) != NULL && nota_pluginhost_format_id(-1) == NULL);
    CALL(nota_pluginhost_format_id);
    assert(strcmp(nota_pluginhost_format_display_name("AudioUnit"), "Audio Unit") == 0);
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
}
