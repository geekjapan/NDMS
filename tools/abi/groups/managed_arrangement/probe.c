/* SPDX-License-Identifier: AGPL-3.0-only */
#include <nota/nota_engine.h>
#include <assert.h>
#include <math.h>
#include <stdio.h>

#define CALL(name) puts("call " #name)

static void retained_placement(NotaEngine *engine, const char *directory) {
    enum { frames = 4800 };
    const uint32_t data_bytes = frames * 4, file_size = data_bytes + 36;
    const unsigned char format[] = {
        'W','A','V','E','f','m','t',' ',16,0,0,0,1,0,2,0,128,187,0,0,0,238,2,0,4,0,16,0,
        'd','a','t','a'
    };
    char path[4096];
    int bytes = snprintf(path, sizeof(path), "%s/retained.wav", directory);
    assert(bytes > 0 && bytes < (int)sizeof(path));
    FILE *file = fopen(path, "wb");
    assert(file && fwrite("RIFF", 4, 1, file) == 1 && fwrite(&file_size, 4, 1, file) == 1);
    assert(fwrite(format, sizeof(format), 1, file) == 1 && fwrite(&data_bytes, 4, 1, file) == 1);
    for (int i = 0; i < frames; i++) {
        const int16_t pair[] = {i == 64 ? 16384 : 0, i == 64 ? -8192 : 0};
        assert(fwrite(pair, sizeof(pair), 1, file) == 1);
    }
    assert(fclose(file) == 0);

    const int source = nota_engine_add_audio_track(engine);
    const int destination = nota_engine_add_audio_track(engine);
    assert(source > 0 && destination > 0 && nota_track_add_audio_clip(engine, source, path, 2) == 0);
    const NotaRetainedAudioTiming authored = {2, 120, 1, 1.375};
    NotaRetainedAudioTiming timing;
    assert(nota_clip_restore_retained_audio_timing(engine, source, 0, &authored, NULL, 0) == NOTA_OK);
    assert(nota_clip_move_to_track(engine, source, 0, destination, 2) == NOTA_OK);
    assert(nota_clip_get_retained_audio_timing(engine, destination, 0, &timing, NULL, 0) == 0);
    assert(timing.start_seconds == authored.start_seconds && timing.end_seconds == authored.end_seconds);
    assert(nota_clip_duplicate(engine, destination, 0) == 1);
    NotaClipInfo clip;
    assert(nota_track_get_clip_info(engine, destination, 1, &clip) == 1 && clip.start_beat == 2.75);
    assert(fabs(clip.length_beats - 0.2) < 1e-8);
    assert(nota_clip_get_retained_audio_timing(engine, destination, 1, &timing, NULL, 0) == -1);
    assert(nota_clip_move(engine, destination, 0, 4) == NOTA_OK);
    assert(nota_track_get_clip_info(engine, destination, 1, &clip) == 1 && clip.start_beat == 4);
    assert(fabs(clip.length_beats - 0.2) < 1e-8);
    assert(nota_clip_get_retained_audio_timing(engine, destination, 1, &timing, NULL, 0) == -1);
    CALL(nota_clip_get_retained_audio_timing);
    CALL(nota_clip_restore_retained_audio_timing);
    CALL(nota_clip_move);
    CALL(nota_clip_move_to_track);
    CALL(nota_clip_duplicate);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    const int track = nota_engine_add_instrument_track(engine);
    assert(track > 0 && nota_session_add_midi_clip(engine, track, 0, 4) == NOTA_OK);
    assert(nota_session_set_slot_length(engine, track, 0, 3.5) == NOTA_OK);
    assert(nota_session_slot_length(engine, track, 0) == 3.5);
    CALL(nota_session_set_slot_length);
    assert(nota_session_clear_slot(engine, track, 0) == NOTA_OK);
    assert(nota_session_slot_state(engine, track, 0) == 0);
    assert(nota_session_clear_slot(engine, track, 0) == NOTA_ERR_INVALID_ARG);
    CALL(nota_session_clear_slot);
    NotaTrackInfo track_info;
    assert(nota_track_set_armed(engine, track, 1) == NOTA_OK);
    assert(nota_engine_get_track_info(engine, 0, &track_info) == 1 && track_info.armed);
    assert(nota_track_set_armed(engine, track, 0) == NOTA_OK);
    assert(nota_engine_get_track_info(engine, 0, &track_info) == 1 && !track_info.armed);
    CALL(nota_track_set_armed);

    assert(nota_track_add_midi_clip(engine, track, 0, 4) == 0);
    assert(nota_clip_set_arrangement_loop(engine, track, 0, 1, 2, -0.5, 4, 1) == NOTA_OK);
    double begin, end, offset;
    assert(nota_clip_get_arrangement_loop(engine, track, 0, &begin, &end, &offset) == 1);
    assert(begin == 1 && end == 2 && offset == -0.5);
    assert(nota_clip_clear_arrangement_loop(engine, track, 0, 1) == NOTA_OK);
    assert(!nota_clip_get_arrangement_loop(engine, track, 0, &begin, &end, &offset));
    CALL(nota_clip_set_arrangement_loop);
    CALL(nota_clip_get_arrangement_loop);
    CALL(nota_clip_clear_arrangement_loop);

    const int drums = nota_engine_add_rhythm_track(engine);
    assert(drums > 0);
    const int mapping = nota_rhythm_add_macro_mapping(engine, drums, 0, 0, -2, 0, 0.25f, 0.75f);
    assert(mapping == 0 && nota_rhythm_macro_mapping_count(engine, drums) == 1);
    assert(nota_rhythm_set_macro_mapping_range(engine, drums, mapping, 0.125f, 0.875f));
    assert(nota_rhythm_set_macro_mapping_curve(engine, drums, mapping, 2));
    int macro, voice, device, parameter, curve;
    float low, high;
    assert(nota_rhythm_macro_mapping_info(engine, drums, mapping, &macro, &voice, &device, &parameter,
                                         &low, &high, &curve));
    assert(macro == 0 && voice == 0 && device == -2 && parameter == 0);
    assert(low == 0.125f && high == 0.875f && curve == 2);
    assert(nota_rhythm_remove_macro_mapping(engine, drums, mapping));
    assert(nota_rhythm_macro_mapping_count(engine, drums) == 0);
    assert(nota_rhythm_add_macro_mapping(engine, drums, 0, 0, -2, 0, 0.25f, 0.75f) == 0);
    nota_rhythm_clear_macros(engine, drums);
    assert(nota_rhythm_macro_mapping_count(engine, drums) == 0);
    CALL(nota_rhythm_add_macro_mapping);
    CALL(nota_rhythm_set_macro_mapping_range);
    CALL(nota_rhythm_set_macro_mapping_curve);
    CALL(nota_rhythm_remove_macro_mapping);
    CALL(nota_rhythm_clear_macros);

    const int source = nota_engine_add_audio_track(engine);
    const int target = nota_engine_add_audio_track(engine);
    const int compressor = nota_track_add_builtin_device(engine, target, 1);
    const int capacity = nota_sidechain_route_capacity(engine);
    assert(source > 0 && target > 0 && compressor == 0 && capacity > 0);
    assert(nota_sidechain_routes_free(engine) == capacity && !nota_sidechain_route_in_use(engine, source, -1));
    assert(nota_routing_set_sidechain(engine, target, -1, -1, 1, compressor, source, -1, 0, 0, 1) == 0);
    assert(nota_sidechain_routes_free(engine) == capacity - 1 && nota_sidechain_route_in_use(engine, source, -1));
    assert(nota_routing_set_sidechain(engine, target, -1, -1, 1, compressor, -1, -1, 0, 0, 1) == 0);
    assert(nota_sidechain_routes_free(engine) == capacity && !nota_sidechain_route_in_use(engine, source, -1));
    CALL(nota_sidechain_route_capacity);
    CALL(nota_sidechain_routes_free);
    CALL(nota_sidechain_route_in_use);
    retained_placement(engine, argv[1]);
    nota_engine_destroy(engine);
    return 0;
}
