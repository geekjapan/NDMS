// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// TempoMap.h, AutomationTypes.h and TapTempo.cs at Nota ea4778c2.

mod table;

use std::sync::Arc;

use serde_json::Value;

use crate::TimeError;
use table::Table;

pub(crate) const MIN_LANE_BPM: f64 = 20.0;
pub(crate) const MAX_LANE_BPM: f64 = 300.0;
pub(crate) const MIN_POINT_GAP: f64 = 1e-6;

#[derive(Clone, Copy, Debug)]
pub struct TempoPoint {
    pub beat: f64,
    pub bpm: f64,
    /// Shape of the outgoing segment, between -1 and 1.
    pub curve: f64,
}

#[derive(Clone, Debug)]
pub struct TempoMap {
    segments: Vec<Segment>,
    has_tempo_lane: bool,
    sample_phase: f64,
    /// Every conversion between beats and seconds reads this. Fixed tempo needs none, and a
    /// lane beyond the node budget keeps the segments' own integrals.
    table: Option<Arc<Table>>,
}

impl PartialEq for TempoMap {
    fn eq(&self, other: &Self) -> bool {
        self.sample_phase == other.sample_phase && self.same_tempo(other)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Segment {
    beat: f64,
    seconds: f64,
    bpm: f64,
    incoming_bpm: f64,
    width: f64,
    change: Change,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    Flat,
    Linear { relative_delta: f64 },
    Exponential { exponent: f64, coefficient: f64 },
}

impl Segment {
    fn bpm_after(self, beat_delta: f64) -> f64 {
        match self.change {
            Change::Flat => self.bpm,
            Change::Linear { relative_delta } => {
                self.bpm * (1.0 + relative_delta * (beat_delta / self.width))
            }
            Change::Exponential {
                exponent,
                coefficient,
            } => self.bpm * (1.0 + coefficient * (exponent * (beat_delta / self.width)).exp_m1()),
        }
    }

    fn seconds_after(self, beat_delta: f64) -> f64 {
        let linear_time = beat_delta * (60.0 / self.bpm);
        match self.change {
            Change::Flat => linear_time,
            Change::Linear { relative_delta } => {
                linear_time * log_ratio(relative_delta * (beat_delta / self.width))
            }
            Change::Exponential {
                exponent,
                coefficient,
            } => {
                let x = -exponent * (beat_delta / self.width);
                // Integrate the reciprocal of bpm * (1 + coefficient * expm1(-x)).
                // Ratio forms cover a zero exponent argument or asymptote without cancellation.
                linear_time * exp_ratio(x) * log_ratio((1.0 - coefficient) * x.exp_m1())
            }
        }
    }

    fn beats_after(self, seconds_delta: f64) -> f64 {
        let linear_beats = seconds_delta * (self.bpm / 60.0);
        match self.change {
            Change::Flat => linear_beats,
            Change::Linear { relative_delta } => {
                linear_beats * exp_ratio(relative_delta * (linear_beats / self.width))
            }
            Change::Exponential {
                exponent,
                coefficient,
            } => {
                let x = -exponent * (linear_beats / self.width);
                let ratio = exp_ratio((1.0 - coefficient) * x);
                linear_beats * ratio * log_ratio(x * ratio)
            }
        }
    }
}

fn exp_ratio(x: f64) -> f64 {
    if x == 0.0 { 1.0 } else { x.exp_m1() / x }
}

fn log_ratio(x: f64) -> f64 {
    if x == 0.0 { 1.0 } else { x.ln_1p() / x }
}

impl TempoMap {
    pub const MAX_POINTS: usize = 4096;

    /// Fixed tempo permits the full range accepted by Nota's transport.
    pub fn constant(bpm: f64) -> Result<Self, TimeError> {
        if !(1.0..=999.0).contains(&bpm) {
            return Err(TimeError::Tempo);
        }
        Ok(Self {
            has_tempo_lane: false,
            sample_phase: 0.0,
            table: None,
            segments: vec![Segment {
                beat: 0.0,
                seconds: 0.0,
                bpm,
                incoming_bpm: bpm,
                width: 0.0,
                change: Change::Flat,
            }],
        })
    }

    /// Compile the master Tempo lane of a migrated project manifest.
    pub fn from_manifest(manifest: &Value) -> Result<Self, TimeError> {
        let lanes = &manifest["master"]["automation"];
        if !lanes.is_null() && !lanes.is_array() {
            return Err(TimeError::Tempo);
        }
        if let Some(lane) = lanes
            .as_array()
            .and_then(|lanes| lanes.iter().find(|lane| lane["target"].as_i64() == Some(6)))
        {
            let points = &lane["points"];
            if !points.is_null() {
                let points = points.as_array().ok_or(TimeError::Tempo)?;
                if points.len() > 2 * Self::MAX_POINTS {
                    return Err(TimeError::Tempo);
                }
                if !points.is_empty() {
                    let points = points
                        .iter()
                        .map(|point| {
                            Ok(TempoPoint {
                                beat: json_number(&point["beat"], 0.0)?,
                                bpm: json_number(&point["value"], 0.0)?,
                                curve: json_number(&point["curve"], 0.0)?,
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    return Self::from_points(&points);
                }
            }
        }
        Self::constant(json_number(&manifest["transport"]["bpm"], 120.0)?)
    }

    /// Compile lane points, preserving insertion order at equal beats.
    pub fn from_points(points: &[TempoPoint]) -> Result<Self, TimeError> {
        if points.is_empty() || points.len() > 2 * Self::MAX_POINTS {
            return Err(TimeError::Tempo);
        }
        let mut sorted = points.to_vec();
        for point in &mut sorted {
            if !point.beat.is_finite() || point.beat > 1e8 || !point.bpm.is_finite() {
                return Err(TimeError::Tempo);
            }
            point.beat = point.beat.max(0.0);
            // AutomationPoint stores BPM and curvature as floats in Nota.
            point.bpm = f64::from(point.bpm as f32).clamp(MIN_LANE_BPM, MAX_LANE_BPM);
            point.curve = if point.curve.is_finite() {
                f64::from(point.curve as f32).clamp(-1.0, 1.0)
            } else {
                0.0
            };
        }
        sorted.sort_by(|first, second| first.beat.partial_cmp(&second.beat).unwrap());
        let mut segments = Vec::with_capacity(sorted.len() + 1);
        segments.push(Segment {
            beat: 0.0,
            seconds: 0.0,
            bpm: sorted[0].bpm,
            incoming_bpm: sorted[0].bpm,
            width: 0.0,
            change: Change::Flat,
        });
        let mut previous_curve = 0.0;
        let mut points = sorted.iter().peekable();
        while let Some(arrival) = points.next() {
            let mut departure = arrival;
            while points
                .peek()
                .is_some_and(|point| point.beat - arrival.beat < MIN_POINT_GAP)
            {
                departure = points.next().unwrap();
            }
            if arrival.beat == 0.0 {
                segments[0].bpm = departure.bpm;
                previous_curve = departure.curve;
                continue;
            }
            if arrival.beat < MIN_POINT_GAP || segments.len() == Self::MAX_POINTS {
                return Err(TimeError::Tempo);
            }
            let previous = segments.last_mut().unwrap();
            previous.width = arrival.beat - previous.beat;
            let relative_delta = (arrival.bpm - previous.bpm) / previous.bpm;
            let exponent: f64 = -8.0 * previous_curve;
            previous.change = if relative_delta == 0.0 {
                Change::Flat
            } else if exponent.abs() < 1e-6 {
                Change::Linear { relative_delta }
            } else {
                Change::Exponential {
                    exponent,
                    coefficient: relative_delta / exponent.exp_m1(),
                }
            };
            let seconds = previous.seconds + previous.seconds_after(previous.width);
            previous_curve = departure.curve;
            segments.push(Segment {
                beat: arrival.beat,
                seconds,
                bpm: departure.bpm,
                incoming_bpm: arrival.bpm,
                width: 0.0,
                change: Change::Flat,
            });
        }
        let table = Table::compile(&mut segments).map(Arc::new);
        Ok(Self {
            segments,
            has_tempo_lane: true,
            sample_phase: 0.0,
            table,
        })
    }

    /// Whether both place every beat at the same time, wherever their playheads stand.
    pub fn same_tempo(&self, other: &Self) -> bool {
        self.has_tempo_lane == other.has_tempo_lane && self.segments == other.segments
    }

    /// Whether this map came from tempo automation, including a flat lane.
    pub fn has_tempo_lane(&self) -> bool {
        self.has_tempo_lane
    }

    /// The points of the lane. They compile to an equal map.
    pub fn points(&self) -> Vec<TempoPoint> {
        let mut points = Vec::with_capacity(2 * self.segments.len());
        for segment in &self.segments {
            let beat = segment.beat;
            if segment.incoming_bpm != segment.bpm {
                let bpm = segment.incoming_bpm;
                let curve = 0.0;
                points.push(TempoPoint { beat, bpm, curve });
            }
            points.push(TempoPoint {
                beat,
                bpm: segment.bpm,
                curve: match segment.change {
                    Change::Flat | Change::Linear { .. } => 0.0,
                    Change::Exponential { exponent, .. } => exponent / -8.0,
                },
            });
        }
        points
    }

    /// Distinct tempo segment starts in beat order, including beat zero.
    pub fn change_beats(&self) -> impl Iterator<Item = f64> + '_ {
        self.segments.iter().map(|segment| segment.beat)
    }

    /// The first tempo segment start after `beat`.
    pub fn next_change_beat(&self, beat: f64) -> Option<f64> {
        let next = self
            .segments
            .partition_point(|segment| segment.beat <= beat);
        self.segments.get(next).map(|segment| segment.beat)
    }

    pub fn bpm_at(&self, beat: f64) -> f64 {
        let segment = self.segment_at_beat(beat);
        segment.bpm_after((beat - segment.beat).max(0.0))
    }

    /// Tempo arriving at this beat. At lane anchors this is the first
    /// same-beat value, while `bpm_at` reads the last.
    pub fn bpm_before(&self, beat: f64) -> f64 {
        let segment = self.segment_at_beat(beat);
        if segment.beat == beat {
            segment.incoming_bpm
        } else {
            segment.bpm_after((beat - segment.beat).max(0.0))
        }
    }

    /// Whether straight lines between `nodes_between` give every conversion exactly.
    /// Only a lane beyond the table's node budget does not.
    pub fn is_piecewise_linear(&self) -> bool {
        self.table.is_some()
            || self
                .segments
                .iter()
                .all(|segment| segment.change == Change::Flat)
    }

    /// The (beat, seconds) nodes of the clock strictly between two beats.
    pub fn nodes_between(&self, start: f64, end: f64) -> impl Iterator<Item = (f64, f64)> + '_ {
        let table = self.table.iter().flat_map(|table| table.nodes());
        let flat = self.segments.iter().filter(|_| self.table.is_none());
        table
            .map(|node| (node.beat, node.seconds))
            .chain(flat.map(|segment| (segment.beat, segment.seconds)))
            .skip_while(move |&(beat, _)| beat <= start)
            .take_while(move |&(beat, _)| beat < end)
    }

    /// The tempo that plays at this beat: the average of its table interval, which on a curve
    /// differs a little from `bpm_at` (`clockBpm`, TempoMap.h:195).
    pub fn clock_bpm(&self, beat: f64) -> f64 {
        self.table
            .as_ref()
            .and_then(|table| table.interval_bpm(beat))
            .unwrap_or_else(|| self.bpm_at(beat))
    }

    pub fn seconds_at(&self, beat: f64) -> f64 {
        if let Some(table) = &self.table {
            return table.seconds_at(beat);
        }
        if beat <= 0.0 {
            return beat * (60.0 / self.segments[0].bpm);
        }
        let segment = self.segment_at_beat(beat);
        segment.seconds + segment.seconds_after(beat - segment.beat)
    }

    pub fn beat_at_seconds(&self, seconds: f64) -> f64 {
        if let Some(table) = &self.table {
            return table.beat_at(seconds);
        }
        if seconds <= 0.0 {
            return seconds * (self.segments[0].bpm / 60.0);
        }
        let index = self
            .segments
            .partition_point(|segment| segment.seconds <= seconds)
            .saturating_sub(1);
        let segment = self.segments[index];
        segment.beat + segment.beats_after(seconds - segment.seconds)
    }

    /// Fractional sample retained by a renderer after a seek. Beat and second
    /// coordinates stay absolute, frame zero moves with the output grid.
    pub fn set_sample_phase(&mut self, phase: f64) {
        assert!((-0.5..=0.5).contains(&phase));
        self.sample_phase = phase;
    }

    pub fn sample_phase(&self) -> f64 {
        self.sample_phase
    }

    pub fn beat_to_frame(&self, beat: f64, sample_rate: impl Into<f64>) -> u64 {
        self.sample_at(beat, sample_rate).round() as u64
    }

    pub fn frame_to_beat(&self, frame: u64, sample_rate: impl Into<f64>) -> f64 {
        self.beat_at_sample(frame as f64, sample_rate)
    }

    pub fn sample_at(&self, beat: f64, sample_rate: impl Into<f64>) -> f64 {
        self.seconds_at(beat) * sample_rate.into() - self.sample_phase
    }

    /// Convert a song coordinate that may fall between output frames.
    pub fn beat_at_sample(&self, sample: f64, sample_rate: impl Into<f64>) -> f64 {
        let sample_rate = sample_rate.into();
        if sample_rate.is_finite() && sample_rate > 0.0 {
            self.beat_at_seconds((sample + self.sample_phase) / sample_rate)
        } else {
            0.0
        }
    }

    pub(crate) fn frames_to_next_change(
        &self,
        origin: f64,
        elapsed: u64,
        sample_rate: f64,
    ) -> Option<u32> {
        let distance = |point: &Segment| {
            (point.seconds * sample_rate - self.sample_phase - origin).ceil() - elapsed as f64
        };
        let next = self
            .segments
            .partition_point(|point| distance(point) <= 0.0);
        self.segments.get(next).map(|point| distance(point) as u32)
    }

    fn segment_at_beat(&self, beat: f64) -> Segment {
        let index = self
            .segments
            .partition_point(|segment| segment.beat <= beat)
            .saturating_sub(1);
        self.segments[index]
    }
}

fn json_number(value: &Value, default: f64) -> Result<f64, TimeError> {
    if value.is_null() {
        Ok(default)
    } else {
        value.as_f64().ok_or(TimeError::Tempo)
    }
}

/// Estimate a fixed tempo from the last eight tap intervals.
#[derive(Clone, Debug, Default)]
pub struct TapTempo {
    taps: [f64; 9],
    count: usize,
}

impl TapTempo {
    pub fn count(&self) -> usize {
        self.count
    }

    pub fn reset(&mut self) {
        self.count = 0;
    }

    pub fn tap(&mut self, now_ms: f64) -> Option<f64> {
        if !now_ms.is_finite() {
            return self.estimate();
        }
        if let Some(last) = self.count.checked_sub(1) {
            let gap = now_ms - self.taps[last];
            if !(0.0..=60_000.0 / MIN_LANE_BPM).contains(&gap) {
                self.reset();
            } else if gap < 50.0 {
                return self.estimate();
            } else if last >= 2 && (gap - self.mean_gap()).abs() > self.mean_gap() * 0.25 {
                self.taps[0] = self.taps[last];
                self.count = 1;
            }
        }
        if self.count == self.taps.len() {
            self.taps.copy_within(1.., 0);
            self.count -= 1;
        }
        self.taps[self.count] = now_ms;
        self.count += 1;
        self.estimate()
    }

    fn mean_gap(&self) -> f64 {
        (self.taps[self.count - 1] - self.taps[0]) / (self.count - 1) as f64
    }

    fn estimate(&self) -> Option<f64> {
        (self.count >= 2).then(|| {
            (60_000.0 / self.mean_gap())
                .round_ties_even()
                .clamp(MIN_LANE_BPM, MAX_LANE_BPM)
        })
    }
}
