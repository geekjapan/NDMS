// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CALL(name) puts("call " #name)

static void peaks(NotaAudition *rig, int64_t frames, float low, float high) {
    float values[128];
    const int count = nota_audition_peaks(rig, values, 64);
    assert(count == 64 && frames == 3168);
    assert(fabs(nota_audition_seconds(rig) * 48000.0 - (double)frames) < 1e-6);
    float min = 0.0f, max = 0.0f;
    for (int i = 0; i < count * 2; ++i) {
        min = fminf(min, values[i]); max = fmaxf(max, values[i]);
    }
    assert(fabsf(min - low) < 1e-6f && fabsf(max - high) < 1e-6f);
}

static void escape_path(const char *path, char *out, size_t capacity) {
    size_t written = 0;
    for (const unsigned char *at = (const unsigned char *)path; *at; ++at) {
        if (*at == ' ' || *at == '%' || *at == '\n' || *at == '\r') {
            assert(written + 3 < capacity);
            assert(snprintf(out + written, capacity - written, "%%%02X", (unsigned int)*at) == 3);
            written += 3;
        } else {
            assert(written + 1 < capacity);
            out[written++] = (char)*at;
        }
    }
    out[written] = 0;
}

static void verify_audition(NotaEngine *engine, const char *wav) {
    NotaAudition *source = nota_audition_create(48000);
    assert(source);
    assert(nota_audition_set_source_file(source, wav, 0.25) == 1);
    assert(nota_audition_render(source, NULL, 1, 120, 0, 1, 0) == -1);
    int64_t frames = nota_audition_render(source, NULL, 0, 120, 0, 0.4, 0);
    peaks(source, frames, -0.25f, 0.5f);

    NotaAudition *mix = nota_audition_create(48000);
    assert(mix && nota_audition_add_source_from(mix, source, 0.5) == 1);
    assert(nota_audition_cache_source(mix, "audition-probe-source", 0.6f) == 1);
    NotaAudition *cache = nota_audition_create(48000);
    assert(cache && nota_audition_use_cached_source(cache, "none") == 0);
    assert(nota_audition_use_cached_source(cache, "audition-probe-source") == 1);
    assert(nota_audition_add_device(cache, 4) == 0);
    assert(nota_audition_device_param(cache, 0, "invalid", 0.0f) == 0);
    assert(nota_audition_device_param(cache, 0, "Gain", -3.0f) == 1);
    frames = nota_audition_render(cache, NULL, 0, 120, 0, 0.4, 0);
    peaks(cache, frames, -0.212383732f, 0.424767464f);
    nota_audition_cancel(cache);
    assert(nota_audition_render(cache, NULL, 0, 120, 0, 1, 0) == -1);
    assert(nota_audition_seconds(cache) > 0.0);

    NotaAudition *kit = nota_audition_create(48000);
    assert(kit && nota_audition_use_kit(kit) == 1);
    assert(nota_audition_kit_add_pad(kit, 60, wav, 0.5f, -0.25f, 1) == 0);
    assert(nota_audition_kit_pad_add_device(kit, 0, 4) == 0);
    assert(nota_audition_kit_pad_device_param(kit, 0, 0, "Gain", -3.0f) == 1);
    assert(nota_audition_add_midi_effect(kit, 4) == 0);
    assert(nota_audition_midi_param(kit, 0, "Drive", 1.0f) == 1);
    NotaAuditionNote note = {0, 0.25, 60, 1.0f};
    frames = nota_audition_render(kit, &note, 1, 120, 0.5, 0.4, NOTA_AUDITION_ROLLING);
    peaks(kit, frames, -0.0663699135f, 0.176986441f);

    NotaAudition *instrument = nota_audition_create(48000);
    assert(instrument && nota_audition_set_instrument(instrument, 1) == 1);
    assert(nota_audition_set_sampler_sample(instrument, wav, 60) == 1);
    assert(nota_audition_instrument_param(instrument, "volume", 0.5f) == 1);
    frames = nota_audition_render(instrument, &note, 1, 120, 0.5, 0.4, 0);
    peaks(instrument, frames, -0.0883883461f, 0.176776692f);

    NotaAudition *mosaic = nota_audition_create(48000);
    char escaped[4096];
    char program[4096];
    escape_path(wav, escaped, sizeof(escaped));
    int size = snprintf(program, sizeof(program), "mosaic 1\nfile %s\ngroup\nzone f=0 root=60\n", escaped);
    assert(size > 0 && size < (int)sizeof(program));
    assert(mosaic && nota_audition_set_instrument(mosaic, 17) == 1);
    assert(nota_audition_set_mosaic_program(mosaic, program) == 1);
    frames = nota_audition_render(mosaic, &note, 1, 120, 0.5, 0.4, 0);
    peaks(mosaic, frames, -0.139653593f, 0.279307187f);

    const int32_t track = nota_engine_add_wavetable_synth_track(engine);
    assert(track > 0);
    const int32_t state_size = nota_track_aurora_state(engine, track, 0, NULL, 0);
    assert(state_size > 0);
    uint8_t *state = malloc((size_t)state_size);
    assert(state && nota_track_aurora_state(engine, track, 0, state, state_size) == state_size);
    NotaAudition *wavetable = nota_audition_create(48000);
    assert(wavetable && nota_audition_set_instrument(wavetable, 5) == 1);
    assert(nota_audition_instrument_state(wavetable, state, state_size) == 1);
    free(state);
    assert(nota_audition_render(wavetable, &note, 1, 120, 0.5, 0.4, 0) > 0);
    float values[128];
    assert(nota_audition_peaks(wavetable, values, 64) == 64);
    float peak = 0;
    for (int i = 0; i < 128; ++i) peak = fmaxf(peak, fabsf(values[i]));
    assert(peak > 0.001f);

    nota_audition_destroy(wavetable);
    nota_audition_destroy(mosaic);
    nota_audition_destroy(instrument);
    nota_audition_destroy(kit);
    nota_audition_destroy(cache);
    nota_audition_destroy(mix);
    nota_audition_destroy(source);
    CALL(nota_audition_add_device);
    CALL(nota_audition_add_midi_effect);
    CALL(nota_audition_add_source_from);
    CALL(nota_audition_cache_source);
    CALL(nota_audition_cancel);
    CALL(nota_audition_create);
    CALL(nota_audition_destroy);
    CALL(nota_audition_device_param);
    CALL(nota_audition_instrument_param);
    CALL(nota_audition_instrument_state);
    CALL(nota_audition_kit_add_pad);
    CALL(nota_audition_kit_pad_add_device);
    CALL(nota_audition_kit_pad_device_param);
    CALL(nota_audition_midi_param);
    CALL(nota_audition_peaks);
    CALL(nota_audition_render);
    CALL(nota_audition_seconds);
    CALL(nota_audition_set_instrument);
    CALL(nota_audition_set_mosaic_program);
    CALL(nota_audition_set_sampler_sample);
    CALL(nota_audition_set_source_file);
    CALL(nota_audition_use_cached_source);
    CALL(nota_audition_use_kit);
}

