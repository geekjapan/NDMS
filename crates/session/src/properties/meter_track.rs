// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_transport::{MeterMap, MeterMarker};
use serde_json::{Value, json};

use super::set_integer;
use crate::{SessionError, edit::object};

pub(super) fn set(
    manifest: &mut Value,
    from_bar: Option<u32>,
    bar: u32,
    numerator: u32,
    denominator: u32,
) -> Result<(), SessionError> {
    let map = MeterMap::from_manifest(manifest)?;
    let at = |bar| map.at_bar(bar).marker;
    let original = from_bar.map(at);
    if let Some(original) = original
        && (Some(original.bar) != from_bar || (original.bar == 0 && bar != 0))
    {
        return Err(SessionError::InvalidEdit("cannot move this meter marker"));
    }
    if at(bar).bar == bar && from_bar != Some(bar) {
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

    let transport = &mut manifest["transport"];
    if bar == 0 {
        set_integer(transport, "timeSigNumerator", i64::from(numerator), 4)?;
        set_integer(transport, "timeSigDenominator", i64::from(denominator), 4)?;
    }
    let rows = object(transport, "transport")?;
    if bar == 0
        && rows.get("meterMarkers").is_none_or(|markers| {
            markers.is_null() || markers.as_array().is_some_and(Vec::is_empty)
        })
    {
        return Ok(());
    }
    let markers = rows.entry("meterMarkers").or_insert(Value::Null);
    if markers.is_null() || markers.as_array().is_some_and(Vec::is_empty) {
        *markers = json!([encode(at(0))]);
    }
    let markers = markers
        .as_array_mut()
        .ok_or(SessionError::MalformedField("meterMarkers"))?;
    let mut marker = match from_bar {
        Some(from) => markers.remove(index(markers, from)?),
        None => encode(at(bar)),
    };
    marker["bar"] = json!(bar);
    marker["numerator"] = json!(numerator);
    marker["denominator"] = json!(denominator);
    let destination = markers.partition_point(|row| row_bar(row) < bar);
    markers.insert(destination, marker);
    MeterMap::from_manifest(manifest)?;
    Ok(())
}

pub(super) fn delete(manifest: &mut Value, bar: u32) -> Result<(), SessionError> {
    if bar == 0 {
        return Err(SessionError::InvalidEdit(
            "cannot delete the first meter marker",
        ));
    }
    MeterMap::from_manifest(manifest)?;
    let markers = manifest
        .get_mut("transport")
        .and_then(|transport| transport.get_mut("meterMarkers"))
        .and_then(Value::as_array_mut)
        .ok_or(SessionError::InvalidEdit("missing meter marker"))?;
    markers.remove(index(markers, bar)?);
    MeterMap::from_manifest(manifest)?;
    Ok(())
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
