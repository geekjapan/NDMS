// SPDX-License-Identifier: AGPL-3.0-only

#ifndef NDMS_PLUGIN_SCAN_H
#define NDMS_PLUGIN_SCAN_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct NdmsScanSelection {
    uint64_t token;
    uint8_t digest[32];
} NdmsScanSelection;

/* Linux and Windows x64 scanner consent. Pass an absolute trusted path to the
   installed ndms-plugin-scan/ndms-plugin-scan.exe, an absolute artifact path,
   and "VST2" or "VST3". Strings are NUL-terminated UTF-8. Stage copies the
   artifact without execution. Confirm the selected source and digest before
   approving the receipt. A successful stage replaces any pending receipt.
   Errors use the NotaResult codes. */
int32_t ndms_pluginhost_stage_scan_binary(
    const char *worker, const char *artifact, const char *format, NdmsScanSelection *selection);
int32_t ndms_pluginhost_approve_scan_binary(const NdmsScanSelection *selection);

/* Scanning requires the same worker path passed to stage. A directory argument
   resolves to an existing directory and filters approved VST3 artifacts by
   their canonical source directory without enumerating files. Approvals grant
   scanning only. Any catalog switch invalidates approvals and the pending
   receipt, even if the caller switches back. Revoke waits for an in-progress
   scan and clears all approvals and the pending selection. */
int32_t ndms_pluginhost_revoke_scan_binaries(void);

#ifdef __cplusplus
}
#endif

#endif
