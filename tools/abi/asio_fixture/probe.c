// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSE.

#define WIN32_LEAN_AND_MEAN
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0600
#endif
#include <windows.h>

#include "fixture.h"
#include "nota/nota_engine.h"

#include <math.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define ENGINE_EXPORTS(X) \
    X(nota_set_data_dir) \
    X(nota_get_data_dir) \
    X(nota_engine_create) \
    X(nota_engine_destroy) \
    X(nota_engine_stop) \
    X(nota_engine_is_running) \
    X(nota_engine_set_test_tone) \
    X(nota_engine_set_frequency) \
    X(nota_audio_refresh_devices) \
    X(nota_audio_input_device_count) \
    X(nota_audio_output_device_count) \
    X(nota_audio_set_system) \
    X(nota_audio_system) \
    X(nota_audio_active_system) \
    X(nota_audio_asio_available) \
    X(nota_audio_asio_driver_count) \
    X(nota_audio_asio_driver_id) \
    X(nota_audio_asio_driver_name) \
    X(nota_audio_set_asio_driver) \
    X(nota_audio_asio_driver) \
    X(nota_audio_set_asio_pair) \
    X(nota_audio_asio_pair) \
    X(nota_audio_asio_channel_count) \
    X(nota_audio_asio_channel_name) \
    X(nota_audio_set_sample_rate) \
    X(nota_audio_sample_rate) \
    X(nota_audio_set_buffer_frames) \
    X(nota_audio_buffer_frames) \
    X(nota_audio_apply) \
    X(nota_audio_negotiated_sample_rate) \
    X(nota_audio_negotiated_buffer_frames) \
    X(nota_audio_input_latency_frames) \
    X(nota_audio_output_latency_frames) \
    X(nota_audio_poll_device_event) \
    X(nota_audio_fallback_reason) \
    X(nota_audio_silent_fallback)

#define RECORD_EXPORTS(X) \
    X(nota_engine_add_audio_track) \
    X(nota_engine_add_instrument_track) \
    X(nota_track_add_midi_clip) \
    X(nota_clip_set_notes) \
    X(nota_track_set_record_input) \
    X(nota_transport_count_in_beats) \
    X(nota_transport_is_playing) \
    X(nota_transport_set_bpm) \
    X(nota_track_set_input) \
    X(nota_track_set_armed) \
    X(nota_engine_set_recording) \
    X(nota_engine_is_recording) \
    X(nota_engine_record_start_status) \
    X(nota_engine_audio_record_channels) \
    X(nota_engine_audio_record_length_beats_of) \
    X(nota_engine_poll) \
    X(nota_transport_bpm) \
    X(nota_transport_set_count_in) \
    X(nota_track_get_audio_clip_info) \
    X(nota_sample_get_info) \
    X(nota_sample_read)

#define FIXTURE_EXPORTS(X) \
    X(reset) X(fail_init) X(request_reset) X(request_rate) X(snapshot) X(read_output)

#define DECLARE_ENGINE(name) static __typeof__(&name) call_##name;
ENGINE_EXPORTS(DECLARE_ENGINE)
RECORD_EXPORTS(DECLARE_ENGINE)
#undef DECLARE_ENGINE

#define DECLARE_FIXTURE(name) static ndms_asio_fixture_##name##_fn fixture_##name;
FIXTURE_EXPORTS(DECLARE_FIXTURE)
#undef DECLARE_FIXTURE

enum { asio = 1, channels = 4, block = 128, rate = 48000, timeout_ms = 5000 };

#define REQUIRE(test) do { \
    if (!(test)) { \
        fprintf(stderr, "FAIL %s:%d %s\n", __func__, __LINE__, #test); \
        return 0; \
    } \
} while (0)

static int equal_text(const char *actual, const char *expected) {
    return actual && strcmp(actual, expected) == 0;
}

static int local_absolute_path(const wchar_t *path) {
    return ((path[0] >= L'A' && path[0] <= L'Z') || (path[0] >= L'a' && path[0] <= L'z'))
        && path[1] == L':' && path[2] == L'\\'
        && GetDriveTypeW((wchar_t[]){path[0], L':', L'\\', 0}) == DRIVE_FIXED;
}

