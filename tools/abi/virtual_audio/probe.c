// SPDX-License-Identifier: AGPL-3.0-only
#define _POSIX_C_SOURCE 200809L
#include "nota/nota_engine.h"

#include <ctype.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
typedef HMODULE Library;
typedef FARPROC Symbol;
#define symbol GetProcAddress
#define close_library FreeLibrary
#else
#include <dlfcn.h>
#include <time.h>
typedef void *Library;
typedef void *Symbol;
#define symbol dlsym
#define close_library dlclose
#endif

enum { rate = 48000, window_frames = rate / 10, max_frames = 8 * rate, uid_cap = 1024 };
static const double bpm = 120.0;
static const float tones[] = {730.0f, 1130.0f};
static const double tau = 6.28318530717958647692;

#define EXPORTS(X) \
    X(nota_audio_refresh_devices) \
    X(nota_audio_input_device_count) \
    X(nota_audio_input_device_name) \
    X(nota_audio_input_device_uid) \
    X(nota_audio_output_device_count) \
    X(nota_audio_output_device_name) \
    X(nota_audio_output_device_uid) \
    X(nota_get_data_dir) \
    X(nota_engine_create) \
    X(nota_engine_destroy) \
    X(nota_engine_is_running) \
    X(nota_audio_set_system) \
    X(nota_audio_set_output_device) \
    X(nota_audio_set_input_device) \
    X(nota_audio_effective_input_uid) \
    X(nota_audio_effective_output_uid) \
    X(nota_audio_set_sample_rate) \
    X(nota_audio_set_wasapi_exclusive) \
    X(nota_audio_wasapi_exclusive) \
    X(nota_audio_exclusive_fallback) \
    X(nota_transport_play) \
    X(nota_audio_apply) \
    X(nota_audio_active_system) \
    X(nota_audio_silent_fallback) \
    X(nota_audio_fallback_reason) \
    X(nota_audio_negotiated_sample_rate) \
    X(nota_audio_poll_device_event) \
    X(nota_audio_input_latency_frames) \
    X(nota_audio_output_latency_frames) \
    X(nota_engine_start) \
    X(nota_engine_stop) \
    X(nota_engine_set_frequency) \
    X(nota_engine_set_test_tone) \
    X(nota_engine_poll) \
    X(nota_engine_add_audio_track) \
    X(nota_track_set_record_input) \
    X(nota_track_get_record_input) \
    X(nota_track_set_input) \
    X(nota_track_set_monitor) \
    X(nota_track_set_armed) \
    X(nota_transport_set_bpm) \
    X(nota_transport_set_count_in) \
    X(nota_transport_set_loop) \
    X(nota_transport_seek) \
    X(nota_transport_position_beats) \
    X(nota_transport_is_playing) \
    X(nota_transport_stop) \
    X(nota_engine_set_recording) \
    X(nota_engine_is_recording) \
    X(nota_engine_record_start_status) \
    X(nota_engine_audio_record_channels) \
    X(nota_engine_record_skipped) \
    X(nota_track_get_audio_clip_info) \
    X(nota_engine_audio_record_length_beats_of) \
    X(nota_sample_get_info) \
    X(nota_sample_read)

#define DECLARE(name) static __typeof__(&name) call_##name;
EXPORTS(DECLARE)
#undef DECLARE

#define REQUIRE(condition) do { \
    if (!(condition)) { \
        fprintf(stderr, "FAIL line %d: %s\n", __LINE__, #condition); \
        return 0; \
    } \
} while (0)

#define CHECK(call) do { \
    NotaResult result = (call); \
    if (result != NOTA_OK) { \
        fprintf(stderr, "FAIL %s returned %d\n", #call, (int)result); \
        return 0; \
    } \
} while (0)

