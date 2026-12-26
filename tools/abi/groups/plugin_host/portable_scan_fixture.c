// SPDX-License-Identifier: AGPL-3.0-only

#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif

#include "ndms/plugin_scan.h"
#include "nota/nota_engine.h"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#ifndef _WIN32
#include <unistd.h>
#endif

static void aliased_directory(char *alias, size_t size, const char *data, const char *source) {
#ifdef _WIN32
    (void)data;
    const char *prefix = "\\\\?\\";
    int length = strncmp(source, prefix, 4) == 0
        ? snprintf(alias, size, "%s", source + 4)
        : snprintf(alias, size, "%s%s", prefix, source);
    assert(length > 0 && (size_t)length < size);
    for (int i = 0; i < length; ++i)
        if (alias[i] == '/')
            alias[i] = '\\';
#else
    int length = snprintf(alias, size, "%s/scan-alias", data);
    assert(length > 0 && (size_t)length < size);
    assert(symlink(source, alias) == 0);
#endif
}

static void copy_file(const char *source, const char *target) {
    FILE *input = fopen(source, "rb");
    FILE *output = fopen(target, "wb");
    assert(input && output);
    unsigned char buffer[4096];
    size_t length;
    while ((length = fread(buffer, 1, sizeof(buffer), input)) != 0)
        assert(fwrite(buffer, 1, length, output) == length);
    assert(feof(input));
    assert(fclose(input) == 0 && fclose(output) == 0);
}

static void progress(int expected_done, int expected_total) {
    int32_t done = -1, total = -1;
    assert(nota_pluginhost_scan_progress(&done, &total) == 0);
    assert(done == expected_done && total == expected_total);
    assert(nota_pluginhost_scan_progress(NULL, NULL) == 0);
    assert(nota_pluginhost_scan_current()[0] == '\0');
}

static void find_format(const char *id, const char *format) {
    NotaPluginCatalogEntry entry = {0};
    int32_t index = nota_pluginhost_index_of_id(id);
    assert(index >= 0 && nota_pluginhost_plugin_entry(index, &entry) == NOTA_OK);
    assert(strcmp(entry.identifier, id) == 0 && strcmp(entry.format, format) == 0);
    assert(entry.name[0] != '\0');
}

/* Arguments are an empty private data directory, the scanner, the self-built
   VST3 and its parent directory, and the self-built VST2. */