#define WIDEN_IMPL(s) L##s
#define WIDEN(s) WIDEN_IMPL(s)
#define FIXTURE_CLASS L"CLSID\\" WIDEN(NDMS_ASIO_FIXTURE_CLSID)

static int fixture_registration_matches(const wchar_t *path) {
    wchar_t value[MAX_PATH], dll[MAX_PATH], registered[MAX_PATH];
    DWORD bytes = sizeof value;
    REQUIRE(RegGetValueW(HKEY_CLASSES_ROOT, FIXTURE_CLASS L"\\InprocServer32",
                        NULL, RRF_RT_REG_SZ, NULL, value, &bytes) == ERROR_SUCCESS);
    REQUIRE(local_absolute_path(value));
    REQUIRE(RegGetValueW(HKEY_CLASSES_ROOT, FIXTURE_CLASS L"\\TreatAs",
                        NULL, RRF_RT_ANY, NULL, NULL, &bytes) == ERROR_FILE_NOT_FOUND);
    DWORD dll_len = GetFullPathNameW(path, MAX_PATH, dll, NULL);
    DWORD registered_len = GetFullPathNameW(value, MAX_PATH, registered, NULL);
    REQUIRE(dll_len && dll_len < MAX_PATH && registered_len && registered_len < MAX_PATH);
    REQUIRE(_wcsicmp(dll, registered) == 0);
    return 1;
}

static int load_exports(HMODULE engine, HMODULE fixture, int record) {
#define LOAD(address, dll, symbol) do { \
    FARPROC entry = GetProcAddress(dll, symbol); \
    _Static_assert(sizeof(address) == sizeof(entry), "Windows function pointer size"); \
    if (!entry) { \
        fprintf(stderr, "FAIL missing export %s\n", symbol); \
        return 0; \
    } \
    memcpy(&address, &entry, sizeof(address)); \
} while (0);
#define LOAD_ENGINE(name) LOAD(call_##name, engine, #name)
#define LOAD_FIXTURE(name) LOAD(fixture_##name, fixture, "ndms_asio_fixture_" #name)
    ENGINE_EXPORTS(LOAD_ENGINE)
    if (record) {
        RECORD_EXPORTS(LOAD_ENGINE)
    }
    FIXTURE_EXPORTS(LOAD_FIXTURE)
#undef LOAD_ENGINE
#undef LOAD_FIXTURE
#undef LOAD
    return 1;
}

static int stage(NotaEngine *engine) {
    struct ndms_asio_fixture_stats stats;
    REQUIRE(call_nota_audio_set_system(engine, asio) == NOTA_OK);
    REQUIRE(call_nota_audio_set_asio_driver(engine, NDMS_ASIO_FIXTURE_CLSID) == NOTA_OK);
    REQUIRE(call_nota_audio_set_asio_pair(engine, 1, 2) == NOTA_OK);
    REQUIRE(call_nota_audio_set_asio_pair(engine, 0, 2) == NOTA_OK);
    REQUIRE(call_nota_audio_set_sample_rate(engine, rate) == NOTA_OK);
    REQUIRE(call_nota_audio_set_buffer_frames(engine, block) == NOTA_OK);
    REQUIRE(call_nota_audio_system(engine) == asio);
    REQUIRE(equal_text(call_nota_audio_asio_driver(engine), NDMS_ASIO_FIXTURE_CLSID));
    REQUIRE(call_nota_audio_asio_pair(engine, 1) == 2);
    REQUIRE(call_nota_audio_asio_pair(engine, 0) == 2);
    REQUIRE(call_nota_audio_sample_rate(engine) == rate);
    REQUIRE(call_nota_audio_buffer_frames(engine) == block);
    REQUIRE(call_nota_engine_is_running(engine) == 0);
    REQUIRE(call_nota_audio_asio_channel_count(engine, 1) == 0);
    REQUIRE(call_nota_audio_asio_channel_count(engine, 0) == 0);
    REQUIRE(call_nota_audio_negotiated_sample_rate(engine) == 0);
    REQUIRE(call_nota_audio_negotiated_buffer_frames(engine) == 0);
    REQUIRE(fixture_snapshot(&stats) == 1);
    REQUIRE(stats.live_drivers == 0 && stats.init_calls == 0 && stats.starts == 0);
    puts("PASS stage without opening driver");
    return 1;
}