static void write_le(FILE *file, uint32_t word, unsigned bytes) {
    for (unsigned i = 0; i < bytes; ++i) assert(fputc((word >> (i * 8)) & 0xff, file) != EOF);
}

static void fixture(const char *path, unsigned count, unsigned kind) {
    FILE *file = fopen(path, "wb");
    assert(file);
    const unsigned sample_bytes = kind == 1 ? 2 : 4;
    const unsigned channels = kind == 0 ? 2 : 1;
    const unsigned block_bytes = channels * sample_bytes;
    assert(fwrite("RIFF", 1, 4, file) == 4);
    write_le(file, 36 + count * block_bytes, 4);
    assert(fwrite("WAVEfmt ", 1, 8, file) == 8);
    write_le(file, 16, 4);
    write_le(file, kind == 1 ? 1 : 3, 2);
    write_le(file, channels, 2);
    write_le(file, 48000, 4);
    write_le(file, 48000 * block_bytes, 4);
    write_le(file, block_bytes, 2);
    write_le(file, sample_bytes * 8, 2);
    assert(fwrite("data", 1, 4, file) == 4);
    write_le(file, count * block_bytes, 4);
    for (unsigned i = 0; i < count; ++i) {
        if (kind == 1) {
            write_le(file, i == 0 ? 16384 : 0, 2);
            continue;
        }
        for (unsigned ch = 0; ch < channels; ++ch) {
            float value = (float)sin(6.283185307179586 * i / 2048.0);
            if (kind == 0) value = ch == 0 ? (i == 257 ? 0.5f : 0.0f) : (i == 513 ? -0.25f : 0.0f);
            uint32_t bits;
            memcpy(&bits, &value, sizeof(bits));
            write_le(file, bits, 4);
        }
    }
    assert(fclose(file) == 0);
}

