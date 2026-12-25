// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <stdio.h>

int main(void) {
    NotaEngine *engine = nota_engine_create();
    assert(engine && !nota_engine_last_move_kept_device_automation(engine));
    int source = nota_engine_add_instrument_track(engine);
    int different = nota_engine_add_instrument_track(engine);
    int matching = nota_engine_add_instrument_track(engine);
    assert(source > 0 && different > 0 && matching > 0);
    assert(nota_track_add_builtin_device(engine, source, 4) == 0);
    assert(nota_track_add_builtin_device(engine, matching, 4) == 0);
    assert(nota_device_set_param(engine, matching, 0, 0, 3.0f) == NOTA_OK);
    assert(nota_track_add_midi_clip(engine, source, 0, 2) == 0);
    int device = nota_track_add_automation_lane(engine, source, 2, 0, 0);
    int volume = nota_track_add_automation_lane(engine, source, 0, -1, -1);
    assert(device == 0 && volume == 1);
    NotaAutomationPoint end = {2, 3, 0};
    NotaAutomationPoint middle = {1, 0.5f, 0};
    assert(nota_track_automation_set_points(engine, source, device, &end, 1) == NOTA_OK);
    assert(nota_track_automation_set_points(engine, source, volume, &middle, 1) == NOTA_OK);

    assert(nota_clip_move_to_track(engine, source, 0, different, 4) == NOTA_OK);
    assert(nota_engine_last_move_kept_device_automation(engine) == 1);
    NotaAutomationPoint point;
    assert(nota_track_automation_get_points(engine, source, device, &point, 1) == 1 && point.beat == 2);
    assert(nota_track_automation_get_points(engine, different, 0, &point, 1) == 1 && point.beat == 5);

    assert(nota_clip_move(engine, different, 0, 6) == NOTA_OK);
    assert(nota_engine_last_move_kept_device_automation(engine) == 0);
    assert(nota_track_add_midi_clip(engine, source, 0, 2) == 0);
    assert(nota_clip_move_to_track(engine, source, 0, matching, 4) == NOTA_OK);
    assert(nota_engine_last_move_kept_device_automation(engine) == 0);
    assert(nota_track_automation_get_points(engine, source, device, &point, 1) == 0);
    assert(nota_track_automation_get_points(engine, matching, 0, &point, 1) == 1 && point.beat == 6);

    int match_index = 0;
    double block_start = 9;
    assert(nota_clips_block_move(engine, &matching, &match_index, &different, &block_start, 1) == NOTA_OK);
    assert(nota_engine_last_move_kept_device_automation(engine) == 1);
    assert(nota_track_automation_get_points(engine, matching, 0, &point, 1) == 1 && point.beat == 6);
    nota_engine_reset(engine);
    assert(nota_engine_last_move_kept_device_automation(engine) == 1);
    puts("call nota_engine_last_move_kept_device_automation");
    nota_engine_destroy(engine);
}
