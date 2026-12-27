// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

#define CALL(name) puts("call " #name)
#define REJECT(engine, call, expected) do { \
    const uint64_t edits = nota_engine_edit_count(engine); \
    assert((call) == (expected)); \
    assert(nota_engine_edit_count(engine) == edits); \
} while (0)

static void track_edits(void) {
    NotaEngine *e = nota_engine_create();
    assert(e);
    const int32_t group = nota_engine_add_group_track(e);
    const int32_t audio = nota_engine_add_audio_track(e);
    const int32_t instrument = nota_engine_add_instrument_track(e);
    assert(group > 0 && audio > 0 && instrument > 0);
    assert(nota_engine_set_track_group(e, audio, group) == NOTA_OK);
    assert(nota_track_set_edit_link(e, group, 1) == NOTA_OK);
    assert(nota_track_set_input(e, audio, 2, 2) == NOTA_OK);
    assert(nota_track_set_builtin_instrument(e, instrument, 1) == NOTA_OK);
    const int64_t identity = nota_track_instrument_id(e, instrument);
    assert(identity > 0);

    nota_engine_clear_undo_history(e);
    assert(nota_track_set_edit_link(e, group, 0) == NOTA_OK);
    assert(nota_engine_undo(e) == NOTA_OK && nota_engine_can_redo(e));

    REJECT(e, nota_track_set_edit_link(e, audio, 1), NOTA_ERR_INVALID_ARG);
    assert(nota_track_get_edit_link(e, audio) == 0 && nota_track_get_edit_link(e, group) == 1);
    CALL(nota_track_set_edit_link);
    REJECT(e, nota_track_set_input(e, audio, 2, 3), NOTA_ERR_INVALID_ARG);
    REJECT(e, nota_track_set_input(e, audio, 3, 2), NOTA_ERR_INVALID_ARG);
    REJECT(e, nota_track_set_input(e, audio, 64, 1), NOTA_ERR_INVALID_ARG);
    REJECT(e, nota_track_set_input(e, instrument, 2, 2), NOTA_ERR_INVALID_ARG);
    assert(nota_track_get_input(e, audio) == (2 | (2 << 8)));
    assert(nota_track_get_input(e, instrument) == -1);
    CALL(nota_track_set_input);

    REJECT(e, nota_track_set_builtin_instrument(e, instrument, 999), NOTA_ERR_UNKNOWN);
    REJECT(e, nota_track_set_builtin_instrument(e, audio, 0), NOTA_ERR_UNKNOWN);
    REJECT(e, nota_track_clear_instrument(e, audio), NOTA_ERR_UNKNOWN);
    assert(nota_track_instrument_kind(e, instrument) == 1);
    assert(nota_track_instrument_id(e, instrument) == identity && nota_track_instrument_id(e, audio) == 0);
    CALL(nota_track_set_builtin_instrument);

    assert(!nota_engine_can_undo(e) && nota_engine_can_redo(e));
    assert(nota_engine_redo(e) == NOTA_OK && nota_track_get_edit_link(e, group) == 0);
    assert(nota_track_clear_instrument(e, instrument) == NOTA_OK);
    REJECT(e, nota_track_clear_instrument(e, instrument), NOTA_ERR_UNKNOWN);
    assert(nota_track_instrument_id(e, instrument) == 0);
    assert(nota_engine_undo(e) == NOTA_OK && nota_track_instrument_id(e, instrument) == identity);
    CALL(nota_track_clear_instrument);
    nota_engine_destroy(e);
}

