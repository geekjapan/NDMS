// SPDX-License-Identifier: AGPL-3.0-only
// Nota v8 fixture adapted from tests/Nota.SmokeTest/Fixtures/racks-v8/effect.bin.

#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#ifdef _WIN32
#include <windows.h>
#endif

#define CALL(function) puts("call " #function)
#define CLOSE(a, b) (fabsf((a) - (b)) < 1e-6f)

static const uint8_t rack_v8[396];

static void check_grain(const char *scratch) {
    char path[4096];
    int bytes = snprintf(path, sizeof(path), "%s/grain-retained.wav", scratch);
    assert(bytes > 0 && (size_t)bytes < sizeof(path));
    static const unsigned char header[] = {
        'R','I','F','F',36,128,0,0,'W','A','V','E',
        'f','m','t',' ',16,0,0,0,1,0,1,0,128,187,0,0,0,119,1,0,2,0,16,0,
        'd','a','t','a',0,128,0,0
    };
    FILE *file = fopen(path, "wb");
    assert(file && fwrite(header, 1, sizeof(header), file) == sizeof(header));
    for (int i = 0; i < 16384; ++i) {
        assert(fputc(0, file) == 0 && fputc(32, file) == 32);
    }
    assert(fclose(file) == 0);

    NotaEngine *engine = nota_engine_create();
    const int32_t nested_track = nota_engine_add_instrument_rack_track(engine);
    assert(nested_track > 0 && nota_rackdev_add_chain(engine, nested_track, -1, 4) == 0);
    assert(nota_rackdev_add_chain(engine, nested_track, -100000, 10) == 0);
    assert(nota_rackdev_chain_grain_set_sample(engine, nested_track, -100000, 0, path, 33) == NOTA_OK);
    NotaSamplerInfo nested;
    assert(nota_rackdev_chain_grain_info(engine, nested_track, -100000, 0, &nested) == 1 &&
           nested.sample_id > 0 && nested.root_note == 33);
    const int32_t track = nota_engine_add_instrument_rack_track(engine);
    assert(track > 0 && nota_rackdev_add_chain(engine, track, -1, 10) == 0);
    assert(nota_rackdev_add_chain(engine, track, -1, 10) == 1);
    const int64_t identity = nota_rackdev_chain_id(engine, track, -1, 1);
    const uint64_t editor_before = nota_routing_object_id(engine, track, -1, 1, 0, -1);
    NotaSamplerInfo before, first, loaded, copy, shifted;
    NotaSampleInfo metadata;
    assert(nota_rackdev_chain_grain_info(engine, track, -1, 1, &before) == 1 &&
           before.sample_id > 0 && before.root_note == 60 && before.loop == 0);
    assert(nota_sample_get_info(engine, before.sample_id, &metadata) == 1 &&
           metadata.frames > 0 && metadata.channels == 1);
    assert(nota_rackdev_chain_grain_set_sample(engine, track, -1, 2, path, 60) == NOTA_ERR_INVALID_ARG);
    assert(nota_rackdev_chain_grain_set_sample(engine, track, -1, 1, path, -20) == NOTA_OK);
    assert(nota_rackdev_chain_grain_info(engine, track, -1, 1, &first) == 1 &&
           first.sample_id != before.sample_id && first.root_note == 0);
    const uint64_t editor_first = nota_routing_object_id(engine, track, -1, 1, 0, -1);
    assert(editor_first != 0 && editor_first != editor_before);
    assert(nota_rackdev_chain_grain_set_sample(engine, track, -1, 1, path, 190) == NOTA_OK);
    const uint64_t editor_loaded = nota_routing_object_id(engine, track, -1, 1, 0, -1);
    assert(editor_loaded != 0 && editor_loaded != editor_first);
    assert(nota_rackdev_chain_grain_info(engine, track, -1, 1, &loaded) == 1 &&
           loaded.sample_id != first.sample_id && loaded.root_note == 127 && loaded.loop == 0);
    assert(identity != 0 && nota_rackdev_chain_id(engine, track, -1, 1) == identity);
    assert(nota_sample_get_info(engine, loaded.sample_id, &metadata) == 1 &&
           metadata.frames == 16384 && metadata.channels == 1 && metadata.sample_rate == 48000);
    assert(remove(path) == 0);
    float preview[4] = {0};
    assert(nota_sample_read(engine, loaded.sample_id, preview, 4) == 16384);
    assert(CLOSE(preview[0], 0.25f) && CLOSE(preview[3], 0.25f));
    assert(nota_sample_read(engine, nested.sample_id, preview, 4) == 16384 && CLOSE(preview[0], 0.25f));
    assert(nota_rackdev_chain_grain_set_sample(engine, track, -1, 1, path, 65) == NOTA_ERR_INVALID_ARG);

    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(nota_rackdev_chain_grain_info(engine, track, -1, 1, &shifted) == 1 &&
           shifted.sample_id == first.sample_id && shifted.root_note == 0 &&
           nota_routing_object_id(engine, track, -1, 1, 0, -1) == editor_first);
    assert(nota_engine_redo(engine) == NOTA_OK);
    assert(nota_rackdev_chain_grain_info(engine, track, -1, 1, &shifted) == 1 &&
           shifted.sample_id == loaded.sample_id && shifted.root_note == 127 &&
           nota_routing_object_id(engine, track, -1, 1, 0, -1) == editor_loaded);

    assert(nota_rackdev_duplicate_chain(engine, track, -1, 1) == 2);
    assert(nota_rackdev_chain_grain_info(engine, track, -1, 2, &copy) == 1 &&
           copy.sample_id != loaded.sample_id && copy.root_note == 60 && copy.loop == 0);
    assert(nota_rackdev_remove_chain(engine, track, -1, 2) == 1);
    assert(nota_sample_get_info(engine, copy.sample_id, &metadata) == 0);
    assert(nota_rackdev_remove_chain(engine, track, -1, 0) == 1);
    assert(nota_rackdev_chain_grain_info(engine, track, -1, 0, &shifted) == 1 &&
           shifted.sample_id == loaded.sample_id && nota_rackdev_chain_id(engine, track, -1, 0) == identity);

    assert(nota_engine_set_offline_render(engine, 1, 48000.0) == NOTA_OK);
    nota_rackdev_chain_instrument_param_set(engine, track, -1, 0, 22, 0.0f);
    assert(nota_track_note_on(engine, track, 60, 1.0f) == NOTA_OK);
    float block[1024];
    float sum = 0.0f;
    for (int i = 0; i < 8; ++i) {
        assert(nota_engine_render_offline(engine, block, 512) == NOTA_OK);
        for (size_t j = 0; j < sizeof(block) / sizeof(block[0]); ++j)
            sum += block[j];
    }
    assert(sum > 1.0f);
    CALL(nota_rackdev_chain_grain_set_sample);
    CALL(nota_rackdev_chain_grain_info);
    nota_engine_destroy(engine);
}

