/* SPDX-License-Identifier: AGPL-3.0-only */
#include <nota/nota_engine.h>
#include <assert.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

#define CALL(name) puts("call " #name)
#define TEST_ADD(name) do {     int32_t index = nota_engine_track_count(engine);     int32_t id = name(engine);     NotaTrackInfo track;     assert(name(NULL) == 0 && id > 0);     assert(nota_engine_get_track_info(engine, index, &track) == 1);     assert(track.id == id && track.type == 1 && track.clip_count == 0);     CALL(name); } while (0)

static void impulse(const char *path) {
    const unsigned char wave[] = {
        'R','I','F','F',44,0,0,0,'W','A','V','E',
        'f','m','t',' ',16,0,0,0,1,0,2,0,128,187,0,0,0,238,2,0,4,0,16,0,
        'd','a','t','a',8,0,0,0,0,64,0,32,0,0,0,0
    };
    FILE *file = fopen(path, "wb");
    assert(file && fwrite(wave, 1, sizeof wave, file) == sizeof wave);
    assert(fclose(file) == 0);
}

static void roles(NotaEngine *engine) {
    const char *ids[] = {"stage"};
    const char *names[] = {"舞台"};
    assert(nota_midi_roles_set(engine, ids, names, NULL, NULL, 1) == NOTA_OK);
    assert(nota_midi_roles_set(engine, NULL, names, NULL, NULL, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_midi_role_count(engine) == 1 && nota_midi_role_count(NULL) == 0);
    CALL(nota_midi_roles_set);
    CALL(nota_midi_role_count);

    char text[24] = {0};
    assert(nota_midi_role_text(engine, 0, 1, NULL, 0) == (int32_t)strlen(names[0]));
    assert(nota_midi_role_text(engine, 0, 1, text, 4) == (int32_t)strlen(names[0]));
    assert(strcmp(text, "舞") == 0);
    assert(nota_midi_role_text(engine, 0, 4, text, sizeof text) == -1);
    CALL(nota_midi_role_text);

    assert(nota_midi_role_rebind(engine, "unknown", "bad", "Bad") == NOTA_ERR_INVALID_ARG);
    assert(nota_transport_play(engine) == NOTA_OK);
    assert(nota_midi_role_rebind(engine, "stage", "refused", "Invalid") == NOTA_ERR_INVALID_ARG);
    assert(nota_midi_role_text(engine, 0, 2, text, sizeof text) == 0);
    assert(nota_transport_stop(engine) == NOTA_OK);
    assert(nota_midi_role_rebind(engine, "stage", "port:7", "Desk MIDI") == NOTA_OK);
    assert(nota_midi_role_text(engine, 0, 2, text, sizeof text) == 6 && strcmp(text, "port:7") == 0);
    assert(nota_midi_role_text(engine, 0, 3, text, sizeof text) == 9 && strcmp(text, "Desk MIDI") == 0);
    CALL(nota_midi_role_rebind);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    char path[4096];
    int length = snprintf(path, sizeof path, "%s/パルス.wav", argv[1]);
    assert(length > 0 && (size_t)length < sizeof path);
    impulse(path);

    double rate = 0.0;
    float mono[2] = {-1.0f, -1.0f};
    assert(nota_file_decode_mono(path, 0.0, NULL, 0, &rate) == 2 && rate == 48000.0);
    assert(nota_file_decode_mono(path, 0.00001, mono, 2, &rate) == 1 && mono[0] == 0.375f);
    assert(nota_file_decode_mono(path, 0.0, mono, 2, &rate) == 2 && mono[1] == 0.0f);
    assert(nota_file_decode_mono(NULL, 0, mono, 2, NULL) == 0);
    CALL(nota_file_decode_mono);

    NotaEngine *custom_engine = nota_engine_create();
    assert(custom_engine);
    const int32_t custom = nota_engine_add_custom_instrument_track(custom_engine);
    assert(custom > 0 && nota_track_instrument_kind(custom_engine, custom) == 20);
    float custom_pcm[32] = {1.0f, 1.0f};
    assert(nota_engine_render_offline_at(custom_engine, custom_pcm, 16, 48000) == NOTA_OK);
    for (size_t i = 0; i < sizeof custom_pcm / sizeof *custom_pcm; ++i) {
        assert(custom_pcm[i] == 0.0f);
    }
    CALL(nota_engine_add_custom_instrument_track);
    nota_engine_destroy(custom_engine);

    NotaEngine *engine = nota_engine_create();
    assert(engine);
    TEST_ADD(nota_engine_add_empty_instrument_track);
    const int32_t synth = nota_engine_add_instrument_track(engine);
    assert(synth > 0 && nota_engine_add_instrument_track(NULL) == 0);
    CALL(nota_engine_add_instrument_track);
    TEST_ADD(nota_engine_add_physical_synth_track);
    TEST_ADD(nota_engine_add_wavetable_synth_track);
    TEST_ADD(nota_engine_add_volt_synth_track);
    TEST_ADD(nota_engine_add_bass_synth_track);
    TEST_ADD(nota_engine_add_pendulum_synth_track);
    TEST_ADD(nota_engine_add_operator_synth_track);
    TEST_ADD(nota_engine_add_flux_synth_track);
    TEST_ADD(nota_engine_add_monolith_track);
    TEST_ADD(nota_engine_add_pentad_track);
    TEST_ADD(nota_engine_add_consort_track);
    TEST_ADD(nota_engine_add_keys_track);
    const int32_t mosaic = nota_engine_add_mosaic_track(engine);
    assert(mosaic > 0);
    CALL(nota_engine_add_mosaic_track);
    TEST_ADD(nota_engine_add_twin_track);

    char named[4096];
    length = snprintf(named, sizeof named, "%s/pulse.wav", argv[1]);
    assert(length > 0 && (size_t)length < sizeof named);
    impulse(named);
    const char program[] = "mosaic 1\nfile samples:pulse.wav\nzone f=0\n";
    assert(nota_track_mosaic_set_program(engine, mosaic, program, 1) == 0);
    nota_path_root_set("samples", argv[1]);
    assert(nota_track_mosaic_set_program(engine, mosaic, program, 1) == 1);
    assert(nota_track_mosaic_program(engine, mosaic, NULL, 0) == (int32_t)strlen(program));
    CALL(nota_path_root_set);

    const unsigned char state[] = {0, 0, 0, 63};
    assert(nota_track_instrument_set_state_undoable(engine, synth, NULL, 4) == 0);
    assert(nota_track_instrument_set_state_undoable(engine, synth, state, -1) == 0);
    assert(nota_track_instrument_set_state_undoable(engine, synth, state, 4) == 1);
    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(nota_engine_redo(engine) == NOTA_OK);

    NotaSamplerInfo info;
    const int32_t sampler = nota_engine_add_sampler_track(engine, path, 72, 1);
    assert(sampler > 0);
    assert(nota_engine_add_sampler_track(engine, NULL, 0, 0) == 0);
    assert(nota_track_sampler_info(engine, sampler, &info) == 1);
    assert(info.sample_id > 0 && info.root_note == 72 && info.loop == 1);
    const int64_t sample = info.sample_id;
    CALL(nota_engine_add_sampler_track);

    const int32_t empty = nota_engine_add_sampler_instrument_track(engine);
    assert(empty > 0 && nota_track_sampler_info(engine, empty, &info) == 1);
    assert(info.sample_id == 0 && info.root_note == 60 && info.loop == 0);
    CALL(nota_engine_add_sampler_instrument_track);
    assert(nota_track_sampler_info(engine, empty, NULL) == 0);
    assert(nota_track_sampler_info(engine, synth, &info) == 0);

    assert(nota_track_set_sampler_sample(engine, empty, path, 45) == 1);
    assert(nota_track_set_sampler_sample(engine, synth, path, 45) == 0);
    assert(nota_track_sampler_info(engine, empty, &info) == 1);
    assert(info.sample_id == sample && info.root_note == 45 && info.loop == 0);
    assert(nota_track_set_sampler_root(engine, empty, 900) == 1);
    assert(nota_track_set_sampler_root(engine, synth, 50) == 0);
    assert(nota_track_sampler_info(engine, empty, &info) == 1 && info.root_note == 127);
    CALL(nota_track_set_sampler_root);

    const int32_t grain = nota_engine_add_grain_synth_track(engine);
    assert(grain > 0 && nota_track_grain_info(engine, grain, &info) == 1);
    assert(info.root_note == 60 && info.loop == 0);
    CALL(nota_engine_add_grain_synth_track);
    assert(nota_track_set_grain_sample(engine, grain, path, 48) == 1);
    assert(nota_track_set_grain_sample(engine, sampler, path, 48) == 0);
    assert(nota_track_grain_info(engine, grain, &info) == 1);
    assert(info.sample_id == sample && info.root_note == 48 && info.loop == 0);
    CALL(nota_track_set_grain_sample);
    assert(nota_track_set_grain_root(engine, grain, -3) == 1);
    assert(nota_track_set_grain_root(engine, sampler, -3) == 0);
    assert(nota_track_grain_info(engine, grain, &info) == 1 && info.root_note == 0);
    CALL(nota_track_set_grain_root);
    assert(nota_track_grain_info(engine, sampler, &info) == 0);
    CALL(nota_track_grain_info);

    const int32_t rhythm = nota_engine_add_rhythm_track(engine);
    assert(rhythm > 0 && nota_track_rhythm_voice_info(engine, rhythm, 1, &info) == 1);
    assert(info.sample_id == 0 && info.root_note == 60 && info.loop == 0);
    CALL(nota_engine_add_rhythm_track);
    assert(nota_track_rhythm_set_voice_sample(engine, rhythm, 1, path) == 1);
    assert(nota_track_rhythm_set_voice_sample(engine, rhythm, -1, path) == 0);
    assert(nota_track_rhythm_voice_info(engine, rhythm, 1, &info) == 1 && info.sample_id == sample);
    CALL(nota_track_rhythm_set_voice_sample);
    assert(nota_track_rhythm_voice_info(engine, rhythm, -1, &info) == 1 && info.sample_id == 0);
    assert(nota_track_rhythm_voice_info(engine, sampler, 1, &info) == 0);
    CALL(nota_track_rhythm_voice_info);
    assert(nota_track_rhythm_voice_source(engine, rhythm, 1) == 1);
    nota_track_instrument_action(engine, rhythm, 6, 1, 0.0f);
    assert(nota_track_rhythm_voice_source(engine, rhythm, 1) == 0);
    assert(nota_track_rhythm_voice_info(engine, rhythm, 1, &info) == 1 && info.sample_id == sample);
    CALL(nota_track_rhythm_voice_source);
    CALL(nota_track_instrument_action);

    const unsigned char sliced[] = {
        'S','L','C','1', 1,0,0,0, 36,0,0,0, 1,0,0,0, 0,0,0,0,0,0,0,0,
        1,0,0,0,0,0,0,0, 0,0,0,63
    };
    unsigned char restored[sizeof sliced] = {0};
    assert(nota_track_instrument_set_state_undoable(engine, sampler, sliced, sizeof sliced) == 1);
    assert(nota_track_set_sampler_sample(engine, sampler, named, 57) == 1);
    assert(nota_track_sampler_info(engine, sampler, &info) == 1 && info.loop == 1 && info.root_note == 57);
    assert(nota_plugin_get_state(engine, sampler, -1, restored, sizeof restored) == 28);
    assert(memcmp(restored, "SLC1", 4) == 0 && restored[12] == 0 && restored[27] == 63);
    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(nota_plugin_get_state(engine, sampler, -1, restored, sizeof restored) == (int32_t)sizeof sliced);
    assert(memcmp(restored, sliced, sizeof sliced) == 0);

    CALL(nota_track_instrument_set_state_undoable);
    CALL(nota_track_set_sampler_sample);
    CALL(nota_track_sampler_info);

    printf("layout NotaSamplerInfo %zu %zu sample_id=%zu root_note=%zu loop=%zu\n",
           sizeof(NotaSamplerInfo), _Alignof(NotaSamplerInfo),
           offsetof(NotaSamplerInfo, sample_id), offsetof(NotaSamplerInfo, root_note), offsetof(NotaSamplerInfo, loop));
    roles(engine);
    nota_engine_destroy(engine);
    return 0;
}