static void routing_edits(void) {
    NotaEngine *e = nota_engine_create();
    assert(e);
    const int32_t source = nota_engine_add_audio_track(e);
    const int32_t target = nota_engine_add_audio_track(e);
    const int32_t instrument = nota_engine_add_instrument_track(e);
    const int32_t compressor = nota_track_add_builtin_device(e, target, 1);
    assert(source > 0 && target > 0 && instrument > 0 && compressor == 0);
    assert(nota_track_set_main_output(e, source, target) == NOTA_MAIN_OUTPUT_OK);
    assert(nota_routing_set_sidechain(e, target, -1, -1, 1, compressor, source, -1, 1, 6.0f, 0.5f) == 0);
    nota_engine_clear_undo_history(e);

    REJECT(e, nota_track_set_main_output(e, source, instrument), NOTA_MAIN_OUTPUT_INCOMPATIBLE_DESTINATION);
    REJECT(e, nota_track_set_main_output(e, target, source), NOTA_MAIN_OUTPUT_CYCLE);
    assert(nota_track_main_output(e, source) == target && nota_track_main_output(e, target) == -2);
    CALL(nota_track_set_main_output);

    REJECT(e, nota_routing_set_sidechain(e, target, -1, -1, 1, compressor, source, -1, 2, 0.0f, 1.0f), -1);
    int32_t actual_source, part, pre;
    float gain, mix;
    assert(nota_routing_sidechain(e, target, -1, -1, 1, compressor, &actual_source, &part, &pre, &gain, &mix) == 1);
    assert(actual_source == source && part == -1 && pre == 1 && gain == 6.0f && mix == 0.5f);
    CALL(nota_routing_set_sidechain);
    assert(!nota_engine_can_undo(e) && !nota_engine_can_redo(e));
    nota_engine_destroy(e);
}

static void session_edits(void) {
    NotaEngine *e = nota_engine_create();
    assert(e);
    const int32_t track = nota_engine_add_instrument_track(e);
    assert(track > 0);
    assert(nota_session_add_scene(e) >= 0);
    assert(nota_session_add_scene(e) >= 0);
    const int32_t missing_scene = nota_session_scene_count(e);

    const NotaSlotTakeLength take = {NOTA_SLOT_TAKE_FIXED, 2, 1};
    const NotaSlotLandingRule rule = {NOTA_SLOT_LANDING_SCENE, 1, 0.5};
    assert(nota_session_set_slot_take_length(e, track, 0, &take) == NOTA_OK);
    assert(nota_session_set_slot_landing_rule(e, track, 0, &rule) == NOTA_OK);
    nota_engine_clear_undo_history(e);

    const NotaSlotTakeLength rejected_takes[] = {
        {3, 2, 1},
        {NOTA_SLOT_TAKE_FIXED, 0, 0},
        {NOTA_SLOT_TAKE_FIXED, 64, 1},
        {NOTA_SLOT_TAKE_FIXED, 1, 32},
    };
    REJECT(e, nota_session_set_slot_take_length(e, track, missing_scene, &take), NOTA_ERR_INVALID_ARG);
    for (size_t i = 0; i < sizeof rejected_takes / sizeof rejected_takes[0]; ++i) {
        REJECT(e, nota_session_set_slot_take_length(e, track, 0, &rejected_takes[i]), NOTA_ERR_INVALID_ARG);
        NotaSlotTakeLength actual;
        assert(nota_session_get_slot_take_length(e, track, 0, &actual) == 1);
        assert(actual.mode == take.mode && actual.bars == take.bars && actual.beats == take.beats);
    }
    assert(nota_session_scene_count(e) == missing_scene);
    CALL(nota_session_set_slot_take_length);

    const NotaSlotLandingRule rejected_rules[] = {
        {3, 1, 0.5},
        {NOTA_SLOT_LANDING_SCENE, missing_scene, 0.5},
        {NOTA_SLOT_LANDING_SCENE, 1, 32.5},
    };
    REJECT(e, nota_session_set_slot_landing_rule(e, track, missing_scene, &rule), NOTA_ERR_INVALID_ARG);
    for (size_t i = 0; i < sizeof rejected_rules / sizeof rejected_rules[0]; ++i) {
        REJECT(e, nota_session_set_slot_landing_rule(e, track, 0, &rejected_rules[i]), NOTA_ERR_INVALID_ARG);
        NotaSlotLandingRule actual;
        assert(nota_session_get_slot_landing_rule(e, track, 0, &actual) == 1);
        assert(actual.action == rule.action && actual.scene == rule.scene && actual.quant_beats == rule.quant_beats);
    }
    assert(nota_session_scene_count(e) == missing_scene);
    CALL(nota_session_set_slot_landing_rule);
    assert(!nota_engine_can_undo(e) && !nota_engine_can_redo(e));
    nota_engine_destroy(e);
}