static int asio_running(NotaEngine *engine) {
    if (call_nota_audio_active_system(engine) != asio) {
        const char *reason = call_nota_audio_fallback_reason(engine);
        fprintf(stderr, "FAIL ASIO did not become active (%s)\n", reason ? reason : "");
        return 0;
    }
    REQUIRE(call_nota_engine_is_running(engine) == 1);
    REQUIRE(call_nota_audio_silent_fallback(engine) == 0);
    REQUIRE(call_nota_audio_negotiated_sample_rate(engine) == rate);
    REQUIRE(call_nota_audio_negotiated_buffer_frames(engine) == block);
    REQUIRE(call_nota_audio_input_latency_frames(engine) == 128);
    REQUIRE(call_nota_audio_output_latency_frames(engine) == 256);
    for (int input = 0; input <= 1; ++input) {
        REQUIRE(call_nota_audio_asio_channel_count(engine, input) == channels);
        for (int ch = 0; ch < channels; ++ch) {
            char expected[8];
            snprintf(expected, sizeof expected, "%s %d", input ? "In" : "Out", ch + 1);
            REQUIRE(equal_text(call_nota_audio_asio_channel_name(engine, input, ch), expected));
        }
    }
    return 1;
}

static int wait_blocks(const struct ndms_asio_fixture_stats *previous, uint32_t each) {
    ULONGLONG deadline = GetTickCount64() + timeout_ms;
    do {
        struct ndms_asio_fixture_stats stats;
        REQUIRE(fixture_snapshot(&stats) == 1 && stats.running == 1);
        if (stats.switches[0] - previous->switches[0] >= each
            && stats.switches[1] - previous->switches[1] >= each) {
            REQUIRE(stats.live_drivers == 1 && stats.input_mask == 0xf && stats.output_mask == 0xf);
            REQUIRE(stats.output_ready_calls > previous->output_ready_calls);
            return 1;
        }
        Sleep(2);
    } while (GetTickCount64() < deadline);
    fprintf(stderr, "FAIL timed out waiting for both ASIO halves\n");
    return 0;
}

static int output_pcm(int first) {
    for (int half = 0; half < 2; ++half) {
        for (int ch = 0; ch < channels; ++ch) {
            float pcm[block], peak = 0;
            REQUIRE(fixture_read_output(ch, half, pcm, block) == block);
            int selected = first <= ch && ch < first + 2;
            for (int frame = 0; frame < block; ++frame) {
                REQUIRE(isfinite(pcm[frame]));
                if (!selected) {
                    REQUIRE(pcm[frame] == 0.0f);
                } else {
                    REQUIRE(fabsf(pcm[frame]) <= 0.21f);
                    peak = fmaxf(peak, fabsf(pcm[frame]));
                }
            }
            REQUIRE(!selected || peak > 0.04f);
        }
    }
    if (first < channels)
        printf("PASS fixture PCM active outputs %d/%d and exact silence on other outputs (both halves)\n",
               first + 1, first + 2);
    else
        puts("PASS reset stops rendering and clears both halves of all outputs");
    return 1;
}

static int wait_reset(NotaEngine *engine) {
    REQUIRE(call_nota_audio_poll_device_event(engine) == 0);
    REQUIRE(fixture_request_reset() == 1);
    ULONGLONG deadline = GetTickCount64() + timeout_ms;
    int events = 0;
    do {
        int event = call_nota_audio_poll_device_event(engine);
        REQUIRE(event == 0 || (event == 1 && ++events == 1));
        struct ndms_asio_fixture_stats stats;
        REQUIRE(fixture_snapshot(&stats) == 1);
        if (events == 1 && stats.reset_requests == 1) {
            // The driver updates its counters after the host callback returns.
            REQUIRE(stats.reset_acks == 1 && call_nota_audio_poll_device_event(engine) == 0);
            puts("PASS reset event delivered once and acknowledged");
            return 1;
        }
        Sleep(2);
    } while (GetTickCount64() < deadline);
    fprintf(stderr, "FAIL timed out waiting for ASIO reset event\n");
    return 0;
}

