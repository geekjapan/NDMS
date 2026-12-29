// SPDX-License-Identifier: AGPL-3.0-only
// RackGrainSample addresses follow Nota's PresetModel.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_project::{ProjectDocument, RackGrainAddress};
use serde_json::{Value, json};

use crate::{RackError, grouping::DRUM_BASE};

pub(super) fn can_group(sampler: &Value) -> bool {
    if sampler.is_null() {
        return true;
    }
    let Some(row) = sampler.as_object() else {
        return false;
    };
    if row.contains_key("chain") || row.contains_key("deviceIndex") {
        return false;
    }
    let root = match &sampler["rootNote"] {
        Value::Null => 60,
        value => match value.as_u64() {
            Some(note @ 0..=127) => note,
            _ => return false,
        },
    };
    match &sampler["sample"] {
        Value::String(path) if !path.is_empty() => true,
        Value::Null | Value::String(_) => {
            root == 60
                && row
                    .keys()
                    .all(|key| matches!(key.as_str(), "sample" | "params" | "rootNote"))
        }
        _ => false,
    }
}

pub(super) fn group(instrument: &Value, rack: &mut Value) -> Result<(), RackError> {
    match instrument["kind"].as_i64() {
        Some(4) => move_drum_samples(instrument, rack, -1, DRUM_BASE)?,
        Some(10) => {
            let sampler = &instrument["sampler"];
            if sampler["sample"]
                .as_str()
                .is_some_and(|path| !path.is_empty())
            {
                let mut row = sampler
                    .as_object()
                    .ok_or(RackError::Invalid("Grain sampler"))?
                    .clone();
                row.remove("params");
                row.insert("deviceIndex".into(), json!(-1));
                row.insert("chain".into(), json!(0));
                rack["rackGrainSamples"] = Value::Array(vec![Value::Object(row)]);
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn ungroup(rack: &Value, instrument: &mut Value) -> Result<(), RackError> {
    let rows = &rack["rackGrainSamples"];
    if rows.is_null() || rows.as_array().is_some_and(Vec::is_empty) {
        return Ok(());
    }
    match instrument["kind"].as_i64() {
        Some(4) => move_drum_samples(rack, instrument, DRUM_BASE, -1)?,
        Some(10) => {
            let Some([row]) = rows.as_array().map(Vec::as_slice) else {
                return Err(RackError::Invalid("expected one Grain sample"));
            };
            if row["chain"] != 0 || row["deviceIndex"] != -1 {
                return Err(RackError::Invalid("misplaced Grain sample"));
            }
            let mut sampler = row
                .as_object()
                .ok_or(RackError::Invalid("Grain sample"))?
                .clone();
            sampler.remove("deviceIndex");
            sampler.remove("chain");
            instrument["sampler"] = Value::Object(sampler);
        }
        _ => return Err(RackError::Invalid("unassigned Grain sample")),
    }
    Ok(())
}

fn move_drum_samples(
    from: &Value,
    to: &mut Value,
    old_host: i32,
    new_host: i32,
) -> Result<(), RackError> {
    let rows = &from["rackGrainSamples"];
    if rows.is_null() {
        return Ok(());
    }
    let mut rows = rows
        .as_array()
        .ok_or(RackError::Invalid("Grain source table"))?
        .clone();
    for row in &mut rows {
        if row["deviceIndex"] != old_host {
            return Err(RackError::Invalid("misplaced Grain drum pad"));
        }
        row["deviceIndex"] = json!(new_host);
    }
    to["rackGrainSamples"] = Value::Array(rows);
    Ok(())
}

/// The saved sample row of a Grain on a rack chain.
pub fn grain_row(
    doc: &ProjectDocument,
    address: RackGrainAddress,
) -> Result<Option<&Value>, RackError> {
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
        selected = Some(row);
    }
    Ok(selected)
}

pub(super) fn sample(
    doc: &ProjectDocument,
    address: RackGrainAddress,
) -> Result<Option<Value>, RackError> {
    let Some(row) = grain_row(doc, address)? else {
        return Ok(None);
    };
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
    Ok(Some(json!({"sample": path, "rootNote": root})))
}
