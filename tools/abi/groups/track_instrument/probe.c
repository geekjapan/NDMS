/* SPDX-License-Identifier: AGPL-3.0-only */
#include <nota/nota_engine.h>
#include "../../probe_paths.h"
#include <assert.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

#define CALL(name) puts("call " #name)
#define TEST_ADD(name) do {     int32_t index = nota_engine_track_count(engine);     int32_t id = name(engine);     NotaTrackInfo track;     assert(name(NULL) == 0 && id > 0);     assert(nota_engine_get_track_info(engine, index, &track) == 1);     assert(track.id == id && track.type == 1 && track.clip_count == 0);     CALL(name); } while (0)

static void impulse(const char *path) {
    const unsigned char wave[] = {
        'R','I','F','F',44,0,0,0,'W','A','V','E',
        'f','m','t',' ',16,0,0,0,1,0,2,0,128,187,0,0,0,238,2,0,4,0,16,0,
        'd','a','t','a',8,0,0,0,0,64,0,32,0,0,0,0
    };
    FILE *file = probe_fopen(path, "wb");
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

static void held_input(void) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    assert(nota_engine_note_on(engine, 67, 0.8f) == NOTA_OK);
    assert(nota_engine_note_on(engine, 59, 0.5f) == NOTA_OK);
    int32_t pitches[2] = {-1, -1};
    assert(nota_engine_live_held_notes(engine, pitches, 1) == 1 && pitches[0] == 59 && pitches[1] == -1);
    assert(nota_engine_live_held_notes(engine, pitches, 2) == 2 && pitches[1] == 67);
    assert(nota_engine_note_off(engine, 59) == NOTA_OK);
    assert(nota_engine_live_held_notes(engine, pitches, 2) == 1 && pitches[0] == 67);
    assert(nota_engine_live_held_notes(engine, NULL, 2) == 0);
    nota_engine_reset(engine);
    assert(nota_engine_live_held_notes(engine, pitches, 2) == 1 && pitches[0] == 67);
    assert(nota_engine_note_off(engine, 67) == NOTA_OK);
    assert(nota_engine_live_held_notes(engine, pitches, 2) == 0);
    CALL(nota_engine_live_held_notes);
    nota_engine_destroy(engine);
}

static void parts_and_external(NotaEngine *engine) {
    const int32_t rack = nota_engine_add_instrument_rack_track(engine);
    assert(rack > 0);
    int32_t chains = nota_track_part_count(engine, rack);
    assert(nota_rack_add_chain(engine, rack, 0) == chains);
    nota_rack_set_chain_name(engine, rack, chains, "高音");
    assert(nota_track_part_count(engine, rack) == chains + 1);
    char text[32] = {0};
    assert(nota_track_part_name(engine, rack, chains, text, 4) == 6 && strcmp(text, "高") == 0);
    assert(nota_track_part_name(engine, rack, -1, text, sizeof text) == 0 && text[0] == 0);
    const int32_t rhythm = nota_engine_add_rhythm_track(engine);
    assert(nota_track_part_count(engine, rhythm) == 8);
    assert(nota_track_part_name(engine, rhythm, 0, text, sizeof text) == 6 && strcmp(text, "1 Kick") == 0);
    CALL(nota_track_part_count);
    CALL(nota_track_part_name);

    const int32_t external = nota_engine_add_external_midi_track(engine);
    assert(external > 0 && nota_track_instrument_kind(engine, external) == 19);
    assert(nota_external_midi_channel(engine, external) == 1);
    assert(nota_external_midi_status(engine, external) == 0);
    assert(nota_external_midi_set(engine, external, "synthetic:missing", "舞台", "stage", 0) == NOTA_OK);
    assert(nota_external_midi_set(engine, external, NULL, NULL, NULL, 17) == NOTA_ERR_INVALID_ARG);
    assert(nota_external_midi_status(engine, external) == 2);
    assert(nota_external_midi_channel(engine, external) == 0 && nota_external_midi_channel(engine, rack) == -1);
    assert(nota_external_midi_text(engine, external, 1, text, 4) == 6 && strcmp(text, "舞") == 0);
    assert(nota_external_midi_text(engine, external, 0, NULL, 0) == 17);
    assert(nota_external_midi_text(engine, external, -1, text, sizeof text) == -1);
    assert(nota_engine_undo(engine) == NOTA_OK && nota_external_midi_status(engine, external) == 0);
    assert(nota_engine_redo(engine) == NOTA_OK && nota_external_midi_status(engine, external) == 2);
    assert(nota_external_midi_set(engine, external, NULL, NULL, NULL, 1) == NOTA_OK);
    assert(nota_external_midi_status(engine, external) == 0);
    CALL(nota_engine_add_external_midi_track);
    CALL(nota_external_midi_set);
    CALL(nota_external_midi_status);
    CALL(nota_external_midi_channel);
    CALL(nota_external_midi_text);
}