static int stream(NotaEngine *engine) {
    struct ndms_asio_fixture_stats before = {0}, after;
    REQUIRE(call_nota_engine_set_frequency(engine, 1000.0f) == NOTA_OK);
    REQUIRE(call_nota_engine_set_test_tone(engine, 1) == NOTA_OK);
    REQUIRE(call_nota_audio_apply(engine) == NOTA_OK);
    REQUIRE(asio_running(engine) && wait_blocks(&before, 8));
    REQUIRE(equal_text(call_nota_audio_fallback_reason(engine), ""));
    puts("PASS exact synthetic ASIO applied at 48000 Hz, 128 frames, latency 128/256, four input and output names");
    REQUIRE(output_pcm(2));

    REQUIRE(call_nota_audio_set_asio_pair(engine, 0, 0) == NOTA_OK);
    REQUIRE(call_nota_audio_set_sample_rate(engine, 44100) == NOTA_OK);
    REQUIRE(call_nota_audio_sample_rate(engine) == 44100);
    REQUIRE(call_nota_audio_negotiated_sample_rate(engine) == rate);
    REQUIRE(fixture_snapshot(&before) == 1 && before.starts == 1 && before.stops == 0);
    REQUIRE(output_pcm(2));
    REQUIRE(wait_reset(engine));
    REQUIRE(fixture_snapshot(&before) == 1 && wait_blocks(&before, 2));
    REQUIRE(output_pcm(channels));
    REQUIRE(call_nota_audio_apply(engine) == NOTA_OK);
    REQUIRE(asio_running(engine) && wait_blocks(&before, 8));
    REQUIRE(fixture_snapshot(&after) == 1);
    REQUIRE(after.starts == 2 && after.creates == 2 && after.successful_inits == 2);
    REQUIRE(after.stops == 1 && after.disposals == 1);
    REQUIRE(call_nota_audio_sample_rate(engine) == 0);
    puts("PASS reapply cleared refused 44100 Hz preference and ran at fixture clock 48000 Hz");
    REQUIRE(output_pcm(0));
    return 1;
}

static int recorded_pcm(NotaEngine *engine, int track, int first, int width) {
    enum { trim = 128 + 256, checked = 512, sample_frames = trim + checked, clock_wrap = 256 };
    NotaAudioClipInfo clip;
    NotaSampleInfo sample;
    float pcm[sample_frames * 2];
    REQUIRE(call_nota_track_get_audio_clip_info(engine, track, 0, &clip) == 1);
    REQUIRE(call_nota_sample_get_info(engine, clip.sample_id, &sample) == 1);
    REQUIRE(sample.channels == width && sample.sample_rate == rate);
    REQUIRE(sample.frames >= sample_frames && clip.length_frames >= checked);
    if (clip.source_offset_frames != trim || clip.length_frames != sample.frames - trim) {
        fprintf(stderr, "FAIL latency compensation: source %.2f, length %.2f, total %.2f\n",
                (double)clip.source_offset_frames, (double)clip.length_frames, (double)sample.frames);
        return 0;
    }
    REQUIRE(call_nota_sample_read(engine, clip.sample_id, pcm, sample_frames * width)
            == sample.frames * width);

    REQUIRE(isfinite(pcm[0]) && pcm[0] >= 0.0f && pcm[0] <= 1.0f);
    int phase = (int)lroundf(pcm[0] * 1024.0f) - first * 128;
    REQUIRE(phase >= 0 && phase < clock_wrap);
    for (int frame = 0; frame < sample_frames; ++frame) {
        for (int ch = 0; ch < width; ++ch) {
            float expected = (float)((first + ch) * 128 + (phase + frame) % clock_wrap) / 1024.0f;
            REQUIRE(fabsf(pcm[frame * width + ch] - expected) < 1.0e-6f);
        }
    }
    printf("PASS recorded %d ordered frames on absolute ASIO input %d (width %d)\n",
           sample_frames, first + 1, width);
    return 1;
}

