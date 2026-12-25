/* SPDX-License-Identifier: AGPL-3.0-only */
#include <nota/nota_engine.h>
#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define CALL(name) puts("call " #name)
enum { FRAMES = 256, RATE = 48000, WAVE_FRAMES = RATE };

static void pcm(const char *path) {
    const uint32_t data = WAVE_FRAMES * 4, size = data + 36;
    const unsigned char format[] = {
        'W', 'A', 'V', 'E', 'f', 'm', 't', ' ',
        16, 0, 0, 0, 1, 0, 2, 0, 128, 187, 0, 0, 0, 238, 2, 0, 4, 0, 16, 0,
        'd', 'a', 't', 'a'
    };
    const int16_t pair[] = {16384, -8192};
    FILE *file = fopen(path, "wb");
    assert(file && fwrite("RIFF", 4, 1, file) == 1);
    assert(fwrite(&size, sizeof(size), 1, file) == 1);
    assert(fwrite(format, sizeof(format), 1, file) == 1);
    assert(fwrite(&data, sizeof(data), 1, file) == 1);
    for (int i = 0; i < WAVE_FRAMES; i++) {
        assert(fwrite(pair, sizeof(pair), 1, file) == 1);
    }
    assert(fclose(file) == 0);
}

static void render(NotaEngine *engine, float *output) {
    assert(nota_engine_render_offline_at(engine, output, FRAMES, RATE) == NOTA_OK);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    char path[4096];
    assert(snprintf(path, sizeof(path), "%s/key.wav", argv[1]) < (int)sizeof(path));
    pcm(path);
    NotaEngine *engine = nota_engine_create();
    assert(engine);
    assert(nota_engine_set_offline_render(engine, 1, RATE) == NOTA_OK);
    int source = nota_engine_add_audio_track(engine), target = nota_engine_add_audio_track(engine);
    assert(source > 0 && target > 0 && nota_track_add_audio_clip(engine, source, path, 0) == 0);
    assert(nota_track_add_audio_clip(engine, target, path, 0) == 0);
    int compressor = nota_track_add_builtin_device(engine, target, 1);
    assert(compressor >= 0);
    assert(nota_routing_set_sidechain(engine, target, -1, -1, 1, compressor, source, -1, 1, 0, 1) == 0);
    uint64_t source_id = nota_routing_object_id(engine, source, -1, -1, 4, -1);
    uint64_t device_id = nota_routing_object_id(engine, target, -1, -1, 1, compressor);
    assert(source_id && device_id && source_id != device_id);
    float output[FRAMES * 2], peak = 123;
    uint64_t midi = 123;
    assert(nota_transport_play(engine) == NOTA_OK);
    render(engine, output);
    nota_routing_output_activity(engine, target, -1, -1, 1, compressor, device_id, &peak, &midi);
    assert(peak == 0 && midi == 0);
    nota_routing_request_key_activity(NULL);
    nota_routing_request_key_activity(engine);
    render(engine, output);
    nota_routing_output_activity(engine, target, -1, -1, 1, compressor, device_id, &peak, &midi);
    assert(peak > 0.001f && midi == 0);
    const int32_t master = nota_engine_master_track_id(engine);
    const uint64_t master_id = nota_routing_object_id(engine, master, -1, -1, 4, -1);
    float pcm_peak = 0.0f;
    for (int i = 0; i < FRAMES * 2; i++) pcm_peak = fmaxf(pcm_peak, fabsf(output[i]));
    nota_routing_output_activity(engine, master, -1, -1, 4, -1, master_id, &peak, &midi);
    assert(master_id && pcm_peak > 0.01f && fabsf(peak - pcm_peak) < 0.00001f && midi == 0);
    nota_routing_key_activity(engine, target, -1, -1, 1, compressor, device_id, &peak, &midi);
    assert(fabsf(peak - 0.5f) < 0.0001f && midi == 0);
    nota_routing_key_activity(engine, target, -1, -1, 1, compressor, source_id, &peak, &midi);
    assert(peak == 0 && midi == 0);
    peak = 123;
    nota_routing_key_activity(engine, target, -1, -1, 1, compressor, device_id, &peak, NULL);
    assert(peak == 123);
    for (int i = 0; i < 56; i++) render(engine, output);
    nota_routing_output_activity(engine, target, -1, -1, 1, compressor, device_id, &peak, &midi);
    assert(peak == 0 && midi == 0);
    assert(nota_routing_set_sidechain(engine, target, -1, -1, 1, compressor, -1, -1, 1, 0, 1) == 0);
    nota_routing_request_key_activity(engine);
    render(engine, output);
    nota_routing_key_activity(engine, target, -1, -1, 1, compressor, device_id, &peak, &midi);
    assert(peak == 0 && midi == 0);
    CALL(nota_routing_request_key_activity);
    CALL(nota_routing_output_activity);
    CALL(nota_routing_key_activity);
    nota_engine_destroy(engine);

    engine = nota_engine_create();
    assert(engine && nota_engine_set_offline_render(engine, 1, RATE) == NOTA_OK);
    int instrument = nota_engine_add_instrument_track(engine);
    int scale = nota_track_add_midi_effect(engine, instrument, 2);
    assert(instrument > 0 && scale >= 0);
    uint64_t strip = nota_routing_object_id(engine, instrument, -1, -1, 4, -1);
    uint64_t effect = nota_routing_object_id(engine, instrument, -1, -1, 2, scale);
    assert(strip && effect && nota_routing_midi_output_serial(engine, instrument, strip) == 0);
    const NotaNoteData note = {.pitch = 60, .start_beat = 0, .length_beats = 1, .velocity = 0.8f};
    assert(nota_track_add_midi_clip(engine, instrument, 0, 2) == 0);
    assert(nota_clip_set_notes(engine, instrument, 0, &note, 1) == NOTA_OK);
    nota_routing_request_key_activity(engine);
    assert(nota_transport_play(engine) == NOTA_OK);
    render(engine, output);
    uint64_t serial = nota_routing_midi_output_serial(engine, instrument, strip);
    assert(serial == 1 && nota_routing_midi_output_serial(engine, instrument, effect) == 0);
    nota_routing_output_activity(engine, instrument, -1, -1, 2, scale, effect, &peak, &midi);
    assert(peak == 0 && midi == 1);
    nota_routing_output_activity(engine, instrument, -1, -1, 4, -1, strip, &peak, &midi);
    assert(peak == 0 && midi == 1);
    render(engine, output);
    assert(nota_routing_midi_output_serial(engine, instrument, strip) == serial);
    assert(nota_engine_add_audio_track(engine) > 0);
    assert(nota_routing_midi_output_serial(engine, instrument, strip) == serial);
    CALL(nota_routing_midi_output_serial);
    nota_engine_destroy(engine);
}
