// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

#define CALL(f) puts("call " #f)

int main(int argc, char **argv) {
    assert(argc == 2 && argv[1]);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    const int audio = nota_engine_add_audio_track(engine);
    const int target = nota_engine_add_audio_track(engine);
    const int instrument = nota_engine_add_empty_instrument_track(engine);
    const int source = nota_engine_add_empty_instrument_track(engine);
    assert(audio > 0 && target > audio && instrument > target && source > instrument);

    assert(nota_track_get_input(engine, audio) == (1 << 8));
    assert(nota_track_get_input_channels(engine, audio) == 1);
    assert(nota_track_get_input(engine, instrument) == -1);
    assert(nota_track_set_input(engine, instrument, 0, 2) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_set_input(engine, audio, 1, 2) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_set_input(engine, audio, 2, 2) == NOTA_OK);
    assert(nota_track_get_input(engine, audio) == (2 | (2 << 8)));
    CALL(nota_track_set_input);
    CALL(nota_track_get_input);

    assert(nota_track_get_input_channels(engine, audio) == -1);
    assert(nota_track_set_input_channels(engine, audio, 2) == NOTA_OK);
    assert(nota_track_get_input_channels(engine, audio) == 2);
    assert(nota_track_get_input(engine, audio) == (1 | (1 << 8)));
    CALL(nota_track_set_input_channels);
    CALL(nota_track_get_input_channels);

    assert(nota_track_set_record_input(engine, audio, target) == NOTA_OK);
    assert(nota_track_get_record_input(engine, audio) == target);
    assert(nota_track_set_record_input(engine, audio, 0) == NOTA_OK);
    assert(nota_track_get_record_input(engine, audio) == 0);
    CALL(nota_track_set_record_input);
    CALL(nota_track_get_record_input);
    assert(nota_track_set_monitor(engine, audio, 1) == NOTA_OK);
    assert(nota_track_get_monitor(engine, audio) == 1);
    assert(nota_track_set_monitor(engine, audio, 0) == NOTA_OK);
    assert(nota_track_get_monitor(engine, audio) == 0);
    CALL(nota_track_set_monitor);
    CALL(nota_track_get_monitor);

    char name[16];
    assert(nota_track_input_available(engine, audio) == 0);
    nota_engine_set_test_input_device(engine, 4);
    assert(nota_audio_input_probe(engine) == 4);
    assert(nota_audio_input_channel_count(engine) == 4);
    assert(nota_audio_input_channel_name(engine, 2, name, sizeof(name)) == 6);
    assert(strcmp(name, "Test 3") == 0);
    assert(nota_track_input_available(engine, audio) == 1);
    assert(nota_track_input_available(engine, instrument) == 0);
    nota_engine_set_test_input_device(engine, 0);
    assert(nota_audio_input_channel_count(engine) == 0);
    CALL(nota_engine_set_test_input_device);
    CALL(nota_audio_input_probe);
    CALL(nota_audio_input_channel_count);
    CALL(nota_audio_input_channel_name);
    CALL(nota_track_input_available);

    assert(nota_track_set_midi_input(engine, instrument, 3, 7) == NOTA_OK);
    assert(nota_track_get_midi_input(engine, instrument) == (5 | (7 << 8)));
    assert(nota_track_set_midi_input(engine, audio, -2, 0) == NOTA_ERR_INVALID_ARG);
    CALL(nota_track_set_midi_input);
    CALL(nota_track_get_midi_input);
    assert(nota_midi_source_of_uid(engine, "source:3") == 3);
    assert(nota_midi_source_of_uid(engine, "disconnected-synthetic-port") == -1);
    CALL(nota_midi_source_of_uid);

    assert(nota_track_set_midi_input_uid(engine, instrument, "synthetic-unused", 6) == NOTA_OK);
    assert(nota_track_get_midi_input_uid(engine, instrument, name, sizeof(name)) == 16);
    assert(strcmp(name, "synthetic-unuse") == 0);
    assert(nota_track_get_midi_input(engine, instrument) == (1 | (6 << 8)));
    CALL(nota_track_set_midi_input_uid);
    CALL(nota_track_get_midi_input_uid);

    const char *uids[] = {"source:3", "source:3", "disconnected"};
    const char *names[] = {"First", "Again", "Absent"};
    const uint16_t masks[] = {2, 8, 4};
    assert(nota_track_set_midi_inputs(engine, instrument, 0, 0, uids, names, masks, 3) == NOTA_OK);
    assert(nota_track_midi_input_count(engine, instrument) == 2);
    uint16_t route_mask = 0;
    assert(nota_track_midi_input_at(engine, instrument, 0, 1, name, sizeof(name), &route_mask) == 5);
    assert(strcmp(name, "First") == 0 && route_mask == 10);
    assert(nota_track_midi_input_at(engine, instrument, 2, 0, name, sizeof(name), 0) == -1);
    assert(nota_track_set_midi_inputs(engine, instrument, 1, 0x0100, 0, 0, 0, 0) == NOTA_OK);
    assert(nota_track_midi_input_count(engine, instrument) == -1);
    assert(nota_track_midi_input_all_channels(engine, instrument) == 0x0100);
    CALL(nota_track_set_midi_inputs);
    CALL(nota_track_midi_input_count);
    CALL(nota_track_midi_input_at);
    CALL(nota_track_midi_input_all_channels);

    assert(nota_track_set_midi_source(engine, instrument, source) == NOTA_OK);
    assert(nota_track_get_midi_source(engine, instrument) == source);
    const int wrong[] = {source, source};
    assert(nota_track_set_midi_sources(engine, instrument, wrong, 2) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_midi_source_count(engine, instrument) == 1);
    assert(nota_track_midi_source_at(engine, instrument, 0) == source);
    assert(nota_track_midi_source_at(engine, instrument, 1) == -1);
    assert(nota_track_set_midi_sources(engine, instrument, 0, 0) == NOTA_OK);
    assert(nota_track_midi_source_count(engine, instrument) == 0);
    CALL(nota_track_set_midi_source);
    CALL(nota_track_get_midi_source);
    CALL(nota_track_set_midi_sources);
    CALL(nota_track_midi_source_count);
    CALL(nota_track_midi_source_at);

    assert(nota_track_set_midi_offset_ms(engine, instrument, 9000.0) == NOTA_OK);
    assert(nota_track_get_midi_offset_ms(engine, instrument) == 2000.0);
    assert(nota_track_set_midi_offset_ms(engine, instrument, NAN) == NOTA_OK);
    assert(nota_track_get_midi_offset_ms(engine, instrument) == 0.0);
    CALL(nota_track_set_midi_offset_ms);
    CALL(nota_track_get_midi_offset_ms);

    assert(nota_track_main_output(engine, audio) == -2);
    assert(nota_track_set_main_output(engine, audio, instrument) == NOTA_MAIN_OUTPUT_INCOMPATIBLE_DESTINATION);
    assert(nota_track_set_main_output(engine, audio, target) == NOTA_MAIN_OUTPUT_OK);
    assert(nota_track_set_main_output(engine, target, audio) == NOTA_MAIN_OUTPUT_CYCLE);
    assert(nota_track_main_output(engine, audio) == target);
    assert(nota_track_main_output(engine, target) == -2);
    assert(nota_track_set_main_output(engine, audio, nota_engine_master_track_id(engine)) == NOTA_MAIN_OUTPUT_OK);
    assert(nota_track_main_output(engine, audio) == nota_engine_master_track_id(engine));
    CALL(nota_track_set_main_output);
    CALL(nota_track_main_output);

    NotaArticulationEntry entry = {1, 0, -10.0, 1.0, 0, 1};
    NotaArticulationAction action = {0, 0, 12, 100};
    const char map[] = "{\n\"name\":\"Synthetic\"\n}";
    assert(nota_track_set_articulation_map(engine, instrument, 1, &entry, 1, &action, 1, map, sizeof(map) - 1) == NOTA_OK);
    assert(nota_track_set_articulation_map(engine, instrument, 2, &entry, 1, &action, 1, map, sizeof(map) - 1) == NOTA_ERR_INVALID_ARG);
    char bytes[sizeof(map)];
    memset(bytes, '*', sizeof(bytes));
    assert(nota_track_get_articulation_map_json(engine, instrument, bytes, 1) == (int)sizeof(map) - 1);
    assert(bytes[0] == '*');
    assert(nota_track_get_articulation_map_json(engine, instrument, bytes, sizeof(bytes)) == (int)sizeof(map) - 1);
    assert(memcmp(bytes, map, sizeof(map) - 1) == 0 && bytes[sizeof(map) - 1] == '*');
    assert(nota_track_clear_articulation_map(engine, instrument) == NOTA_OK);
    assert(nota_track_get_articulation_map_json(engine, instrument, 0, 0) == 0);
    CALL(nota_track_set_articulation_map);
    CALL(nota_track_get_articulation_map_json);
    CALL(nota_track_clear_articulation_map);
    printf("layout NotaArticulationEntry %zu %zu id=%zu trigger_mode=%zu offset_ms=%zu lead_ms=%zu action_start=%zu action_count=%zu\n",
           sizeof(entry), _Alignof(NotaArticulationEntry), offsetof(NotaArticulationEntry, id), offsetof(NotaArticulationEntry, trigger_mode),
           offsetof(NotaArticulationEntry, offset_ms), offsetof(NotaArticulationEntry, lead_ms),
           offsetof(NotaArticulationEntry, action_start), offsetof(NotaArticulationEntry, action_count));
    printf("layout NotaArticulationAction %zu %zu kind=%zu channel=%zu data1=%zu data2=%zu\n",
           sizeof(action), _Alignof(NotaArticulationAction), offsetof(NotaArticulationAction, kind), offsetof(NotaArticulationAction, channel),
           offsetof(NotaArticulationAction, data1), offsetof(NotaArticulationAction, data2));

    nota_engine_set_test_output_device(engine, 4);
    assert(nota_audio_output_channel_count(engine) == 4);
    assert(nota_audio_output_channel_name(engine, 3, name, sizeof(name)) == 6);
    assert(strcmp(name, "Test 4") == 0);
    assert(nota_audio_set_output_routing(engine, 2, 2, 0, 1) == NOTA_OK);
    assert(nota_audio_set_output_routing(engine, 2, 2, 3, 1) == NOTA_ERR_INVALID_ARG);
    assert(nota_audio_output_routing_state(engine) == 0);
    const float main[2] = {0.25f, 0.75f}, cue[2] = {0.125f, 0.375f};
    float output[4];
    assert(nota_audio_scatter_test(engine, main, cue, output, 4, 1) == 0);
    assert(output[0] == 0.25f && output[1] == 0.0f && output[2] == 0.25f && output[3] == 0.75f);
    assert(nota_audio_scatter_test(engine, main, cue, output, 2, 1) == 3);
    assert(output[0] == 0.25f && output[1] == 0.75f);
    nota_engine_set_test_output_device(engine, 2);
    assert(nota_audio_output_routing_state(engine) == 3);
    CALL(nota_engine_set_test_output_device);
    CALL(nota_audio_output_channel_count);
    CALL(nota_audio_output_channel_name);
    CALL(nota_audio_set_output_routing);
    CALL(nota_audio_output_routing_state);
    CALL(nota_audio_scatter_test);

    assert(nota_track_set_input(engine, audio, 1, 1) == NOTA_OK);
    float interleaved[8][4];
    for (int frame = 0; frame < 8; ++frame) {
        interleaved[frame][0] = 0.25f;
        interleaved[frame][1] = -0.5f;
        interleaved[frame][2] = 0.125f;
        interleaved[frame][3] = 0.75f;
    }
    assert(nota_take_record_test_n(engine, audio, &interleaved[0][0], 4, 8, 0.0) == 1);
    assert(nota_take_record_test_n(engine, audio, &interleaved[0][0], 4, -1, 0.0) == 0);
    NotaAudioClipInfo recorded;
    assert(nota_track_get_audio_clip_info(engine, audio, 0, &recorded) == 1);
    float pcm[8];
    assert(nota_sample_read(engine, recorded.sample_id, pcm, 8) == 8);
    for (int frame = 0; frame < 8; ++frame) assert(pcm[frame] == -0.5f);
    CALL(nota_take_record_test_n);

    assert(nota_track_set_armed(engine, audio, 1) == NOTA_OK);
    nota_engine_set_test_input_device(engine, 4);
    const int disabled = 1;
    nota_audio_input_set_disabled(engine, &disabled, 1);
    assert(nota_engine_set_recording(engine, 1) == NOTA_OK);
    int skipped_track = -1, reason = 0;
    assert(nota_engine_record_skipped(engine, &skipped_track, &reason, 1) == 1);
    assert(skipped_track == audio && reason == 3);
    nota_audio_input_set_disabled(engine, NULL, 0);
    CALL(nota_audio_input_set_disabled);
    assert(nota_engine_set_recording(engine, 0) == NOTA_OK);
    assert(nota_engine_set_recording(engine, 1) == NOTA_OK);
    nota_engine_feed_input_test(engine, &interleaved[0][0], 8, 4);
    assert(nota_engine_audio_record_length_beats_of(engine, audio) > 0.0);
    assert(nota_engine_set_recording(engine, 0) == NOTA_OK);
    CALL(nota_engine_feed_input_test);

    nota_engine_destroy(engine);
    return 0;
}