static void playback_readback(void) {
    NotaEngine *engine = nota_engine_create();
    assert(engine && nota_engine_set_offline_render(engine, 1, 48000.0) == NOTA_OK);
    const int32_t external = nota_engine_add_external_midi_track(engine);
    assert(external > 0);
    assert(nota_external_midi_set(engine, external, "synthetic:missing", "", "", 0) == NOTA_OK);
    const int32_t scale = nota_track_add_midi_effect(engine, external, 2);
    assert(scale == 0 && nota_midi_effect_set_param(engine, external, scale, 2, 12.0f) == NOTA_OK);
    assert(nota_track_note_on(engine, external, 60, 0.8f) == NOTA_OK);
    uint64_t bits[2] = {~0ull, ~0ull};
    assert(nota_track_sounding_notes(engine, external, bits) == 0 && bits[0] == 0 && bits[1] == 0);
    float pcm[256];
    assert(nota_engine_render_offline_at(engine, pcm, 128, 48000.0) == NOTA_OK);
    for (size_t index = 0; index < sizeof pcm / sizeof pcm[0]; ++index)
        assert(pcm[index] == 0.0f);
    assert(nota_track_sounding_notes(engine, external, bits) == 1 && bits[0] == 0 && bits[1] == (1ull << 8));
    assert(nota_track_note_off(engine, external, 60) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, pcm, 128, 48000.0) == NOTA_OK);
    assert(nota_track_sounding_notes(engine, external, bits) == 0 && bits[0] == 0 && bits[1] == 0);
    assert(nota_track_sounding_notes(engine, external, NULL) == 0);
    CALL(nota_track_sounding_notes);

    const int32_t audio = nota_engine_add_audio_track(engine);
    const int32_t group = nota_engine_add_group_track(engine);
    const int32_t master = nota_engine_master_track_id(engine);
    assert(audio > 0 && group > 0 && master > 0);
    assert(nota_track_set_main_output(engine, audio, group) == NOTA_MAIN_OUTPUT_OK);
    assert(nota_track_add_builtin_device(engine, audio, 14) == 0);
    assert(nota_track_add_builtin_device(engine, master, 14) == 0);
    assert(nota_track_latency_samples(engine, audio) == 144);
    assert(nota_track_latency_samples(engine, master) == 144);
    assert(nota_track_latency_samples(engine, group) == 0);
    assert(nota_track_latency_samples(engine, -1) == 0);
    assert(nota_device_set_param(engine, audio, 0, 5, 5.0f) == NOTA_OK);
    assert(nota_track_latency_samples(engine, audio) == 240);
    CALL(nota_track_latency_samples);
    nota_engine_destroy(engine);
}