static int recorded_bus(NotaEngine *engine, int track) {
    NotaAudioClipInfo clip;
    NotaSampleInfo sample;
    float pcm[2048], peak = 0;
    REQUIRE(call_nota_track_get_audio_clip_info(engine, track, 0, &clip) == 1);
    REQUIRE(call_nota_sample_get_info(engine, clip.sample_id, &sample) == 1);
    REQUIRE(sample.frames >= 1024 && sample.channels == 2 && sample.sample_rate == rate);
    REQUIRE(clip.source_offset_frames == 0 && clip.length_frames == sample.frames);
    REQUIRE(call_nota_sample_read(engine, clip.sample_id, pcm, 2048) == sample.frames * 2);
    for (int i = 0; i < 2048; ++i) {
        REQUIRE(isfinite(pcm[i]));
        peak = fmaxf(peak, fabsf(pcm[i]));
    }
    REQUIRE(peak > 0.001f);
    puts("PASS internal master recorded the synth with no physical input compensation");
    return 1;
}

static int record(NotaEngine *engine, int reset, int count_in) {
    int bus = 0;
    if (count_in) {
        int source = call_nota_engine_add_instrument_track(engine);
        REQUIRE(source > 0);
        int clip = call_nota_track_add_midi_clip(engine, source, 0.0, 4.0);
        REQUIRE(clip >= 0);
        NotaNoteData note = {.pitch = 60, .length_beats = 3.0, .velocity = 0.75f};
        REQUIRE(call_nota_clip_set_notes(engine, source, clip, &note, 1) == NOTA_OK);
        bus = call_nota_engine_add_audio_track(engine);
        REQUIRE(bus > 0);
        REQUIRE(call_nota_track_set_record_input(engine, bus, -1) == NOTA_OK);
        REQUIRE(call_nota_track_set_armed(engine, bus, 1) == NOTA_OK);
        REQUIRE(call_nota_transport_set_bpm(engine, 173.0) == NOTA_OK);
    }
    int stereo = call_nota_engine_add_audio_track(engine);
    int mono = call_nota_engine_add_audio_track(engine);
    REQUIRE(stereo > 0 && mono > 0 && stereo != mono);
    REQUIRE(call_nota_track_set_input(engine, stereo, 2, 2) == NOTA_OK);
    REQUIRE(call_nota_track_set_input(engine, mono, 1, 1) == NOTA_OK);
    REQUIRE(call_nota_track_set_armed(engine, stereo, 1) == NOTA_OK);
    REQUIRE(call_nota_track_set_armed(engine, mono, 1) == NOTA_OK);
    REQUIRE(call_nota_transport_set_count_in(engine, count_in) == NOTA_OK);
    REQUIRE(call_nota_audio_apply(engine) == NOTA_OK);
    REQUIRE(asio_running(engine));
    struct ndms_asio_fixture_stats before = {0};
    REQUIRE(wait_blocks(&before, 2));
    REQUIRE(call_nota_engine_set_recording(engine, 1) == NOTA_OK);
    int status = call_nota_engine_record_start_status(engine);
    if (status != 0) {
        fprintf(stderr, "FAIL recording start status %d\n", status);
    }
    REQUIRE(status == 0 && call_nota_engine_is_recording(engine) == 1);
    REQUIRE(call_nota_engine_audio_record_channels(engine, stereo) == 2);
    REQUIRE(call_nota_engine_audio_record_channels(engine, mono) == 1);

    if (count_in) {
        REQUIRE(call_nota_transport_count_in_beats(engine) > 0.0);
        REQUIRE(call_nota_transport_is_playing(engine) == 0);
    }
    double threshold = (1024.0 / rate) * (call_nota_transport_bpm(engine) / 60.0);
    REQUIRE(threshold > 0.0);
    ULONGLONG deadline = GetTickCount64() + timeout_ms;
    do {
        REQUIRE(call_nota_engine_poll(engine) == NOTA_OK);
        if (count_in && call_nota_transport_count_in_beats(engine) > 0.05) {
            REQUIRE(call_nota_engine_audio_record_length_beats_of(engine, bus) == 0.0);
            REQUIRE(call_nota_engine_audio_record_length_beats_of(engine, stereo) == 0.0);
        }
        if (call_nota_engine_audio_record_length_beats_of(engine, stereo) >= threshold
            && call_nota_engine_audio_record_length_beats_of(engine, mono) >= threshold
            && (!count_in || call_nota_engine_audio_record_length_beats_of(engine, bus) >= threshold)) {
            if (count_in) {
                REQUIRE(call_nota_transport_count_in_beats(engine) == 0.0);
                REQUIRE(call_nota_transport_is_playing(engine) == 1);
                puts("PASS one-bar count-in used only the running ASIO clock before recording");
            }
            if (reset) {
                REQUIRE(wait_reset(engine));
                REQUIRE(call_nota_engine_set_recording(engine, 0) == NOTA_ERR_AUDIO_DEVICE);
                puts("PASS interrupted capture reported a fault on the first stop");
            } else {
                REQUIRE(call_nota_engine_set_recording(engine, 0) == NOTA_OK);
            }
            REQUIRE(call_nota_engine_is_recording(engine) == 0);
            return recorded_pcm(engine, stereo, 2, 2) && recorded_pcm(engine, mono, 1, 1)
                && (!count_in || recorded_bus(engine, bus));
        }
        Sleep(2);
    } while (GetTickCount64() < deadline);
    fprintf(stderr, "FAIL timed out waiting for ASIO recording frames\n");
    return 0;
}

