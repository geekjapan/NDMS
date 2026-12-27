// SPDX-License-Identifier: AGPL-3.0-only

#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif

#include <nota/nota_engine.h>
#include <ndms/rack_effect.h>
#include <ndms/rack_instrument.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#include <sys/stat.h>
#include <wchar.h>
#include <windows.h>
#else
#include <X11/Xlib.h>
#include <time.h>
#endif

#define REQUIRE(condition) \
    do { \
        if (!(condition)) { \
            fprintf(stderr, "probe line %d: %s failed\n", __LINE__, #condition); \
            exit(1); \
        } \
    } while (0)

#define EXPECT(call, expected) \
    do { \
        int actual = (call); \
        if (actual != (expected)) { \
            fprintf(stderr, "probe line %d: %s returned %d, expected %d\n", \
                __LINE__, #call, actual, (int)(expected)); \
            exit(1); \
        } \
    } while (0)

#define CALL(name) puts("call " #name)

static const char gain_id[] = "vst3:4e444d53544553544741494e56335431";
static const char note_id[] = "vst3:4e444d53544553544e4f544556335431";

static bool absolute_path(const char *path) {
#ifdef _WIN32
    return ((path[0] >= 'A' && path[0] <= 'Z') || (path[0] >= 'a' && path[0] <= 'z')) &&
        path[1] == ':' && (path[2] == '\\' || path[2] == '/');
#else
    return path[0] == '/';
#endif
}

static void xml_attribute(FILE *file, const char *value) {
    for (; *value; ++value) {
        switch (*value) {
        case '&': REQUIRE(fputs("&amp;", file) >= 0); break;
        case '<': REQUIRE(fputs("&lt;", file) >= 0); break;
        case '"': REQUIRE(fputs("&quot;", file) >= 0); break;
        default: REQUIRE(fputc((unsigned char)*value, file) != EOF); break;
        }
    }
}

static void write_catalog(const char *directory, const char *gain, const char *note) {
    char path[4096];
    int size = snprintf(path, sizeof(path), "%s/plugins.xml", directory);
    REQUIRE(size > 0 && (size_t)size < sizeof(path));
#ifdef _WIN32
    int descriptor = _open(path, _O_WRONLY | _O_CREAT | _O_EXCL | _O_BINARY,
        _S_IREAD | _S_IWRITE);
    REQUIRE(descriptor >= 0);
    FILE *catalog = _fdopen(descriptor, "wb");
#else
    FILE *catalog = fopen(path, "wbx");
#endif
    REQUIRE(catalog);
    REQUIRE(fprintf(catalog, "<KNOWNPLUGINS><PLUGIN name=\"NDMS Gain Fixture\" "
        "format=\"VST3\" notaId=\"%s\" file=\"", gain_id) > 0);
    xml_attribute(catalog, gain);
    REQUIRE(fprintf(catalog, "\"/><PLUGIN name=\"NDMS Note Fixture\" "
        "format=\"VST3\" isInstrument=\"1\" notaId=\"%s\" file=\"", note_id) > 0);
    xml_attribute(catalog, note);
    REQUIRE(fputs("\"/></KNOWNPLUGINS>", catalog) >= 0);
    EXPECT(fclose(catalog), 0);
}

static void pause_polling(void) {
#ifdef _WIN32
    Sleep(5);
#else
    const struct timespec pause = {0, 5000000};
    nanosleep(&pause, NULL);
#endif
}

#ifdef _WIN32
struct TestWindow {
    HWND handle;
    int matches;
};

static BOOL CALLBACK count_test_windows(HWND handle, LPARAM argument) {
    struct TestWindow *test = (struct TestWindow *)argument;
    wchar_t title[64];
    if (GetWindowTextW(handle, title, 64) > 0 && wcscmp(title, L"NDMS Plugin Host Test") == 0) {
        test->handle = handle;
        ++test->matches;
    }
    return TRUE;
}

static HWND diagnostic_window(int expected) {
    struct TestWindow test = {0};
    EnumThreadWindows(GetCurrentThreadId(), count_test_windows, (LPARAM)&test);
    EXPECT(test.matches, expected);
    return test.handle;
}

static void test_diagnostic_window(void) {
    diagnostic_window(0);
    for (int cycle = 0; cycle < 2; ++cycle) {
        EXPECT(nota_pluginhost_open_test_window(), NOTA_OK);
        HWND first = diagnostic_window(1);
        REQUIRE(IsWindowVisible(first));
        EXPECT(nota_pluginhost_open_test_window(), NOTA_OK);
        REQUIRE(diagnostic_window(1) == first);
        SendMessageW(first, WM_CLOSE, 0, 0);
        REQUIRE(!IsWindow(first));
        diagnostic_window(0);
    }
}
#else
static Window named_window(Display *display, const char *name, bool visible) {
    Window root = DefaultRootWindow(display), parent, *children = NULL, result = None;
    unsigned int count;
    int matches = 0;
    // A retiring editor may destroy a child between the tree and title queries.
    XGrabServer(display);
    REQUIRE(XQueryTree(display, root, &root, &parent, &children, &count));
    for (unsigned int index = 0; index < count; ++index) {
        char *title = NULL;
        if (XFetchName(display, children[index], &title) && title) {
            if (strcmp(title, name) == 0) {
                XWindowAttributes attributes;
                if (visible) {
                    REQUIRE(XGetWindowAttributes(display, children[index], &attributes));
                    EXPECT(attributes.map_state, IsViewable);
                }
                result = children[index];
                ++matches;
            }
            XFree(title);
        }
    }
    if (children) XFree(children);
    XUngrabServer(display);
    XFlush(display);
    REQUIRE(matches <= 1);
    return result;
}

static Window diagnostic_window(Display *display) {
    return named_window(display, "NDMS Plugin Host Test", false);
}

static void test_diagnostic_window(void) {
    Display *display = XOpenDisplay(NULL);
    REQUIRE(display);
    REQUIRE(diagnostic_window(display) == None);
    for (int cycle = 0; cycle < 2; ++cycle) {
        EXPECT(nota_pluginhost_open_test_window(), NOTA_OK);
        Window first = diagnostic_window(display);
        REQUIRE(first != None);
        XWindowAttributes attributes;
        REQUIRE(XGetWindowAttributes(display, first, &attributes));
        EXPECT(attributes.map_state, IsViewable);
        EXPECT(nota_pluginhost_open_test_window(), NOTA_OK);
        REQUIRE(diagnostic_window(display) == first);

        XEvent event = {0};
        event.xclient.type = ClientMessage;
        event.xclient.window = first;
        event.xclient.message_type = XInternAtom(display, "WM_PROTOCOLS", False);
        event.xclient.format = 32;
        event.xclient.data.l[0] = (long)XInternAtom(display, "WM_DELETE_WINDOW", False);
        REQUIRE(XSendEvent(display, first, False, NoEventMask, &event));
        XSync(display, False);
        EXPECT(nota_pluginhost_pump(), 1);
        for (int attempt = 0; attempt < 24; ++attempt) {
            if (diagnostic_window(display) == None) break;
            pause_polling();
        }
        REQUIRE(diagnostic_window(display) == None);
    }
    XCloseDisplay(display);
}
#endif

static void check_editor(bool open) {
    for (int attempt = 0; attempt < 50; ++attempt) {
#ifdef _WIN32
        HWND window = FindWindowW(NULL, L"NDMS \u00b7 Plug-in");
        if (open ? window && IsWindowVisible(window) : !window) return;
#else
        Display *display = XOpenDisplay(NULL);
        REQUIRE(display);
        Window window = named_window(display, "NDMS \xc2\xb7 Plug-in", open);
        XCloseDisplay(display);
        if ((window != None) == open) return;
#endif
        pause_polling();
    }
    fprintf(stderr, "expected editor window %s\n", open ? "visible" : "destroyed");
    exit(1);
}

static void opened(NotaEngine *engine, const char *symbol) {
    for (int attempt = 0; attempt < 24; ++attempt) {
        int changes = nota_engine_plugin_loads_service(engine);
        if (changes) {
            EXPECT(changes, 1);
            EXPECT(nota_engine_plugin_loads_service(engine), 0);
            check_editor(true);
            return;
        }
        pause_polling();
    }
    fprintf(stderr, "%s: no visible editor notification\n", symbol);
    exit(1);
}

static void retired(NotaEngine *engine, const char *symbol) {
    check_editor(false);
    EXPECT(nota_engine_plugin_loads_service(engine), 0);
    printf("call %s\n", symbol);
}

static void test_rack_editors(NotaEngine *engine, int effect, int instrument) {
    const int drum_pad = -100000;
    int track = nota_engine_add_instrument_rack_track(engine);
    REQUIRE(track > 0);
    EXPECT(nota_rack_add_chain(engine, track, 0), 0);
    EXPECT(nota_rack_add_plugin_chain_device(engine, track, 0, effect), 0);
    EXPECT(nota_engine_plugin_loads_service(engine), 0);
    nota_rack_open_chain_device_editor(engine, track, 0, 0);
    opened(engine, "nota_rack_open_chain_device_editor");
    EXPECT(nota_rack_remove_chain(engine, track, 0), 1);
    retired(engine, "nota_rack_open_chain_device_editor");

    int audio_track = nota_engine_add_audio_track(engine);
    REQUIRE(audio_track > 0);
    int audio_rack = nota_track_add_builtin_device(engine, audio_track, 5);
    EXPECT(audio_rack, 0);
    EXPECT(nota_rackdev_add_plugin_chain_device(engine, audio_track, audio_rack, 0, effect), 0);
    EXPECT(nota_engine_plugin_loads_service(engine), 0);
    nota_rackdev_open_chain_device_editor(engine, audio_track, audio_rack, 0, 0);
    opened(engine, "nota_rackdev_open_chain_device_editor");
    EXPECT(nota_rackdev_remove_chain_device(engine, audio_track, audio_rack, 0, 0), 1);
    retired(engine, "nota_rackdev_open_chain_device_editor");

    EXPECT(nota_rack_add_plugin_instrument_chain(engine, track, instrument), 0);
    EXPECT(nota_engine_plugin_loads_service(engine), 0);
    nota_rack_open_chain_instrument_editor(engine, track, 0);
    opened(engine, "nota_rack_open_chain_instrument_editor");
    EXPECT(nota_rack_remove_chain(engine, track, 0), 1);
    retired(engine, "nota_rack_open_chain_instrument_editor");

    EXPECT(nota_rack_add_chain(engine, track, 4), 0);
    EXPECT(nota_rackdev_add_plugin_instrument_chain(engine, track, drum_pad, instrument), 0);
    EXPECT(nota_engine_plugin_loads_service(engine), 0);
    nota_rackdev_open_chain_instrument_editor(engine, track, drum_pad, 0);
    opened(engine, "nota_rackdev_open_chain_instrument_editor");
    EXPECT(nota_rackdev_remove_chain(engine, track, drum_pad, 0), 1);
    retired(engine, "nota_rackdev_open_chain_instrument_editor");
}

int main(int argc, char **argv) {
    if (argc != 6 || (strcmp(argv[1], "--isolated-display") != 0 &&
                      strcmp(argv[1], "--headless") != 0) ||
        !absolute_path(argv[2]) || !absolute_path(argv[3]) ||
        !absolute_path(argv[4]) || !absolute_path(argv[5])) {
        fputs("usage: portable_editor_probe --isolated-display|--headless "
            "<scratch-dir> <built-worker> <built-gain.vst3> <built-note.vst3>\n"
            "Supply absolute paths and use only the designated NDMS worker and fixtures.\n",
            stderr);
        return 2;
    }
    bool headless = strcmp(argv[1], "--headless") == 0;
    write_catalog(argv[2], argv[4], argv[5]);
    EXPECT(nota_set_data_dir(argv[2]), NOTA_OK);
    NotaEngine *engine = nota_engine_create();
    REQUIRE(engine);
    int effect = nota_pluginhost_index_of_id(gain_id);
    REQUIRE(effect >= 0);
    EXPECT(nota_engine_plugin_editor_sleep_selftest(-1), 1);
    EXPECT(nota_engine_plugin_editor_sleep_selftest(effect), 19);
    NdmsRackEffectSelection gain;
    EXPECT(ndms_pluginhost_stage_rack_effect(engine, argv[3], argv[4], gain_id, &gain), NOTA_OK);
    EXPECT(ndms_pluginhost_approve_rack_effect(engine, gain_id, &gain), NOTA_OK);
    EXPECT(nota_engine_plugin_editor_sleep_selftest(effect), 0);
    CALL(nota_engine_plugin_editor_sleep_selftest);

    if (headless) {
        puts("not run: diagnostic and rack editor windows (headless mode)");
    } else {
        int instrument = nota_pluginhost_index_of_id(note_id);
        REQUIRE(instrument >= 0);
        NdmsRackInstrumentSelection note;
        EXPECT(ndms_pluginhost_stage_rack_instrument(engine, argv[3], argv[5], note_id, &note), NOTA_OK);
        EXPECT(ndms_pluginhost_approve_rack_instrument(engine, note_id, &note), NOTA_OK);
        test_diagnostic_window();
        CALL(nota_pluginhost_open_test_window);
        test_rack_editors(engine, effect, instrument);
    }
    nota_engine_destroy(engine);
    return 0;
}
