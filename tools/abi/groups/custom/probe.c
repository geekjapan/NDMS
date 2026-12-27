/* SPDX-License-Identifier: AGPL-3.0-only */
#include "nota/nota_engine.h"
#include "fixtures.h"
#include "../../probe_paths.h"
#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CALL(fn) puts("call " #fn)

static void riff16(FILE* file, unsigned value) {
    assert(fputc((int)(value & 255u), file) >= 0);
    assert(fputc((int)(value >> 8), file) >= 0);
}

static void riff32(FILE* file, unsigned value) {
    riff16(file, value & 65535u);
    riff16(file, value >> 16);
}

static void write_test_wave(const char* root, char path[4096]) {
    int size = snprintf(path, 4096, "%s/合成.wav", root);
    assert(size > 0 && size < 4096);
    FILE* file = probe_fopen(path, "wb");
    assert(file != NULL);
    assert(fwrite("RIFF", 1, 4, file) == 4);
    riff32(file, 36 + 4096 * 4);
    assert(fwrite("WAVEfmt ", 1, 8, file) == 8);
    riff32(file, 16);
    riff16(file, 1);
    riff16(file, 2);
    riff32(file, 48000);
    riff32(file, 192000);
    riff16(file, 4);
    riff16(file, 16);
    assert(fwrite("data", 1, 4, file) == 4);
    riff32(file, 4096 * 4);
    for (int i = 0; i < 4096; ++i) {
        riff16(file, 4096);
        riff16(file, 8192);
    }
    assert(fclose(file) == 0);
}

static void presets(NotaEngine* engine, int track) {
    int delay = nota_track_add_builtin_device(engine, track, 3);
    assert(delay >= 0);
    assert(nota_track_device_preset_tag(engine, track, 0, delay) == 0);
    assert(nota_track_device_preset_tag(engine, track, 3, delay) == -1);
    const int tag = nota_track_device_set_preset_tag(engine, track, 0, delay, "user:delay", "音色", NULL, 0);
    assert(tag > 0);
    assert(nota_track_device_preset_tag(engine, track, 0, delay) == tag);
    CALL(nota_track_device_preset_tag);
    assert(nota_track_device_preset_modified(engine, track, 0, delay) == 0);
    char id[64], name[64];
    float base[64];
    int params = nota_preset_tag_info(engine, tag, id, 64, name, 64, base, 64);
    assert(params > 6 && strcmp(id, "user:delay") == 0 && strcmp(name, "音色") == 0);
    assert(nota_preset_tag_info(engine, 0, NULL, 0, NULL, 0, NULL, 0) == -1);
    assert(nota_preset_tag_info(engine, tag, NULL, 0, NULL, 0, NULL, 0) == params);
    CALL(nota_preset_tag_info);
    assert(nota_device_set_param(engine, track, delay, 6, base[6] < 0.5f ? 0.9f : 0.0f) == NOTA_OK);
    assert(nota_track_device_preset_modified(engine, track, 0, delay) == 1);
    assert(nota_track_device_set_preset_tag(engine, track, 0, delay, NULL, NULL, NULL, 0) == 0);
    assert(nota_track_device_preset_modified(engine, track, 0, delay) == -1);
    CALL(nota_track_device_set_preset_tag);
    CALL(nota_track_device_preset_modified);
    assert(nota_engine_preset_tag_selftest(engine) == 1);
    CALL(nota_engine_preset_tag_selftest);
}

