// SPDX-License-Identifier: AGPL-3.0-only
// Section curve slicing adapted from Nota ClipSectionOps.cpp and AutomationTypes.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use serde_json::{Value, json};

use super::{END, Region, Remap, array, number};
use crate::{SessionError, edit::validate_position};

const JOIN_EPSILON: f64 = 1e-9;

pub(super) fn apply(manifest: &mut Value, remap: &Remap) -> Result<(), SessionError> {
    lanes(manifest, |points| remap_lane(points, remap))
}

pub(super) fn insert_time(
    manifest: &mut Value,
    at: f64,
    length: f64,
    duplicate: bool,
) -> Result<(), SessionError> {
    lanes(manifest, |points| insert_gap(points, at, length, duplicate))
}

fn lanes(
    manifest: &mut Value,
    mut edit: impl FnMut(&mut Value) -> Result<(), SessionError>,
) -> Result<(), SessionError> {
    if let Some(points) = manifest.get_mut("masterVolumeAutomation") {
        edit(points)?;
    }
    if let Some(master) = manifest.get_mut("master").filter(|row| !row.is_null()) {
        owner(master, &mut edit)?;
    }
    if let Some(tracks) = manifest.get_mut("tracks").and_then(Value::as_array_mut) {
        for track in tracks {
            owner(track, &mut edit)?;
        }
    }
    Ok(())
}