static void sample_playheads(const char *path) {
    const unsigned char header[] = {
        'R','I','F','F',36,32,0,0,'W','A','V','E',
        'f','m','t',' ',16,0,0,0,1,0,1,0,128,187,0,0,0,119,1,0,2,0,16,0,
        'd','a','t','a',0,32,0,0
    };
    unsigned char sample[8192] = {0};
    for (size_t index = 1; index < sizeof sample; index += 2)
        sample[index] = 64;
    FILE *file = probe_fopen(path, "wb");
    assert(file && fwrite(header, 1, sizeof header, file) == sizeof header);
    assert(fwrite(sample, 1, sizeof sample, file) == sizeof sample && fclose(file) == 0);

    NotaEngine *engine = nota_engine_create();
    assert(engine && nota_engine_set_offline_render(engine, 1, 48000.0) == NOTA_OK);
    const int32_t sampler = nota_engine_add_sampler_track(engine, path, 60, 0);
    const int32_t grain = nota_engine_add_grain_synth_track(engine);
    assert(sampler > 0 && grain > 0 && nota_track_set_grain_sample(engine, grain, path, 60) == 1);
    assert(nota_track_sampler_play_position(engine, sampler) == -1.0f);
    assert(nota_track_sampler_play_position(engine, grain) == -1.0f);
    float positions[] = {-2.0f, -2.0f};
    assert(nota_track_grain_play_positions(engine, grain, positions, 2) == 0 && positions[0] == -2.0f);
    const NotaNoteData notes[] = {
        {.pitch = 60, .start_beat = 0, .length_beats = 1, .velocity = 0.8f},
        {.pitch = 67, .start_beat = 0, .length_beats = 1, .velocity = 0.8f},
    };
    assert(nota_track_add_midi_clip(engine, sampler, 0, 2) == 0);
    assert(nota_track_add_midi_clip(engine, grain, 0, 2) == 0);
    assert(nota_clip_set_notes(engine, sampler, 0, notes, 1) == NOTA_OK);
    assert(nota_clip_set_notes(engine, grain, 0, notes, 2) == NOTA_OK);
    float tap[256];
    assert(nota_track_instrument_output(engine, sampler, tap, 256) == 256);
    for (size_t index = 0; index < sizeof tap / sizeof tap[0]; ++index)
        assert(tap[index] == 0.0f);
    assert(nota_transport_play(engine) == NOTA_OK);
    float pcm[512];
    assert(nota_engine_render_offline_at(engine, pcm, 256, 48000.0) == NOTA_OK);
    const float cursor = nota_track_sampler_play_position(engine, sampler);
    assert(cursor > 0.0f && cursor < 1.0f);
    assert(nota_track_grain_play_positions(engine, grain, positions, 1) == 1);
    assert(positions[0] >= 0.0f && positions[0] <= 1.0f && positions[1] == -2.0f);
    assert(nota_track_grain_play_positions(engine, grain, positions, 2) == 2);
    assert(positions[1] >= 0.0f && positions[1] <= 1.0f);
    assert(nota_track_grain_play_positions(engine, grain, NULL, 2) == 0);
    assert(nota_engine_render_offline_at(engine, pcm, 256, 48000.0) == NOTA_OK);
    assert(nota_track_sampler_play_position(engine, sampler) > cursor);
    assert(nota_track_instrument_output(engine, sampler, tap, 256) == 256);
    float peak = 0.0f;
    for (size_t index = 0; index < sizeof tap / sizeof tap[0]; ++index)
        if (tap[index] > peak) peak = tap[index];
    assert(peak > 0.001f);
    assert(nota_track_instrument_output(engine, sampler, NULL, 1) == 0);
    float scope[17] = {0};
    int32_t scope_count = nota_track_instrument_scope(engine, grain, scope, 17);
    assert(scope_count >= 5 && scope_count == 2 + (int32_t)scope[1] * 3 && scope[0] == 2);
    for (int32_t index = 2; index < scope_count; ++index) {
        const float tolerance = (index - 2) % 3 == 2 ? 0.001f : 0.0f;
        assert(scope[index] >= -tolerance && scope[index] <= 1.0f + tolerance);
    }
    scope[2] = -2.0f;
    assert(nota_track_instrument_scope(engine, grain, scope, 4) == 2 &&
           scope[0] == 2 && scope[1] == 0 && scope[2] == -2.0f);
    assert(nota_track_instrument_scope(engine, grain, scope, 1) == 0);
    CALL(nota_track_sampler_play_position);
    CALL(nota_track_grain_play_positions);
    CALL(nota_track_instrument_scope);
    CALL(nota_track_instrument_output);
    nota_engine_destroy(engine);
}