static void check_sampler_rack(NotaEngine *engine, const char *scratch) {
    const int32_t instrument_track = nota_engine_add_instrument_track(engine);
    assert(instrument_track > 0);
    assert(nota_track_set_builtin_instrument(engine, instrument_track, 3) == NOTA_OK);
    int32_t chain = nota_rackdev_add_chain(engine, instrument_track, -1, 0);
    assert(chain >= 0);
    assert(strcmp(nota_rackdev_chain_instrument_name(engine, instrument_track, -1, chain), "Nota Synth") == 0);
    CALL(nota_rackdev_chain_instrument_name);
    assert(nota_rackdev_chain_instrument_param_count(engine, instrument_track, -1, chain) == 20);
    CALL(nota_rackdev_chain_instrument_param_count);
    assert(strcmp(nota_rackdev_chain_instrument_param_id(engine, instrument_track, -1, chain, 0), "wave") == 0);
    CALL(nota_rackdev_chain_instrument_param_id);
    assert(strlen(nota_rackdev_chain_instrument_param_name(engine, instrument_track, -1, chain, 0)) > 0);
    CALL(nota_rackdev_chain_instrument_param_name);
    assert(CLOSE(nota_rackdev_chain_instrument_param_default(engine, instrument_track, -1, chain, 0), 0.0f));
    CALL(nota_rackdev_chain_instrument_param_default);
    nota_rackdev_chain_instrument_param_set(engine, instrument_track, -1, chain, 0, 0.5f);
    assert(CLOSE(nota_rackdev_chain_instrument_param_get(engine, instrument_track, -1, chain, 0), 0.5f));
    CALL(nota_rackdev_chain_instrument_param_set);
    CALL(nota_rackdev_chain_instrument_param_get);
    uint8_t state[80] = {0};
    assert(nota_rackdev_chain_instrument_get_state(engine, instrument_track, -1, chain, state, sizeof(state)) == 80);
    assert(state[2] == 0x00 && state[3] == 0x3f);
    CALL(nota_rackdev_chain_instrument_get_state);
    assert(nota_rackdev_chain_instrument_set_state_undoable(engine, instrument_track, -1, chain, state, sizeof(state)));
    assert(!nota_rackdev_chain_instrument_set_state_undoable(engine, instrument_track, -1, chain, NULL, 1));
    CALL(nota_rackdev_chain_instrument_set_state_undoable);

    static const uint8_t impulse[] = {
        'R', 'I', 'F', 'F', 52, 0, 0, 0, 'W', 'A', 'V', 'E',
        'f', 'm', 't', ' ', 16, 0, 0, 0, 1, 0, 1, 0, 0x80, 0xbb, 0, 0,
        0x00, 0x77, 0x01, 0, 2, 0, 16, 0,
        'd', 'a', 't', 'a', 16, 0, 0, 0,
        0x00, 0x40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    };
    char path[2048];
    const int length = snprintf(path, sizeof(path), "%s/impulse.wav", scratch);
    assert(length > 0 && (size_t)length < sizeof(path));
    FILE *out = fopen(path, "wb");
    assert(out && fwrite(impulse, 1, sizeof(impulse), out) == sizeof(impulse));
    assert(fclose(out) == 0);

    int32_t pad = nota_rackdev_add_sampler_chain(engine, instrument_track, -1, path, 52, 1);
    assert(pad >= 0 && nota_rackdev_chain_instrument_kind(engine, instrument_track, -1, pad) == 1);
    CALL(nota_rackdev_add_sampler_chain);
    NotaSamplerInfo info;
    assert(nota_rackdev_chain_sampler_info(engine, instrument_track, -1, pad, &info));
    assert(info.sample_id > 0 && info.root_note == 52 && info.loop == 1);
    CALL(nota_rackdev_chain_sampler_info);
    const int64_t sample = info.sample_id;
    assert(nota_rackdev_set_chain_sampler_root(engine, instrument_track, -1, pad, 71));
    assert(nota_rackdev_chain_sampler_info(engine, instrument_track, -1, pad, &info));
    assert(info.sample_id == sample && info.root_note == 71 && info.loop == 1);
    CALL(nota_rackdev_set_chain_sampler_root);
    assert(nota_rackdev_set_chain_sampler_sample(engine, instrument_track, -1, pad, path, 64));
    assert(nota_rackdev_chain_sampler_info(engine, instrument_track, -1, pad, &info));
    assert(info.sample_id == sample && info.root_note == 64 && info.loop == 0);
    CALL(nota_rackdev_set_chain_sampler_sample);
    assert(nota_rackdev_chain_sampler_play_position(engine, instrument_track, -1, pad) == -1.0f);
    assert(nota_rackdev_chain_sampler_play_position(engine, instrument_track, -1, chain) == -1.0f);

    const int32_t chamber = nota_rackdev_add_chain_device(engine, instrument_track, -1, pad, 20);
    assert(chamber == 0);
    assert(nota_rackdev_chain_device_load_file(engine, instrument_track, -1, pad, chamber, NULL)
        == NOTA_ERR_INVALID_ARG);
    assert(nota_rackdev_chain_device_load_file(engine, instrument_track, -1, -1, chamber, path)
        == NOTA_ERR_UNKNOWN);
    assert(nota_rackdev_chain_device_load_file(engine, instrument_track, -1, pad, chamber, path)
        == NOTA_OK);
    assert(nota_rackdev_chain_device_param_get(engine, instrument_track, -1, pad, chamber, 6) == 1.0f);
    char chamber_state[256];
    assert(nota_rackdev_chain_device_get_state(engine, instrument_track, -1, pad, chamber,
        (uint8_t *)chamber_state, sizeof(chamber_state)) > 12);
    assert(memcmp(chamber_state, "CHMB", 4) == 0);
    assert(nota_rackdev_chain_device_text(engine, instrument_track, -1, pad, chamber, 2,
        NULL, 0) == 7);
    char label[8];
    assert(nota_rackdev_chain_device_text(engine, instrument_track, -1, pad, chamber, 2,
        label, sizeof(label)) == 7 && strcmp(label, "impulse") == 0);
    assert(nota_rackdev_chain_device_text(engine, instrument_track, -1, pad, chamber, 2,
        label, 4) == 7 && strcmp(label, "imp") == 0);
    float wave[16] = {0};
    assert(nota_rackdev_chain_device_layer_wave(engine, instrument_track, -1, pad, chamber, 0,
        wave, 16) == 16);
    float peak = 0.0f;
    for (size_t i = 0; i < 16; ++i) peak = fmaxf(peak, wave[i]);
    assert(CLOSE(peak, 1.0f) && wave[15] == 0.0f);
    CALL(nota_rackdev_chain_device_text);
    CALL(nota_rackdev_chain_device_layer_wave);
    CALL(nota_rackdev_chain_device_load_file);

    nota_rackdev_chain_instrument_param_set(engine, instrument_track, -1, chain, 0, 0.75f);
    assert(nota_rackdev_chain_instrument_record_state_undo(engine, instrument_track, -1, chain, state, sizeof(state)));
    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(CLOSE(nota_rackdev_chain_instrument_param_get(engine, instrument_track, -1, chain, 0), 0.5f));
    CALL(nota_rackdev_chain_instrument_record_state_undo);
    assert(nota_rackdev_set_chain_instrument(engine, instrument_track, -1, chain, 2));
    assert(nota_rackdev_chain_instrument_kind(engine, instrument_track, -1, chain) == 2);
    CALL(nota_rackdev_set_chain_instrument);
    assert(nota_rack_chain_midi_add(engine, instrument_track, chain, 4) == 0);
    nota_rack_chain_midi_param_set(engine, instrument_track, chain, 0, 1, 0.375f);
    assert(nota_rackdev_chain_midi_duplicate(engine, instrument_track, -1, chain, 0) == 1);
    assert(nota_rack_chain_midi_count(engine, instrument_track, chain) == 2);
    assert(CLOSE(nota_rack_chain_midi_param_get(engine, instrument_track, chain, 1, 1), 0.375f));
    CALL(nota_rackdev_chain_midi_duplicate);

    const int32_t drum = nota_engine_add_drum_rack_track(engine);
    assert(drum > 0 && nota_rackdev_add_sampler_chain(engine, drum, -1, path, 52, 0) == 0);
    nota_rackdev_set_chain_trigger_note(engine, drum, -1, 0, 43);
    assert(nota_rackdev_chain_trigger_note(engine, drum, -1, 0) == 43);
    CALL(nota_rackdev_set_chain_trigger_note);
    CALL(nota_rackdev_chain_trigger_note);
    nota_rackdev_set_chain_choke(engine, drum, -1, 0, 2);
    assert(nota_rackdev_chain_choke(engine, drum, -1, 0) == 2);
    CALL(nota_rackdev_set_chain_choke);
    CALL(nota_rackdev_chain_choke);
    nota_rackdev_set_chain_tune(engine, drum, -1, 0, 7);
    assert(nota_rackdev_chain_tune(engine, drum, -1, 0) == 7);
    CALL(nota_rackdev_set_chain_tune);
    CALL(nota_rackdev_chain_tune);
    nota_rackdev_set_chain_decay(engine, drum, -1, 0, 0.625f);
    assert(CLOSE(nota_rackdev_chain_decay(engine, drum, -1, 0), 0.625f));
    CALL(nota_rackdev_set_chain_decay);
    CALL(nota_rackdev_chain_decay);
    nota_rackdev_set_swing(engine, drum, -1, 0.375f);
    assert(CLOSE(nota_rackdev_swing(engine, drum, -1), 0.375f));
    CALL(nota_rackdev_set_swing);
    CALL(nota_rackdev_swing);
    nota_rackdev_set_humanize(engine, drum, -1, 0.25f);
    assert(CLOSE(nota_rackdev_humanize(engine, drum, -1), 0.25f));
    CALL(nota_rackdev_set_humanize);
    CALL(nota_rackdev_humanize);
    assert(strcmp(nota_rackdev_chain_instrument_plugin_id(engine, drum, -1, 0), "") == 0);
    CALL(nota_rackdev_chain_instrument_plugin_id);
    printf("layout NotaSamplerInfo %zu %zu sample_id=%zu root_note=%zu loop=%zu\n",
        sizeof(NotaSamplerInfo), _Alignof(NotaSamplerInfo), offsetof(NotaSamplerInfo, sample_id),
        offsetof(NotaSamplerInfo, root_note), offsetof(NotaSamplerInfo, loop));
}

