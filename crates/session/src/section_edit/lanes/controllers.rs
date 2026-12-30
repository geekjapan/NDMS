// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota MidiControllerTypes.cpp and ClipRangeOps.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::{JOIN_EPSILON, Point, SessionError, around, array, cut_curve, shape};

fn controller_number(lane: &Value) -> Result<u64, SessionError> {
    if !lane.is_object() {
        return Err(SessionError::MalformedField("controller"));
    }
    if lane["ctl"].is_null() {
        return Ok(64);
    }
    lane["ctl"]
        .as_u64()
        .filter(|&ctl| ctl <= 129)
        .ok_or(SessionError::MalformedField("ctl"))
}

fn normalize(points: &mut Vec<Point<'_>>) {
    points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    points.dedup_by(|later, earlier| {
        if (later.beat - earlier.beat).abs() < JOIN_EPSILON {
            *earlier = *later;
            true
        } else {
            false
        }
    });
}

/// A controller curve cut at beats of its own. Nota works on floats here (AutomationTypes.cpp:11-37),
/// while the points themselves keep the digits they were stored with.
struct Curve<'p, 'a> {
    points: &'p [Point<'a>],
    switch: bool,
}

impl Curve<'_, '_> {
    fn value(&self, beat: f64) -> f64 {
        around(self.points, beat).unwrap_or_else(|[left, right]| {
            if self.switch {
                return left.value;
            }
            let (from, to) = (left.value as f32, right.value as f32);
            let t = (beat - left.beat) / (right.beat - left.beat);
            let shape = shape(t, f64::from(left.curve as f32));
            f64::from((f64::from(from) + f64::from(to - from) * shape) as f32)
        })
    }

    fn piece(&self, from: f64, to: f64) -> f64 {
        cut_curve(self.points, from, to, |curve, fraction| {
            if fraction == 1. {
                curve
            } else {
                f64::from((f64::from(curve as f32) * fraction) as f32)
            }
        })
    }
}

/// The points a clip keeps between two beats, and whether it holds a pedal or the wheel at the end.
struct Slice {
    points: Vec<Point<'static>>,
    held: bool,
}

fn slice(lane: &Value, ctl: u64, from: f64, to: f64) -> Result<Slice, SessionError> {
    let beats = array(&lane["beats"], "controller beats")?;
    let values = array(&lane["values"], "controller values")?;
    let curves = array(&lane["curves"], "controller curves")?;
    if beats.len() != values.len() || curves.len() > beats.len() {
        return Err(SessionError::MalformedField("controllers"));
    }
    let minimum = if ctl == 128 { -1. } else { 0. };
    let mut points = beats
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
                .filter(|value| (minimum..=1.0).contains(value))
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
    normalize(&mut points);
    let Some(first) = points.first() else {
        return Ok(Slice {
            points: Vec::new(),
            held: false,
        });
    };
    let curve = Curve {
        points: &points,
        switch: matches!(ctl, 64..=69),
    };
    let switch = curve.switch;
    let held = (switch || ctl == 128) && to >= first.beat;
    let mut last_at = from;
    let mut out = Vec::new();
    if from >= first.beat {
        out.push(Point {
            row: None,
            beat: 0.,
            value: curve.value(from),
            curve: curve.piece(from, to),
        });
    }
    for point in points
        .iter()
        .filter(|point| point.beat > from && point.beat < to)
    {
        out.push(Point {
            beat: point.beat - from,
            ..*point
        });
        last_at = point.beat;
    }
    let end_value = curve.value(to);
    if !switch
        && points
            .windows(2)
            .any(|pair| pair[0].beat < to && pair[1].beat > from && pair[0].value != pair[1].value)
    {
        if let Some(last) = out.last_mut() {
            last.curve = curve.piece(last_at, to);
        }
        out.push(Point {
            row: None,
            beat: to - from,
            value: end_value,
            curve: 0.,
        });
    }
    Ok(Slice {
        points: out,
        held: held && end_value != 0.,
    })
}

