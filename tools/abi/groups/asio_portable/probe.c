// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <stdio.h>

int main(void) {
    assert(nota_asio_selftest() == 1);
    puts("call nota_asio_selftest");
}