static void check_transfer(NotaEngine *engine) {
    const int32_t t = nota_engine_add_instrument_rack_track(engine);
    assert(t > 0);
    const int32_t a = nota_rackdev_add_chain(engine, t, -1, 0);
    const int32_t b = nota_rackdev_add_chain(engine, t, -1, 0);
    assert(a == 0 && b == 1);
    const int64_t aid = nota_rackdev_chain_id(engine, t, -1, a);
    const int64_t bid = nota_rackdev_chain_id(engine, t, -1, b);
    assert(aid > 0 && bid > 0 && aid != bid);
    assert(nota_rackdev_chain_id(engine, t, -1, -1) == 0);
    assert(nota_rackdev_add_chain_device(engine, t, -1, a, 4) == 0);
    nota_rackdev_chain_device_param_set(engine, t, -1, a, 0, 0, 3.25f);
    assert(nota_rackdev_chain_device_copy(engine, t, -1, a, 0));
    assert(!nota_rackdev_chain_device_copy(engine, t, -1, a, 9));
    assert(nota_rackdev_chain_midi_paste(engine, t, -1, b, 0) == -2);
    assert(nota_rackdev_chain_device_paste(engine, t, -1, b, 0) == 0);
    assert(CLOSE(nota_rackdev_chain_device_param_get(engine, t, -1, b, 0, 0), 3.25f));
    CALL(nota_rackdev_chain_device_copy);
    CALL(nota_rackdev_chain_device_paste);

    const uint64_t original = nota_routing_object_id(engine, t, -1, a, 1, 0);
    assert(original != 0);
    assert(nota_rackdev_chain_device_move_to(engine, t, -1, a, 0, a) == -1);
    assert(nota_rackdev_chain_device_move_to(engine, t, -1, a, 0, b) == 1);
    assert(nota_rackdev_chain_device_count(engine, t, -1, a) == 0);
    assert(nota_routing_object_id(engine, t, -1, b, 1, 1) == original);
    assert(nota_rackdev_chain_id(engine, t, -1, a) == aid);
    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(nota_routing_object_id(engine, t, -1, a, 1, 0) == original);
    CALL(nota_rackdev_chain_device_move_to);
    CALL(nota_rackdev_chain_id);

    assert(nota_rack_chain_midi_add(engine, t, a, 4) == 0);
    nota_rack_chain_midi_param_set(engine, t, a, 0, 1, 0.375f);
    assert(nota_rackdev_chain_midi_copy(engine, t, -1, a, 0));
    assert(nota_rackdev_chain_device_paste(engine, t, -1, b, 0) == -2);
    assert(nota_rackdev_chain_midi_paste(engine, t, -1, b, -1) == 0);
    assert(CLOSE(nota_rack_chain_midi_param_get(engine, t, b, 0, 1), 0.375f));
    const uint64_t midi = nota_routing_object_id(engine, t, -1, a, 2, 0);
    assert(midi != 0 && nota_rackdev_chain_midi_move_to(engine, t, -1, a, 0, b) == 1);
    assert(nota_routing_object_id(engine, t, -1, b, 2, 1) == midi);
    assert(nota_rack_chain_midi_count(engine, t, a) == 0);
    CALL(nota_rackdev_chain_midi_copy);
    CALL(nota_rackdev_chain_midi_paste);
    CALL(nota_rackdev_chain_midi_move_to);

    const int32_t midi_at = nota_track_add_midi_effect(engine, t, 4);
    const int32_t fx_at = nota_track_add_builtin_device(engine, t, 4);
    assert(midi_at == 0 && fx_at == 0);
    assert(nota_track_copy_devices(engine, t, &midi_at, 1, 1, &fx_at, 1) == 3);
    int32_t skipped = -1, first_midi = -2, first_fx = -2;
    assert(nota_rackdev_chain_paste_devices(engine, t, -1, a, 0, -1,
        &skipped, &first_midi, &first_fx) == 2);
    assert(skipped == 1 && first_midi == 0 && first_fx == 1);
    assert(nota_rack_chain_midi_count(engine, t, a) == 1);
    assert(nota_rackdev_chain_device_count(engine, t, -1, a) == 2);
    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(nota_rack_chain_midi_count(engine, t, a) == 0);
    assert(nota_rackdev_chain_device_count(engine, t, -1, a) == 1);
    CALL(nota_rackdev_chain_paste_devices);
}