static void instrument_voices(void) {
    NotaEngine *engine = nota_engine_create();
    assert(engine && nota_engine_set_offline_render(engine, 1, 48000.0) == NOTA_OK);
    const int32_t pentad = nota_engine_add_pentad_track(engine);
    assert(pentad > 0 && nota_track_active_voices(engine, pentad) == 0);
    assert(nota_track_active_voices(engine, -1) == -1);
    assert(nota_track_note_on(engine, pentad, 67, 0.7f) == NOTA_OK);
    assert(nota_track_note_on(engine, pentad, 59, 0.7f) == NOTA_OK);
    assert(nota_track_note_on(engine, pentad, 67, 0.8f) == NOTA_OK);
    float pcm[512];
    assert(nota_engine_render_offline_at(engine, pcm, 256, 48000.0) == NOTA_OK);
    assert(nota_track_active_voices(engine, pentad) > 0);
    int32_t pitches[] = {-1, -1};
    assert(nota_track_held_notes(engine, pentad, pitches, 1) == 1 && pitches[0] == 67 && pitches[1] == -1);
    assert(nota_track_held_notes(engine, pentad, pitches, 2) == 2 && pitches[0] == 67 && pitches[1] == 59);
    assert(nota_track_note_off(engine, pentad, 67) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, pcm, 256, 48000.0) == NOTA_OK);
    assert(nota_track_held_notes(engine, pentad, pitches, 2) == 2 && pitches[0] == 67 && pitches[1] == 59);
    assert(nota_track_note_off(engine, pentad, 67) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, pcm, 256, 48000.0) == NOTA_OK);
    assert(nota_track_held_notes(engine, pentad, pitches, 2) == 1 && pitches[0] == 59);
    assert(nota_track_held_notes(engine, pentad, NULL, 2) == 0);
    CALL(nota_track_active_voices);
    CALL(nota_track_held_notes);
    nota_engine_destroy(engine);
}

static NotaMosaicStatus loaded_mosaic(NotaEngine *engine, int32_t track) {
    NotaMosaicStatus status = {0};
    const struct timespec tick = {0, 1000000};
    for (int attempt = 0; attempt < 500; ++attempt) {
        assert(nota_track_mosaic_status(engine, track, &status) == 1);
        if (status.state == 2) break;
        nanosleep(&tick, NULL);
    }
    assert(status.state == 2 && status.files_done == 1 && status.files_total == 1);
    return status;
}

static void mosaic_readback(const char *path) {
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    const int32_t track = nota_engine_add_mosaic_track(engine);
    NotaMosaicStatus status;
    assert(track > 0 && nota_track_mosaic_status(engine, track, &status) == 1);
    assert(status.state == 0 && status.files_total == 0 && status.zones == 0);
    assert(nota_track_mosaic_zone_sample_id(engine, track, 0) == 0);
    char program[8192];
    int length = snprintf(program, sizeof program, "mosaic 1\nfile %s\nzone f=0 root=60\nzone f=0 root=67\n", path);
    assert(length > 0 && (size_t)length < sizeof program);
    assert(nota_track_mosaic_set_program(engine, track, program, 1) == 1);
    status = loaded_mosaic(engine, track);
    assert(status.missing == 0 && status.zones == 2 && status.serial != 0);
    assert(status.disk_done == 8236 && status.disk_total == 8236 && status.ram_bytes == 16384);
    const int ready_serial = status.serial;
    assert(nota_track_mosaic_status(engine, track, &status) == 1 && status.serial == ready_serial);
    int64_t id = nota_track_mosaic_zone_sample_id(engine, track, 0);
    assert(id > 0 && nota_track_mosaic_zone_sample_id(engine, track, 1) == id);
    assert(nota_track_mosaic_zone_sample_id(engine, track, -1) == 0);
    assert(nota_track_mosaic_zone_sample_id(engine, track, 2) == 0);
    NotaSampleInfo sample;
    float pcm[2];
    assert(nota_sample_get_info(engine, id, &sample) == 1 &&
           sample.channels == 1 && sample.frames == 4096 && sample.sample_rate == 48000.0);
    assert(nota_sample_read(engine, id, pcm, 2) == 4096 && pcm[0] == 0.5f && pcm[1] == 0.5f);
    assert(nota_track_mosaic_status(engine, -1, &status) == 0);
    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(nota_track_mosaic_status(engine, track, &status) == 1 && status.state == 0 && status.zones == 0);
    CALL(nota_track_mosaic_status);
    CALL(nota_track_mosaic_zone_sample_id);
    printf("layout NotaMosaicStatus %zu %zu state=%zu files_done=%zu files_total=%zu missing=%zu zones=%zu serial=%zu disk_done=%zu disk_total=%zu ram_bytes=%zu\n",
           sizeof(NotaMosaicStatus), _Alignof(NotaMosaicStatus),
           offsetof(NotaMosaicStatus, state), offsetof(NotaMosaicStatus, files_done),
           offsetof(NotaMosaicStatus, files_total), offsetof(NotaMosaicStatus, missing),
           offsetof(NotaMosaicStatus, zones), offsetof(NotaMosaicStatus, serial),
           offsetof(NotaMosaicStatus, disk_done), offsetof(NotaMosaicStatus, disk_total),
           offsetof(NotaMosaicStatus, ram_bytes));
    nota_engine_destroy(engine);
}