fn write_points(lane: &mut Value, points: &[Point<'_>], has_curves: bool) {
    lane["beats"] = json!(points.iter().map(|p| p.beat).collect::<Vec<_>>());
    lane["values"] = json!(points.iter().map(|p| p.value).collect::<Vec<_>>());
    if has_curves || points.iter().any(|p| p.curve != 0.) {
        lane["curves"] = json!(points.iter().map(|p| p.curve).collect::<Vec<_>>());
    }
}

pub(crate) fn slice_controllers(clip: &mut Value, from: f64, to: f64) -> Result<(), SessionError> {
    let Some(lanes) = clip.get_mut("controllers").filter(|row| !row.is_null()) else {
        return Ok(());
    };
    let lanes = lanes
        .as_array_mut()
        .ok_or(SessionError::MalformedField("controllers"))?;
    for lane in lanes.iter_mut() {
        let points = slice(lane, controller_number(lane)?, from, to)?.points;
        write_points(lane, &points, lane.get("curves").is_some());
    }
    lanes.retain(|lane| {
        lane["beats"]
            .as_array()
            .is_some_and(|beats| !beats.is_empty())
    });
    Ok(())
}

struct JoinedLane {
    extra: Map<String, Value>,
    channel: Option<u64>,
    has_curves: bool,
    points: Vec<Point<'static>>,
}

#[derive(Default)]
pub(crate) struct ControllerMerge {
    lanes: BTreeMap<(u64, u64), JoinedLane>,
}

impl ControllerMerge {
    pub(crate) fn append(
        &mut self,
        clip: &Value,
        origin: f64,
        start: f64,
        window: std::ops::Range<f64>,
    ) -> Result<(), SessionError> {
        let (from, to) = (window.start - origin, window.end - origin);
        for lane in array(&clip["controllers"], "controllers")? {
            let ctl = controller_number(lane)?;
            let channel = match &lane["channel"] {
                Value::Null => None,
                value => Some(
                    value
                        .as_u64()
                        .filter(|&ch| ch <= 16)
                        .ok_or(SessionError::MalformedField("controller channel"))?,
                ),
            };
            let extra: Map<_, _> = lane
                .as_object()
                .ok_or(SessionError::MalformedField("controller"))?
                .iter()
                .filter(|(k, _)| {
                    !matches!(
                        k.as_str(),
                        "ctl" | "channel" | "beats" | "values" | "curves"
                    )
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let key = (ctl, channel.unwrap_or(1).max(1));
            let joined = self.lanes.entry(key).or_insert_with(|| JoinedLane {
                extra: extra.clone(),
                channel,
                has_curves: false,
                points: Vec::new(),
            });
            if joined.extra != extra {
                return Err(SessionError::InvalidEdit(
                    "MIDI consolidation would lose differing controller metadata",
                ));
            }
            joined.channel = joined.channel.or(channel);
            joined.has_curves |= !lane["curves"].is_null();
            let slice = slice(lane, ctl, from, to)?;
            joined
                .points
                .extend(slice.points.into_iter().map(|point| Point {
                    beat: point.beat + (window.start - start),
                    ..point
                }));
            if slice.held {
                joined.points.push(Point {
                    row: None,
                    beat: window.end - start,
                    value: 0.,
                    curve: 0.,
                });
            }
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> Vec<Value> {
        self.lanes
            .into_iter()
            .filter_map(|((ctl, _), mut lane)| {
                if lane.points.is_empty() {
                    return None;
                }
                normalize(&mut lane.points);
                let mut row = Value::Object(lane.extra);
                row["ctl"] = json!(ctl);
                if let Some(channel) = lane.channel {
                    row["channel"] = json!(channel);
                }
                write_points(&mut row, &lane.points, lane.has_curves);
                Some(row)
            })
            .collect()
    }
}