static void check_mosaic(NotaEngine *engine, const char *scratch) {
    const int32_t t = nota_engine_add_instrument_rack_track(engine);
    const int32_t chain = nota_rackdev_add_chain(engine, t, -1, 17);
    assert(t > 0 && chain == 0 && nota_rackdev_chain_instrument_kind(engine, t, -1, chain) == 17);
    assert(!nota_rackdev_chain_mosaic_set_program(engine, t, -1, chain, NULL, 1));
    assert(!nota_rackdev_chain_mosaic_set_program(engine, t, -1, -1, "mosaic 1\n", 1));
    assert(nota_rackdev_chain_mosaic_program(engine, t, -1, chain, NULL, 0) == 0);

    char path[4096];
    int length = snprintf(path, sizeof(path), "%s/impulse.wav", scratch);
    assert(length > 0 && (size_t)length < sizeof(path));
#ifdef _WIN32
    // Mosaic stores the canonical Windows path, including the device prefix.
    wchar_t wide_path[4096], canonical[4096];
    assert(MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, wide_path, 4096) > 0);
    HANDLE file = CreateFileW(wide_path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                              NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    assert(file != INVALID_HANDLE_VALUE);
    DWORD final_length = GetFinalPathNameByHandleW(file, canonical, 4096, FILE_NAME_NORMALIZED);
    assert(CloseHandle(file));
    assert(final_length > 0 && final_length < 4096);
    assert(WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, canonical, -1, path,
                               sizeof(path), NULL, NULL) > 0);
#endif
    char program[4096];
    const int bytes = snprintf(program, sizeof(program),
        "mosaic 1\nfile %s\ngroup\nzone f=0 root=63\n", path);
    assert(bytes > 4 && (size_t)bytes < sizeof(program));
    assert(nota_rackdev_chain_mosaic_set_program(engine, t, -1, chain, program, 1));
    assert(nota_rackdev_chain_mosaic_program(engine, t, -1, chain, NULL, 0) == bytes);
    char exact[sizeof(program) + 1];
    memset(exact, 0x45, sizeof(exact));
    assert(nota_rackdev_chain_mosaic_program(engine, t, -1, chain, exact, 4) == bytes);
    assert(memcmp(exact, "mosaE", 5) == 0);
    assert(nota_rackdev_chain_mosaic_program(engine, t, -1, chain, exact, sizeof(exact)) == bytes);
    assert(memcmp(exact, program, (size_t)bytes) == 0 && exact[bytes] == 'E');
    NotaMosaicStatus status;
    assert(!nota_rackdev_chain_mosaic_status(engine, t, -1, chain, NULL));
    assert(nota_rackdev_chain_mosaic_status(engine, t, -1, chain, &status) == 1);
    for (unsigned tries = 0; status.state == 1 && tries < 200; ++tries) {
        const struct timespec delay = {0, 5000000};
        nanosleep(&delay, NULL);
        assert(nota_rackdev_chain_mosaic_status(engine, t, -1, chain, &status) == 1);
    }
    assert(status.state == 2 && status.files_done == 1 && status.files_total == 1 &&
        status.missing == 0 && status.zones == 1 && status.serial > 0 &&
        status.disk_done == status.disk_total && status.disk_total > 0 && status.ram_bytes > 0);
    const int64_t zone_id = nota_rackdev_chain_mosaic_zone_sample_id(engine, t, -1, chain, 0);
    assert(zone_id > 0 && nota_rackdev_chain_mosaic_zone_sample_id(engine, t, -1, chain, 0) == zone_id);
    assert(nota_rackdev_chain_mosaic_zone_sample_id(engine, t, -1, chain, -1) == 0);
    printf("layout NotaMosaicStatus %zu %zu state=%zu files_done=%zu files_total=%zu missing=%zu "
           "zones=%zu serial=%zu disk_done=%zu disk_total=%zu ram_bytes=%zu\n",
        sizeof(NotaMosaicStatus), _Alignof(NotaMosaicStatus), offsetof(NotaMosaicStatus, state),
        offsetof(NotaMosaicStatus, files_done), offsetof(NotaMosaicStatus, files_total),
        offsetof(NotaMosaicStatus, missing), offsetof(NotaMosaicStatus, zones), offsetof(NotaMosaicStatus, serial),
        offsetof(NotaMosaicStatus, disk_done), offsetof(NotaMosaicStatus, disk_total),
        offsetof(NotaMosaicStatus, ram_bytes));
    CALL(nota_rackdev_chain_mosaic_status);
    CALL(nota_rackdev_chain_mosaic_zone_sample_id);
    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(nota_rackdev_chain_mosaic_program(engine, t, -1, chain, NULL, 0) == 0);
    assert(nota_rackdev_chain_mosaic_status(engine, t, -1, chain, &status) && status.state == 0);
    assert(nota_rackdev_chain_mosaic_zone_sample_id(engine, t, -1, chain, 0) == 0);
    CALL(nota_rackdev_chain_mosaic_set_program);
    CALL(nota_rackdev_chain_mosaic_program);
}

