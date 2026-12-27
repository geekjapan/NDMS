// SPDX-License-Identifier: AGPL-3.0-only
#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

#define CALL(name) puts("call " #name)

static void asio_capability(NotaEngine* engine) {
#ifdef _WIN64
    const int supports_asio = 1;
#else
    const int supports_asio = 0;
#endif
    assert(nota_audio_asio_available() == supports_asio);
    CALL(nota_audio_asio_available);
    assert(nota_audio_system(engine) == 0 && nota_audio_active_system(engine) == 0);
    assert(nota_audio_system(NULL) == 0 && nota_audio_active_system(NULL) == 0);
    assert(nota_audio_set_system(NULL, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_audio_set_system(engine, 1) == NOTA_OK);
    assert(nota_audio_system(engine) == supports_asio && nota_audio_active_system(engine) == 0);
    assert(nota_audio_set_system(engine, -1) == NOTA_OK && nota_audio_system(engine) == 0);
    CALL(nota_audio_set_system);
    CALL(nota_audio_system);
    CALL(nota_audio_active_system);

    assert(nota_audio_asio_driver_count() == 0);
    assert(nota_audio_asio_driver_id(-1) == NULL && nota_audio_asio_driver_id(0) == NULL);
    assert(nota_audio_asio_driver_name(-1) == NULL && nota_audio_asio_driver_name(0) == NULL);
    CALL(nota_audio_asio_driver_count);
    CALL(nota_audio_asio_driver_id);
    CALL(nota_audio_asio_driver_name);
    assert(nota_audio_set_asio_driver(NULL, "") == NOTA_ERR_INVALID_ARG);
    const char missing_driver[] = "fake:unavailable";
    assert(nota_audio_set_asio_driver(engine, missing_driver) == NOTA_OK);
    assert(strcmp(nota_audio_asio_driver(engine), supports_asio ? missing_driver : "") == 0);
    assert(nota_audio_set_asio_driver(engine, NULL) == NOTA_OK);
    assert(strcmp(nota_audio_asio_driver(engine), "") == 0);
    assert(strcmp(nota_audio_asio_driver(NULL), "") == 0);
    CALL(nota_audio_set_asio_driver);
    CALL(nota_audio_asio_driver);

    assert(nota_audio_asio_channel_count(NULL, 1) == 0);
    assert(nota_audio_set_asio_pair(NULL, 1, 0) == NOTA_ERR_INVALID_ARG);
    for (int input = 0; input < 2; input++) {
        assert(nota_audio_asio_channel_count(engine, input) == 0);
        assert(nota_audio_asio_channel_name(engine, input, 0) == NULL);
        assert(nota_audio_asio_channel_name(engine, input, -1) == NULL);
        assert(nota_audio_set_asio_pair(engine, input, -1) == NOTA_ERR_INVALID_ARG);
        assert(nota_audio_set_asio_pair(engine, input, 4) == NOTA_OK);
        assert(nota_audio_asio_pair(engine, input) == (supports_asio ? 4 : 0));
        assert(nota_audio_asio_pair(NULL, input) == 0);
    }
    CALL(nota_audio_asio_channel_count);
    CALL(nota_audio_asio_channel_name);
    CALL(nota_audio_set_asio_pair);
    CALL(nota_audio_asio_pair);

    assert(nota_audio_asio_open_control_panel(NULL) == NOTA_ERR_INVALID_ARG);
    assert(nota_audio_asio_open_control_panel(engine) == NOTA_ERR_AUDIO_DEVICE);
    assert(!nota_audio_asio_panel_open(engine) && !nota_audio_asio_panel_open(NULL));
    CALL(nota_audio_asio_open_control_panel);
    CALL(nota_audio_asio_panel_open);

    assert(nota_audio_input_latency_frames(NULL) == 0);
    assert(nota_audio_input_latency_frames(engine) == 0);
    nota_engine_set_test_input_device(engine, 4);
    assert(nota_audio_input_latency_frames(engine) == 0);
    nota_engine_set_test_input_device(engine, 0);
    CALL(nota_audio_input_latency_frames);
}

static void device_settings(NotaEngine* engine) {
    assert(nota_audio_output_device_count() == 0);
    CALL(nota_audio_output_device_count);
    assert(nota_audio_input_device_count() == 0);
    CALL(nota_audio_input_device_count);
    assert(!nota_audio_output_device_uid(0) && !nota_audio_output_device_uid(-1));
    CALL(nota_audio_output_device_uid);
    assert(!nota_audio_output_device_name(0));
    CALL(nota_audio_output_device_name);
    assert(!nota_audio_input_device_uid(0));
    CALL(nota_audio_input_device_uid);
    assert(!nota_audio_input_device_name(0));
    CALL(nota_audio_input_device_name);
    assert(nota_audio_set_output_device(engine, "試験出力") == NOTA_OK);
    assert(nota_audio_set_output_device(engine, "\xff") == NOTA_ERR_INVALID_ARG);
    CALL(nota_audio_set_output_device);
    assert(strcmp(nota_audio_output_device(engine), "試験出力") == 0);
    CALL(nota_audio_output_device);
    assert(nota_audio_set_input_device(engine, "試験入力") == NOTA_OK);
    assert(strcmp(nota_audio_input_device(engine), "試験入力") == 0);
    assert(nota_audio_set_input_device(engine, NULL) == NOTA_OK);
    assert(strcmp(nota_audio_input_device(engine), "") == 0);
    CALL(nota_audio_set_input_device);
    CALL(nota_audio_input_device);

    char text[] = "raw";
    int input_len = nota_audio_effective_input_uid(engine, NULL, 0);
    assert(input_len >= 0);
    assert(nota_audio_effective_input_uid(engine, text, sizeof text) == input_len);
    assert(text[input_len < 3 ? input_len : 3] == '\0');
    if (input_len == 0) assert(text[1] == 'a');
    assert(nota_audio_set_input_device(engine, "ndms-not-connected") == NOTA_OK);
    assert(nota_audio_effective_input_uid(engine, NULL, 0) == input_len);
    assert(nota_audio_set_input_device(engine, NULL) == NOTA_OK);
    CALL(nota_audio_effective_input_uid);
    int output_len = nota_audio_effective_output_uid(engine, NULL, 0);
    assert(output_len >= 0);
    assert(nota_audio_effective_output_uid(engine, text, 1) == output_len);
    assert(text[0] == '\0');
    CALL(nota_audio_effective_output_uid);

    assert(nota_audio_set_sample_rate(engine, 96000) == NOTA_OK);
    assert(nota_audio_sample_rate(engine) == 96000);
    assert(nota_audio_set_sample_rate(engine, NAN) == NOTA_OK);
    assert(nota_audio_sample_rate(engine) == 0);
    assert(nota_audio_set_sample_rate(engine, -1) == NOTA_OK);
    assert(nota_audio_sample_rate(engine) == 0);
    CALL(nota_audio_set_sample_rate);
    CALL(nota_audio_sample_rate);
    assert(nota_audio_set_buffer_frames(engine, 128) == NOTA_OK);
    assert(nota_audio_buffer_frames(engine) == 128);
    assert(nota_audio_set_buffer_frames(engine, -10) == NOTA_OK);
    assert(nota_audio_buffer_frames(engine) == 0);
    CALL(nota_audio_set_buffer_frames);
    CALL(nota_audio_buffer_frames);
    assert(nota_audio_set_wasapi_exclusive(engine, -1) == NOTA_OK);
    assert(nota_audio_wasapi_exclusive(engine) == 1);
    assert(nota_audio_wasapi_exclusive(NULL) == 0);
    CALL(nota_audio_set_wasapi_exclusive);
    CALL(nota_audio_wasapi_exclusive);

    assert(nota_audio_negotiated_sample_rate(engine) == 0);
    CALL(nota_audio_negotiated_sample_rate);
    assert(nota_audio_negotiated_buffer_frames(engine) == 0);
    CALL(nota_audio_negotiated_buffer_frames);
    assert(nota_audio_exclusive_fallback(engine) == 0);
    CALL(nota_audio_exclusive_fallback);
    assert(nota_audio_silent_fallback(engine) == 0);
    CALL(nota_audio_silent_fallback);
    assert(*nota_audio_fallback_reason(engine) == '\0');
    CALL(nota_audio_fallback_reason);
    assert(nota_audio_output_latency_frames(engine) == 0);
    CALL(nota_audio_output_latency_frames);
    assert(nota_audio_poll_device_event(engine) == 0);
    CALL(nota_audio_poll_device_event);
    assert(nota_audio_apply(NULL) == NOTA_ERR_INVALID_ARG);
    CALL(nota_audio_apply);
}

static void midi_settings(NotaEngine* engine) {
    assert(nota_midi_input_device_count() == 0);
    CALL(nota_midi_input_device_count);
    assert(!nota_midi_input_device_uid(0));
    CALL(nota_midi_input_device_uid);
    assert(!nota_midi_input_device_name(0));
    CALL(nota_midi_input_device_name);
    assert(nota_midi_input_enabled(engine, "合成") == 1);
    assert(nota_midi_set_input_enabled(engine, "合成", 0) == NOTA_OK);
    assert(nota_midi_input_enabled(engine, "合成") == 0);
    assert(nota_midi_set_input_enabled(engine, NULL, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_midi_set_input_enabled(engine, "合成", 1) == NOTA_OK);
    assert(nota_midi_input_enabled(engine, "合成") == 1);
    CALL(nota_midi_set_input_enabled);
    CALL(nota_midi_input_enabled);
    assert(nota_midi_mpe_bend_range(NULL) == 48);
    assert(nota_midi_set_mpe(engine, 1, 24) == NOTA_OK);
    assert(nota_midi_set_mpe(engine, 0, 97) == NOTA_ERR_INVALID_ARG);
    assert(nota_midi_mpe_enabled(engine) == 1);
    assert(nota_midi_mpe_bend_range(engine) == 24);
    CALL(nota_midi_set_mpe);
    CALL(nota_midi_mpe_enabled);
    CALL(nota_midi_mpe_bend_range);
    assert(nota_midi_apply(engine) == NOTA_OK);
    assert(nota_midi_apply(NULL) == NOTA_ERR_INVALID_ARG);
    CALL(nota_midi_apply);
    assert(nota_mpe_selftest() == 0);
    CALL(nota_mpe_selftest);
    assert(nota_engine_midi_index_selftest(35) == 0);
    assert(nota_engine_midi_index_selftest(-1) == 1);
    CALL(nota_engine_midi_index_selftest);
}

static void surface(NotaEngine* engine) {
    const uint32_t before = nota_midi_ports_generation();
    const char name[] = "確認パッド";
    const char uid[] = "test:確認パッド";
    int source = nota_midi_test_port_add(engine, name);
    assert(source == 15);
    assert(nota_midi_test_port_add(engine, name) == source);
    assert(nota_midi_test_port_add(engine, "") == -1);
    CALL(nota_midi_test_port_add);
    assert(nota_midi_port_count(engine) == 1);
    CALL(nota_midi_port_count);
    assert(nota_midi_port_source(engine, 0) == source);
    assert(nota_midi_port_source(engine, 1) == -1);
    CALL(nota_midi_port_source);
    assert(strcmp(nota_midi_port_uid(engine, 0), uid) == 0);
    CALL(nota_midi_port_uid);
    assert(strcmp(nota_midi_port_name(engine, 0), name) == 0);
    CALL(nota_midi_port_name);
    assert(strcmp(nota_midi_port_output_uid(engine, 0), uid) == 0);
    CALL(nota_midi_port_output_uid);
    assert(nota_midi_port_over_limit(engine, 0) == 0);
    CALL(nota_midi_port_over_limit);
    assert(nota_midi_output_count(engine) == 1);
    CALL(nota_midi_output_count);
    assert(strcmp(nota_midi_output_uid(engine, 0), uid) == 0 && !nota_midi_output_uid(engine, -1));
    CALL(nota_midi_output_uid);
    assert(strcmp(nota_midi_output_name(engine, 0), name) == 0 && !nota_midi_output_name(engine, 1));
    CALL(nota_midi_output_name);

    NotaMidiClaim claim = {source, 0, 0xb0, 2, 8};
    assert(nota_midi_set_claims(engine, &claim, 1) == NOTA_OK);
    NotaMidiClaim invalid = {-1, 1, 0, 0, 0};
    assert(nota_midi_set_claims(engine, &invalid, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_midi_set_claims(engine, NULL, 1) == NOTA_ERR_INVALID_ARG);
    CALL(nota_midi_set_claims);
    const uint8_t pair[] = {0xb2, 8, 0x40, 9, 0x20};
    assert(nota_midi_test_inject(engine, source, pair, sizeof pair) == NOTA_OK);
    int32_t events[10] = {0};
    assert(nota_midi_poll_surface_events(engine, NULL, 1) == 0);
    assert(nota_midi_poll_surface_events(engine, events, 2) == 1);
    assert(memcmp(events, (int32_t[]){source, 0xb0, 2, 8, 0x40}, 5 * sizeof *events) == 0);
    assert(nota_midi_poll_control_events(engine, events, 2) == 1);
    assert(memcmp(events, (int32_t[]){0, 2, 9, 0x20}, 4 * sizeof *events) == 0);
    nota_midi_set_learn_listening(engine, 1);
    assert(nota_midi_test_inject(engine, source, pair, 3) == NOTA_OK);
    assert(nota_midi_poll_control_events(engine, events, 2) == 1);
    assert(events[2] == 8);
    CALL(nota_midi_set_learn_listening);
    CALL(nota_midi_poll_control_events);
    CALL(nota_midi_poll_surface_events);

    const uint8_t sx[] = {0xf0, 1, 2, 0xf7};
    uint8_t bytes[16] = {0};
    int32_t received_source = -1;
    assert(nota_midi_test_inject(engine, source, sx, 2) == NOTA_OK);
    assert(nota_midi_poll_sysex(engine, &received_source, bytes, sizeof bytes) == 0);
    assert(nota_midi_test_inject(engine, source, sx + 2, 2) == NOTA_OK);
    assert(nota_midi_poll_sysex(engine, &received_source, bytes, 1) == -4);
    assert(received_source == source);
    assert(nota_midi_test_inject(engine, source, sx, sizeof sx) == NOTA_OK);
    assert(nota_midi_poll_sysex(engine, &received_source, bytes, sizeof bytes) == 4);
    assert(memcmp(bytes, sx, sizeof sx) == 0);
    CALL(nota_midi_poll_sysex);

    const uint8_t reply[] = {0x92, 36, 1};
    assert(nota_midi_send(engine, uid, reply, 2) == NOTA_ERR_INVALID_ARG);
    assert(nota_midi_send(engine, "test:missing", reply, sizeof reply) == NOTA_ERR_UNKNOWN);
    assert(nota_midi_send(engine, uid, reply, sizeof reply) == NOTA_OK);
    assert(nota_midi_test_take_sent(engine, source, bytes, 2) == 2 && memcmp(bytes, reply, 2) == 0);
    assert(nota_midi_test_take_sent(engine, source, bytes, sizeof bytes) == 1 && bytes[0] == reply[2]);
    CALL(nota_midi_test_take_sent);
    uint64_t due = 123;
    int32_t length = 0;
    assert(nota_midi_test_output_read(engine, name, bytes, 2, &due, &length, 1) == 0);
    assert(nota_midi_test_output_read(engine, name, bytes, sizeof bytes, &due, &length, 1) == 1);
    assert(length == 3 && due == 0 && memcmp(bytes, reply, sizeof reply) == 0);
    CALL(nota_midi_test_output_read);

    for (int i = 0; i < 1025; i++) {
        assert(nota_midi_test_inject(engine, source, pair, 3) == NOTA_OK);
    }
    assert(nota_midi_surface_dropped(engine) >= 1);
    CALL(nota_midi_surface_dropped);
    assert(nota_midi_test_port_remove(engine, name) == NOTA_OK);
    assert(nota_midi_test_port_remove(engine, name) == NOTA_ERR_INVALID_ARG);
    CALL(nota_midi_test_port_remove);
    assert(nota_midi_ports_generation() != before);
    CALL(nota_midi_ports_generation);
    assert(nota_midi_test_inject(engine, source, pair, 3) == NOTA_ERR_INVALID_ARG);
    CALL(nota_midi_test_inject);
    assert(nota_midi_send(engine, uid, reply, sizeof reply) == NOTA_ERR_UNKNOWN);
    CALL(nota_midi_send);
    assert(nota_midi_port_count(engine) == 0);
    assert(nota_midi_test_port_add(engine, name) == source);
    assert(nota_midi_surface_selftest() == 0);
    CALL(nota_midi_surface_selftest);
}

int main(void) {
    NotaEngine* engine = nota_engine_create();
    assert(engine);
    asio_capability(engine);
    device_settings(engine);
    midi_settings(engine);
    surface(engine);
    printf("layout NotaMidiClaim %zu %zu source=%zu whole_port=%zu status=%zu channel=%zu data1=%zu\n",
        sizeof(NotaMidiClaim), _Alignof(NotaMidiClaim), offsetof(NotaMidiClaim, source),
        offsetof(NotaMidiClaim, whole_port), offsetof(NotaMidiClaim, status),
        offsetof(NotaMidiClaim, channel), offsetof(NotaMidiClaim, data1));
    nota_engine_destroy(engine);
    assert(nota_audio_set_buffer_frames(engine, 256) == NOTA_ERR_INVALID_ARG);
    return 0;
}