int main(int argc, char **argv) {
    assert(argc == 6);
    assert(nota_set_data_dir(argv[1]) == NOTA_OK);
    assert(nota_pluginhost_plugin_count() == 0);
    progress(0, 0);
    assert(nota_pluginhost_scan(NULL) < 0 && nota_pluginhost_scan(argv[2]) < 0);
    assert(nota_pluginhost_scan_ex(argv[2], argv[4], 0) < 0);
    assert(nota_pluginhost_plugin_count() == 0);

    char vst2[4096];
    const char *extension = strrchr(argv[5], '.');
    assert(extension);
    int length = snprintf(vst2, sizeof(vst2), "%s/scan-approved%s", argv[1], extension);
    assert(length > 0 && (size_t)length < sizeof(vst2));
    copy_file(argv[5], vst2);

    char other[4096];
    length = snprintf(other, sizeof(other), "%s/other", argv[1]);
    assert(length > 0 && (size_t)length < sizeof(other));

    NdmsScanSelection v3 = {0}, v2 = {0};
    assert(ndms_pluginhost_stage_scan_binary(argv[2], argv[3], "AudioUnit", &v3)
           == NOTA_ERR_INVALID_ARG);
    assert(ndms_pluginhost_stage_scan_binary(argv[2], argv[3], "VST3", &v3) == NOTA_OK);
    assert(nota_set_data_dir(other) == NOTA_OK);
    assert(nota_set_data_dir(argv[1]) == NOTA_OK);
    assert(ndms_pluginhost_approve_scan_binary(&v3) == NOTA_ERR_INVALID_ARG);
    assert(ndms_pluginhost_stage_scan_binary(argv[2], argv[3], "VST3", &v3) == NOTA_OK);
    assert(nota_pluginhost_scan(argv[2]) < 0 && nota_pluginhost_plugin_count() == 0);
    NdmsScanSelection changed = v3;
    changed.digest[0] ^= 1;
    assert(ndms_pluginhost_approve_scan_binary(&changed) == NOTA_ERR_INVALID_ARG);
    assert(ndms_pluginhost_approve_scan_binary(&v3) == NOTA_OK);
    assert(ndms_pluginhost_approve_scan_binary(&v3) == NOTA_ERR_INVALID_ARG);
    assert(ndms_pluginhost_stage_scan_binary(argv[2], vst2, "VST2", &v2) == NOTA_OK);
    assert(ndms_pluginhost_approve_scan_binary(&v2) == NOTA_OK);

    assert(nota_pluginhost_scan_ex("ndms-plugin-scan", argv[4], 0) < 0);
    assert(nota_pluginhost_scan_ex(argv[2], "relative", 0) < 0);
    char alias[4096];
    aliased_directory(alias, sizeof(alias), argv[1], argv[4]);
    assert(nota_pluginhost_scan_ex(argv[2], alias, 0) == 1);
    const char *vst3_id = nota_pluginhost_plugin_id(0);
    char first_id[128];
    assert(vst3_id && strlen(vst3_id) < sizeof(first_id));
    strcpy(first_id, vst3_id);
    find_format(first_id, "VST3");
    progress(1, 1);

    assert(nota_pluginhost_scan(argv[2]) == 2);
    const char *vst2_id = nota_pluginhost_plugin_id(1);
    char second_id[128];
    assert(vst2_id && strlen(vst2_id) < sizeof(second_id));
    strcpy(second_id, vst2_id);
    find_format(second_id, "VST2");
    progress(2, 2);
    assert(nota_pluginhost_scan_ex(argv[2], argv[4], 0) == 2);
    progress(1, 1);
    assert(strcmp(nota_pluginhost_plugin_id(0), first_id) == 0);
    assert(strcmp(nota_pluginhost_plugin_id(1), second_id) == 0);

    FILE *changed_source = fopen(vst2, "ab");
    assert(changed_source && fputc(0, changed_source) == 0 && fclose(changed_source) == 0);
    assert(nota_pluginhost_scan(argv[2]) == 2 && nota_pluginhost_scan_failed_count() == 1);
    progress(2, 2);
    assert(nota_pluginhost_scan(argv[2]) == 2 && nota_pluginhost_scan_failed_count() == 1);
    progress(1, 1);
    assert(nota_pluginhost_scan_ex(argv[2], NULL, NOTA_SCAN_RETRY_FAILED) == 2);
    assert(nota_pluginhost_scan_failed_count() == 1);
    progress(2, 2);

    assert(nota_set_data_dir(other) == NOTA_OK);
    assert(nota_set_data_dir(argv[1]) == NOTA_OK);
    assert(nota_pluginhost_scan(argv[2]) < 0);
    assert(ndms_pluginhost_stage_scan_binary(argv[2], argv[3], "VST3", &v3) == NOTA_OK);
    assert(ndms_pluginhost_approve_scan_binary(&v3) == NOTA_OK);
    assert(ndms_pluginhost_revoke_scan_binaries() == NOTA_OK);
    assert(nota_pluginhost_scan(argv[2]) < 0);
    assert(nota_set_data_dir(other) == NOTA_OK);
    assert(nota_pluginhost_plugin_count() == 0);
    assert(nota_set_data_dir(argv[1]) == NOTA_OK);
    assert(nota_pluginhost_plugin_count() == 2 && nota_pluginhost_scan_failed_count() == 1);
    find_format(first_id, "VST3");
    find_format(second_id, "VST2");
    puts("approved VST3 and VST2 C scan, directory alias, catalog switches, and revocation");
}