int main(int argc, char** argv) {
    assert(argc == 2);
    NotaEngine* engine = nota_engine_create();
    assert(engine != NULL);
    const int track = nota_engine_add_audio_track(engine);
    assert(track > 0);
    const int metadata_len = nota_engine_custom_intrinsics_json(engine, 0, NULL, 0);
    assert(metadata_len > 1000 && metadata_len < 65536);
    char* catalog = malloc((size_t)metadata_len + 1u);
    assert(catalog != NULL);
    assert(nota_engine_custom_intrinsics_json(engine, 0, catalog, metadata_len + 1) == metadata_len);
    assert(strstr(catalog, "\"dbToGain\"") != NULL && strstr(catalog, "\"scope\"") != NULL);
    assert(nota_engine_custom_intrinsics_json(engine, 3, NULL, 0) == 2);
    free(catalog);
    CALL(nota_engine_custom_intrinsics_json);

    NotaCustomError error;
    assert(nota_engine_custom_program_load(engine, scope_gain, 5, &error) == NULL);
    assert(error.code == 1 && error.code_offset == -1 && error.message[0] != '\0');
    NotaCustomProgram* program = nota_engine_custom_program_load(engine, scope_gain, sizeof scope_gain, &error);
    assert(program != NULL && error.code == 0 && error.code_offset == -1 && error.message[0] == '\0');
    CALL(nota_engine_custom_program_load);
    nota_engine_custom_program_free(program);
    nota_engine_custom_program_free(NULL);
    CALL(nota_engine_custom_program_free);

    const int slot = nota_track_add_builtin_device(engine, track, 28);
    assert(slot == 0);
    NotaCustomProgram* wrong = nota_engine_custom_program_load(engine, pitch_voice, sizeof pitch_voice, &error);
    assert(wrong != NULL && nota_engine_custom_set(engine, track, 0, slot, wrong, 0) == NOTA_ERR_INVALID_ARG);
    program = nota_engine_custom_program_load(engine, scope_gain, sizeof scope_gain, &error);
    assert(program != NULL && nota_engine_custom_set(engine, track, 0, slot, program, 1) == NOTA_OK);
    CALL(nota_engine_custom_set);

    uint8_t digest[32];
    uint8_t expected[32];
    memset(expected, 7, sizeof expected);
    assert(nota_engine_custom_fingerprint(engine, track, 0, slot, 0, digest) == 1);
    assert(memcmp(digest, expected, sizeof digest) == 0);
    assert(nota_engine_custom_fingerprint(engine, -999, 0, slot, 0, digest) == 0);
    double display = 0.0;
    assert(nota_engine_custom_param_display(engine, track, 0, slot, 0, &display) == 1 && display == 2.0);
    assert(nota_engine_custom_param_display(engine, track, 0, slot, 999, &display) == 1 && display == 0.0);
    CALL(nota_engine_custom_param_display);

    char path[4096];
    write_test_wave(argv[1], path);
    assert(nota_track_add_audio_clip(engine, track, path, 0.0) >= 0);
    assert(nota_engine_set_offline_render(engine, 1, 48000) == NOTA_OK);
    assert(nota_transport_play(engine) == NOTA_OK);
    char bytecode_path[4096];
    const int path_size = snprintf(bytecode_path, sizeof bytecode_path, "%s/scope_gain.ncdp", argv[1]);
    assert(path_size > 0 && (size_t) path_size < sizeof bytecode_path);
    FILE* fixture = probe_fopen(bytecode_path, "wb");
    assert(fixture != NULL && fwrite(scope_gain, 1, sizeof scope_gain, fixture) == sizeof scope_gain);
    assert(fclose(fixture) == 0);
    assert(nota_engine_custom_fault(engine, track, 0, slot, NULL, NULL, NULL) == 3);
    float dry[256], wet[256], scope[16];
    assert(nota_engine_render_offline_at(engine, dry, 128, 48000) == NOTA_OK);
    assert(nota_transport_seek(engine, 0.0) == NOTA_OK);
    assert(nota_engine_custom_tap_read(engine, track, 0, slot, 0, scope, 16) == 0);
    nota_engine_custom_set_trusted(engine, track, 0, slot, 1);
    assert(nota_engine_render_offline_at(engine, wet, 128, 48000) == NOTA_OK);
    assert(wet[255] != 0.0f);
    for (int i = 0; i < 256; ++i) assert(fabsf(wet[i] - 2.0f * dry[i]) < 0.000001f);
    nota_engine_custom_set_trusted(engine, track, 0, slot, 0);
    assert(nota_engine_custom_fault(engine, track, 0, slot, NULL, NULL, NULL) == 3);
    assert(nota_transport_seek(engine, 0.0) == NOTA_OK);
    float revoked[256];
    assert(nota_engine_render_offline_at(engine, revoked, 128, 48000) == NOTA_OK);
    assert(memcmp(dry, revoked, sizeof dry) == 0);
    CALL(nota_engine_custom_set_trusted);
    assert(nota_engine_custom_fingerprint(engine, track, 0, slot, 1, digest) == 1);
    assert(memcmp(digest, expected, sizeof digest) == 0);
    CALL(nota_engine_custom_fingerprint);
    assert(nota_engine_custom_tap_read(engine, track, 0, slot, 0, scope, 16) == 16);
    assert(scope[15] > 0.0f && nota_engine_custom_tap_read(engine, track, 0, slot, 9, scope, 16) == 0);
    CALL(nota_engine_custom_tap_read);
    assert(nota_engine_custom_load(engine, track, 0, slot) == 0.0f);
    assert(nota_engine_custom_load(engine, -999, 0, slot) == -1.0f);
    CALL(nota_engine_custom_load);

    nota_engine_custom_set_trusted(engine, track, 0, slot, 1);
    nota_engine_custom_clear_fault(engine, track, 0, slot);
    assert(nota_transport_seek(engine, 0.0) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, wet, 128, 48000) == NOTA_OK);
    assert(nota_engine_custom_fault(engine, track, 0, slot, NULL, NULL, NULL) == 0);
    assert(nota_engine_custom_fault(engine, -999, 0, slot, NULL, NULL, NULL) == -1);
    CALL(nota_engine_custom_clear_fault);
    CALL(nota_engine_custom_fault);

    const int instrument = nota_engine_add_empty_instrument_track(engine);
    assert(instrument > 0 && nota_track_set_builtin_instrument(engine, instrument, 20) == NOTA_OK);
    program = nota_engine_custom_program_load(engine, pitch_voice, sizeof pitch_voice, &error);
    assert(program != NULL && nota_engine_custom_set(engine, instrument, 0, -1, program, 0) == NOTA_OK);
    const float sample[2] = {0.25f, -0.25f};
    memset(expected, 17, sizeof expected);
    assert(nota_engine_custom_buffer_set(engine, instrument, 0, -1, 3, sample, 2, 1, 48000, expected) == NOTA_OK);
    assert(nota_engine_custom_buffer_fingerprint(engine, instrument, 0, -1, 3, 0, digest) == 1);
    assert(memcmp(expected, digest, sizeof digest) == 0);
    assert(nota_engine_custom_buffer_fingerprint(engine, instrument, 0, -1, 3, 1, digest) == 1);
    assert(memcmp(expected, digest, sizeof digest) == 0);
    assert(nota_engine_custom_buffer_set(engine, instrument, 0, -1, 8, sample, 2, 1, 48000, expected) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_custom_buffer_set(engine, instrument, 0, -1, 3, NULL, 0, 1, 48000, NULL) == NOTA_OK);
    assert(nota_engine_custom_buffer_fingerprint(engine, instrument, 0, -1, 3, 0, digest) == 1);
    assert(digest[0] == 0);
    CALL(nota_engine_custom_buffer_set);
    CALL(nota_engine_custom_buffer_fingerprint);

    char report[1024];
    assert(nota_engine_custom_self_test(report, sizeof report) == 0 && strstr(report, "verified fixture") != NULL);
    CALL(nota_engine_custom_self_test);
    presets(engine, track);
    printf("layout NotaCustomError %zu %zu code=%zu code_offset=%zu message=%zu\n",
        sizeof(NotaCustomError), _Alignof(NotaCustomError), offsetof(NotaCustomError, code),
        offsetof(NotaCustomError, code_offset), offsetof(NotaCustomError, message));
    nota_engine_destroy(engine);
    return 0;
}
