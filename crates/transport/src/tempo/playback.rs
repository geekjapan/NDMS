// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Playback interpolation follows TempoMap.h at Nota ea4778c2.

use std::sync::Arc;

use super::{Change, Segment, TempoMap};

const MAX_NODES: usize = 262_144;

#[derive(Debug)]
pub(super) struct Table {
    nodes: Vec<Node>,
    initial_bpm: f64,
    final_bpm: f64,
}

#[derive(Clone, Copy, Debug)]
struct Node {
    beat: f64,
    seconds: f64,
}

impl TempoMap {
    /// Prepare Nota's playback clock off the audio thread. Fixed tempo and maps
    /// exceeding the node budget keep the analytical conversions in both directions.
    pub fn prepare_playback(&mut self) {
        if self.playback.is_none() {
            self.playback = Table::compile(&self.segments).map(Arc::new);
        }
    }

    /// Whether playback has a separate interpolation table.
    pub fn has_playback_table(&self) -> bool {
        self.playback.is_some()
    }

    /// Read a fractional song sample on the prepared clock, including seek phase.
    pub fn playback_beat_at_sample(&self, sample: f64, rate: f64) -> f64 {
        let Some(table) = &self.playback else {
            return self.beat_at_sample(sample, rate);
        };
        if !rate.is_finite() || rate <= 0.0 {
            return 0.0;
        }
        let seconds = (sample + self.sample_phase) / rate;
        if seconds <= 0.0 || !seconds.is_finite() {
            return seconds * table.initial_bpm / 60.0;
        }
        let next = table.nodes.partition_point(|node| node.seconds <= seconds);
        let a = table.nodes[next - 1];
        match table.nodes.get(next) {
            Some(b) => {
                a.beat + (b.beat - a.beat) * ((seconds - a.seconds) / (b.seconds - a.seconds))
            }
            None => a.beat + (seconds - a.seconds) * table.final_bpm / 60.0,
        }
    }

    /// The song frame nearest to `beat` on the playback clock.
    pub fn playback_frame_at(&self, beat: f64, rate: f64) -> u64 {
        self.playback_sample_at(beat, rate).round() as u64
    }

    /// Locate an automation breakpoint on the same clock as playback_beat_at_sample.
    pub fn playback_sample_at(&self, beat: f64, rate: f64) -> f64 {
        let Some(table) = &self.playback else {
            return self.sample_at(beat, rate);
        };
        let seconds = if beat <= 0.0 || !beat.is_finite() {
            beat * 60.0 / table.initial_bpm
        } else {
            let next = table.nodes.partition_point(|node| node.beat <= beat);
            let a = table.nodes[next - 1];
            match table.nodes.get(next) {
                Some(b) => {
                    a.seconds + (b.seconds - a.seconds) * ((beat - a.beat) / (b.beat - a.beat))
                }
                None => a.seconds + (beat - a.beat) * 60.0 / table.final_bpm,
            }
        };
        seconds * rate - self.sample_phase
    }
}

impl Table {
    fn compile(segments: &[Segment]) -> Option<Self> {
        let first = segments[0].bpm;
        if segments[1..]
            .iter()
            .all(|s| s.bpm == first && s.incoming_bpm == first)
        {
            return None;
        }
        let mut nodes = vec![Node {
            beat: 0.0,
            seconds: 0.0,
        }];
        for pair in segments.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            // AutomationPoint stores BPM and curvature as floats in Nota.
            let start = f64::from(a.bpm as f32);
            let end = f64::from(b.incoming_bpm as f32);
            let k = match a.change {
                Change::Exponential { exponent, .. } => f64::from(exponent as f32),
                Change::Flat | Change::Linear { .. } => 0.0,
            };
            let scale = k.exp_m1();
            let seconds_per_beat = |beat: f64| {
                let t = ((beat - a.beat) / a.width).clamp(0.0, 1.0);
                let shape = if k.abs() < 1e-6 {
                    t
                } else {
                    (k * t).exp_m1() / scale
                };
                60.0 / (start + (end - start) * shape)
            };
            let mid = seconds_per_beat((a.beat + b.beat) * 0.5);
            subdivide(
                &mut nodes,
                &seconds_per_beat,
                a.beat,
                b.beat,
                [60.0 / start, mid, 60.0 / end],
                0,
            )?;
        }
        Some(Self {
            nodes,
            initial_bpm: f64::from(first as f32),
            final_bpm: f64::from(segments.last()?.bpm as f32),
        })
    }
}

fn subdivide(
    nodes: &mut Vec<Node>,
    seconds_per_beat: &impl Fn(f64) -> f64,
    from: f64,
    to: f64,
    [low, mid, high]: [f64; 3],
    depth: u8,
) -> Option<()> {
    let center = (from + to) * 0.5;
    let q1 = seconds_per_beat((from + center) * 0.5);
    let q3 = seconds_per_beat((center + to) * 0.5);
    let left = (center - from) * (low + 4.0 * q1 + mid) / 6.0;
    let right = (to - center) * (mid + 4.0 * q3 + high) / 6.0;
    let whole = (to - from) * (low + 4.0 * mid + high) / 6.0;
    if depth < 24 && ((left + right - whole).abs() > 1e-10 || (left - right).abs() > 1e-6) {
        subdivide(
            nodes,
            seconds_per_beat,
            from,
            center,
            [low, q1, mid],
            depth + 1,
        )?;
        return subdivide(
            nodes,
            seconds_per_beat,
            center,
            to,
            [mid, q3, high],
            depth + 1,
        );
    }
    let last = nodes.last()?;
    let seconds = last.seconds + left + right;
    if nodes.len() == MAX_NODES || to <= last.beat || seconds <= last.seconds {
        return None;
    }
    nodes.try_reserve(1).ok()?;
    nodes.push(Node { beat: to, seconds });
    Some(())
}
