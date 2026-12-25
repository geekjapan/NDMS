// SPDX-License-Identifier: AGPL-3.0-only

#ifndef NDMS_STOCK_AU_H
#define NDMS_STOCK_AU_H

#include <nota/nota_engine.h>

#ifdef __cplusplus
extern "C" {
#endif

/* macOS control-thread API. Supply a trusted absolute UTF-8 host executable
   path. The authorization is scoped to the current engine project, applies
   to the stock Apple AULowpass, and is discarded on project reset. */
NotaResult ndms_pluginhost_allow_stock_au(NotaEngine *engine, const char *trusted_worker);

#ifdef __cplusplus
}
#endif

#endif
