// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// The adaptive interpolation table of TempoMap.h at Nota ea4778c2.

use super::{Change, Segment};

const MAX_NODES: usize = 262_144;

/// Nota's song clock. It is compiled with the map, away from the audio thread, and the
/// inverse conversion needs no root solving there.
#[derive(Debug)]
pub(super) struct Table {
    nodes: Vec<Node>,
    initial_bpm: f64,
    final_bpm: f64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Node {
    pub(super) beat: f64,
    pub(super) seconds: f64,
}

impl Table {
    /// Compile the segments and move their start times onto the table. A lane of one constant
    /// tempo has no table, and neither has one that needs more nodes than the budget.
    pub(super) fn compile(segments: &mut [Segment]) -> Option<Self> {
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
        let mut starts = Vec::with_capacity(segments.len());
        starts.push(0.0);
        for pair in segments.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let k = match a.change {
                Change::Exponential { exponent, .. } => exponent,
                Change::Flat | Change::Linear { .. } => 0.0,
            };
            let scale = k.exp_m1();
            let seconds_per_beat = |beat: f64| {
                let t = ((beat - a.beat) / a.width).clamp(0.0, 1.0);
                let shape = if k == 0.0 {
                    t
                } else {
                    (k * t).exp_m1() / scale
                };
                60.0 / (a.bpm + (b.incoming_bpm - a.bpm) * shape)
            };
            let mid = seconds_per_beat((a.beat + b.beat) * 0.5);
            subdivide(
                &mut nodes,
                &seconds_per_beat,
                a.beat,
                b.beat,
                [60.0 / a.bpm, mid, 60.0 / b.incoming_bpm],
                0,
            )?;
            starts.push(nodes.last()?.seconds);
        }
        for (segment, seconds) in segments.iter_mut().zip(starts) {
            segment.seconds = seconds;
        }
        Some(Self {
            nodes,
            initial_bpm: first,
            final_bpm: segments.last()?.bpm,
        })
    }

    pub(super) fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// `None` outside the curve, where the first or the last tempo holds.
    pub(super) fn interval_bpm(&self, beat: f64) -> Option<f64> {
        let next = self.nodes.partition_point(|node| node.beat <= beat);
        let a = self.nodes.get(next.checked_sub(1)?)?;
        let b = self.nodes.get(next)?;
        Some(60.0 * (b.beat - a.beat) / (b.seconds - a.seconds))
    }

    pub(super) fn seconds_at(&self, beat: f64) -> f64 {
        if beat <= 0.0 || !beat.is_finite() {
            return beat * 60.0 / self.initial_bpm;
        }
        let next = self.nodes.partition_point(|node| node.beat <= beat);
        let a = self.nodes[next - 1];
        match self.nodes.get(next) {
            Some(b) => a.seconds + (b.seconds - a.seconds) * ((beat - a.beat) / (b.beat - a.beat)),
            None => a.seconds + (beat - a.beat) * 60.0 / self.final_bpm,
        }
    }

    pub(super) fn beat_at(&self, seconds: f64) -> f64 {
        if seconds <= 0.0 || !seconds.is_finite() {
            return seconds * self.initial_bpm / 60.0;
        }
        let next = self.nodes.partition_point(|node| node.seconds <= seconds);
        let a = self.nodes[next - 1];
        match self.nodes.get(next) {
            Some(b) => {
                a.beat + (b.beat - a.beat) * ((seconds - a.seconds) / (b.seconds - a.seconds))
            }
            None => a.beat + (seconds - a.seconds) * self.final_bpm / 60.0,
        }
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