static int fallback(NotaEngine *engine) {
    struct ndms_asio_fixture_stats stats;
    fixture_fail_init(1);
    REQUIRE(call_nota_audio_apply(engine) == NOTA_OK);
    REQUIRE(fixture_snapshot(&stats) == 1);
    REQUIRE(stats.init_calls == 1 && stats.successful_inits == 0);
    REQUIRE(stats.live_drivers == 0 && stats.creates == 0 && stats.starts == 0);
    REQUIRE(call_nota_audio_system(engine) == asio);
    REQUIRE(call_nota_audio_active_system(engine) == 0);
    REQUIRE(call_nota_engine_is_running(engine) == 1);
    REQUIRE(call_nota_audio_silent_fallback(engine) == 1);
    REQUIRE(call_nota_audio_negotiated_sample_rate(engine) == rate);
    REQUIRE(call_nota_audio_asio_channel_count(engine, 1) == 0);
    REQUIRE(call_nota_audio_asio_channel_count(engine, 0) == 0);
    const char *reason = call_nota_audio_fallback_reason(engine);
    REQUIRE(reason && strstr(reason, "synthetic init failure"));
    puts("PASS forced synthetic init failure reached silent fallback with fixture reason");
    return 1;
}

static int stopped(NotaEngine *engine, uint32_t expected_starts) {
    struct ndms_asio_fixture_stats before, after;
    REQUIRE(call_nota_engine_stop(engine) == NOTA_OK);
    REQUIRE(call_nota_engine_is_running(engine) == 0);
    REQUIRE(call_nota_audio_asio_channel_count(engine, 0) == 0);
    REQUIRE(call_nota_audio_negotiated_sample_rate(engine) == 0);
    REQUIRE(fixture_snapshot(&before) == 1);
    REQUIRE(before.running == 0 && before.live_drivers == 0);
    REQUIRE(before.starts == expected_starts && before.stops == expected_starts);
    REQUIRE(before.creates == expected_starts && before.disposals == expected_starts);
    Sleep(25);
    REQUIRE(fixture_snapshot(&after) == 1);
    REQUIRE(before.switches[0] == after.switches[0] && before.switches[1] == after.switches[1]);
    puts("PASS stop closed driver and drained callbacks");
    return 1;
}