fn owner(
    owner: &mut Value,
    edit: &mut impl FnMut(&mut Value) -> Result<(), SessionError>,
) -> Result<(), SessionError> {
    let Some(lanes) = owner.get_mut("automation").filter(|row| !row.is_null()) else {
        return Ok(());
    };
    for lane in lanes
        .as_array_mut()
        .ok_or(SessionError::MalformedField("automation"))?
    {
        // Tempo belongs to the ruler and stays at its original absolute beats.
        if lane["target"].as_i64() != Some(6)
            && let Some(points) = lane.get_mut("points")
        {
            edit(points)?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Point<'a> {
    row: Option<&'a Value>,
    beat: f64,
    value: f64,
    curve: f64,
}

impl Point<'_> {
    fn into_row(self) -> Value {
        let mut row = self.row.cloned().unwrap_or_else(|| json!({}));
        if row["beat"].as_f64() != Some(self.beat) {
            row["beat"] = json!(self.beat);
        }
        if row["value"].as_f64() != Some(self.value) {
            row["value"] = json!(self.value);
        }
        if row["curve"].as_f64().unwrap_or(0.) != self.curve {
            row["curve"] = json!(self.curve);
        }
        row
    }
}

fn points<'a>(rows: &'a Value, field: &'static str) -> Result<Vec<Point<'a>>, SessionError> {
    let points = array(rows, field)?
        .iter()
        .map(|row| {
            let beat = number(row, "beat", None)?;
            let value = number(row, "value", None)?;
            let curve = number(row, "curve", Some(0.))?;
            if value.abs() > f64::from(f32::MAX) || curve.abs() > 1. {
                return Err(SessionError::MalformedField(field));
            }
            Ok(Point {
                row: Some(row),
                beat,
                value,
                curve,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if points.windows(2).any(|pair| pair[0].beat > pair[1].beat) {
        return Err(SessionError::InvalidEdit(
            "automation points are out of order",
        ));
    }
    Ok(points)
}

fn capture_budget(start: f64, before: usize, after: usize) -> usize {
    let boundary = usize::from(start > 0.0 || before != 0);
    crate::MAX_BUILTIN_AUTOMATION_POINTS.saturating_sub(before + after + boundary)
}

pub(crate) fn check_automation_overdub_start(
    rows: &Value,
    start: f64,
    required: usize,
) -> Result<(), SessionError> {
    let old = points(rows, "automation points")?;
    let before = old.partition_point(|point| point.beat < start);
    let after = old.len() - old.partition_point(|point| point.beat <= start);
    if capture_budget(start, before, after) < required {
        return Err(SessionError::InvalidEdit(
            "automation lane has insufficient space to start recording",
        ));
    }
    Ok(())
}

pub(crate) fn overdub_automation(
    rows: &mut Value,
    captured: &[crate::AutomationBreakpoint],
    before: f64,
) -> Result<bool, SessionError> {
    let old = points(rows, "automation points")?;
    let start = captured[0].beat;
    let end = captured.last().unwrap().beat;
    let first = old.partition_point(|point| point.beat < start);
    let after = old.partition_point(|point| point.beat <= end);
    let mut out = old[..first].to_vec();
    let before = if old.is_empty() {
        before
    } else {
        value_at(&old, start, false)
    };
    if let Some(left) = out.last_mut() {
        left.curve = piece_curve(&old, left.beat, start);
    }
    if start > 0.0 || first != 0 {
        out.push(Point {
            row: None,
            beat: start,
            value: before,
            curve: 0.0,
        });
    }
    let budget = capture_budget(start, first, old.len() - after);
    let mut reduced = Vec::new();
    let captured = if captured.len() > budget {
        reduced.extend_from_slice(captured);
        if !crate::AutomationBreakpoint::simplify_recording(&mut reduced, budget) {
            return Err(SessionError::InvalidEdit(
                "automation lane has insufficient space to save the recording",
            ));
        }
        &reduced
    } else {
        captured
    };
    out.extend(captured.iter().map(|point| Point {
        row: None,
        beat: point.beat,
        value: point.value,
        curve: point.curve,
    }));
    if let Some(right) = old.get(after) {
        out.last_mut().unwrap().curve = piece_curve(&old, end, right.beat);
    }
    out.extend_from_slice(&old[after..]);
    *rows = Value::Array(out.into_iter().map(Point::into_row).collect());
    Ok(!reduced.is_empty())
}

fn remap_lane(rows: &mut Value, remap: &Remap) -> Result<(), SessionError> {
    let points = points(rows, "automation points")?;
    let Some(first) = points.first() else {
        return Ok(());
    };
    validate_position(first.beat)?;
    // Duplicating takes its curve from before the insertion boundary.
    let from = remap
        .regions
        .iter()
        .filter(|region| region.copied)
        .map(|region| region.start)
        .fold(remap.from, f64::min);
    if points.last().unwrap().beat < from - JOIN_EPSILON || first.beat > remap.to + JOIN_EPSILON {
        return Ok(());
    }

    let mut out = Vec::with_capacity(points.len());
    let before = Region::new(0., remap.from, 0.);
    let after = Region::new(remap.to, END, 0.);
    for point in points
        .iter()
        .take_while(|p| p.beat < before.end - JOIN_EPSILON)
    {
        out.push(project(
            &points,
            point.beat,
            before.end,
            before.shift,
            point.row,
        ));
    }
    out.push(project(&points, remap.from, remap.from, 0., None));
    for region in remap
        .regions
        .iter()
        .copied()
        .filter(|region| region.end > region.start)
        .chain(remap.to.is_finite().then_some(after))
    {
        append_slice(&points, region, &mut out);
    }
    settle_joins(&mut out)?;
    *rows = Value::Array(out.into_iter().map(Point::into_row).collect());
    Ok(())
}

fn insert_gap(rows: &mut Value, at: f64, length: f64, duplicate: bool) -> Result<(), SessionError> {
    let points = points(rows, "automation points")?;
    let Some(last) = points.last() else {
        return Ok(());
    };
    let mid = points.partition_point(|point| point.beat < at - JOIN_EPSILON);
    let source = at - length;
    let fill = duplicate && last.beat >= source - super::EPSILON;
    if !fill && mid == points.len() {
        return Ok(());
    }
    let value = value_at(&points, at, false);
    let tail = piece_curve(&points, at, END);
    let boundary = |beat, curve| Point {
        row: None,
        beat,
        value,
        curve,
    };
    let mut next = points[..mid].to_vec();
    if let Some(before) = next.last_mut() {
        before.curve = piece_curve(&points, before.beat, at);
    }
    if fill {
        next.push(boundary(at, 0.));
        append_slice(&points, Region::new(source, at, length), &mut next);
        next.last_mut()
            .expect("lane slice emits an end point")
            .curve = tail;
    } else if mid != 0 {
        next.push(boundary(at, 0.));
        next.push(boundary(at + length, tail));
    }
    for point in &points[mid..] {
        let beat = point.beat + length;
        validate_position(beat)?;
        next.push(Point { beat, ..*point });
    }
    *rows = Value::Array(next.into_iter().map(Point::into_row).collect());
    Ok(())
}

fn settle_joins(points: &mut Vec<Point<'_>>) -> Result<(), SessionError> {
    let mut joined: Vec<Point<'_>> = Vec::with_capacity(points.len());
    let mut pending = std::mem::take(points).into_iter().peekable();
    while let Some(mut point) = pending.next() {
        if pending
            .peek()
            .is_some_and(|next| (point.beat - next.beat).abs() < JOIN_EPSILON)
        {
            if pending.peek().is_some_and(|next| point.value == next.value) {
                continue;
            }
            let earlier = point.beat - super::EPSILON;
            if earlier < 0.
                || joined
                    .last()
                    .is_some_and(|last| last.beat > earlier - JOIN_EPSILON)
            {
                continue;
            }
            point.beat = earlier;
        }
        validate_position(point.beat)?;
        if joined.last().is_some_and(|last| last.beat >= point.beat) {
            return Err(SessionError::InvalidEdit(
                "remapped automation cannot represent a join",
            ));
        }
        joined.push(point);
    }
    *points = joined;
    Ok(())
}

pub(super) fn slice_envelope(
    clip: &mut Value,
    field: &'static str,
    from: f64,
    to: f64,
) -> Result<(), SessionError> {
    let points = points(&clip[field], field)?;
    if !points.is_empty() {
        let mut out = Vec::new();
        append_slice(&points, Region::new(from, to, -from), &mut out);
        clip[field] = Value::Array(out.into_iter().map(Point::into_row).collect());
    }
    Ok(())
}

fn append_slice<'a>(points: &[Point<'a>], region: Region, out: &mut Vec<Point<'a>>) {
    let (from, to) = (region.start, region.end);
    out.push(project(
        points,
        from,
        to,
        region.shift,
        exact_row(points, from),
    ));
    for point in points
        .iter()
        .filter(|p| p.beat > from + JOIN_EPSILON && p.beat < to - JOIN_EPSILON)
    {
        out.push(project(points, point.beat, to, region.shift, point.row));
    }
    if to.is_finite() {
        out.push(project(points, to, to, region.shift, exact_row(points, to)));
    }
}

fn exact_row<'a>(points: &[Point<'a>], beat: f64) -> Option<&'a Value> {
    let index = points.partition_point(|point| point.beat < beat);
    points
        .get(index)
        .filter(|point| point.beat == beat)
        .and_then(|point| point.row)
}