static void check_live_readback(NotaEngine *engine, const char *scratch) {
    char path[2048];
    const int bytes = snprintf(path, sizeof(path), "%s/readback.wav", scratch);
    assert(bytes > 0 && (size_t)bytes < sizeof(path));
    const uint8_t header[] = {
        'R','I','F','F',36,32,0,0,'W','A','V','E','f','m','t',' ',16,0,0,0,
        1,0,1,0,0x80,0xbb,0,0,0x00,0x77,0x01,0,2,0,16,0,'d','a','t','a',0,32,0,0
    };
    const uint8_t impulse[] = {0, 64, 0, 0};
    FILE *file = fopen(path, "wb");
    assert(file && fwrite(header, 1, sizeof(header), file) == sizeof(header));
    assert(fwrite(impulse, 1, sizeof(impulse), file) == sizeof(impulse));
    for (int i = 0; i < 4094; ++i) {
        assert(fputc(0, file) == 0 && fputc(0, file) == 0);
    }
    assert(fclose(file) == 0);
    const int32_t track = nota_engine_add_instrument_rack_track(engine);
    assert(track > 0 && nota_rack_add_chain(engine, track, 0) == 0);
    const int32_t sample = nota_rack_add_sampler_chain(engine, track, path, 60, 0);
    assert(sample == 1);
    const int32_t pentad = nota_rack_add_chain(engine, track, 14);
    const int32_t grain = nota_rack_add_chain(engine, track, 10);
    assert(pentad == 2 && grain == 3);
    const int32_t midi = nota_track_add_midi_effect(engine, track, 6);
    const int32_t audio = nota_track_add_builtin_device(engine, track, 5);
    assert(midi == 0 && audio == 0);
    const int32_t compressor = nota_rackdev_add_chain_device(engine, track, audio, 0, 1);
    const int32_t pan = nota_rackdev_add_chain_device(engine, track, audio, 0, 9);
    assert(compressor == 0 && pan == 1);
    nota_rackdev_chain_device_param_set(engine, track, audio, 0, pan, 1, 1.0f);
    nota_rackdev_chain_device_param_set(engine, track, audio, 0, pan, 4, 0.5f);
    nota_rackdev_chain_device_param_set(engine, track, audio, 0, compressor, 0, -54.0f);
    nota_rackdev_set_chain_select(engine, track, audio, 0.625f);
    assert(nota_rackdev_live_selector(engine, track, audio) == 0.5f);
    assert(nota_rack_chain_sampler_play_position(engine, track, sample) == -1.0f);
    assert(nota_rack_chain_instrument_voice_count(engine, track, pentad) == 0);
    assert(nota_rack_chain_instrument_voice_count(engine, track, 9) == -1);
    assert(nota_engine_set_offline_render(engine, 1, 48000.0) == NOTA_OK);
    assert(nota_track_note_on(engine, track, 60, 0.75f) == NOTA_OK);
    float output[128] = {0};
    assert(nota_engine_render_offline(engine, output, 64) == NOTA_OK);
    assert(nota_rack_chain_meter(engine, track, 0) > 0.0f);
    assert(nota_rackdev_chain_meter(engine, track, audio, 0) > 0.0f);
    assert(nota_rackdev_live_selector(engine, track, audio) == 0.625f);
    assert(nota_midirack_chain_activity(engine, track, midi, 0) > 0.0f);
    const float position = nota_rack_chain_sampler_play_position(engine, track, sample);
    assert(position > 0.0f && position < 1.0f);
    assert(nota_rackdev_chain_sampler_play_position(engine, track, -1, sample) == position);
    assert(nota_rack_chain_instrument_voice_count(engine, track, pentad) > 0);
    assert(nota_rackdev_chain_instrument_voice_count(engine, track, -1, pentad) ==
        nota_rack_chain_instrument_voice_count(engine, track, pentad));
    int32_t pitches[2] = {-2, -2};
    assert(nota_rack_chain_instrument_held_notes(engine, track, pentad, NULL, 2) == 0);
    assert(nota_rack_chain_instrument_held_notes(engine, track, pentad, pitches, 1) == 1);
    assert(pitches[0] == 60 && pitches[1] == -2);
    assert(nota_rackdev_chain_instrument_held_notes(engine, track, -1, pentad, pitches, 2) == 1);
    assert(pitches[0] == 60 && pitches[1] == -2);
    for (int i = 0; i < 32; ++i) {
        assert(nota_engine_render_offline(engine, output, 64) == NOTA_OK);
    }
    float envelope[14];
    assert(nota_rackdev_chain_device_scope(engine, track, audio, 0, compressor, NULL, 14) == 0);
    assert(nota_rackdev_chain_device_scope(engine, track, audio, 0, compressor, envelope, 13) == 0);
    assert(nota_rackdev_chain_device_scope(engine, track, audio, 0, compressor, envelope, 14) == 14);
    assert(envelope[0] > 0.0f && envelope[4] > 0.0f && envelope[8] == 48000.0f);
    assert(nota_rackdev_chain_device_gain_reduction(engine, track, audio, 0, compressor) == envelope[4]);
    char live_text[512];
    assert(nota_rackdev_chain_device_text(engine, track, audio, 0, compressor, 0,
                                        live_text, sizeof(live_text)) > 0);
    const char *gr = strstr(live_text, " - GR ");
    float text_gain = 0.0f;
    assert(gr && sscanf(gr, " - GR %f dB", &text_gain) == 1);
    assert(text_gain > 0.0f && fabsf(text_gain - envelope[4]) <= 0.051f);
    float pan_scope[32];
    assert(nota_rackdev_chain_device_scope(engine, track, audio, 0, pan, pan_scope, 32) == 32);
    assert(fabsf(pan_scope[5]) > 0.001f && fabsf(pan_scope[5]) <= 1.0f && pan_scope[11] == 48000.0f);
    assert(CLOSE(nota_rackdev_chain_device_gain_reduction(engine, track, audio, 0, pan),
        0.5f + 0.5f * (pan_scope[4] - pan_scope[3])));

    const float phase_before = pan_scope[6];
    nota_rackdev_chain_device_action(engine, track, audio, 0, pan, 99, 0, 0.0f);
    assert(nota_engine_render_offline(engine, output, 64) == NOTA_OK);
    assert(nota_rackdev_chain_device_scope(engine, track, audio, 0, pan, pan_scope, 32) == 32);
    assert(pan_scope[6] >= phase_before);
    nota_rackdev_chain_device_action(engine, track, audio, 0, pan, 0, 0, 0.0f);
    assert(nota_engine_render_offline(engine, output, 64) == NOTA_OK);
    assert(nota_rackdev_chain_device_scope(engine, track, audio, 0, pan, pan_scope, 32) == 32);
    assert(pan_scope[6] < phase_before);
    CALL(nota_rackdev_chain_device_action);

    float grains[17];
    assert(nota_rack_chain_instrument_scope(engine, track, grain, NULL, 17) == 0);
    assert(nota_rack_chain_instrument_scope(engine, track, grain, grains, 1) == 0);
    const int n = nota_rack_chain_instrument_scope(engine, track, grain, grains, 17);
    assert(n >= 5 && n == 2 + 3 * (int)grains[1] && grains[0] >= 1.0f);
    assert(isfinite(grains[2]) && fabsf(grains[3]) <= 1.0f && grains[4] >= 0.0f);
    float exact_grain[5];
    assert(nota_rackdev_chain_instrument_scope(engine, track, -1, grain, exact_grain, 5) == 5);
    assert(exact_grain[1] == 1.0f && CLOSE(exact_grain[2], grains[2]));
    assert(nota_track_note_off(engine, track, 60) == NOTA_OK);
    CALL(nota_rack_chain_instrument_scope);
    CALL(nota_rackdev_chain_instrument_scope);
    CALL(nota_rackdev_chain_device_gain_reduction);
    CALL(nota_rackdev_chain_device_scope);
    CALL(nota_rack_chain_instrument_voice_count);
    CALL(nota_rackdev_chain_instrument_voice_count);
    CALL(nota_rack_chain_instrument_held_notes);
    CALL(nota_rackdev_chain_instrument_held_notes);
    CALL(nota_rack_chain_meter);
    CALL(nota_rackdev_chain_meter);
    CALL(nota_rackdev_live_selector);
    CALL(nota_midirack_chain_activity);
    CALL(nota_rack_chain_sampler_play_position);
    CALL(nota_rackdev_chain_sampler_play_position);
}