static int clock_change(NotaEngine *engine) {
    struct ndms_asio_fixture_stats before = {0};
    REQUIRE(call_nota_engine_set_frequency(engine, 1000.0f) == NOTA_OK);
    REQUIRE(call_nota_engine_set_test_tone(engine, 1) == NOTA_OK);
    REQUIRE(call_nota_audio_apply(engine) == NOTA_OK);
    REQUIRE(asio_running(engine) && wait_blocks(&before, 8));
    REQUIRE(output_pcm(2));
    REQUIRE(call_nota_audio_poll_device_event(engine) == 0);
    REQUIRE(fixture_request_rate() == 1);
    ULONGLONG deadline = GetTickCount64() + timeout_ms;
    int event;
    while (!(event = call_nota_audio_poll_device_event(engine)) && GetTickCount64() < deadline)
        Sleep(2);
    REQUIRE(event == 1 && call_nota_audio_poll_device_event(engine) == 0);
    REQUIRE(call_nota_audio_sample_rate(engine) == 0);
    REQUIRE(fixture_snapshot(&before) == 1 && wait_blocks(&before, 2));
    REQUIRE(output_pcm(channels));
    REQUIRE(call_nota_audio_apply(engine) == NOTA_OK);
    REQUIRE(call_nota_audio_active_system(engine) == asio);
    REQUIRE(call_nota_audio_negotiated_sample_rate(engine) == 44100);
    REQUIRE(call_nota_audio_sample_rate(engine) == 0);
    REQUIRE(call_nota_audio_poll_device_event(engine) == 0);
    REQUIRE(fixture_snapshot(&before) == 1 && wait_blocks(&before, 8));
    REQUIRE(output_pcm(2));
    puts("PASS clock change invalidated both buffers, emitted one event, and reapplied at 44100 Hz");
    return 1;
}

static int preferences(NotaEngine *engine) {
    char base[MAX_PATH], dir[MAX_PATH], file[MAX_PATH];
    DWORD size = GetTempPathA(MAX_PATH, base);
    REQUIRE(size > 0 && size < MAX_PATH);
    int n = snprintf(dir, sizeof dir, "%sndms-asio-%lu", base, GetCurrentProcessId());
    REQUIRE(n > 0 && (size_t)n < sizeof dir);
    n = snprintf(file, sizeof file, "%s\\audio.json", dir);
    REQUIRE(n > 0 && (size_t)n < sizeof file);
    struct ndms_asio_fixture_stats stats;
    REQUIRE(CreateDirectoryA(dir, NULL));
    REQUIRE(call_nota_set_data_dir(dir) == NOTA_OK);
    REQUIRE(GetFileAttributesA(file) == INVALID_FILE_ATTRIBUTES && GetLastError() == ERROR_FILE_NOT_FOUND);
    REQUIRE(call_nota_audio_apply(engine) == NOTA_OK && asio_running(engine));
    REQUIRE(GetFileAttributesA(file) != INVALID_FILE_ATTRIBUTES);
    REQUIRE(call_nota_audio_set_asio_pair(engine, 0, 0) == NOTA_OK);
    REQUIRE(stopped(engine, 1));
    NotaEngine *restored = call_nota_engine_create();
    REQUIRE(restored);
    int ok = call_nota_audio_system(restored) == asio
        && equal_text(call_nota_audio_asio_driver(restored), NDMS_ASIO_FIXTURE_CLSID)
        && call_nota_audio_asio_pair(restored, 0) == 2
        && call_nota_audio_asio_pair(restored, 1) == 2
        && call_nota_audio_sample_rate(restored) == rate
        && call_nota_audio_buffer_frames(restored) == block
        && !call_nota_engine_is_running(restored)
        && call_nota_audio_negotiated_sample_rate(restored) == 0;
    call_nota_engine_destroy(restored);
    REQUIRE(ok && fixture_snapshot(&stats) == 1);
    REQUIRE(stats.live_drivers == 0 && stats.init_calls == 1 && stats.starts == 1);
    puts("PASS reopen restored the last applied preferences without starting any driver");
    return 1;
}

enum probe_mode { stream_mode, record_mode, reset_mode, count_mode, fallback_mode, rate_mode, preferences_mode };

