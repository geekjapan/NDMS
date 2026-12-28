// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#ifdef __APPLE__
#include <dlfcn.h>
#endif
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CALL(name) puts("call " #name)

extern NotaResult ndms_pluginhost_allow_stock_au(NotaEngine *, const char *);

#ifdef __APPLE__
static void close_test_window(void) {
    void *(*get_class)(const char *) = dlsym(RTLD_DEFAULT, "objc_getClass");
    void *(*selector)(const char *) = dlsym(RTLD_DEFAULT, "sel_registerName");
    void *message = dlsym(RTLD_DEFAULT, "objc_msgSend");
    assert(get_class && selector && message);
    void *(*object)(void *, void *) = message;
    unsigned long (*count)(void *, void *) = message;
    void *(*at)(void *, void *, unsigned long) = message;
    signed char (*flag)(void *, void *) = message;
    const char *(*utf8)(void *, void *) = message;
    void (*action)(void *, void *) = message;
    void *app = object(get_class("NSApplication"), selector("sharedApplication"));
    void *windows = object(app, selector("windows"));
    unsigned matching = 0;
    for (unsigned long i = 0; i < count(windows, selector("count")); ++i) {
        void *window = at(windows, selector("objectAtIndex:"), i);
        void *title = object(window, selector("title"));
        const char *name = utf8(title, selector("UTF8String"));
        if (name && strcmp(name, "NDMS Plugin Host Test") == 0) {
            assert(flag(window, selector("isVisible")));
            assert(!flag(window, selector("isKeyWindow")));
            if (getenv("NDMS_ABI_TRANSPARENT_EDITORS")) {
                double (*number)(void *, void *) = message;
                assert(number(window, selector("alphaValue")) == 0.0);
                assert(flag(window, selector("ignoresMouseEvents")));
            }
            action(window, selector("close"));
            assert(!flag(window, selector("isVisible")));
            ++matching;
        }
    }
    assert(matching == 1);
}
#endif

int main(int argc, char **argv) {
    assert(argc == 2);
    char path[4096];
    int size = snprintf(path, sizeof(path), "%s/plugins.xml", argv[1]);
    assert(size > 0 && (size_t)size < sizeof(path));
    FILE *catalog = fopen(path, "w");
    assert(catalog);
    assert(fputs("<KNOWNPLUGINS><PLUGIN name=\"NDMS Stock AULowpass\" format=\"AudioUnit\" "
                 "file=\"AudioUnit:Effects/Apple/AULowpass\" notaId=\"au:aufx:lpas:appl\"/>"
                 "</KNOWNPLUGINS>", catalog) >= 0);
    assert(!fclose(catalog));
    nota_set_data_dir(argv[1]);

    assert(nota_engine_plugin_automation_selftest(NULL) == 0);
    NotaEngine *engine = nota_engine_create();
    assert(engine && nota_engine_plugin_automation_selftest(engine) == 1);
    assert(nota_engine_track_count(engine) == 0);
    CALL(nota_engine_plugin_automation_selftest);

    int32_t claimed[] = { 'a', 0xf700 };
    int32_t keys[2];
    uint8_t down[2];
    nota_editor_keys_set_claimed(claimed, 2);
    nota_editor_keys_push('a', 1);
    nota_editor_keys_set_claimed(NULL, -1);
    nota_editor_keys_push('a', 0);
    assert(nota_editor_keys_drain(keys, down, 2) == 2);
    assert(keys[0] == 'A' && keys[1] == 'A' && down[0] == 1 && down[1] == 0);
    assert(nota_editor_keys_drain(keys, down, 2) == 0);
    CALL(nota_editor_keys_set_claimed);
    CALL(nota_editor_keys_push);
    CALL(nota_editor_keys_drain);

#ifdef __APPLE__
    if (getenv("NDMS_ABI_NO_EDITOR_WINDOWS")) {
        nota_engine_destroy(engine);
        return 0;
    }
    assert(nota_pluginhost_open_test_window() == NOTA_OK);
    assert(nota_pluginhost_open_test_window() == NOTA_OK);
    close_test_window();
    assert(nota_pluginhost_open_test_window() == NOTA_OK);
    close_test_window();
    CALL(nota_pluginhost_open_test_window);

    int stock = nota_pluginhost_index_of_id("au:aufx:lpas:appl");
    assert(stock >= 0 && nota_engine_plugin_editor_sleep_selftest(-1) == 1);
    assert(nota_engine_plugin_editor_sleep_selftest(stock) != 0);
    const char *worker = getenv("NDMS_TEST_HOSTED_WORKER");
    if (worker) {
        assert(ndms_pluginhost_allow_stock_au(engine, worker) == NOTA_OK);
        int result = nota_engine_plugin_editor_sleep_selftest(stock);
        if (result) fprintf(stderr, "stock editor sleep diagnostic returned %d\n", result);
        assert(result == 0);
        CALL(nota_engine_plugin_editor_sleep_selftest);

        const int track = nota_engine_add_audio_track(engine);
        assert(track > 0);
        int slot = nota_track_add_effect_plugin(engine, track, stock);
        assert(slot == 0);
        assert(nota_engine_plugin_loads_wait(engine, 7000) == 0);
        assert(nota_plugin_editor_is_open(engine, track, slot) == 0);
        nota_editor_keys_set_claimed(claimed, 2);
        assert(nota_plugin_open_editor(engine, track, slot) == NOTA_OK);
        assert(nota_plugin_open_editor(engine, track, slot) == NOTA_OK);
        assert(nota_plugin_editor_is_open(engine, track, slot) == 1);
        assert(nota_plugin_sleep_mode(engine, track, slot) == NOTA_PLUGIN_SLEEP_AUTO);
        assert(nota_plugin_close_editor(engine, track, slot) == NOTA_OK);
        assert(nota_plugin_editor_is_open(engine, track, slot) == 0);
        assert(nota_plugin_open_editor(engine, track, slot) == NOTA_OK);
        assert(nota_plugin_editor_is_open(engine, track, slot) == 1);
        assert(nota_plugin_close_editor(engine, track, slot) == NOTA_OK);
        assert(nota_plugin_editor_is_open(engine, track, slot) == 0);
        assert(nota_editor_keys_drain(keys, down, 2) == 0);
        nota_editor_keys_set_claimed(NULL, 0);
        CALL(nota_plugin_open_editor);
        CALL(nota_plugin_close_editor);
        CALL(nota_plugin_editor_is_open);
    } else {
        puts("unsupported nota_engine_plugin_editor_sleep_selftest");
    }
    nota_engine_destroy(engine);
    assert(nota_engine_plugin_editor_sleep_selftest(stock) != 0);
#else
    nota_engine_destroy(engine);
#endif
    return 0;
}
