// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Ported from Nota's ProjectMigrations.cs, TempoMigration.cs and AutomationCurve.cs (ea4778c2).

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::ProjectError;

const MIN_BPM: f64 = 20.0;
const MAX_BPM: f64 = 300.0;
const MAX_POINTS: usize = 4096;
const MAX_SPLIT_DEPTH: u8 = 6;
const MAX_PIECE_ERROR_SECONDS: f64 = 1e-4;

const LEGACY_FIELDS: [&str; 8] = [
    "beat",
    "bpm",
    "shape",
    "x1",
    "y1",
    "x2",
    "y2",
    "incomingBpm",
];

struct LegacyPoint {
    beat: f64,
    bpm: f64,
    shape: i64,
    handles: [f64; 4],
    incoming_bpm: f64,
}

impl LegacyPoint {
    fn parse(value: &Value) -> Option<Self> {
        let point = value.as_object()?;
        let number = |key, default| point.get(key).and_then(Value::as_f64).unwrap_or(default);
        let point = Self {
            beat: number("beat", f64::NAN),
            bpm: number("bpm", f64::NAN),
            shape: point.get("shape").and_then(Value::as_i64).unwrap_or(0),
            handles: [
                number("x1", 1.0 / 3.0),
                number("y1", 0.0),
                number("x2", 2.0 / 3.0),
                number("y2", 1.0),
            ],
            incoming_bpm: number("incomingBpm", 0.0),
        };
        (point.beat.is_finite()
            && point.bpm.is_finite()
            && point.bpm > 0.0
            && (0..=2).contains(&point.shape)
            && point.incoming_bpm.is_finite()
            && point.incoming_bpm >= 0.0
            && point.handles.iter().all(|h| (0.0..=1.0).contains(h)))
        .then_some(point)
    }

    fn bezier_bpm(&self, end: f64, x: f64) -> f64 {
        let x = x.clamp(0.0, 1.0);
        let [x1, y1, x2, y2] = self.handles;
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..48 {
            let t = (lo + hi) * 0.5;
            if bezier(t, x1, x2) < x {
                lo = t;
            } else {
                hi = t;
            }
        }
        self.bpm + (end - self.bpm) * bezier((lo + hi) * 0.5, y1, y2)
    }
}

#[derive(Serialize)]
struct LanePoint {
    beat: f64,
    value: f32,
    curve: f32,
}

pub(crate) fn migrate(
    root: &mut Map<String, Value>,
    warnings: &mut Vec<String>,
) -> Result<(), ProjectError> {
    let Some(source) = root.get("tempoPoints").filter(|value| !value.is_null()) else {
        return Ok(());
    };
    if source.as_array().is_some_and(Vec::is_empty) {
        root.remove("tempoPoints");
        return Ok(());
    }
    let Some(legacy) = source
        .as_array()
        .and_then(|points| {
            points
                .iter()
                .map(LegacyPoint::parse)
                .collect::<Option<Vec<_>>>()
        })
        .filter(|points| {
            points.len() <= MAX_POINTS
                && points[0].beat == 0.0
                && points
                    .windows(2)
                    .all(|pair| pair[1].beat - pair[0].beat >= 1e-6)
        })
    else {
        warnings.push("Invalid legacy tempoPoints. The project keeps its base tempo.".into());
        return Ok(());
    };

    let Some((points, clamped)) = convert(&legacy) else {
        warnings.push(
            "Legacy tempoPoints exceed the tempo map limit. The project keeps its base tempo."
                .into(),
        );
        return Ok(());
    };
    let first_bpm = points[0].value;
    // Keep the old payload when removing it would discard extension metadata.
    if source.as_array().is_some_and(|points| {
        points.iter().filter_map(Value::as_object).all(|point| {
            point
                .keys()
                .all(|key| LEGACY_FIELDS.contains(&key.as_str()))
        })
    }) {
        root.remove("tempoPoints");
    }
    let master = root.entry("master").or_insert_with(|| json!({}));
    if master.is_null() {
        *master = json!({});
    }
    let master = master
        .as_object_mut()
        .ok_or_else(|| ProjectError::InvalidManifest("master must be an object".into()))?;
    let automation = master.entry("automation").or_insert_with(|| json!([]));
    if automation.is_null() {
        *automation = json!([]);
    }
    let lanes = automation.as_array_mut().ok_or_else(|| {
        ProjectError::InvalidManifest("master.automation must be an array".into())
    })?;
    lanes.push(json!({ "target": 6, "deviceIndex": -1, "paramIndex": -1, "points": points }));
    if let Some(transport) = root.get_mut("transport").and_then(Value::as_object_mut) {
        transport.insert("bpm".into(), json!(first_bpm));
    }
    if clamped {
        root.insert("tempoClamped".into(), json!(true));
        warnings.push("Legacy tempoPoints were limited to 20–300 BPM.".into());
    }
    Ok(())
}

