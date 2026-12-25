// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CALL(name) puts("call " #name)
#define OFFSET(field) printf(" " #field "=%zu", offsetof(NotaAuroraTableInfo, field))

static void layout(void) {
    printf("layout NotaAuroraTableInfo %zu %zu", sizeof(NotaAuroraTableInfo), _Alignof(NotaAuroraTableInfo));
    OFFSET(frames);
    OFFSET(origin);
    OFFSET(truncated_length);
    OFFSET(truncated_frames);
    OFFSET(use_custom);
    OFFSET(missing);
    OFFSET(serial);
    OFFSET(hash);
    OFFSET(name);
    putchar('\n');
}

int main(int argc, char **argv) {
    assert(argc == 2);
    layout();
    float frames[2048];
    for (size_t i = 0; i < 2048; ++i) {
        frames[i] = (float)sin(6.283185307179586 * (double)i / 2048.0);
    }

    NotaAuroraTable *table = NULL;
    assert(nota_aurora_table_from_frames(NULL, 1, "bad", 1, &table) == NOTA_AURORA_ERR_ARGS);
    assert(nota_aurora_table_from_frames(frames, 1, "波形", 1, &table) == NOTA_AURORA_OK && table);
    CALL(nota_aurora_table_from_frames);
    NotaAuroraTableInfo info;
    assert(nota_aurora_table_info(table, &info) == 1);
    assert(info.frames == 1 && info.origin == 1 && info.serial != 0);
    assert(strcmp(info.name, "波形") == 0);
    CALL(nota_aurora_table_info);
    float output[2048];
    assert(nota_aurora_table_frames(table, NULL, 0) == 2048);
    assert(nota_aurora_table_frames(table, output, 7) == 7);
    assert(memcmp(output, frames, 7 * sizeof(float)) == 0);

    NotaEngine *engine = nota_engine_create();
    assert(engine);
    int track = nota_engine_add_wavetable_synth_track(engine);
    assert(track > 0);
    assert(nota_track_aurora_set_table(engine, track, 2, table, 0) == 0);
    assert(nota_track_aurora_set_table(engine, track, 0, table, 0) == 1);
    CALL(nota_track_aurora_set_table);
    nota_aurora_table_free(table);
    assert(nota_aurora_table_info(NULL, &info) == 0);
    CALL(nota_aurora_table_free);
    assert(nota_aurora_table_frames(NULL, NULL, 0) == 0);
    CALL(nota_aurora_table_frames);
    assert(nota_track_aurora_table_read(engine, track, 0, NULL, 0) == 2048);
    assert(nota_track_aurora_table_read(engine, track, 0, output, 2048) == 2048);
    assert(memcmp(output, frames, sizeof frames) == 0);
    CALL(nota_track_aurora_table_read);
    assert(nota_track_aurora_table_preview(engine, track, 0, 1, 2, 3, NULL, 0) == 9);
    assert(nota_track_aurora_table_preview(engine, track, 0, 1, 2, 3, output, 8) == 0);
    assert(nota_track_aurora_table_preview(engine, track, 0, 1, 2, 3, output, 9) == 9);
    assert(output[0] == 1.0f && output[1] == -1.0f && output[2] == frames[2047]);
    CALL(nota_track_aurora_table_preview);

    int embedded = nota_track_aurora_state(engine, track, 1, NULL, 0);
    int separate = nota_track_aurora_state(engine, track, 0, NULL, 0);
    assert(embedded > separate + 8192 && separate > 0);
    uint8_t *blob = malloc((size_t)embedded);
    assert(blob);
    blob[0] = 0x5a;
    assert(nota_track_aurora_state(engine, track, 1, blob, embedded - 1) == embedded);
    assert(blob[0] == 0x5a);
    assert(nota_track_aurora_state(engine, track, 1, blob, embedded) == embedded);
    assert(memcmp(blob + embedded - 4, "AWT1", 4) == 0);
    free(blob);
    CALL(nota_track_aurora_state);

    assert(nota_track_aurora_set_source(engine, track, 0, 0, 0) == 1);
    assert(nota_track_aurora_table_info(engine, track, 0, &info) == 1);
    assert(info.use_custom == 0 && info.frames == 1);
    CALL(nota_track_aurora_set_source);
    assert(nota_track_aurora_set_missing(engine, track, 1, "missing") == 1);
    assert(nota_track_aurora_table_info(engine, track, 1, &info) == 1);
    assert(info.frames == 0 && info.missing == 1 && strcmp(info.name, "missing") == 0);
    CALL(nota_track_aurora_set_missing);
    assert(nota_track_aurora_clear_table(engine, track, 0) == 1);
    assert(nota_track_aurora_table_info(engine, track, 0, &info) == 1);
    assert(info.frames == 0 && info.use_custom == 0 && info.serial == 0);
    CALL(nota_track_aurora_clear_table);
    CALL(nota_track_aurora_table_info);

    char path[1024];
    assert(snprintf(path, sizeof path, "%s/cycle.wav", argv[1]) < (int)sizeof path);
    FILE *wav = fopen(path, "wb");
    assert(wav);
    const uint8_t header[] = {
        'R','I','F','F',36,32,0,0,'W','A','V','E','f','m','t',' ',16,0,0,0,3,0,1,0,
        128,187,0,0,0,238,2,0,4,0,32,0,'d','a','t','a',0,32,0,0
    };
    assert(fwrite(header, 1, sizeof header, wav) == sizeof header);
    assert(fwrite(frames, sizeof(float), 2048, wav) == 2048);
    assert(fclose(wav) == 0);
    table = NULL;
    assert(nota_aurora_table_build("unsupported.txt", &table) == NOTA_AURORA_ERR_FORMAT);
    assert(nota_aurora_table_build(path, &table) == NOTA_AURORA_OK && table);
    assert(nota_aurora_table_info(table, &info) == 1 && info.frames == 1 && info.origin == 1);
    assert(nota_aurora_table_frames(table, output, 2048) == 2048 && output[512] == 1 && output[1536] == -1);
    nota_aurora_table_free(table);
    CALL(nota_aurora_table_build);

    int mosaic = nota_engine_add_mosaic_track(engine);
    assert(mosaic > 0);
    char program[1300];
    assert(snprintf(program, sizeof program, "mosaic 1\nfile %s\nzone f=0 root=60\n", path) < (int)sizeof program);
    assert(nota_track_mosaic_set_program(engine, mosaic, program, 0) == 1);
    assert(nota_track_mosaic_set_program(engine, track, program, 0) == 0);
    CALL(nota_track_mosaic_set_program);
    char program_out[1300] = {0};
    int length = nota_track_mosaic_program(engine, mosaic, NULL, 0);
    assert(length == (int)strlen(program));
    assert(nota_track_mosaic_program(engine, mosaic, program_out, 8) == length);
    assert(memcmp(program_out, program, 8) == 0 && program_out[8] == 0);
    assert(nota_track_mosaic_program(engine, mosaic, program_out, sizeof program_out) == length);
    assert(memcmp(program_out, program, (size_t)length) == 0);
    CALL(nota_track_mosaic_program);

    int rhythm = nota_engine_add_rhythm_track(engine);
    assert(rhythm > 0);
    assert(nota_rhythm_voice_device_count(engine, rhythm, 0) == 0);
    assert(nota_rhythm_voice_device_count(engine, rhythm, 8) == 0);
    assert(nota_rhythm_add_voice_device(engine, rhythm, 0, 4) == 0);
    assert(nota_rhythm_add_voice_device(engine, rhythm, 0, 6) == 1);
    assert(nota_rhythm_add_voice_device(engine, rhythm, 8, 4) == -1);
    assert(nota_rhythm_voice_device_count(engine, rhythm, 0) == 2);
    CALL(nota_rhythm_add_voice_device);
    assert(nota_rhythm_voice_device_count(engine, rhythm, 1) == 0);
    CALL(nota_rhythm_voice_device_count);
    uint64_t utility = nota_rhythm_voice_device_id(engine, rhythm, 0, 0);
    uint64_t amp = nota_rhythm_voice_device_id(engine, rhythm, 0, 1);
    assert(utility && amp && utility != amp);
    assert(nota_rhythm_move_voice_device(engine, rhythm, 0, 0, 1) == 1);
    assert(nota_rhythm_voice_device_id(engine, rhythm, 0, 1) == utility);
    assert(nota_rhythm_voice_device_id(engine, rhythm, 0, 0) == amp);
    CALL(nota_rhythm_move_voice_device);
    CALL(nota_rhythm_voice_device_id);
    assert(strcmp(nota_rhythm_voice_device_name(engine, rhythm, 0, 1), "Nota Utility") == 0);
    CALL(nota_rhythm_voice_device_name);
    assert(nota_rhythm_voice_device_builtin_kind(engine, rhythm, 0, 1) == 4);
    CALL(nota_rhythm_voice_device_builtin_kind);
    int params = nota_rhythm_voice_device_param_count(engine, rhythm, 0, 1);
    assert(params > 0 && nota_rhythm_voice_device_param_count(engine, rhythm, 0, 4) == 0);
    CALL(nota_rhythm_voice_device_param_count);
    assert(strlen(nota_rhythm_voice_device_param_name(engine, rhythm, 0, 1, 0)) > 0);
    CALL(nota_rhythm_voice_device_param_name);
    float lo = nota_rhythm_voice_device_param_min(engine, rhythm, 0, 1, 0);
    float hi = nota_rhythm_voice_device_param_max(engine, rhythm, 0, 1, 0);
    assert(lo < hi && isfinite(lo) && isfinite(hi));
    CALL(nota_rhythm_voice_device_param_min);
    CALL(nota_rhythm_voice_device_param_max);
    float mid = lo * 0.25f + hi * 0.75f;
    nota_rhythm_voice_device_param_set(engine, rhythm, 0, 1, 0, mid);
    assert(fabsf(nota_rhythm_voice_device_param_get(engine, rhythm, 0, 1, 0) - mid) < 1e-4f);
    CALL(nota_rhythm_voice_device_param_set);
    CALL(nota_rhythm_voice_device_param_get);
    assert(nota_rhythm_voice_device_bypassed(engine, rhythm, 0, 1) == 0);
    nota_rhythm_set_voice_device_bypassed(engine, rhythm, 0, 1, 1);
    assert(nota_rhythm_voice_device_bypassed(engine, rhythm, 0, 1) == 1);
    CALL(nota_rhythm_set_voice_device_bypassed);
    CALL(nota_rhythm_voice_device_bypassed);
    assert(nota_rhythm_add_macro_mapping(engine, rhythm, 0, 0, 1, 0, lo, hi) == 0);
    assert(fabsf(nota_rhythm_voice_device_param_get(engine, rhythm, 0, 1, 0) - lo) < 1e-4f);
    CALL(nota_rhythm_add_macro_mapping);
    assert(nota_rhythm_set_macro_mapping_range(engine, rhythm, 0, mid, hi) == 1);
    assert(fabsf(nota_rhythm_voice_device_param_get(engine, rhythm, 0, 1, 0) - mid) < 1e-4f);
    CALL(nota_rhythm_set_macro_mapping_range);
    assert(nota_rhythm_set_macro_mapping_curve(engine, rhythm, 0, 2) == 1);
    int curve = -1;
    float range_low = 0;
    assert(nota_rhythm_macro_mapping_info(engine, rhythm, 0, NULL, NULL, NULL, NULL, &range_low, NULL, &curve) == 1);
    assert(curve == 2 && range_low == mid);
    CALL(nota_rhythm_set_macro_mapping_curve);
    assert(nota_rhythm_remove_macro_mapping(engine, rhythm, 0) == 1);
    assert(nota_rhythm_macro_mapping_count(engine, rhythm) == 0);
    CALL(nota_rhythm_remove_macro_mapping);
    assert(nota_rhythm_add_macro_mapping(engine, rhythm, 0, 0, 1, 0, lo, hi) == 0);
    nota_rhythm_clear_macros(engine, rhythm);
    assert(nota_rhythm_macro_mapping_count(engine, rhythm) == 0);
    CALL(nota_rhythm_clear_macros);
    assert(nota_rhythm_remove_voice_device(engine, rhythm, 0, 1) == 1);
    assert(nota_rhythm_voice_device_count(engine, rhythm, 0) == 1);
    CALL(nota_rhythm_remove_voice_device);
    nota_rhythm_set_kit_name(engine, rhythm, "基準キット");
    assert(strcmp(nota_rhythm_kit_name(engine, rhythm), "基準キット") == 0);
    CALL(nota_rhythm_set_kit_name);
    CALL(nota_rhythm_kit_name);
    assert(strcmp(nota_rhythm_macro_name(engine, rhythm, 0), "Macro 1") == 0);
    nota_rhythm_set_macro_name(engine, rhythm, 0, "調整");
    assert(strcmp(nota_rhythm_macro_name(engine, rhythm, 0), "調整") == 0);
    CALL(nota_rhythm_set_macro_name);
    CALL(nota_rhythm_macro_name);
    assert(nota_rhythm_macro_mapping_count(engine, rhythm) == 0);
    CALL(nota_rhythm_macro_mapping_count);
    int untouched = 17;
    assert(nota_rhythm_macro_mapping_info(engine, rhythm, 0, &untouched, NULL, NULL, NULL, NULL, NULL, NULL) == 0);
    assert(untouched == 17);
    CALL(nota_rhythm_macro_mapping_info);

    nota_engine_destroy(engine);
    return 0;
}
