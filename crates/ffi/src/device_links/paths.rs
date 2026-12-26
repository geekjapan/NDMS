// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use ndms_racks::grouping::paths;

pub(super) use paths::{
    Address, automation_address, cc_address, erase, insert, set_automation_address, set_cc_address,
};

pub(super) fn remap(
    manifest: &mut Value,
    owner: LinkOwner,
    map: impl Fn(Address) -> Option<Address>,
) -> Result<bool, NotaResult> {
    paths::remap(manifest, owner, map).map_err(|_| INVALID)
}

pub(super) fn retain(
    row: &mut Value,
    field: &str,
    action: impl FnMut(&mut Value) -> bool,
) -> Result<(), NotaResult> {
    paths::retain(row, field, action).map_err(|_| INVALID)
}