fn convert(legacy: &[LegacyPoint]) -> Option<(Vec<LanePoint>, bool)> {
    let mut fits = HashMap::new();
    for max_depth in (0..=MAX_SPLIT_DEPTH).rev() {
        let mut lane = Vec::new();
        let mut clamped = false;
        let mut clamp = |bpm: f64| {
            let limited = bpm.clamp(MIN_BPM, MAX_BPM);
            clamped |= limited != bpm;
            limited as f32
        };

        let mut arriving = legacy[0].bpm;
        for (index, a) in legacy.iter().enumerate() {
            if index > 0 && (arriving - a.bpm).abs() > 1e-9 {
                lane.push(LanePoint {
                    beat: a.beat,
                    value: clamp(arriving),
                    curve: 0.0,
                });
            }
            match legacy.get(index + 1) {
                Some(b) if a.shape == 2 => {
                    arriving = outgoing_end(a, b);
                    let bpm = |beat| a.bezier_bpm(arriving, (beat - a.beat) / (b.beat - a.beat));
                    let mut fit = Fit {
                        bpm: &bpm,
                        clamp: &mut clamp,
                        fits: &mut fits,
                        lane: &mut lane,
                    };
                    fit.segment(a.beat, b.beat, max_depth);
                }
                next => {
                    lane.push(LanePoint {
                        beat: a.beat,
                        value: clamp(a.bpm),
                        curve: 0.0,
                    });
                    if let Some(b) = next {
                        arriving = outgoing_end(a, b);
                    }
                }
            }
            if lane.len() > MAX_POINTS * 2 {
                break;
            }
        }
        let distinct = 1 + lane
            .windows(2)
            .filter(|p| p[1].beat - p[0].beat >= 1e-6)
            .count();
        if lane.len() <= MAX_POINTS * 2 && distinct <= MAX_POINTS {
            return Some((lane, clamped));
        }
    }
    None
}

fn outgoing_end(a: &LegacyPoint, b: &LegacyPoint) -> f64 {
    if a.shape == 0 {
        a.bpm
    } else if b.incoming_bpm > 0.0 {
        b.incoming_bpm
    } else {
        b.bpm
    }
}

struct Fit<'a> {
    bpm: &'a dyn Fn(f64) -> f64,
    clamp: &'a mut dyn FnMut(f64) -> f32,
    fits: &'a mut HashMap<(u64, u64), (f32, bool)>,
    lane: &'a mut Vec<LanePoint>,
}

impl Fit<'_> {
    fn segment(&mut self, left: f64, right: f64, depth: u8) {
        let v0 = (self.clamp)((self.bpm)(left));
        let v1 = (self.clamp)((self.bpm)(right));
        let (curve, split) = *self
            .fits
            .entry((left.to_bits(), right.to_bits()))
            .or_insert_with(|| fit_piece(self.bpm, left, right, v0, v1));
        if split && depth > 0 {
            let middle = left + (right - left) * 0.5;
            self.segment(left, middle, depth - 1);
            self.segment(middle, right, depth - 1);
        } else {
            self.lane.push(LanePoint {
                beat: left,
                value: v0,
                curve,
            });
        }
    }
}

fn fit_piece(bpm: &dyn Fn(f64) -> f64, left: f64, right: f64, v0: f32, v1: f32) -> (f32, bool) {
    let target = |x| bpm(x).clamp(MIN_BPM, MAX_BPM);
    let want = seconds(&target, left, right, 256);
    let piece = |curve: f32| {
        let k = -f64::from(curve) * 8.0;
        let denom = k.exp_m1();
        move |x: f64| {
            let t = (x - left) / (right - left);
            let shaped = if k.abs() < 1e-6 {
                t
            } else {
                (k * t).exp_m1() / denom
            };
            f64::from(v0) + f64::from(v1 - v0) * shaped
        }
    };
    let mut curve = 0.0;
    if (v1 - v0).abs() > 1e-9 {
        let (mut lo, mut hi) = (-1.0, 1.0);
        let rising = v1 > v0;
        for _ in 0..40 {
            let mid = (lo + hi) * 0.5;
            let got = seconds(&piece(mid as f32), left, right, 64);
            if (got > want) == rising {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        curve = ((lo + hi) * 0.5) as f32;
    }
    let fit = piece(curve);
    let split = (1..16).any(|i| {
        let x = left + (right - left) * f64::from(i) / 16.0;
        (seconds(&target, left, x, 64) - seconds(&fit, left, x, 64)).abs() > MAX_PIECE_ERROR_SECONDS
    });
    (curve, split)
}

fn bezier(t: f64, c1: f64, c2: f64) -> f64 {
    let u = 1.0 - t;
    3.0 * u * u * t * c1 + 3.0 * u * t * t * c2 + t * t * t
}

fn seconds(bpm: &dyn Fn(f64) -> f64, left: f64, right: f64, steps: u32) -> f64 {
    let h = (right - left) / f64::from(steps);
    let mut sum = 60.0 / bpm(left) + 60.0 / bpm(right);
    for i in 1..steps {
        let weight = if i % 2 == 1 { 4.0 } else { 2.0 };
        sum += weight * 60.0 / bpm(left + f64::from(i) * h);
    }
    sum * h / 3.0
}
