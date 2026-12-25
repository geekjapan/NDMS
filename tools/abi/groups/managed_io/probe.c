// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <stdio.h>

int main(void) {
    // These functions refresh metadata only. Never record inventory contents.
    nota_audio_refresh_devices();
    assert(nota_audio_input_device_count() >= 0);
    assert(nota_audio_output_device_count() >= 0);
    assert(nota_audio_input_device_uid(-1) == NULL);
    assert(nota_audio_output_device_uid(-1) == NULL);
    puts("call nota_audio_refresh_devices");

    nota_midi_refresh_devices();
    assert(nota_midi_input_device_count() >= 0);
    assert(nota_midi_input_device_uid(-1) == NULL);
    puts("call nota_midi_refresh_devices");
}
