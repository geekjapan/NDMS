// SPDX-License-Identifier: AGPL-3.0-only

#ifndef NDMS_RACK_EFFECT_H
#define NDMS_RACK_EFFECT_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct NotaEngine NotaEngine;

typedef struct NdmsRackEffectSelection {
    uint64_t token;
    uint8_t digest[32];
} NdmsRackEffectSelection;

/* Linux and Windows x64 hosted-worker control-thread APIs.
   Paths must be absolute, NUL-terminated UTF-8. Stage snapshots one selected
   VST3 without executing it. Confirm the source and digest before approving
   the receipt for the same VST3 class ID. Results use the Nota engine codes. */
int32_t ndms_pluginhost_stage_rack_effect(
    NotaEngine *engine, const char *worker, const char *artifact, const char *id,
    NdmsRackEffectSelection *selection);
int32_t ndms_pluginhost_approve_rack_effect(
    NotaEngine *engine, const char *id, const NdmsRackEffectSelection *selection);

/* Cancelling discards a pending receipt. Approval replaces the previous effect
   grant for this engine. Revocation closes the effect workers and discards any
   pending selection. Engine reset or destruction revokes the grant. */
int32_t ndms_pluginhost_cancel_rack_effect_selection(NotaEngine *engine);
int32_t ndms_pluginhost_revoke_rack_effect(NotaEngine *engine);

#ifdef __cplusplus
}
#endif

#endif
