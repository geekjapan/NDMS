// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// ClipAdsr in Track.cpp and AutomationLane in AutomationTypes.cpp at Nota ea4778c2.

use serde_json::Value;

use crate::{ClipError, finite, invalid, list, sample_value};

#[derive(Clone, Debug)]
pub struct Envelopes {
    adsr: Option<Adsr>,
    volume: Vec<Point>,
    pan: Vec<Point>,
}

#[derive(Clone, Debug)]
struct Adsr {
    attack: Stage,
    decay: Stage,
    sustain: f32,
    release: Stage,
}

#[derive(Clone, Debug)]
struct Stage {
    length: f64,
    shape: Curve,
}

#[derive(Clone, Debug)]
struct Point {
    beat: f64,
    value: f32,
    shape: Curve,
}

#[derive(Clone, Debug)]
struct Curve {
    exponent: f64,
    denominator: f64,
}

impl Envelopes {
    pub fn prepare(clip: &Value) -> Result<Self, ClipError> {
        let adsr = Adsr::prepare(&clip["adsr"])?;
        let volume = points(clip, "volumeEnvelope")?;
        let pan = points(clip, "panEnvelope")?;
        Ok(Self { adsr, volume, pan })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.adsr.is_none() && self.volume.is_empty() && self.pan.is_empty()
    }

    pub(crate) fn loop_levels(&self, phase: f64, age: f64, duration: f64) -> (f32, f32, f32) {
        let volume = value_at(&self.volume, phase).unwrap_or(1.0).clamp(0.0, 1.0);
        let pan = value_at(&self.pan, phase).unwrap_or(0.0).clamp(-1.0, 1.0);
        let adsr = self
            .adsr
            .as_ref()
            .map_or(1.0, |adsr| adsr.gain(age, duration));
        (volume, pan, adsr)
    }

    pub(crate) fn apply(&self, frame: &mut [f32; 2], beat: f64, length: f64) {
        if let Some(adsr) = &self.adsr {
            let gain = adsr.gain(beat, length);
            frame[0] *= gain;
            frame[1] *= gain;
        }
        if let Some(volume) = value_at(&self.volume, beat) {
            let gain = volume.clamp(0.0, 1.0);
            frame[0] *= gain;
            frame[1] *= gain;
        }
        if let Some(pan) = value_at(&self.pan, beat) {
            let pan = pan.clamp(-1.0, 1.0);
            frame[0] *= 1.0 - pan.max(0.0);
            frame[1] *= 1.0 + pan.min(0.0);
        }
    }
}

impl Adsr {
    fn prepare(value: &Value) -> Result<Option<Self>, ClipError> {
        if value.is_null() {
            return Ok(None);
        }
        if !value.is_object() {
            return Err(invalid("adsr must be an object"));
        }
        let attack = Stage::prepare(value, "attack", "attackCurve")?;
        let decay = Stage::prepare(value, "decay", "decayCurve")?;
        let release = Stage::prepare(value, "release", "releaseCurve")?;
        let sustain = sample_value(value, "sustain", 1.0)?.clamp(0.0, 1.0);
        if attack.length == 0.0 && decay.length == 0.0 && release.length == 0.0 && sustain == 1.0 {
            return Ok(None);
        }
        Ok(Some(Self {
            attack,
            decay,
            sustain,
            release,
        }))
    }

    fn gain(&self, beat: f64, length: f64) -> f32 {
        let beat = beat.max(0.0);
        let sustain = f64::from(self.sustain);
        let attack = self.attack.length;
        let decay = self.decay.length;
        let release = self.release.length;
        let mut gain = if decay == 0.0 {
            if attack > 0.0 && beat < attack {
                sustain * self.attack.shape.at(beat / attack)
            } else {
                sustain
            }
        } else if beat < attack {
            if attack > 0.0 {
                self.attack.shape.at(beat / attack)
            } else {
                0.0
            }
        } else if beat < attack + decay {
            1.0 - (1.0 - sustain) * self.decay.shape.at((beat - attack) / decay)
        } else {
            sustain
        };
        if release > 0.0 && beat > length - release {
            let left = (length - beat) / release;
            let tail = if self.release.shape.exponent == 0.0 {
                left
            } else {
                1.0 - self.release.shape.at((1.0 - left).min(1.0))
            };
            gain *= tail.max(0.0);
        }
        gain.clamp(0.0, 1.0) as f32
    }
}

impl Stage {
    fn prepare(value: &Value, time: &str, curve: &str) -> Result<Self, ClipError> {
        Ok(Self {
            length: finite(value, time, 0.0)?.max(0.0),
            shape: Curve::new(sample_value(value, curve, 0.0)?.clamp(-1.0, 1.0)),
        })
    }
}

impl Curve {
    fn new(curve: f32) -> Self {
        let mut exponent = -8.0 * f64::from(curve);
        if exponent.abs() < 1e-6 {
            exponent = 0.0;
        }
        Self {
            exponent,
            denominator: exponent.exp_m1(),
        }
    }

    fn at(&self, fraction: f64) -> f64 {
        if self.exponent == 0.0 {
            fraction
        } else {
            (self.exponent * fraction).exp_m1() / self.denominator
        }
    }
}

fn points(clip: &Value, field: &str) -> Result<Vec<Point>, ClipError> {
    let mut points = list(clip, field)?
        .iter()
        .map(|value| {
            if !value.is_object() {
                return Err(invalid(format!("{field} points must be objects")));
            }
            let curve = sample_value(value, "curve", 0.0)?;
            if !(-1.0..=1.0).contains(&curve) {
                return Err(invalid(format!("{field} curve must be between -1 and 1")));
            }
            Ok(Point {
                beat: finite(value, "beat", 0.0)?,
                value: sample_value(value, "value", 0.0)?,
                shape: Curve::new(curve),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    points.sort_by(|a, b| a.beat.partial_cmp(&b.beat).unwrap());
    Ok(points)
}

fn value_at(points: &[Point], beat: f64) -> Option<f32> {
    let first = points.first()?;
    let last = points.last()?;
    if beat <= first.beat {
        return Some(first.value);
    }
    if beat >= last.beat {
        return Some(last.value);
    }
    let next = points.partition_point(|point| point.beat < beat);
    let (a, b) = (&points[next - 1], &points[next]);
    let t = (beat - a.beat) / (b.beat - a.beat);
    Some((f64::from(a.value) + (f64::from(b.value) - f64::from(a.value)) * a.shape.at(t)) as f32)
}
