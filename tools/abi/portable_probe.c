// SPDX-License-Identifier: AGPL-3.0-only

#include <nota/nota_engine.h>
#include <ndms/plugin_scan.h>
#include <ndms/rack_effect.h>
#include <ndms/rack_instrument.h>
#include <ndms/track_plugin.h>
#include <stddef.h>
#include <stdio.h>

#define SELECTION_LAYOUT(record) \
    _Static_assert(sizeof(record) == 40, #record " size"); \
    _Static_assert(_Alignof(record) == 8, #record " alignment"); \
    _Static_assert(offsetof(record, token) == 0, #record " token offset"); \
    _Static_assert(offsetof(record, digest) == 8, #record " digest offset")

SELECTION_LAYOUT(NdmsScanSelection);
SELECTION_LAYOUT(NdmsRackEffectSelection);
SELECTION_LAYOUT(NdmsRackInstrumentSelection);

#define CHECK(call, expected) \
    do { \
        if ((call) != (expected)) { \
            fputs(#call " did not return " #expected "\n", stderr); \
            return 1; \
        } \
        puts(#call " returned " #expected); \
    } while (0)

int main(void) {
    CHECK(ndms_pluginhost_stage_scan_binary(NULL, NULL, NULL, NULL), NOTA_ERR_INVALID_ARG);
    CHECK(ndms_pluginhost_approve_scan_binary(NULL), NOTA_ERR_INVALID_ARG);
    CHECK(ndms_pluginhost_revoke_scan_binaries(), NOTA_OK);
    CHECK(ndms_pluginhost_stage_rack_effect(NULL, NULL, NULL, NULL, NULL), NOTA_ERR_INVALID_ARG);
    CHECK(ndms_pluginhost_approve_rack_effect(NULL, NULL, NULL), NOTA_ERR_INVALID_ARG);
    CHECK(ndms_pluginhost_cancel_rack_effect_selection(NULL), NOTA_ERR_INVALID_ARG);
    CHECK(ndms_pluginhost_revoke_rack_effect(NULL), NOTA_ERR_INVALID_ARG);
    CHECK(ndms_pluginhost_stage_rack_instrument(NULL, NULL, NULL, NULL, NULL), NOTA_ERR_INVALID_ARG);
    CHECK(ndms_pluginhost_approve_rack_instrument(NULL, NULL, NULL), NOTA_ERR_INVALID_ARG);
    CHECK(ndms_pluginhost_cancel_rack_instrument_selection(NULL), NOTA_ERR_INVALID_ARG);
    CHECK(ndms_pluginhost_revoke_rack_instrument(NULL), NOTA_ERR_INVALID_ARG);
    CHECK(ndms_pluginhost_stage_track_effect(NULL, NULL, NULL, NULL, NULL), NOTA_ERR_INVALID_ARG);
    CHECK(ndms_pluginhost_approve_track_effect(NULL, NULL, NULL), NOTA_ERR_INVALID_ARG);
    CHECK(ndms_pluginhost_attach_track_effect(NULL, 0, 0), NOTA_ERR_INVALID_ARG);
    CHECK(ndms_pluginhost_revoke_track_effect(NULL), NOTA_ERR_INVALID_ARG);
    return 0;
}
