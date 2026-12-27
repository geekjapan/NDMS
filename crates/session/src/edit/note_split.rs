// SPDX-License-Identifier: AGPL-3.0-only
// Expression split adapted from ExpressionCurve.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use serde_json::{Value, json};

use super::{note_length, object, validate_span};
use crate::SessionError;

pub(super) fn split(note: &Value, beat: f64) -> Result<(Value, Value), SessionError> {
    let start = note.get("start").map_or(Some(0.0), Value::as_f64);
    let start = start.ok_or(SessionError::MalformedField("note.start"))?;
    let length = note_length(note)?;
    let cut = beat - start;
    let tail = length - cut;
    validate_span(beat, tail)?;
    if cut < 1.0 / 1024.0 || tail < 1.0 / 1024.0 || !(start + length).is_finite() {
        return Err(SessionError::InvalidEdit("split must be inside the note"));
    }
    let mut left = note.clone();
    let mut right = note.clone();
    object(&mut left, "note")?.insert("length".into(), json!(cut));
    right["start"] = json!(beat);
    right["length"] = json!(tail);
    if note["mpe"].is_null() {
        return Ok((left, right));
    }
    let expression = note["mpe"]
        .as_object()
        .ok_or(SessionError::MalformedField("note.mpe"))?;
    let mut changed = false;
    for field in [
        "bend",
        "pressure",
        "slide",
        "liltVibrato",
        "liltExpression",
        "liltRelease",
        "liltDrift",
    ] {
        let Some(points) = expression.get(field).filter(|value| !value.is_null()) else {
            continue;
        };
        let (before, after) = split_curve(points, cut, length)?;
        if !before.is_empty() {
            left["mpe"][field] = json!(before);
            right["mpe"][field] = json!(after);
            changed = true;
        }
    }
    if changed {
        // The ABI expression ID addresses the original uncut curve.
        object(&mut left, "note")?.remove("ndmsAbiExprId");
        object(&mut right, "note")?.remove("ndmsAbiExprId");
    }
    Ok((left, right))
}

fn split_curve(
    points: &Value,
    cut: f64,
    length: f64,
) -> Result<(Vec<f64>, Vec<f64>), SessionError> {
    let invalid = SessionError::MalformedField("note.mpe curve");
    let values = points
        .as_array()
        .filter(|values| values.len().is_multiple_of(2))
        .ok_or(invalid)?;
    let mut points = Vec::with_capacity(values.len() / 2);
    for pair in values.chunks_exact(2) {
        let (Some(beat), Some(value)) = (pair[0].as_f64(), pair[1].as_f64()) else {
            return Err(SessionError::MalformedField("note.mpe curve"));
        };
        if !(0.0..=length).contains(&beat) || !value.is_finite() {
            return Err(SessionError::MalformedField("note.mpe curve"));
        }
        points.push((beat, value));
    }
    if points.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    let split = points.partition_point(|&(beat, _)| beat < cut);
    let junction = match (
        split.checked_sub(1).and_then(|i| points.get(i)),
        points.get(split),
    ) {
        (Some(&(a, x)), Some(&(b, y))) => {
            let ratio = (cut - a) / (b - a);
            x * (1.0 - ratio) + y * ratio
        }
        (Some(&(_, value)), None) | (None, Some(&(_, value))) => value,
        (None, None) => unreachable!(),
    };
    let before = points[..split]
        .iter()
        .flat_map(|&(beat, value)| [beat, value])
        .chain([cut, junction])
        .collect();
    let after = [0.0, junction]
        .into_iter()
        .chain(
            points[split..]
                .iter()
                .filter(|&&(beat, _)| beat > cut)
                .flat_map(|&(beat, value)| [beat - cut, value]),
        )
        .collect();
    Ok((before, after))
}
