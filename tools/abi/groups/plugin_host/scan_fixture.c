// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>

static const char reply[] =
    "{\"result\":\"catalog\",\"data\":[{\"id\":\"au:aufx:lpas:appl\","
    "\"name\":\"Synthetic LP\",\"version\":1}]}";

static void worker(const char *path, int succeeds) {
    FILE *script = fopen(path, "w");
    assert(script);
    if (succeeds) {
        const unsigned length = sizeof(reply) - 1;
        assert(fprintf(script,
            "#!/bin/sh\n[ \"$1\" = --worker-v3 ] || exit 7\n"
            "/bin/dd bs=1 count=21 of=/dev/null 2>/dev/null || exit 8\n"
            "printf 'NDP3\\%03o\\%03o\\%03o\\%03o'\n"
            "printf '%%s' '%s'\n",
            length & 255, (length >> 8) & 255, (length >> 16) & 255, length >> 24, reply) > 0);
    } else {
        assert(fputs("#!/bin/sh\nexit 42\n", script) >= 0);
    }
    assert(fclose(script) == 0 && chmod(path, 0700) == 0);
}

/* Run against the Rust library. The synthetic worker never loads a plugin. */
int main(int argc, char **argv) {
    assert(argc == 2);
    char path[4096];
    const int length = snprintf(path, sizeof(path), "%s/ndms-plugin-scan", argv[1]);
    assert(length > 0 && (size_t)length < sizeof(path));
    assert(nota_set_data_dir(argv[1]) == NOTA_OK);
    worker(path, 1);
    assert(nota_pluginhost_scan(path) == 1);
    int done = -1, total = -1;
    assert(nota_pluginhost_scan_progress(&done, &total) == 0 && done == 1 && total == 1);
    assert(nota_pluginhost_plugin_count() == 1);
    assert(strcmp(nota_pluginhost_plugin_id(0), "au:aufx:lpas:appl") == 0);
    assert(strcmp(nota_pluginhost_plugin_desc(0), "Synthetic LP | AudioUnit | fx | Apple") == 0);
    worker(path, 0);
    assert(nota_pluginhost_scan_ex(path, NULL, NOTA_SCAN_RETRY_FAILED) < 0);
    assert(nota_pluginhost_scan_failed_count() == 1);
    assert(nota_pluginhost_scan(path) == 1);
    worker(path, 1);
    assert(nota_pluginhost_scan_ex(path, NULL, NOTA_SCAN_RETRY_FAILED) == 1);
    assert(nota_pluginhost_scan_failed_count() == 0);
    assert(nota_pluginhost_scan_ex(path, argv[1], 0) < 0);
    puts("synthetic approved-worker scan and retry");
}
