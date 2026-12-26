// SPDX-License-Identifier: AGPL-3.0-only
// Raw edit contract adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use serde_json::Value;

pub(super) fn parse(raw: &Value, parameters: &[Value]) -> Result<Vec<(usize, f64)>, String> {
    let edits = raw
        .as_array()
        .ok_or("raw: supply an array of parameter edits")?;
    let mut changes = Vec::with_capacity(edits.len());
    let mut errors = Vec::new();
    for (i, item) in edits.iter().enumerate() {
        match edit(item, parameters) {
            Ok(change) => changes.push(change),
            Err(error) => errors.push(format!("raw[{i}]{error}")),
        }
    }
    if errors.is_empty() {
        Ok(changes)
    } else {
        Err(format!("Nothing changed. {}", errors.join("; ")))
    }
}

fn edit(item: &Value, parameters: &[Value]) -> Result<(usize, f64), String> {
    let fields = item
        .as_object()
        .ok_or(": expected a parameter edit object")?;
    if let Some(key) = fields
        .keys()
        .find(|key| !matches!(key.as_str(), "index" | "id" | "value"))
    {
        return Err(format!(".{key}: unknown field"));
    }

    let index = match (item["index"].is_null(), item["id"].is_null()) {
        (false, true) => {
            let value = item["index"]
                .as_i64()
                .ok_or(".index: expected an integer")?;
            usize::try_from(value)
                .ok()
                .filter(|&index| index < parameters.len())
                .ok_or_else(|| format!(".index: no parameter {value}"))?
        }
        (true, false) => {
            let id = item["id"].as_str().ok_or(".id: expected a string")?;
            if id.trim().is_empty() {
                return Err(".id: must not be empty".into());
            }
            parameters
                .iter()
                .position(|parameter| parameter["id"].as_str() == Some(id))
                .ok_or_else(|| format!(".id: no parameter id '{id}'"))?
        }
        _ => return Err(": give exactly one of index and id".into()),
    };
    let value = fields
        .get("value")
        .map_or(Some(0.0), Value::as_f64)
        .filter(|value| (*value as f32).is_finite())
        .ok_or(".value: expected a finite number")?;
    let parameter = &parameters[index];
    let min = parameter["min"].as_f64().ok_or(".value: missing minimum")?;
    let max = parameter["max"].as_f64().ok_or(".value: missing maximum")?;
    let min = min as f32;
    let max = max as f32;
    let permitted = (min - 1e-6)..=(max + 1e-6);
    if !permitted.contains(&(value as f32)) {
        return Err(format!(
            ".value: {value} is outside {min}..{max} (index {index})"
        ));
    }
    Ok((index, value.clamp(f64::from(min), f64::from(max))))
}