static void verify_click(NotaEngine *engine, const char *click) {
    assert(nota_click_sound_prepare("click.wav.missing") == NULL);
    NotaClickSound *sound = nota_click_sound_prepare(click);
    assert(sound && nota_transport_set_click_sound(engine, 1, sound) == NOTA_OK);
    nota_click_sound_destroy(sound);
    assert(nota_transport_set_click_volume(engine, 0.5f) == NOTA_OK);
    assert(nota_transport_set_click_destination(engine, 1) == NOTA_OK);
    assert(nota_transport_set_metronome(engine, 1) == NOTA_OK);
    assert(nota_transport_seek(engine, 0) == NOTA_OK && nota_transport_play(engine) == NOTA_OK);
    float main[16], cue[16];
    assert(nota_engine_render_device_block_cue(engine, main, cue, 8) == NOTA_OK);
    for (int i = 0; i < 16; ++i) {
        assert(main[i] == 0.0f && cue[i] == (i < 2 ? 0.25f : 0.0f));
    }
    assert(nota_transport_stop(engine) == NOTA_OK);
    assert(nota_transport_set_click_sound(engine, 1, NULL) == NOTA_OK);
    assert(nota_transport_set_click_destination(engine, 2) == NOTA_OK);
    assert(nota_transport_seek(engine, 0) == NOTA_OK && nota_transport_play(engine) == NOTA_OK);
    assert(nota_engine_render_device_block_cue(engine, main, cue, 8) == NOTA_OK);
    assert(memcmp(main, cue, sizeof(main)) == 0);
    float peak = 0;
    for (int i = 0; i < 16; ++i) peak = fmaxf(peak, fabsf(main[i]));
    assert(peak > 0.1f);
    assert(nota_transport_stop(engine) == NOTA_OK);
    assert(nota_transport_set_metronome(engine, 0) == NOTA_OK);
    assert(nota_transport_seek(engine, 0) == NOTA_OK && nota_transport_play(engine) == NOTA_OK);
    assert(nota_engine_render_device_block(engine, main, 8) == NOTA_OK);
    for (int i = 0; i < 16; ++i) assert(main[i] == 0.0f);
    assert(nota_transport_stop(engine) == NOTA_OK);
    CALL(nota_click_sound_prepare);
    CALL(nota_click_sound_destroy);
    CALL(nota_transport_set_click_sound);
    CALL(nota_transport_set_metronome);
    CALL(nota_engine_render_device_block);
    CALL(nota_engine_render_device_block_cue);
}

static void verify_capture(void) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    const int32_t track = nota_engine_add_audio_track(engine);
    assert(track > 0);
    nota_engine_set_test_output_device(engine, 4);
    assert(nota_audio_output_channel_count(engine) == 4);
    char name[32];
    assert(nota_audio_output_channel_name(engine, 3, name, sizeof(name)) == 6 && strcmp(name, "Test 4") == 0);
    CALL(nota_engine_set_test_output_device);
    nota_engine_set_test_input_device(engine, 4);
    assert(nota_audio_input_channel_count(engine) == 4);
    assert(nota_track_set_input(engine, track, 1, 1) == NOTA_OK && nota_track_input_available(engine, track));
    CALL(nota_engine_set_test_input_device);
    float block[8][4];
    for (int i = 0; i < 8; ++i) {
        block[i][0] = 0.25f;
        block[i][1] = -0.5f;
        block[i][2] = 0.125f;
        block[i][3] = 0.75f;
    }
    assert(nota_take_record_test_n(engine, track, &block[0][0], 4, 8, 0.0) == 1);
    NotaAudioClipInfo clip;
    assert(nota_track_get_audio_clip_info(engine, track, 0, &clip) == 1);
    float pcm[8];
    assert(nota_sample_read(engine, clip.sample_id, pcm, 8) == 8);
    for (int i = 0; i < 8; ++i) assert(pcm[i] == -0.5f);
    CALL(nota_take_record_test_n);
    assert(nota_track_set_armed(engine, track, 1) == NOTA_OK);
    assert(nota_engine_set_recording(engine, 1) == NOTA_OK);
    assert(nota_engine_audio_record_length_beats_of(engine, track) == 0.0);
    nota_engine_feed_input_test(engine, &block[0][0], 8, 4);
    assert(nota_engine_audio_record_length_beats_of(engine, track) > 0.0);
    assert(nota_engine_set_recording(engine, 0) == NOTA_OK);
    CALL(nota_engine_feed_input_test);
    nota_engine_destroy(engine);
}