static void check_sampler_action(const char *scratch) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    const int32_t track = nota_engine_add_instrument_rack_track(engine);
    char path[2048];
    const int bytes = snprintf(path, sizeof(path), "%s/readback.wav", scratch);
    assert(bytes > 0 && (size_t)bytes < sizeof(path));
    const int32_t sample = nota_rack_add_sampler_chain(engine, track, path, 60, 0);
    assert(track > 0 && sample == 0);
    assert(nota_engine_set_offline_render(engine, 1, 48000.0) == NOTA_OK);
    float output[128] = {0};
    nota_rack_chain_instrument_action(engine, track, sample, 1, 128, 0.0f);
    assert(nota_engine_render_offline(engine, output, 64) == NOTA_OK);
    assert(nota_rack_chain_sampler_play_position(engine, track, sample) == -1.0f);
    nota_rack_chain_instrument_action(engine, track, sample, 1, 60, 0.0f);
    assert(nota_engine_render_offline(engine, output, 64) == NOTA_OK);
    assert(nota_rack_chain_sampler_play_position(engine, track, sample) > 0.0f);
    float peak = 0.0f;
    for (size_t i = 0; i < 128; ++i) peak = fmaxf(peak, fabsf(output[i]));
    assert(peak > 0.0f);
    for (int n = 0; n < 72; ++n)
        assert(nota_engine_render_offline(engine, output, 64) == NOTA_OK);
    assert(nota_rack_chain_sampler_play_position(engine, track, sample) == -1.0f);
    nota_rackdev_chain_instrument_action(engine, track, -1, sample, 1, 62, 0.0f);
    assert(nota_engine_render_offline(engine, output, 64) == NOTA_OK);
    assert(nota_rackdev_chain_sampler_play_position(engine, track, -1, sample) > 0.0f);
    nota_engine_destroy(engine);
    CALL(nota_rack_chain_instrument_action);
    CALL(nota_rackdev_chain_instrument_action);
}