static void arrangement_edits(void) {
    NotaEngine *e = nota_engine_create();
    assert(e);
    const int32_t track = nota_engine_add_instrument_track(e);
    const int32_t clip = nota_track_add_midi_clip(e, track, 1.0, 2.0);
    const NotaSection sections[] = {{0.0, 4.0, "Verse"}, {3.0, 4.0, "Bridge"}};
    assert(track > 0 && clip == 0);
    assert(nota_engine_set_sections(e, sections, 2, 0) == NOTA_OK);

    const int32_t master = nota_engine_master_track_id(e);
    const int32_t lane = nota_track_add_automation_lane(e, master, 6, -1, -1);
    const NotaAutomationPoint tempos[] = {{0.0, 100.0f, 0.0f}, {4.0, 140.0f, 0.0f}};
    assert(lane >= 0 && nota_track_automation_set_points(e, master, lane, tempos, 2) == NOTA_OK);
    assert(nota_engine_tempo_automated(e) == 1 && nota_tempo_bpm_at(e, 2.0) == 120.0);
    const double time_at_four = nota_tempo_beat_to_seconds(e, 4.0);
    nota_engine_clear_undo_history(e);

    REJECT(e, nota_transport_set_bpm(e, 160.0), NOTA_ERR_INVALID_ARG);
    assert(nota_engine_tempo_automated(e) == 1 && nota_tempo_bpm_at(e, 2.0) == 120.0);
    assert(nota_tempo_beat_to_seconds(e, 4.0) == time_at_four);
    CALL(nota_transport_set_bpm);

    assert(nota_section_overlaps(e, 0) == 1);
    REJECT(e, nota_section_move(e, 0, 2), NOTA_ERR_INVALID_ARG);
    REJECT(e, nota_section_duplicate_with_content(e, 0), NOTA_ERR_INVALID_ARG);
    REJECT(e, nota_section_delete_with_content(e, 0), NOTA_ERR_INVALID_ARG);
    assert(nota_engine_section_count(e) == 2);
    for (int32_t i = 0; i < 2; ++i) {
        assert(nota_engine_section_start(e, i) == sections[i].start_beat);
        assert(nota_engine_section_length(e, i) == sections[i].length_beats);
        assert(strcmp(nota_engine_section_name(e, i), sections[i].name_utf8) == 0);
    }
    assert(nota_engine_tempo_automated(e) == 1 && nota_tempo_beat_to_seconds(e, 4.0) == time_at_four);
    CALL(nota_section_move);
    CALL(nota_section_duplicate_with_content);
    CALL(nota_section_delete_with_content);

    const double overlapping_start = 2.0;
    REJECT(e, nota_clips_block_copy_at(e, &track, &clip, &track, &overlapping_start, 1), NOTA_ERR_INVALID_ARG);
    NotaClipInfo actual;
    assert(nota_track_get_clip_info(e, track, clip, &actual) == 1);
    assert(actual.kind == 1 && actual.start_beat == 1.0 && actual.length_beats == 2.0);
    assert(nota_track_get_clip_info(e, track, clip + 1, &actual) == 0);
    CALL(nota_clips_block_copy_at);
    assert(!nota_engine_can_undo(e) && !nota_engine_can_redo(e));
    nota_engine_destroy(e);
}

int main(void) {
    track_edits();
    routing_edits();
    session_edits();
    arrangement_edits();
}
