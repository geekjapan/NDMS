// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_transport::{MeterMap, MeterMarker};
use serde_json::{Value, json};

use crate::{SessionError, edit::object};

pub(super) fn set(
    manifest: &mut Value,
    from_bar: Option<u32>,
    bar: u32,
    numerator: u32,
    denominator: u32,
) -> Result<(), SessionError> {
    let map = super::editable_meter(manifest)?;
    let stored = |bar| {
        manifest["transport"]["meterMarkers"]
            .as_array()
            .is_some_and(|markers| index(markers, bar).is_ok())
    };
    let original = match from_bar {
        Some(from) if stored(from) && (from != 0 || bar == 0) => Some(map.at_bar(from).marker),
        Some(_) => return Err(SessionError::InvalidEdit("cannot move this meter marker")),
        None => None,
    };
    if from_bar != Some(bar) && stored(bar) {
        return Err(SessionError::InvalidEdit(
            "this bar already has a meter marker",
        ));
    }
    if (original.is_none_or(|marker| marker.numerator != numerator)
        && !(1..=32).contains(&numerator))
        || (original.is_none_or(|marker| marker.denominator != denominator)
            && (denominator > 32 || !denominator.is_power_of_two()))
    {
        return Err(SessionError::InvalidEdit(
            "invalid meter numerator or denominator",
        ));
    }
    if original.is_some_and(|marker| {
        marker.bar == bar && marker.numerator == numerator && marker.denominator == denominator
    }) {
        return Ok(());
    }

    let markers = object(&mut manifest["transport"], "transport")?
        .entry("meterMarkers")
        .or_insert(Value::Null);
    if markers.is_null() {
        *markers = json!([]);
    }
    let markers = markers
        .as_array_mut()
        .ok_or(SessionError::MalformedField("meterMarkers"))?;
    let mut marker = match from_bar {
        Some(from) => markers.remove(index(markers, from)?),
        None => encode(map.at_bar(bar).marker),
    };
    // The first stored marker is always at bar zero. When the user starts later,
    // a copy of the base signature takes that place.
    if markers.is_empty() && bar != 0 {
        markers.push(encode(map.at_bar(0).marker));
    }
    marker["bar"] = json!(bar);
    marker["numerator"] = json!(numerator);
    marker["denominator"] = json!(denominator);
    let destination = markers.partition_point(|row| row_bar(row) < bar);
    markers.insert(destination, marker);
    MeterMap::stored(manifest)?;
    Ok(())
}

/// Returns the deleted row, so that the save can tell it from one that was lost.
pub(super) fn delete(manifest: &mut Value, bar: u32) -> Result<Value, SessionError> {
    if bar == 0 {
        return Err(SessionError::InvalidEdit(
            "cannot delete the first meter marker",
        ));
    }
    super::editable_meter(manifest)?;
    let markers = manifest
        .get_mut("transport")
        .and_then(|transport| transport.get_mut("meterMarkers"))
        .and_then(Value::as_array_mut)
        .ok_or(SessionError::InvalidEdit("missing meter marker"))?;
    let deleted = markers.remove(index(markers, bar)?);
    MeterMap::stored(manifest)?;
    Ok(deleted)
}

fn row_bar(row: &Value) -> u32 {
    row["bar"].as_u64().unwrap_or(0) as u32
}

fn index(markers: &[Value], bar: u32) -> Result<usize, SessionError> {
    markers
        .binary_search_by_key(&bar, row_bar)
        .map_err(|_| SessionError::InvalidEdit("missing meter marker"))
}

fn encode(marker: MeterMarker) -> Value {
    json!({
        "bar": marker.bar,
        "numerator": marker.numerator,
        "denominator": marker.denominator,
        "clickCount": marker.click_count,
        "clickAccents": marker.click_accents,
        "gridCount": marker.grid_count,
        "gridAccents": marker.grid_accents,
    })
}