static int load_exports(Library library) {
#define LOAD(name) do { \
    Symbol entry = symbol(library, #name); \
    _Static_assert(sizeof call_##name == sizeof entry, "function pointer size"); \
    if (!entry) { \
        fprintf(stderr, "FAIL missing export %s\n", #name); \
        return 0; \
    } \
    memcpy(&call_##name, &entry, sizeof entry); \
} while (0);
    EXPORTS(LOAD)
#undef LOAD
    return 1;
}

static int find_device(int input, const char *wanted, char uid[uid_cap]) {
    int count = input ? call_nota_audio_input_device_count() : call_nota_audio_output_device_count();
    int matches = 0;
    for (int i = 0; i < count; ++i) {
        const char *name = input ? call_nota_audio_input_device_name(i) : call_nota_audio_output_device_name(i);
        int name_matches = name && wanted && strcmp(name, wanted) == 0;
        if (!wanted)
            printf("%s name=%s", input ? "input" : "output", name ? name : "");
        const char *id = input ? call_nota_audio_input_device_uid(i) : call_nota_audio_output_device_uid(i);
        if (!wanted) {
            printf(" uid=%s\n", id ? id : "");
        } else if (id && *id && (name_matches || strcmp(id, wanted) == 0)) {
            REQUIRE(strlen(id) < uid_cap);
            strcpy(uid, id);
            ++matches;
        }
    }
    if (!wanted) {
        printf("%s count=%d\n", input ? "input" : "output", count);
        return 1;
    }
    if (matches != 1) {
        fprintf(stderr, "FAIL virtual %s selector matched %d endpoints\n", input ? "input" : "output", matches);
        return 0;
    }
    printf("Selected %s uid=%s\n", input ? "input" : "output", uid);
    return 1;
}

static int effective_devices(NotaEngine *engine, const char *output, const char *input) {
    char uid[uid_cap] = "";
    REQUIRE(call_nota_audio_effective_output_uid(engine, uid, sizeof uid) == (int)strlen(output));
    REQUIRE(strcmp(uid, output) == 0);
    REQUIRE(call_nota_audio_effective_input_uid(engine, uid, sizeof uid) == (int)strlen(input));
    REQUIRE(strcmp(uid, input) == 0);
    return 1;
}

static int64_t monotonic_ms(void) {
#ifdef _WIN32
    return (int64_t)GetTickCount64();
#else
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0)
        return -1;
    return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
#endif
}

static void poll_pause(void) {
#ifdef _WIN32
    Sleep(10);
#else
    const struct timespec delay = {.tv_nsec = 10000000};
    nanosleep(&delay, NULL);
#endif
}

static int wait_for_capture(NotaEngine *engine, int track, double seconds, int64_t deadline,
                            double *position) {
    for (int64_t now = monotonic_ms(); now >= 0 && now < deadline; now = monotonic_ms()) {
        CHECK(call_nota_engine_poll(engine));
        REQUIRE(call_nota_audio_poll_device_event(engine) == 0);
        REQUIRE(call_nota_engine_is_running(engine) == 1);
        REQUIRE(call_nota_engine_is_recording(engine) == 1);
        double beat = call_nota_transport_position_beats(engine);
        double recorded = call_nota_engine_audio_record_length_beats_of(engine, track);
        if (call_nota_transport_is_playing(engine) && beat >= seconds * bpm / 60.0
            && recorded >= seconds * bpm / 60.0) {
            *position = beat;
            return 1;
        }
        poll_pause();
    }
    fprintf(stderr, "FAIL timeout at %.3f captured beats and %.3f transport beats\n",
            call_nota_engine_audio_record_length_beats_of(engine, track),
            call_nota_transport_position_beats(engine));
    return 0;
}

static int tone_window(const float *pcm, double hz) {
    double step = tau * hz / rate;
    for (int ch = 0; ch < 2; ++ch) {
        double sine = 0.0, cosine = 0.0, energy = 0.0;
        for (int i = 0; i < window_frames; ++i) {
            double sample = pcm[2 * i + ch];
            sine += sample * sin(step * i);
            cosine += sample * cos(step * i);
            energy += sample * sample;
        }
        if (energy < window_frames * 0.02 * 0.02
            || 2.0 * (sine * sine + cosine * cosine) < 0.85 * window_frames * energy)
            return 0;
    }
    return 1;
}

static int tone_sequence(const float *pcm, int64_t frames) {
    for (int64_t i = 0; i < frames * 2; ++i) {
        if (!isfinite(pcm[i]) || fabsf(pcm[i]) > 0.5f)
            return 0;
    }
    int phase = 0, consecutive = 0;
    for (int64_t offset = 0; offset + window_frames <= frames; offset += window_frames) {
        consecutive = tone_window(pcm + 2 * offset, tones[phase]) ? consecutive + 1 : 0;
        if (consecutive == 2) {
            if (phase == 1)
                return 1;
            ++phase;
            consecutive = 0;
        }
    }
    return 0;
}

static int captured_pcm(NotaEngine *engine, int track) {
    NotaAudioClipInfo clip;
    NotaSampleInfo sample;
    REQUIRE(call_nota_track_get_audio_clip_info(engine, track, 0, &clip) == 1);
    REQUIRE(call_nota_sample_get_info(engine, clip.sample_id, &sample) == 1);
    REQUIRE(sample.channels == 2 && sample.sample_rate == rate);
    REQUIRE(sample.frames >= rate && sample.frames <= max_frames);
    printf("Take frames=%lld length=%lld start=%.6f source_offset=%.0f\n",
           (long long)sample.frames, (long long)clip.length_frames, clip.start_beat,
           clip.source_offset_frames);
    REQUIRE(clip.start_beat == 0.0 && clip.source_offset_frames == 0.0
            && clip.length_frames == sample.frames);
    float *pcm = malloc((size_t)sample.frames * 2 * sizeof *pcm);
    REQUIRE(pcm != NULL);
    int read_ok = call_nota_sample_read(engine, clip.sample_id, pcm, sample.frames * 2)
                  == sample.frames * 2;
    int signal_ok = read_ok && tone_sequence(pcm, sample.frames);
    free(pcm);
    REQUIRE(read_ok);
    REQUIRE(signal_ok);
    return 1;
}

static int run_capture(NotaEngine *engine, const char *output, const char *input) {
    int track = call_nota_engine_add_audio_track(engine);
    REQUIRE(track > 0);
    CHECK(call_nota_track_set_record_input(engine, track, 0));
    REQUIRE(call_nota_track_get_record_input(engine, track) == 0);
    CHECK(call_nota_track_set_input(engine, track, 0, 2));
    CHECK(call_nota_track_set_monitor(engine, track, 0));
    CHECK(call_nota_track_set_armed(engine, track, 1));
    CHECK(call_nota_transport_set_bpm(engine, bpm));
    CHECK(call_nota_transport_set_loop(engine, 0, 0.0, 4.0));
    CHECK(call_nota_transport_set_count_in(engine, 0));
    CHECK(call_nota_transport_seek(engine, 0.0));

    CHECK(call_nota_audio_set_system(engine, 0));
    CHECK(call_nota_audio_set_output_device(engine, output));
    CHECK(call_nota_audio_set_input_device(engine, input));
    CHECK(call_nota_audio_set_sample_rate(engine, rate));
    REQUIRE(effective_devices(engine, output, input));
    NotaResult apply = call_nota_audio_apply(engine);
    if (apply != NOTA_OK || call_nota_audio_silent_fallback(engine)
        || call_nota_audio_active_system(engine) != 0) {
        const char *reason = call_nota_audio_fallback_reason(engine);
        fprintf(stderr, "FAIL start virtual output (%d): %s\n", (int)apply, reason ? reason : "");
        return 0;
    }
    REQUIRE(call_nota_engine_is_running(engine) == 1);
    REQUIRE(call_nota_audio_negotiated_sample_rate(engine) == rate);
    REQUIRE(effective_devices(engine, output, input));
    // The fixed ABI reports unknown latency as zero for system audio.
    REQUIRE(call_nota_audio_input_latency_frames(engine) == 0);
    REQUIRE(call_nota_audio_output_latency_frames(engine) == 0);

    CHECK(call_nota_engine_set_frequency(engine, tones[0]));
    CHECK(call_nota_engine_set_test_tone(engine, 1));
    NotaResult record = call_nota_engine_set_recording(engine, 1);
    int status = call_nota_engine_record_start_status(engine);
    if (record != NOTA_OK || status != 0) {
        fprintf(stderr, "FAIL start virtual input recording (%d), status %d\n", (int)record, status);
        return 0;
    }
    REQUIRE(call_nota_engine_is_recording(engine) == 1);
    REQUIRE(call_nota_engine_record_skipped(engine, NULL, NULL, 0) == 0);
    REQUIRE(call_nota_engine_audio_record_channels(engine, track) == 2);

    int64_t now = monotonic_ms();
    REQUIRE(now >= 0);
    double first, second;
    REQUIRE(wait_for_capture(engine, track, 0.7, now + 6000, &first));
    CHECK(call_nota_engine_set_frequency(engine, tones[1]));
    REQUIRE(wait_for_capture(engine, track, 1.8, now + 6000, &second));
    REQUIRE(second - first > 0.5);
    printf("Transport advanced from %.3f to %.3f beats during recording\n", first, second);
    CHECK(call_nota_engine_set_recording(engine, 0));
    REQUIRE(call_nota_engine_is_recording(engine) == 0);
    CHECK(call_nota_engine_set_test_tone(engine, 0));
    CHECK(call_nota_transport_stop(engine));
    CHECK(call_nota_engine_stop(engine));
    REQUIRE(call_nota_engine_is_running(engine) == 0);
    return captured_pcm(engine, track);
}

static void fill_tone(float *pcm, double hz, int ch) {
    for (int i = 0; i < 2 * window_frames; ++i)
        pcm[i * 2 + ch] = (float)(0.2 * sin(tau * hz * i / rate));
}

static int pcm_self_test(void) {
    static float pcm[8 * window_frames];
    REQUIRE(!tone_sequence(pcm, 4 * window_frames));
    for (int ch = 0; ch < 2; ++ch) {
        fill_tone(pcm, tones[1], ch);
        fill_tone(pcm + 4 * window_frames, tones[0], ch);
    }
    REQUIRE(!tone_sequence(pcm, 4 * window_frames));
    fill_tone(pcm, tones[0], 0);
    fill_tone(pcm + 4 * window_frames, tones[1], 0);
    REQUIRE(!tone_sequence(pcm, 4 * window_frames));
    fill_tone(pcm, tones[0], 1);
    fill_tone(pcm + 4 * window_frames, tones[1], 1);
    REQUIRE(tone_sequence(pcm, 4 * window_frames));
    pcm[0] = NAN;
    REQUIRE(!tone_sequence(pcm, 4 * window_frames));
    puts("PASS PCM verifier accepts ordered stereo tones and rejects silence, swapped order, mismatched channels, and NaN");
    return 1;
}

static int reason_equals_ignore_case(const char *a, const char *b) {
    if (!a) return 0;
    while (*a && *b) {
        if (tolower((unsigned char)*a++) != tolower((unsigned char)*b++)) return 0;
    }
    return *a == 0 && *b == 0;
}

static int missing_output(NotaEngine *engine) {
    CHECK(call_nota_engine_start(engine));
    REQUIRE(call_nota_engine_is_running(engine) == 1);
    REQUIRE(call_nota_audio_silent_fallback(engine) == 1);
    CHECK(call_nota_engine_start(engine));
    REQUIRE(call_nota_audio_silent_fallback(engine) == 1);
    const char *reason = call_nota_audio_fallback_reason(engine);
    REQUIRE(reason_equals_ignore_case(reason, "no default audio output device"));
    printf("Default silent fallback reason: %s\n", reason);
    REQUIRE(call_nota_audio_output_latency_frames(engine) == 0);
    REQUIRE(call_nota_audio_negotiated_sample_rate(engine) > 0);
    CHECK(call_nota_transport_play(engine));
    int64_t start = monotonic_ms();
    REQUIRE(start >= 0);
    while (call_nota_transport_position_beats(engine) < 0.25) {
        CHECK(call_nota_engine_poll(engine));
        int64_t now = monotonic_ms();
        REQUIRE(now >= start && now - start < 3000);
        poll_pause();
    }
    printf("Silent transport position: %.3f beats\n", call_nota_transport_position_beats(engine));
    CHECK(call_nota_transport_stop(engine));
    CHECK(call_nota_engine_stop(engine));
    REQUIRE(call_nota_engine_is_running(engine) == 0);
    REQUIRE(!call_nota_audio_silent_fallback(engine));
    reason = call_nota_audio_fallback_reason(engine);
    REQUIRE(reason && !*reason);
    REQUIRE(call_nota_audio_negotiated_sample_rate(engine) == 0);
    CHECK(call_nota_audio_set_output_device(engine, "alsa:hw:NDMS_MISSING,0"));
    CHECK(call_nota_engine_start(engine));
    REQUIRE(call_nota_engine_is_running(engine) == 1);
    REQUIRE(call_nota_audio_silent_fallback(engine) == 1);
    reason = call_nota_audio_fallback_reason(engine);
    REQUIRE(reason && strstr(reason, "NDMS_MISSING"));
    printf("Missing output silent fallback reason: %s\n", reason);
    CHECK(call_nota_engine_stop(engine));
    REQUIRE(call_nota_engine_is_running(engine) == 0);
    REQUIRE(!call_nota_audio_silent_fallback(engine));
    reason = call_nota_audio_fallback_reason(engine);
    REQUIRE(reason && !*reason);
    REQUIRE(call_nota_audio_negotiated_sample_rate(engine) == 0);
    puts("PASS silent clock, advancing transport and missing output fallback");
    return 1;
}

static int output_cycle(NotaEngine *engine, const char *output) {
    CHECK(call_nota_audio_set_system(engine, 0));
    CHECK(call_nota_audio_set_sample_rate(engine, rate));
    // Start with the selected endpoint, force fallback from a missing endpoint,
    // then re-open the original endpoint shared. No capture or physical device.
    for (int i = 0; i < 3; ++i) {
        int requested = i != 2;
        CHECK(call_nota_audio_set_output_device(engine, i == 1 ? "wasapi:NDMS_MISSING" : output));
        CHECK(call_nota_audio_set_wasapi_exclusive(engine, requested));
        REQUIRE(call_nota_audio_wasapi_exclusive(engine) == requested);
        CHECK(call_nota_audio_apply(engine));
        REQUIRE(call_nota_engine_is_running(engine) && !call_nota_audio_silent_fallback(engine));
        REQUIRE(call_nota_audio_active_system(engine) == 0);
        int fallback = call_nota_audio_exclusive_fallback(engine);
        const char *reason = call_nota_audio_fallback_reason(engine);
        if (i == 1)
            REQUIRE(fallback == 1);
        if (!requested)
            REQUIRE(!fallback);
        double actual = call_nota_audio_negotiated_sample_rate(engine);
        REQUIRE(actual > 0);
        REQUIRE(reason && (*reason != 0) == (fallback || (requested && actual != rate)));
        printf("stage=%d exclusive_requested=%d fallback=%d reason=%s\n", i, requested, fallback, reason);
        double before = call_nota_transport_position_beats(engine);
        CHECK(call_nota_transport_play(engine));
        int64_t start = monotonic_ms();
        REQUIRE(start >= 0);
        while (call_nota_transport_position_beats(engine) - before < 0.25) {
            CHECK(call_nota_engine_poll(engine));
            REQUIRE(!call_nota_audio_poll_device_event(engine));
            int64_t now = monotonic_ms();
            REQUIRE(now >= start && now - start < 4000);
            poll_pause();
        }
        CHECK(call_nota_transport_stop(engine));
    }
    CHECK(call_nota_engine_stop(engine));
    REQUIRE(!call_nota_engine_is_running(engine));
    puts("PASS virtual WASAPI selection, fallback and shared reapply");
    return 1;
}

int main(int argc, char **argv) {
    if (argc == 2 && strcmp(argv[1], "--self-test") == 0)
        return pcm_self_test() ? 0 : 1;
    int list = argc == 3 && strcmp(argv[2], "--list") == 0;
    int cycle = argc == 4 && strcmp(argv[3], "--wasapi-cycle") == 0;
    int silent = argc == 3 && strcmp(argv[2], "--no-output") == 0;
#ifdef _WIN32
    if (silent) return 2;
#else
    if (cycle) return 2;
#endif
    const char *opt_in = getenv("NDMS_VIRTUAL_AUDIO_DISPOSABLE");
    if ((!list && !silent && argc != 4) || !opt_in || strcmp(opt_in, "1") != 0 || getenv("NOTA_DATA_DIR")) {
        fputs("Usage in isolated virtual-audio sandbox only (set NDMS_VIRTUAL_AUDIO_DISPOSABLE=1; unset NOTA_DATA_DIR):\n"
              "  probe <absolute-engine-library> [--list | --no-output | <output name/UID> <input name/UID> | <output name/UID> --wasapi-cycle]\n"
              "  probe --self-test\n", stderr);
        return 2;
    }
#ifdef _WIN32
    int absolute = ((argv[1][0] >= 'A' && argv[1][0] <= 'Z')
                    || (argv[1][0] >= 'a' && argv[1][0] <= 'z'))
                   && argv[1][1] == ':' && (argv[1][2] == '\\' || argv[1][2] == '/');
    Library library = absolute ? LoadLibraryA(argv[1]) : NULL;
#elif defined(__linux__)
    Library library = argv[1][0] == '/' ? dlopen(argv[1], RTLD_NOW | RTLD_LOCAL) : NULL;
#else
    Library library = NULL;
#endif
    if (!library) {
#ifdef _WIN32
        fprintf(stderr, "FAIL load absolute engine library (Windows error %lu)\n", (unsigned long)GetLastError());
#elif defined(__linux__)
        const char *error = dlerror();
        fprintf(stderr, "FAIL load absolute engine library: %s\n", error ? error : "absolute path required");
#else
        fputs("FAIL live probe requires Linux or disposable Wine\n", stderr);
#endif
        return 1;
    }
    int ok = 0;
    if (load_exports(library)) {
        const char *data_dir = call_nota_get_data_dir();
        if (!data_dir || *data_dir) {
            fputs("FAIL engine data directory must be disabled\n", stderr);
        } else {
            char output[uid_cap], input[uid_cap];
            call_nota_audio_refresh_devices();
            ok = silent || (find_device(0, list ? NULL : argv[2], output)
                            && (cycle || find_device(1, list ? NULL : argv[3], input)));
            if (ok && !list) {
                NotaEngine *engine = call_nota_engine_create();
                if (!engine) {
                    fputs("FAIL create engine\n", stderr);
                    ok = 0;
                } else {
                    if (silent) ok = missing_output(engine);
                    else if (cycle) ok = output_cycle(engine, output);
                    else ok = run_capture(engine, output, input);
                    if (!ok && call_nota_engine_stop(engine) != NOTA_OK)
                        fputs("FAIL cleanup could not stop engine\n", stderr);
                    call_nota_engine_destroy(engine);
                }
            }
        }
    }
    close_library(library);
    if (ok && !list && !cycle && !silent)
        puts("PASS virtual loopback: physical-source stereo PCM, advancing transport, and zero-latency compensation");
    return ok ? 0 : 1;
}