static void render_flux(const char *path, int source_kind, int part, float output[4096]) {
    NotaEngine *engine = nota_engine_create();
    assert(engine && nota_engine_set_offline_render(engine, 1, 48000.0) == NOTA_OK);
    const int32_t flux = nota_engine_add_flux_synth_track(engine);
    assert(flux > 0 && nota_track_instrument_accepts_sidechain(engine, flux) == 1);
    const float state[] = {0.34f, 0.28f, 1.0f, 0.0f, 0.0f, 0.45f, 0.40f,
                           0.62f, 0.55f, 0.0f, 0.0f, 0.50f, 0.70f};
    assert(nota_track_instrument_set_state_undoable(engine, flux, (const uint8_t *)state, sizeof state) == 1);
    const int32_t source = source_kind == 2 ? nota_engine_add_rhythm_track(engine)
        : source_kind == 3 ? nota_engine_add_instrument_rack_track(engine) : nota_engine_add_audio_track(engine);
    assert(source > 0 && nota_track_instrument_accepts_sidechain(engine, source) == 0);
    assert(nota_track_set_main_output(engine, source, -1) == NOTA_MAIN_OUTPUT_OK);
    const NotaNoteData tone = {.pitch = 60, .start_beat = 0, .length_beats = 1, .velocity = 0.8f};
    assert(nota_track_add_midi_clip(engine, flux, 0, 2) == 0);
    assert(nota_clip_set_notes(engine, flux, 0, &tone, 1) == NOTA_OK);
    if (source_kind == 3) {
        int32_t chain = nota_rack_add_chain(engine, source, 0);
        assert(chain >= 0);
        assert(nota_track_add_midi_clip(engine, source, 0, 2) == 0);
        assert(nota_clip_set_notes(engine, source, 0, &tone, 1) == NOTA_OK);
        const int32_t master = nota_engine_master_track_id(engine);
        const int32_t lane = nota_track_add_automation_lane(engine, master, 6, -1, -1);
        const NotaAutomationPoint tempo[] = {{0, 120, 0}, {0.25, 100, 0}};
        assert(lane >= 0 && nota_track_automation_set_points(engine, master, lane, tempo, 2) == NOTA_OK);
        if (part >= 0) part = chain;
    } else if (source_kind == 2) {
        const NotaNoteData kick = {.pitch = 36, .start_beat = 0, .length_beats = 1, .velocity = 0.9f};
        assert(nota_track_add_midi_clip(engine, source, 0, 2) == 0);
        assert(nota_clip_set_notes(engine, source, 0, &kick, 1) == NOTA_OK);
    } else {
        assert(nota_track_add_audio_clip(engine, source, path, 0) == 0);
    }
    int32_t route_source = -2, route_part = -2;
    assert(nota_track_instrument_sidechain_key(engine, flux, &route_source, &route_part) == 0 &&
           route_source == -1 && route_part == -1);
    assert(nota_track_set_instrument_sidechain_key(engine, flux, source, 8) == -1);
    if (source_kind == 1) {
        nota_track_set_instrument_sidechain_source(engine, flux, source);
        assert(nota_track_instrument_sidechain_source(engine, flux) == source);
        assert(nota_track_instrument_sidechain_key(engine, flux, &route_source, &route_part) == 0 &&
               route_source == source && route_part == -1);
    } else if (source_kind == 2 || (source_kind == 3 && part >= 0)) {
        assert(nota_track_set_instrument_sidechain_key(engine, flux, source, part) == 0);
        assert(nota_track_instrument_sidechain_key(engine, flux, &route_source, &route_part) == 0 &&
               route_source == source && route_part == part);
    }
    assert(nota_transport_play(engine) == NOTA_OK);
    assert(nota_engine_render_offline_at(engine, output, 2048, 48000.0) == NOTA_OK);
    nota_engine_destroy(engine);
}

