// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/nota_engine.h"
#include <assert.h>
#include <stddef.h>
#include <stdio.h>

#define FIELD(name) printf(" " #name "=%zu", offsetof(NotaHybridBufferStats, name))

int main(void) {
    NotaEngine* engine = nota_engine_create();
    assert(engine);
    assert(nota_engine_hybrid_buffering(NULL) == NOTA_HYBRID_OFF);
    assert(nota_engine_hybrid_buffering(engine) == NOTA_HYBRID_OFF);
    assert(nota_engine_set_hybrid_buffering(engine, -1) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_set_hybrid_buffering(engine, 2) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_hybrid_buffering(engine) == NOTA_HYBRID_OFF);
    assert(nota_engine_set_hybrid_buffering(engine, NOTA_HYBRID_AUTO) == NOTA_OK);
    assert(nota_engine_hybrid_buffering(engine) == NOTA_HYBRID_AUTO);

    NotaHybridBufferStats value;
    assert(nota_engine_hybrid_stats(engine, NULL) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_hybrid_stats(NULL, &value) == NOTA_ERR_INVALID_ARG);
    assert(nota_engine_hybrid_stats(engine, &value) == NOTA_OK);
    assert(value.active == 0 && value.anticipative_tracks == 0);
    assert(value.lookahead_frames == 4096 && value.chunk_frames > 0);
    assert(value.cache_hits == 0 && value.cache_misses == 0 && value.drop_ticks == 0);
    assert(nota_engine_set_hybrid_buffering(engine, NOTA_HYBRID_OFF) == NOTA_OK);
    assert(nota_engine_hybrid_buffering(engine) == NOTA_HYBRID_OFF);
    nota_engine_destroy(engine);

    puts("call nota_engine_set_hybrid_buffering");
    puts("call nota_engine_hybrid_buffering");
    puts("call nota_engine_hybrid_stats");
    printf("layout NotaHybridBufferStats %zu %zu", sizeof(NotaHybridBufferStats), _Alignof(NotaHybridBufferStats));
    FIELD(active); FIELD(live_tracks); FIELD(anticipative_tracks);
    FIELD(lookahead_frames); FIELD(chunk_frames); FIELD(cache_hits);
    FIELD(cache_misses); FIELD(invalidations); FIELD(drop_ticks);
    puts("");
}