static void check_nested_midi_observation(NotaEngine *engine) {
    const int32_t instrument = nota_engine_add_instrument_rack_track(engine);
    assert(instrument > 0 && nota_rack_add_chain(engine, instrument, 0) == 0);
    assert(nota_rack_chain_midi_add(engine, instrument, 0, 4) == 0);
    assert(nota_rack_chain_midi_add(engine, instrument, 0, 0) == 1);
    nota_rack_chain_midi_param_set(engine, instrument, 0, 1, 9, 1.0f);
    const int32_t midi = nota_engine_add_instrument_track(engine);
    const int32_t device = nota_track_add_midi_effect(engine, midi, 6);
    assert(midi > 0 && device == 0);
    assert(nota_midirack_chain_device_add(engine, midi, device, 0, 4) == 0);
    assert(nota_midirack_chain_device_add(engine, midi, device, 0, 0) == 1);
    nota_midirack_chain_device_param_set(engine, midi, device, 0, 1, 9, 1.0f);

    assert(nota_rack_chain_midi_last_in(engine, instrument, 0, 0) == -1);
    assert(nota_midirack_chain_device_last_in(engine, midi, device, 0, 0) == -1);
    assert(nota_engine_set_offline_render(engine, 1, 48000.0) == NOTA_OK);
    assert(nota_track_note_on(engine, instrument, 60, 0.75f) == NOTA_OK);
    assert(nota_track_note_on(engine, midi, 63, 0.75f) == NOTA_OK);
    float frames[1024] = {0};
    for (int i = 0; i < 36; ++i) {
        assert(nota_engine_render_offline(engine, frames, 512) == NOTA_OK);
    }
    assert(nota_rack_chain_midi_last_in(engine, instrument, 0, 0) == 95);
    assert(nota_rack_chain_midi_last_out(engine, instrument, 0, 0) > 0);
    assert(nota_midirack_chain_device_last_in(engine, midi, device, 0, 0) == 95);
    assert(nota_midirack_chain_device_last_out(engine, midi, device, 0, 0) > 0);
    float a[8] = {0}, b[8] = {0};
    assert(nota_rack_chain_midi_scope(engine, instrument, 0, 1, NULL, 8) == 0);
    assert(nota_rack_chain_midi_scope(engine, instrument, 0, 1, a, 8) == 5);
    assert(nota_midirack_chain_device_scope(engine, midi, device, 0, 1, b, 8) == 5);
    assert(a[1] > 0 && a[2] > 0 && a[4] == 60);
    assert(b[1] > 0 && b[2] > 0 && b[4] == 63);
    nota_rack_chain_midi_command(engine, instrument, 0, 1, 1);
    nota_midirack_chain_device_command(engine, midi, device, 0, 1, 1);
    assert(nota_engine_render_offline(engine, frames, 32) == NOTA_OK);
    assert(nota_rack_chain_midi_scope(engine, instrument, 0, 1, a, 8) == 5);
    assert(nota_midirack_chain_device_scope(engine, midi, device, 0, 1, b, 8) == 5);
    assert(a[1] == 0 && a[2] > 0);
    assert(b[1] == 0 && b[2] > 0);
    assert(nota_track_note_off(engine, instrument, 60) == NOTA_OK);
    assert(nota_track_note_off(engine, midi, 63) == NOTA_OK);
    CALL(nota_rack_chain_midi_last_in);
    CALL(nota_rack_chain_midi_last_out);
    CALL(nota_rack_chain_midi_scope);
    CALL(nota_rack_chain_midi_command);
    CALL(nota_midirack_chain_device_last_in);
    CALL(nota_midirack_chain_device_last_out);
    CALL(nota_midirack_chain_device_scope);
    CALL(nota_midirack_chain_device_command);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    NotaEngine *engine = nota_engine_create();
    assert(engine != NULL);
    int32_t track = nota_engine_add_audio_track(engine);
    int32_t rack = nota_track_add_builtin_device(engine, track, 5);
    assert(track > 0 && rack == 0);
    nota_device_set_state(engine, track, rack, rack_v8, (int32_t)sizeof(rack_v8));
    assert(nota_rackdev_chain_count(engine, track, rack) == 2);
    assert(nota_rackdev_chain_count(engine, -999, rack) == 0);
    CALL(nota_rackdev_chain_count);
    assert(nota_rackdev_mode(engine, track, rack) == 2);
    assert(CLOSE(nota_rackdev_chain_select(engine, track, rack), 0.3f));
    assert(CLOSE(nota_rackdev_volume(engine, track, rack), 0.9f));
    assert(CLOSE(nota_rackdev_drywet(engine, track, rack), 0.7f));
    assert(nota_rackdev_pdc(engine, track, rack));
    int32_t zone_lo = -1, zone_hi = -1;
    nota_rackdev_chain_zone(engine, track, rack, 0, &zone_lo, &zone_hi);
    assert(zone_lo == 0 && zone_hi == 63);
    assert(strcmp(nota_rackdev_macro_name(engine, track, rack, 0), "Tone") == 0);
    CALL(nota_rackdev_macro_name);
    assert(nota_rackdev_mapping_count(engine, track, rack) == 1);
    assert(nota_rackdev_mapping_curve(engine, track, rack, 0) == 3);
    assert(nota_rackdev_chain_device_count(engine, track, rack, 0) == 1);
    assert(nota_rackdev_chain_device_builtin_kind(engine, track, rack, 0, 0) == 4);
    CALL(nota_rackdev_chain_device_builtin_kind);
    assert(strcmp(nota_rackdev_chain_device_name(engine, track, rack, 0, 0), "Nota Utility") == 0);
    CALL(nota_rackdev_chain_device_name);
    assert(nota_rackdev_chain_device_param_count(engine, track, rack, 0, 0) > 10);
    CALL(nota_rackdev_chain_device_param_count);
    assert(strcmp(nota_rackdev_chain_device_param_name(engine, track, rack, 0, 0, 0), "Gain") == 0);
    CALL(nota_rackdev_chain_device_param_name);
    assert(CLOSE(nota_rackdev_chain_device_param_min(engine, track, rack, 0, 0, 0), -24.0f));
    assert(CLOSE(nota_rackdev_chain_device_param_max(engine, track, rack, 0, 0, 0), 24.0f));
    CALL(nota_rackdev_chain_device_param_min);
    CALL(nota_rackdev_chain_device_param_max);
    assert(CLOSE(nota_rackdev_chain_device_param_get(engine, track, rack, 0, 0, 0), -6.0f));
    int32_t chain = nota_rackdev_add_chain(engine, track, rack, -1);
    assert(chain == 2);
    int32_t empty = nota_rackdev_add_chain(engine, track, rack, 0);
    assert(empty == 3 && nota_rackdev_chain_instrument_kind(engine, track, rack, empty) == -2);
    assert(nota_rackdev_remove_chain(engine, track, rack, empty));
    CALL(nota_rackdev_add_chain);
    assert(nota_rackdev_chain_instrument_kind(engine, track, rack, chain) == -2);
    assert(nota_rackdev_chain_instrument_kind(engine, track, rack, -1) == -2);
    CALL(nota_rackdev_chain_instrument_kind);
    assert(nota_rackdev_add_chain_device(engine, track, rack, chain, 4) == 0);
    assert(nota_rackdev_add_chain_device(engine, track, rack, chain, 5) == -1);
    CALL(nota_rackdev_add_chain_device);
    nota_rackdev_chain_device_param_set(engine, track, rack, chain, 0, 0, 200.0f);
    assert(CLOSE(nota_rackdev_chain_device_param_get(engine, track, rack, chain, 0, 0), 24.0f));
    nota_rackdev_chain_device_param_set(engine, track, rack, chain, 0, 0, NAN);
    assert(CLOSE(nota_rackdev_chain_device_param_get(engine, track, rack, chain, 0, 0), 24.0f));
    CALL(nota_rackdev_chain_device_param_get);
    CALL(nota_rackdev_chain_device_param_set);

    nota_rackdev_set_chain_device_bypassed(engine, track, rack, chain, 0, 1);
    assert(nota_rackdev_chain_device_bypassed(engine, track, rack, chain, 0) == 1);
    CALL(nota_rackdev_set_chain_device_bypassed);
    CALL(nota_rackdev_chain_device_bypassed);
    assert(nota_rackdev_chain_device_duplicate(engine, track, rack, chain, 0) == 1);
    assert(nota_rackdev_chain_device_count(engine, track, rack, chain) == 2);
    assert(nota_rackdev_chain_device_bypassed(engine, track, rack, chain, 1));
    CALL(nota_rackdev_chain_device_duplicate);
    nota_rackdev_set_chain_device_bypassed(engine, track, rack, chain, 1, 0);
    assert(nota_rackdev_move_chain_device(engine, track, rack, chain, 1, 0) == 1);
    assert(!nota_rackdev_chain_device_bypassed(engine, track, rack, chain, 0));
    CALL(nota_rackdev_move_chain_device);
    assert(nota_rackdev_remove_chain_device(engine, track, rack, chain, 0) == 1);
    assert(nota_rackdev_chain_device_count(engine, track, rack, chain) == 1);
    assert(nota_rackdev_chain_device_bypassed(engine, track, rack, chain, 0));
    CALL(nota_rackdev_remove_chain_device);
    CALL(nota_rackdev_chain_device_count);

    int32_t mapping = nota_rackdev_add_macro_mapping(engine, track, rack, 1, chain, 0, 0, -12.0f, 12.0f);
    assert(mapping == 1);
    CALL(nota_rackdev_add_macro_mapping);
    assert(nota_rackdev_set_mapping_curve(engine, track, rack, mapping, 2));
    assert(nota_rackdev_mapping_curve(engine, track, rack, mapping) == 2);
    CALL(nota_rackdev_set_mapping_curve);
    CALL(nota_rackdev_mapping_curve);
    assert(nota_rackdev_set_mapping_range(engine, track, rack, mapping, -8.0f, 8.0f));
    float lo = 0.0f, hi = 0.0f;
    int32_t macro = -1, dst_chain = -1, slot = -1, param = -1;
    assert(nota_rackdev_mapping_info(engine, track, rack, mapping, &macro, &dst_chain, &slot, &param, &lo, &hi));
    assert(macro == 1 && dst_chain == chain && slot == 0 && param == 0 && CLOSE(lo, -8.f) && CLOSE(hi, 8.f));
    CALL(nota_rackdev_mapping_info);
    CALL(nota_rackdev_set_mapping_range);
    nota_rackdev_macro_set(engine, track, rack, 1, 0.25f);
    assert(CLOSE(nota_rackdev_macro_get(engine, track, rack, 1), 0.25f));
    assert(CLOSE(nota_rackdev_chain_device_param_get(engine, track, rack, chain, 0, 0), 0.0f));
    CALL(nota_rackdev_macro_get);
    CALL(nota_rackdev_macro_set);
    assert(nota_rackdev_remove_mapping(engine, track, rack, mapping));
    assert(nota_rackdev_mapping_count(engine, track, rack) == 1);
    CALL(nota_rackdev_remove_mapping);
    CALL(nota_rackdev_mapping_count);

    nota_rackdev_set_chain_name(engine, track, rack, chain, "チェーン");
    assert(strcmp(nota_rackdev_chain_name(engine, track, rack, chain), "チェーン") == 0);
    CALL(nota_rackdev_set_chain_name);
    CALL(nota_rackdev_chain_name);
    nota_rackdev_set_macro_name(engine, track, rack, 1, "幅");
    assert(strcmp(nota_rackdev_macro_name(engine, track, rack, 1), "幅") == 0);
    CALL(nota_rackdev_set_macro_name);
    nota_rackdev_set_chain_gain(engine, track, rack, chain, 0.75f);
    assert(CLOSE(nota_rackdev_chain_gain(engine, track, rack, chain), 0.75f));
    CALL(nota_rackdev_set_chain_gain);
    CALL(nota_rackdev_chain_gain);
    nota_rackdev_set_chain_pan(engine, track, rack, chain, -4.0f);
    assert(CLOSE(nota_rackdev_chain_pan(engine, track, rack, chain), -1.0f));
    CALL(nota_rackdev_set_chain_pan);
    CALL(nota_rackdev_chain_pan);
    nota_rackdev_set_chain_zone(engine, track, rack, chain, 32, 55);
    nota_rackdev_chain_zone(engine, track, rack, chain, &zone_lo, &zone_hi);
    assert(zone_lo == 32 && zone_hi == 55);
    CALL(nota_rackdev_set_chain_zone);
    CALL(nota_rackdev_chain_zone);
    nota_rackdev_set_chain_mute(engine, track, rack, chain, 1);
    assert(nota_rackdev_chain_mute(engine, track, rack, chain));
    CALL(nota_rackdev_set_chain_mute);
    CALL(nota_rackdev_chain_mute);
    nota_rackdev_set_chain_solo(engine, track, rack, chain, 1);
    assert(nota_rackdev_chain_solo(engine, track, rack, chain));
    CALL(nota_rackdev_set_chain_solo);
    CALL(nota_rackdev_chain_solo);

    int32_t copy = nota_rackdev_duplicate_chain(engine, track, rack, chain);
    assert(copy == 3 && nota_rackdev_chain_count(engine, track, rack) == 4);
    assert(strcmp(nota_rackdev_chain_name(engine, track, rack, copy), "チェーン") == 0);
    CALL(nota_rackdev_duplicate_chain);
    assert(nota_rackdev_remove_chain(engine, track, rack, chain));
    assert(nota_rackdev_chain_count(engine, track, rack) == 3);
    assert(strcmp(nota_rackdev_chain_name(engine, track, rack, chain), "チェーン") == 0);
    CALL(nota_rackdev_remove_chain);

    nota_rackdev_set_mode(engine, track, rack, 1);
    assert(nota_rackdev_mode(engine, track, rack) == 1);
    CALL(nota_rackdev_set_mode);
    CALL(nota_rackdev_mode);
    nota_rackdev_set_volume(engine, track, rack, 0.625f);
    assert(CLOSE(nota_rackdev_volume(engine, track, rack), 0.625f));
    CALL(nota_rackdev_set_volume);
    CALL(nota_rackdev_volume);
    nota_rackdev_set_drywet(engine, track, rack, 0.375f);
    assert(CLOSE(nota_rackdev_drywet(engine, track, rack), 0.375f));
    CALL(nota_rackdev_set_drywet);
    CALL(nota_rackdev_drywet);
    nota_rackdev_set_chain_select(engine, track, rack, 0.125f);
    assert(CLOSE(nota_rackdev_chain_select(engine, track, rack), 0.125f));
    CALL(nota_rackdev_set_chain_select);
    CALL(nota_rackdev_chain_select);
    nota_rackdev_set_sel_follow(engine, track, rack, 1);
    assert(nota_rackdev_sel_follow(engine, track, rack));
    CALL(nota_rackdev_set_sel_follow);
    CALL(nota_rackdev_sel_follow);
    nota_rackdev_set_pdc(engine, track, rack, 0);
    assert(!nota_rackdev_pdc(engine, track, rack));
    CALL(nota_rackdev_set_pdc);
    CALL(nota_rackdev_pdc);
    int32_t size = nota_device_get_state(engine, track, rack, NULL, 0);
    assert(size > 8);
    uint8_t *bytes = malloc((size_t)size);
    assert(bytes);
    assert(nota_device_get_state(engine, track, rack, bytes, size) == size);
    assert(memcmp(bytes, "NRK1", 4) == 0);
    int32_t restored = nota_track_add_builtin_device(engine, track, 5);
    assert(restored == 1);
    nota_device_set_state(engine, track, restored, bytes, size);
    free(bytes);
    assert(nota_rackdev_chain_count(engine, track, restored) == 3);
    assert(nota_rackdev_mode(engine, track, restored) == 1);
    assert(CLOSE(nota_rackdev_volume(engine, track, restored), 0.625f));
    assert(strcmp(nota_rackdev_chain_name(engine, track, restored, 2), "チェーン") == 0);
    assert(nota_rackdev_checkpoint(engine, track, rack));
    nota_rackdev_set_chain_select(engine, track, rack, 0.625f);
    assert(CLOSE(nota_rackdev_chain_select(engine, track, rack), 0.625f));
    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(CLOSE(nota_rackdev_chain_select(engine, track, rack), 0.125f));
    CALL(nota_rackdev_checkpoint);

    const int32_t eq = nota_rackdev_add_chain_device(engine, track, rack, 0, 0);
    assert(eq == 1);
    const uint8_t annotation[37] = {'N', 'E', 'Q', '1', 1, 0, 'X'};
    uint8_t readback[sizeof(annotation)] = {0};
    assert(nota_rackdev_chain_device_set_state(engine, track, rack, 0, eq, NULL, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_rackdev_chain_device_set_state(engine, track, rack, 0, eq, annotation, sizeof(annotation)) == NOTA_OK);
    assert(nota_rackdev_chain_device_get_state(engine, track, rack, 0, eq, NULL, 0) == sizeof(annotation));
    assert(nota_rackdev_chain_device_get_state(engine, track, rack, 0, eq, readback, sizeof(readback)) == sizeof(readback));
    assert(memcmp(readback, annotation, sizeof(readback)) == 0);
    CALL(nota_rackdev_chain_device_get_state);
    CALL(nota_rackdev_chain_device_set_state);

    assert(nota_rackdev_chain_meter(engine, track, rack, 0) == 0.0f);
    assert(nota_rackdev_chain_meter(engine, track, rack, -1) == 0.0f);
    assert(nota_rackdev_live_selector(engine, track, rack) == 0.5f);
    check_sampler_rack(engine, argv[1]);
    check_transfer(engine);
    check_mosaic(engine, argv[1]);
    check_live_readback(engine, argv[1]);
    check_sampler_action(argv[1]);
    check_nested_midi_observation(engine);
    check_grain(argv[1]);
    assert(nota_engine_rack_device_selftest(NULL) == 0 && nota_engine_rack_device_selftest(engine) == 1);
    assert(nota_engine_drum_rack_selftest(NULL) == 0 && nota_engine_drum_rack_selftest(engine) == 1);
    CALL(nota_engine_rack_device_selftest);
    CALL(nota_engine_drum_rack_selftest);
    nota_engine_destroy(engine);
    return 0;
}

static const uint8_t rack_v8[396] = {
    0x4e, 0x52, 0x4b, 0x31, 0x08, 0x00, 0x00, 0x00, 0xcd, 0xcc, 0xcc, 0x3e, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x66, 0x66, 0x66, 0x3f, 0x00, 0x00, 0x00, 0x00,
    0x04, 0x00, 0x00, 0x00, 0x54, 0x6f, 0x6e, 0x65, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
    0x33, 0x33, 0x33, 0x3f, 0x01, 0x9a, 0x99, 0x99, 0x3e, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x40, 0xc1, 0x00, 0x00, 0x40, 0x41, 0x03, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x80, 0x3f, 0x9a, 0x99, 0x99, 0xbe, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00,
    0x7f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00,
    0x00, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc8,
    0x42, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x42, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x60, 0xc1, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0xbf, 0x33, 0x33, 0x33, 0x3f, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x7f, 0x00, 0x00, 0x00, 0x1e,
    0x00, 0x00, 0x00, 0x7f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x80, 0x3f, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x80, 0x3f, 0xcd, 0xcc, 0x4c, 0x3f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xb7, 0x62, 0xdf, 0x3e, 0x6f, 0xf0, 0xe5, 0x3e,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3f, 0x00, 0x00, 0x80, 0x3f,
};
