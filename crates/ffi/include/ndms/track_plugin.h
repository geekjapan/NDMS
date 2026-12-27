// SPDX-License-Identifier: AGPL-3.0-only

#ifndef NDMS_TRACK_PLUGIN_H
#define NDMS_TRACK_PLUGIN_H

#include <ndms/rack_instrument.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef NdmsRackInstrumentSelection NdmsTrackEffectSelection;

/* Stage copies a VST2 or VST3 effect without executing it. Pass absolute,
   NUL-terminated UTF-8 paths and the catalog ID. Confirm the artifact and
   digest before approving the returned receipt for that same ID. A new stage
   replaces the pending selection. Approve verifies the effect in the worker. */
int32_t ndms_pluginhost_stage_track_effect(
    NotaEngine *engine, const char *worker, const char *artifact, const char *id,
    NdmsTrackEffectSelection *selection);
int32_t ndms_pluginhost_approve_track_effect(
    NotaEngine *engine, const char *id, const NdmsTrackEffectSelection *selection);

/* One portable effect approval per project. Add its catalog entry through
   nota_track_add_effect_plugin. To restore a saved effect, approve the same
   binary and explicitly attach the track or master slot. Loading a project
   never attaches effects. Approving a new selection while any portable
   direct effect is attached requires revocation first. */
int32_t ndms_pluginhost_attach_track_effect(NotaEngine *engine, int32_t track, int32_t slot);

/* Revoke closes attached portable direct effects, stops their output, and
   clears the pending receipt. Project reset also revokes the approval. */
int32_t ndms_pluginhost_revoke_track_effect(NotaEngine *engine);

#ifdef __cplusplus
}
#endif

#endif