static void flux_sidechain(const char *path) {
    float dry[4096], track[4096], pad[4096], quiet_pad[4096], rack[4096], dry_rack[4096];
    render_flux(path, 0, -1, dry);
    render_flux(path, 1, -1, track);
    render_flux(path, 2, 0, pad);
    render_flux(path, 2, 1, quiet_pad);
    render_flux(path, 3, 0, rack);
    render_flux(path, 3, -2, dry_rack);
    double track_difference = 0, part_difference = 0, quiet_difference = 0, rack_difference = 0;
    for (size_t i = 0; i < 4096; ++i) {
        double a = track[i] - dry[i], b = pad[i] - dry[i], c = quiet_pad[i] - dry[i];
        track_difference += a * a;
        part_difference += b * b;
        quiet_difference += c * c;
        double d = rack[i] - dry_rack[i];
        rack_difference += d * d;
    }
    assert(track_difference > 0.01 && part_difference > 0.001 && quiet_difference < 0.000001);
    assert(rack_difference > 0.001);
    CALL(nota_track_instrument_accepts_sidechain);
    CALL(nota_track_set_instrument_sidechain_source);
    CALL(nota_track_instrument_sidechain_source);
    CALL(nota_track_set_instrument_sidechain_key);
    CALL(nota_track_instrument_sidechain_key);
}

static int32_t parameter(NotaEngine *engine, int32_t track, const char *id) {
    int32_t count = nota_plugin_param_count(engine, track, -1);
    for (int32_t i = 0; i < count; ++i) {
        const char *key = nota_plugin_param_id(engine, track, -1, i);
        if (key && strcmp(key, id) == 0) return i;
    }
    return -1;
}