static int probe(HMODULE engine_dll, HMODULE fixture_dll, enum probe_mode mode) {
    REQUIRE(load_exports(engine_dll, fixture_dll, mode == record_mode || mode == reset_mode || mode == count_mode));
    REQUIRE(fixture_reset() == 1);
    REQUIRE(call_nota_set_data_dir(NULL) == NOTA_OK);
    REQUIRE(equal_text(call_nota_get_data_dir(), ""));
    REQUIRE(call_nota_audio_asio_available() == 1);
    call_nota_audio_refresh_devices();
    REQUIRE(call_nota_audio_asio_driver_count() == 1);
    REQUIRE(equal_text(call_nota_audio_asio_driver_id(0), NDMS_ASIO_FIXTURE_CLSID));
    const char *name = call_nota_audio_asio_driver_name(0);
    REQUIRE(name && *name);
    REQUIRE(call_nota_audio_input_device_count() == 0);
    REQUIRE(call_nota_audio_output_device_count() == 0);
    puts("PASS exact fixture CLSID in isolated ASIO catalog");

    NotaEngine *engine = call_nota_engine_create();
    REQUIRE(engine);
    int ok = stage(engine);
    if (ok) {
        switch (mode) {
        case stream_mode:   ok = stream(engine) && stopped(engine, 2); break;
        case record_mode:   ok = record(engine, 0, 0) && stopped(engine, 1); break;
        case reset_mode:    ok = record(engine, 1, 0) && stopped(engine, 1); break;
        case count_mode:    ok = record(engine, 0, 1) && stopped(engine, 1); break;
        case fallback_mode: ok = fallback(engine) && stopped(engine, 0); break;
        case rate_mode:     ok = clock_change(engine) && stopped(engine, 2); break;
        case preferences_mode: ok = preferences(engine); break;
        }
    }
    call_nota_engine_destroy(engine);
    REQUIRE(fixture_reset() == 1);
    REQUIRE(ok);
    puts("PASS destroy released all fixture references");
    return 1;
}

int wmain(int argc, wchar_t **argv) {
    wchar_t opt_in[2];
    if (argc != 4 || GetEnvironmentVariableW(L"NDMS_ASIO_FIXTURE_DISPOSABLE", opt_in, 2) != 1
        || opt_in[0] != L'1') {
        fputs("REFUSE use only in isolated synthetic Wine with NDMS_ASIO_FIXTURE_DISPOSABLE=1\n"
              "usage: probe.exe <absolute-engine-dll> <absolute-fixture-dll> <stream|record|record-reset|record-count-in|fallback|rate|preferences>\n",
              stderr);
        return 2;
    }
    enum probe_mode mode;
    if (wcscmp(argv[3], L"stream") == 0) {
        mode = stream_mode;
    } else if (wcscmp(argv[3], L"record") == 0) {
        mode = record_mode;
    } else if (wcscmp(argv[3], L"record-reset") == 0) {
        mode = reset_mode;
    } else if (wcscmp(argv[3], L"record-count-in") == 0) {
        mode = count_mode;
    } else if (wcscmp(argv[3], L"fallback") == 0) {
        mode = fallback_mode;
    } else if (wcscmp(argv[3], L"rate") == 0) {
        mode = rate_mode;
    } else if (wcscmp(argv[3], L"preferences") == 0) {
        mode = preferences_mode;
    } else {
        fputs("REFUSE unknown probe mode\n", stderr);
        return 2;
    }
    if (!local_absolute_path(argv[1]) || !local_absolute_path(argv[2])
        || !fixture_registration_matches(argv[2])) {
        fputs("REFUSE DLL paths must be local and COM registration must match the fixture DLL\n", stderr);
        return 2;
    }

    HMODULE fixture = LoadLibraryW(argv[2]);
    HMODULE engine = fixture ? LoadLibraryW(argv[1]) : NULL;
    if (!engine) {
        fprintf(stderr, "FAIL LoadLibraryW (%lu)\n", (unsigned long)GetLastError());
    }
    int ok = engine && probe(engine, fixture, mode);
    if (engine) FreeLibrary(engine);
    if (fixture) FreeLibrary(fixture);
    return ok ? 0 : 1;
}
