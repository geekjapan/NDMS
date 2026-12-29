// SPDX-License-Identifier: AGPL-3.0-only
// RackGrainSample addresses follow Nota's PresetModel.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_project::{ProjectDocument, RackGrainAddress};
use serde_json::{Value, json};

use crate::{RackError, grouping::DRUM_BASE};

pub(super) fn sample(
    doc: &ProjectDocument,
    address: RackGrainAddress,
) -> Result<Option<Value>, RackError> {
    let table = &doc.manifest()["tracks"][address.track]["instrument"]["rackGrainSamples"];
    if table.is_null() {
        return Ok(None);
    }
    let host = address.drum.map_or(-1, |outer| DRUM_BASE - outer as i32);
    let mut selected = None;
    for row in table
        .as_array()
        .ok_or(RackError::Invalid("Grain source table"))?
    {
        if row["deviceIndex"] != host || row["chain"] != address.chain {
            continue;
        }
        if selected.is_some() {
            return Err(RackError::Invalid("duplicate Grain source"));
        }
        let path = row["sample"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(RackError::Invalid("Grain source path"))?;
        let root = match row.get("rootNote") {
            None => 60,
            Some(value) => value
                .as_u64()
                .filter(|n| *n <= 127)
                .ok_or(RackError::Invalid("Grain source root note"))?,
        };
        selected = Some(json!({"sample": path, "rootNote": root}));
    }
    Ok(selected)
}