static void instrument_previews(void) {
    NotaEngine *engine = nota_engine_create();
    assert(engine && nota_engine_set_offline_render(engine, 1, 48000.0) == NOTA_OK);
    int32_t sampler = nota_engine_add_sampler_instrument_track(engine);
    int32_t shape = parameter(engine, sampler, "lfoshape");
    assert(shape >= 0 && nota_plugin_param_set(engine, sampler, -1, shape, 0.25f) == NOTA_OK);
    NotaLfoPreviewPosition pos;
    float lfo[8];
    assert(nota_instrument_lfo_preview(engine, sampler, -1, -1, 0, 0, 0, lfo, 8, &pos) == 8);
    assert(pos.phase == -1.0f && lfo[0] == -1.0f && lfo[4] == 1.0f);
    assert(nota_instrument_lfo_preview(engine, sampler, -1, -1, 0, 1, 0, lfo, 8, &pos) == 0);

    int32_t twin = nota_engine_add_twin_track(engine);
    int32_t lfo_shape = parameter(engine, twin, "lo.a.lfo1shape");
    int32_t fx_type = parameter(engine, twin, "lo.a.modfxtype");
    int32_t fx_depth = parameter(engine, twin, "lo.a.modfxdepth");
    int32_t fx_rate = parameter(engine, twin, "lo.a.modfxrate");
    assert(lfo_shape >= 0 && fx_type >= 0 && fx_depth >= 0 && fx_rate >= 0);
    const int32_t count = nota_plugin_param_count(engine, twin, -1);
    assert(count > 0 && count < 4096);
    uint8_t preset[8 + 4096 * sizeof(float)] = {'T', 'W', 'N', '1'};
    const uint32_t parameter_count = (uint32_t)count;
    memcpy(preset + 4, &parameter_count, sizeof parameter_count);
    for (int32_t index = 0; index < count; ++index) {
        const float value = index == lfo_shape || index == fx_depth ? 0.4f
            : index == fx_type ? 1.0f : index == fx_rate ? 0.0f
            : nota_plugin_param_default(engine, twin, -1, index);
        memcpy(preset + 8 + index * sizeof value, &value, sizeof value);
    }
    assert(nota_track_instrument_set_state_undoable(engine, twin, preset, 8 + count * sizeof(float)) == 1);
    assert(nota_instrument_lfo_preview(engine, twin, -1, -1, 0, 0, 0, lfo, 8, &pos) == 8);
    assert(lfo[0] == 1.0f && lfo[4] == 0.0f && lfo[7] == -0.75f);
    float effect[15];
    assert(nota_instrument_mod_fx_preview(engine, twin, -1, -1, 0, 0, effect, 5) == 3);
    assert(effect[0] == 0 && effect[1] > 0.34f && effect[2] < -0.34f &&
           effect[3] > 0.399f && effect[3] < 0.401f);
    assert(nota_instrument_mod_fx_preview(engine, twin, -1, -1, 0, 1, effect, 5) == 1 &&
           effect[1] == 0 && effect[2] == 0);
    assert(nota_track_note_on(engine, twin, 60, 0.8f) == NOTA_OK);
    float pcm[512];
    assert(nota_engine_render_offline_at(engine, pcm, 256, 48000.0) == NOTA_OK);
    assert(nota_instrument_lfo_preview(engine, twin, -1, -1, 0, 0, 0, lfo, 8, &pos) == 8 &&
           pos.phase >= 0 && pos.phase < 1 && pos.value <= 1 && pos.value >= -1);
    CALL(nota_instrument_lfo_preview);
    CALL(nota_instrument_mod_fx_preview);
    printf("layout NotaLfoPreviewPosition %zu %zu phase=%zu value=%zu\n",
           sizeof(NotaLfoPreviewPosition), _Alignof(NotaLfoPreviewPosition),
           offsetof(NotaLfoPreviewPosition, phase), offsetof(NotaLfoPreviewPosition, value));
    nota_engine_destroy(engine);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    held_input();
    playback_readback();
    instrument_voices();
    instrument_previews();
    char path[4096];
    int sample_length = snprintf(path, sizeof path, "%s/long-impulse.wav", argv[1]);
    assert(sample_length > 0 && (size_t)sample_length < sizeof path);
    sample_playheads(path);
    flux_sidechain(path);
    mosaic_readback(path);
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
    assert(nota_track_mosaic_set_program(engine, mosaic, program, 1) == 1);
    assert(loaded_mosaic(engine, mosaic).missing == 1);
    assert(nota_track_mosaic_zone_sample_id(engine, mosaic, 0) == 0);
    nota_path_root_set("samples", argv[1]);
    assert(nota_track_mosaic_set_program(engine, mosaic, program, 1) == 1);
    assert(loaded_mosaic(engine, mosaic).missing == 0);
    assert(nota_track_mosaic_zone_sample_id(engine, mosaic, 0) > 0);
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
    /* The pinned engine exports SLC2 and all 62 controls even for this short SLC1 input. */
    enum { header = 48, controls = 62 * 4, cut = 8 };
    unsigned char before[header + cut + controls] = {0}, restored[sizeof before] = {0};
    assert(nota_track_instrument_set_state_undoable(engine, sampler, sliced, sizeof sliced) == 1);
    assert(nota_plugin_get_state(engine, sampler, -1, before, sizeof before) == (int32_t)sizeof before);
    assert(memcmp(before, "SLC2", 4) == 0 && before[4] == 1 && before[8] == 36);
    assert(before[12] == 1 && before[24] == 16 && memcmp(before + header, sliced + 24, cut + 4) == 0);
    assert(nota_track_set_sampler_sample(engine, sampler, named, 57) == 1);
    assert(nota_track_sampler_info(engine, sampler, &info) == 1 && info.loop == 0 && info.root_note == 57);
    assert(nota_plugin_get_state(engine, sampler, -1, restored, sizeof restored) == header + controls);
    assert(memcmp(restored, before, 12) == 0 && restored[12] == 0);
    assert(memcmp(restored + 13, before + 13, header - 13) == 0);
    assert(memcmp(restored + header, before + header + cut, controls) == 0);
    assert(nota_engine_undo(engine) == NOTA_OK);
    assert(nota_plugin_get_state(engine, sampler, -1, restored, sizeof restored) == (int32_t)sizeof before);
    assert(memcmp(restored, before, sizeof before) == 0);
    assert(nota_track_sampler_info(engine, sampler, &info) == 1 && info.loop == 0 && info.root_note == 72);

    CALL(nota_track_instrument_set_state_undoable);
    CALL(nota_track_set_sampler_sample);
    CALL(nota_track_sampler_info);

    printf("layout NotaSamplerInfo %zu %zu sample_id=%zu root_note=%zu loop=%zu\n",
           sizeof(NotaSamplerInfo), _Alignof(NotaSamplerInfo),
           offsetof(NotaSamplerInfo, sample_id), offsetof(NotaSamplerInfo, root_note), offsetof(NotaSamplerInfo, loop));
    parts_and_external(engine);
    roles(engine);
    nota_engine_destroy(engine);
    return 0;
}
