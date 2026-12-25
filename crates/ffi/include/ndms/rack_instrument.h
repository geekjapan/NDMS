// SPDX-License-Identifier: AGPL-3.0-only

#ifndef NDMS_RACK_INSTRUMENT_H
#define NDMS_RACK_INSTRUMENT_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct NotaEngine NotaEngine;

typedef struct NdmsRackInstrumentSelection {
    uint64_t token;
    uint8_t digest[32];
} NdmsRackInstrumentSelection;

/* Hosted-worker control-thread APIs. Paths must be absolute, NUL-terminated UTF-8.
   Stage copies one VST3 without executing it. Confirm the displayed source and
   digest before passing the returned receipt and the same class ID to approve.
   These return the same integer result codes as the Nota engine API. */
int32_t ndms_pluginhost_stage_rack_instrument(
    NotaEngine *engine, const char *worker, const char *artifact, const char *id,
    NdmsRackInstrumentSelection *selection);
int32_t ndms_pluginhost_approve_rack_instrument(
    NotaEngine *engine, const char *id, const NdmsRackInstrumentSelection *selection);

/* Cancelling discards the pending receipt. Revocation also closes the active
   instrument authorization and invalidates its graph. Project reset revokes it. */
int32_t ndms_pluginhost_cancel_rack_instrument_selection(NotaEngine *engine);
int32_t ndms_pluginhost_revoke_rack_instrument(NotaEngine *engine);

#ifdef __cplusplus
}
#endif

#endif
