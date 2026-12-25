// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"

#include <assert.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

int main(int argc, char** argv) {
    assert(argc == 2 && argv[1][0]);
    NotaEngine* engine = nota_engine_create();
    assert(engine);

    nota_gamepad_start(NULL);
    assert(nota_gamepad_count(NULL) == 0);
    puts("call nota_gamepad_start");
    nota_gamepad_stop(engine);
    nota_gamepad_stop(engine);
    assert(nota_gamepad_count(engine) == 0);
    puts("call nota_gamepad_stop");
    puts("call nota_gamepad_count");

    assert(strcmp(nota_gamepad_uid(engine, 0), "") == 0);
    assert(strcmp(nota_gamepad_uid(NULL, -1), "") == 0);
    puts("call nota_gamepad_uid");
    assert(strcmp(nota_gamepad_name(engine, -1), "") == 0);
    assert(strcmp(nota_gamepad_name(NULL, 0), "") == 0);
    puts("call nota_gamepad_name");

    NotaGamepadButtonEvent event = {-2, -3, -4};
    assert(nota_gamepad_poll_events(engine, &event, 1) == 0);
    assert(nota_gamepad_poll_events(engine, NULL, 1) == 0);
    assert(nota_gamepad_poll_events(engine, &event, -1) == 0);
    assert(event.pressed == -2 && event.buttonId == -3 && event.pad == -4);
    puts("call nota_gamepad_poll_events");

    int32_t axes[NOTA_GAMEPAD_AXIS_COUNT] = {-1, -2, -3, -4, -5, -6};
    assert(nota_gamepad_axis_values(engine, 0, axes, NOTA_GAMEPAD_AXIS_COUNT) == 0);
    assert(nota_gamepad_axis_values(engine, -1, axes, NOTA_GAMEPAD_AXIS_COUNT) == 0);
    assert(nota_gamepad_axis_values(engine, 0, NULL, NOTA_GAMEPAD_AXIS_COUNT) == 0);
    for (size_t i = 0; i < NOTA_GAMEPAD_AXIS_COUNT; ++i) {
        assert(axes[i] == -(int32_t)(i + 1));
    }
    puts("call nota_gamepad_axis_values");

    printf("layout NotaGamepadButtonEvent %zu %zu pressed=%zu buttonId=%zu pad=%zu\n",
           sizeof(NotaGamepadButtonEvent), _Alignof(NotaGamepadButtonEvent),
           offsetof(NotaGamepadButtonEvent, pressed), offsetof(NotaGamepadButtonEvent, buttonId),
           offsetof(NotaGamepadButtonEvent, pad));
    nota_engine_destroy(engine);
}
