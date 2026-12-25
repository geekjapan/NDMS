// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

static float render(NotaEngine* engine, float samples[512]) {
    assert(nota_engine_render_offline(engine, samples, 256) == NOTA_OK);
    float peak = 0.0f;
    for (size_t i = 0; i < 512; ++i) {
        assert(isfinite(samples[i]));
        peak = fmaxf(peak, fabsf(samples[i]));
    }
    return peak;
}

static float energy(int32_t dimension, int targeted) {
    NotaEngine* copy = nota_engine_create();
    assert(copy);
    int32_t track = nota_engine_add_instrument_track(copy);
    assert(track > 0);
    assert(nota_engine_set_offline_render(copy, 1, 48000.0) == NOTA_OK);
    nota_engine_set_audition_track(copy, track);
    assert(nota_track_note_on(copy, track, 69, 0.75f) == NOTA_OK);
    if (dimension >= 0) {
        NotaResult result = targeted
            ? nota_track_note_expression(copy, track, 69, dimension, 12.0f)
            : nota_engine_note_expression(copy, 69, dimension, 12.0f);
        assert(result == NOTA_OK);
    }
    float samples[512];
    assert(render(copy, samples) > 1e-3f);
    float score = 0.0f;
    for (size_t i = 2; i < 512; i += 2)
        score += fabsf(samples[i] - samples[i - 2]);
    nota_engine_destroy(copy);
    return score;
}

static void ended(NotaEngine* engine) {
    float samples[512];
    float peak = 0.0f;
    for (int i = 0; i < 256; ++i)
        peak = render(engine, samples);
    assert(peak < 1e-5f);
}

int main(int argc, char** argv) {
    assert(argc == 2 && argv[1][0] != 0);
    NotaEngine* engine = nota_engine_create();
    assert(engine);
    const int32_t first = nota_engine_add_instrument_track(engine);
    const int32_t second = nota_engine_add_instrument_track(engine);
    assert(first > 0 && second > 0 && first != second);
    assert(nota_engine_set_offline_render(engine, 1, 48000.0) == NOTA_OK);
    assert(nota_engine_note_on(NULL, 69, 0.75f) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_note_on(engine, 128, 0.75f) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_note_on(engine, 69, 0.75f) == NOTA_OK);
    float samples[512];
    assert(render(engine, samples) == 0.0f);
    assert(nota_engine_note_off(engine, 69) == NOTA_OK);
    assert(render(engine, samples) == 0.0f);
    nota_engine_set_audition_track(engine, second);

    assert(isnan(nota_track_delivered_controller(engine, second, 1)));
    assert(nota_engine_controller(engine, 1, 0.5f) == NOTA_OK);
    assert(nota_engine_controller(engine, 6, 0.5f) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_controller(engine, 1, NAN) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_note_on(engine, 69, 0.75f) == NOTA_OK);
    assert(render(engine, samples) > 1e-3f);
    assert(fabsf(nota_track_delivered_controller(engine, second, 1) - 0.5f) < 0.0041f);
    assert(isnan(nota_track_delivered_controller(engine, first, 1)));
    assert(nota_transport_position_beats(engine) == 0.0);
    assert(nota_engine_note_off_velocity(engine, 69, 0.33f) == NOTA_OK);
    ended(engine);
    assert(nota_engine_note_on(engine, 67, 0.75f) == NOTA_OK);
    assert(render(engine, samples) > 1e-3f);
    assert(nota_engine_note_off(engine, 67) == NOTA_OK);
    ended(engine);
    nota_engine_set_audition_track(engine, -1);
    assert(nota_engine_note_on(engine, 69, 0.75f) == NOTA_OK);
    assert(render(engine, samples) == 0.0f);

    assert(nota_track_note_on(engine, first, 69, 0.75f) == NOTA_OK);
    assert(nota_track_controller(engine, first, 128, -0.25f) == NOTA_OK);
    assert(nota_track_controller(engine, first, 130, -0.25f) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_cc(engine, first, 74, 51, 16) == NOTA_OK);
    assert(nota_track_cc(engine, first, 74, 51, 0) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_cc(engine, first, 120, 51, 16) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_cc(engine, first, 74, 128, 16) == NOTA_ERR_INVALID_ARG);
    assert(render(engine, samples) > 1e-3f);
    assert(fabsf(nota_track_delivered_controller(engine, first, 128) + 0.25f) < 1e-6f);
    assert(isnan(nota_track_delivered_controller(engine, first, 74)));
    assert(isnan(nota_track_delivered_controller(engine, second, 74)));
    assert(nota_track_controller(engine, first, 74, 51.0f / 127.0f) == NOTA_OK);
    assert(render(engine, samples) > 1e-3f);
    assert(fabsf(nota_track_delivered_controller(engine, first, 74) - 51.0f / 127.0f) < 1e-6f);
    assert(isnan(nota_track_delivered_controller(engine, first, -1)));

    assert(nota_track_note_off_velocity(engine, first, 69, 0.5f) == NOTA_OK);
    ended(engine);
    assert(nota_track_note_on(engine, first, 70, 0.75f) == NOTA_OK);
    assert(render(engine, samples) > 1e-3f);
    assert(nota_track_note_off(engine, first, 70) == NOTA_OK);
    ended(engine);

    const float unbent = energy(-1, 0);
    assert(fabsf(energy(0, 0) - unbent) > 0.01f);
    assert(fabsf(energy(0, 1) - unbent) > 0.01f);
    assert(nota_engine_note_expression(engine, 69, 3, 1.0f) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_note_expression(engine, first, 69, -1, 0.0f) == NOTA_ERR_INVALID_ARG);
    assert(nota_track_note_expression(engine, first, -1, 1, 0.5f) == NOTA_OK);
    assert(nota_engine_note_expression(engine, -1, 3, 1.0f) == NOTA_OK);
    render(engine, samples);
    assert(fabsf(nota_track_delivered_controller(engine, first, 129) - 0.5f) < 0.0041f);
    assert(nota_track_set_armed(engine, first, 1) == NOTA_OK);
    assert(nota_track_set_midi_input_uid(engine, first, "source:3", 0) == NOTA_OK);
    assert(nota_engine_note_on(engine, 69, 0.75f) == NOTA_OK);
    assert(render(engine, samples) == 0.0f);
    assert(nota_engine_note_off(engine, 69) == NOTA_OK);
    assert(render(engine, samples) == 0.0f);
    assert(nota_track_set_midi_input_uid(engine, first, "", 9) == NOTA_OK);
    assert(nota_engine_note_on(engine, 69, 0.75f) == NOTA_OK);
    assert(render(engine, samples) > 1e-3f);
    assert(nota_engine_note_off(engine, 69) == NOTA_OK);
    ended(engine);
    nota_engine_destroy(engine);

    puts("call nota_engine_note_on");
    puts("call nota_engine_note_off");
    puts("call nota_engine_note_off_velocity");
    puts("call nota_track_note_on");
    puts("call nota_track_note_off");
    puts("call nota_track_note_off_velocity");
    puts("call nota_engine_note_expression");
    puts("call nota_track_note_expression");
    puts("call nota_engine_controller");
    puts("call nota_track_controller");
    puts("call nota_track_cc");
    puts("call nota_track_delivered_controller");
    puts("call nota_engine_set_audition_track");
    return 0;
}
