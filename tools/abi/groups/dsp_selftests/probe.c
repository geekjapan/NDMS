// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <stdio.h>

int main(void) {
    assert(nota_pdc_selftest() == 1);
    puts("call nota_pdc_selftest");
    assert(nota_fx_selftest() == 1);
    puts("call nota_fx_selftest");

    NotaEngine *engine = nota_engine_create();
    assert(engine);
    assert(nota_engine_reverb_wrap_selftest(NULL) == 0);
    assert(nota_engine_reverb_wrap_selftest(engine) == 1);
    puts("call nota_engine_reverb_wrap_selftest");
    nota_engine_destroy(engine);
}