fn project<'a>(
    points: &[Point<'a>],
    beat: f64,
    limit: f64,
    shift: f64,
    row: Option<&'a Value>,
) -> Point<'a> {
    let value = row
        .and_then(|row| row["value"].as_f64())
        .unwrap_or_else(|| value_at(points, beat, false));
    Point {
        row,
        beat: beat + shift,
        value,
        curve: piece_curve(points, beat, limit),
    }
}

fn value_at(points: &[Point<'_>], beat: f64, switch: bool) -> f64 {
    let index = points.partition_point(|point| point.beat < beat);
    if index == 0 {
        return points[0].value;
    }
    let left = &points[index - 1];
    let Some(right) = points.get(index) else {
        return left.value;
    };
    if right.beat == beat {
        return right.value;
    }
    if switch {
        return left.value;
    }
    let t = (beat - left.beat) / (right.beat - left.beat);
    let k = -left.curve * 8.;
    let shape = if k.abs() < 1e-6 {
        t
    } else {
        (k * t).exp_m1() / k.exp_m1()
    };
    left.value + (right.value - left.value) * shape
}

fn piece_curve(points: &[Point<'_>], from: f64, to: f64) -> f64 {
    let index = points.partition_point(|point| point.beat <= from + JOIN_EPSILON);
    if index == 0 || index == points.len() {
        return 0.;
    }
    let (left, right) = (&points[index - 1], &points[index]);
    let fraction = (to.min(right.beat) - from.max(left.beat)) / (right.beat - left.beat);
    left.curve * fraction.clamp(0., 1.)
}

pub(super) fn slice_controllers(clip: &mut Value, from: f64, to: f64) -> Result<(), SessionError> {
    let Some(lanes) = clip.get_mut("controllers").filter(|row| !row.is_null()) else {
        return Ok(());
    };
    let lanes = lanes
        .as_array_mut()
        .ok_or(SessionError::MalformedField("controllers"))?;
    for lane in lanes.iter_mut() {
        let ctl = (if lane["ctl"].is_null() {
            Some(64)
        } else {
            lane["ctl"].as_u64()
        })
        .filter(|&ctl| ctl <= 129)
        .ok_or(SessionError::MalformedField("ctl"))?;
        let switch = matches!(ctl, 64..=69);
        let beats = array(&lane["beats"], "controller beats")?;
        let values = array(&lane["values"], "controller values")?;
        let curves = array(&lane["curves"], "controller curves")?;
        if beats.len() != values.len() {
            return Err(SessionError::MalformedField("controllers"));
        }
        let points = beats
            .iter()
            .zip(values)
            .enumerate()
            .map(|(index, (beat, value))| {
                let beat = beat
                    .as_f64()
                    .filter(|beat| beat.is_finite())
                    .ok_or(SessionError::MalformedField("controller beat"))?;
                let value = value
                    .as_f64()
                    .filter(|value| (-1.0..=1.0).contains(value))
                    .ok_or(SessionError::MalformedField("controller value"))?;
                let curve = curves
                    .get(index)
                    .map_or(Some(0.), Value::as_f64)
                    .filter(|curve| (-1.0..=1.0).contains(curve))
                    .ok_or(SessionError::MalformedField("controller curve"))?;
                Ok(Point {
                    row: None,
                    beat,
                    value,
                    curve,
                })
            })
            .collect::<Result<Vec<_>, SessionError>>()?;
        if points.windows(2).any(|pair| pair[0].beat >= pair[1].beat) {
            return Err(SessionError::MalformedField("controller beats"));
        }
        let mut sliced_beats = Vec::new();
        let mut sliced_values = Vec::new();
        let mut sliced_curves = Vec::new();
        let mut push = |beat, value, curve| {
            sliced_beats.push(beat);
            sliced_values.push(value);
            sliced_curves.push(curve);
        };
        if points.first().is_some_and(|point| from >= point.beat) {
            push(
                0.,
                value_at(&points, from, switch),
                piece_curve(&points, from, to),
            );
        }
        for point in points
            .iter()
            .filter(|point| point.beat > from && point.beat < to)
        {
            push(
                point.beat - from,
                point.value,
                piece_curve(&points, point.beat, to),
            );
        }
        if !switch
            && points.first().is_some_and(|point| point.beat < to)
            && points.windows(2).any(|pair| {
                pair[0].beat < to && pair[1].beat > from && pair[0].value != pair[1].value
            })
        {
            push(to - from, value_at(&points, to, false), 0.);
        }
        lane["beats"] = json!(sliced_beats);
        lane["values"] = json!(sliced_values);
        if lane.get("curves").is_some() || sliced_curves.iter().any(|&curve| curve != 0.) {
            lane["curves"] = json!(sliced_curves);
        }
    }
    lanes.retain(|lane| {
        lane["beats"]
            .as_array()
            .is_some_and(|beats| !beats.is_empty())
    });
    Ok(())
}