static void verify_instrument_and_parameters(const char *cycle) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    NotaAuroraTable *table = NULL;
    assert(nota_aurora_table_build("cycle.wav.txt", &table) == NOTA_AURORA_ERR_FORMAT && table == NULL);
    assert(nota_aurora_table_build(cycle, &table) == NOTA_AURORA_OK && table != NULL);
    NotaAuroraTableInfo info;
    float samples[2048];
    assert(nota_aurora_table_info(table, &info) == 1 && info.frames == 1 && info.origin == 1);
    assert(nota_aurora_table_frames(table, samples, 2048) == 2048 && samples[512] == 1 && samples[1536] == -1);
    nota_aurora_table_free(table);
    CALL(nota_aurora_table_build);
    assert(nota_engine_add_audio_track(engine) > 0);
    assert(nota_builtin_device_param_default(engine, 4, 2) == 100);
    assert(nota_builtin_device_param_flags(engine, 0, 64) == NOTA_PARAM_CONFIG);
    CALL(nota_builtin_device_param_default);
    CALL(nota_builtin_device_param_flags);
    assert(nota_engine_master_volume_automation_count(engine) == 0);
    const NotaAutomationPoint points[2] = {{0, 0.25f, 0}, {2, 0.75f, 0}};
    assert(nota_engine_master_volume_automation_set(engine, points, 2) == NOTA_OK);
    assert(nota_engine_master_volume_automation_count(engine) == 2);
    CALL(nota_engine_master_volume_automation_count);
    nota_engine_destroy(engine);
}

static void write_text(const char *path, const char *contents) {
    FILE *file = fopen(path, "w");
    assert(file && fputs(contents, file) != EOF && fclose(file) == 0);
}

static void verify_frozen_plugin(const char *directory) {
    const char *id = "Synthetic.ManagedPlayback.Instrument";
    write_text("plugins.xml",
        "<KNOWNPLUGINS><PLUGIN name=\"Synthetic Instrument\" format=\"VST3\" isInstrument=\"1\" "
        "file=\"/synthetic/ManagedPlaybackInstrument.vst3\" notaId=\"Synthetic.ManagedPlayback.Instrument\"/>"
        "</KNOWNPLUGINS>");
    write_text("plugins-froze-nota.txt", "Synthetic.ManagedPlayback.Instrument\n");
    assert(nota_set_data_dir(directory) == NOTA_OK);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    const int32_t count = nota_engine_track_count(engine);
    assert(nota_engine_add_plugin_instrument_track(engine, -1) <= 0);
    assert(nota_engine_track_count(engine) == count);
    const int index = nota_pluginhost_index_of_id(id);
    assert(index >= 0);
    nota_pluginhost_autoload_scope(1);
    const int32_t track = nota_engine_add_plugin_instrument_track(engine, index);
    assert(track > 0 && nota_engine_track_count(engine) == count + 1);
    assert(strcmp(nota_track_instrument_plugin_id(engine, track), id) == 0);
    assert(nota_engine_plugin_loads_wait(engine, 1000) == 0 && nota_engine_plugin_loads_service(engine) == 0);
    assert(strcmp(nota_track_instrument_plugin_id(engine, track), id) == 0);
    assert(nota_device_plugin_load_state(engine, track, -1) == 4);
    assert(nota_device_plugin_load_reason_code(engine, track, -1) == 5);
    nota_pluginhost_autoload_scope(0);
    CALL(nota_engine_add_plugin_instrument_track);
    CALL(nota_engine_plugin_loads_service);
    CALL(nota_engine_plugin_loads_wait);
    nota_engine_destroy(engine);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    verify_frozen_plugin(argv[1]);
    char source[1024], click[1024], cycle[1024];
    assert(snprintf(source, sizeof(source), "%s/source.wav", argv[1]) < (int)sizeof(source));
    assert(snprintf(click, sizeof(click), "%s/click.wav", argv[1]) < (int)sizeof(click));
    assert(snprintf(cycle, sizeof(cycle), "%s/cycle.wav", argv[1]) < (int)sizeof(cycle));
    fixture(source, 4800, 0);
    fixture(click, 4, 1);
    fixture(cycle, 2048, 2);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    verify_audition(engine, source);
    verify_click(engine, click);
    nota_engine_destroy(engine);
    verify_capture();
    verify_instrument_and_parameters(cycle);
    return 0;
}
