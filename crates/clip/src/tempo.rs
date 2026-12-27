// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// Adaptive sample-clock geometry in TempoMap.h at Nota ea4778c2.

use std::sync::Arc;

use ndms_transport::TempoMap;

use crate::{ClipError, invalid};

#[derive(Clone, Debug, PartialEq)]
pub struct ClipTempo {
    clock: Clock,
}

#[derive(Clone, Debug, PartialEq)]
enum Clock {
    Flat(f64),
    Mapped(Arc<MappedTempo>),
}

#[derive(Debug, PartialEq)]
struct MappedTempo {
    nodes: Vec<Node>,
    initial_bpm: f64,
    final_bpm: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Node {
    beat: f64,
    seconds: f64,
}

#[derive(Clone, Copy)]
struct Interval {
    from: f64,
    to: f64,
    low: f64,
    mid: f64,
    high: f64,
}

const MAX_NODES: usize = 262_144;

impl ClipTempo {
    /// Compile the reference clip timing once and share it among clips.
    pub fn prepare(tempo: &TempoMap) -> Result<Self, ClipError> {
        let initial_bpm = tempo.bpm_at(0.0);
        if !tempo.has_tempo_lane() {
            return Ok(Self {
                clock: Clock::Flat(initial_bpm),
            });
        }
        let mut nodes = vec![Node {
            beat: 0.0,
            seconds: 0.0,
        }];
        let mut from = 0.0;
        for to in tempo.change_beats().skip(1) {
            let inverse_bpm = |beat| 60.0 / tempo.bpm_at(beat);
            let interval = Interval {
                from,
                to,
                low: inverse_bpm(from),
                mid: inverse_bpm((from + to) * 0.5),
                high: 60.0 / tempo.bpm_before(to),
            };
            compile(&mut nodes, interval, &inverse_bpm, 0)?;
            from = to;
        }
        Ok(Self {
            clock: Clock::Mapped(Arc::new(MappedTempo {
                nodes,
                initial_bpm,
                final_bpm: tempo.bpm_at(from),
            })),
        })
    }

    /// Timeline seconds at an arrangement beat on the playback clock.
    pub fn seconds_at(&self, beat: f64) -> f64 {
        match &self.clock {
            Clock::Flat(bpm) => beat * (60.0 / bpm),
            Clock::Mapped(map) => map.seconds_at(beat),
        }
    }

    /// Intermediate (beat, seconds) anchors for a neutral warp on this clock.
    pub fn warp_anchors(&self, start: f64, end: f64) -> impl Iterator<Item = (f64, f64)> + '_ {
        let nodes: &[Node] = match &self.clock {
            Clock::Flat(_) => &[],
            Clock::Mapped(map) => &map.nodes,
        };
        let from = nodes.partition_point(|node| node.beat <= start);
        nodes[from..]
            .iter()
            .take_while(move |node| node.beat < end)
            .map(|node| (node.beat, node.seconds))
    }

    pub(crate) fn beat_at(&self, seconds: f64) -> f64 {
        match &self.clock {
            Clock::Flat(bpm) => seconds * (bpm / 60.0),
            Clock::Mapped(map) => map.beat_at(seconds),
        }
    }

    pub(crate) fn flat_bpm(&self) -> Option<f64> {
        match self.clock {
            Clock::Flat(bpm) => Some(bpm),
            Clock::Mapped(_) => None,
        }
    }
}

impl MappedTempo {
    fn seconds_at(&self, beat: f64) -> f64 {
        if beat <= 0.0 {
            return beat * 60.0 / self.initial_bpm;
        }
        let next = self.nodes.partition_point(|node| node.beat <= beat);
        let a = self.nodes[next - 1];
        let Some(b) = self.nodes.get(next) else {
            return a.seconds + (beat - a.beat) * 60.0 / self.final_bpm;
        };
        a.seconds + (b.seconds - a.seconds) * ((beat - a.beat) / (b.beat - a.beat))
    }

    fn beat_at(&self, seconds: f64) -> f64 {
        if seconds <= 0.0 {
            return seconds * self.initial_bpm / 60.0;
        }
        let next = self.nodes.partition_point(|node| node.seconds <= seconds);
        let a = self.nodes[next - 1];
        let Some(b) = self.nodes.get(next) else {
            return a.beat + (seconds - a.seconds) * self.final_bpm / 60.0;
        };
        a.beat + (b.beat - a.beat) * ((seconds - a.seconds) / (b.seconds - a.seconds))
    }
}

fn compile(
    nodes: &mut Vec<Node>,
    interval: Interval,
    inverse_bpm: &impl Fn(f64) -> f64,
    depth: u8,
) -> Result<(), ClipError> {
    let Interval {
        from,
        to,
        low,
        mid,
        high,
    } = interval;
    let m = (from + to) * 0.5;
    let m1 = inverse_bpm((from + m) * 0.5);
    let m3 = inverse_bpm((m + to) * 0.5);
    let left = (m - from) * (low + 4.0 * m1 + mid) / 6.0;
    let right = (to - m) * (mid + 4.0 * m3 + high) / 6.0;
    let whole = (to - from) * (low + 4.0 * mid + high) / 6.0;

    if depth < 24 && ((left + right - whole).abs() > 1e-10 || (left - right).abs() > 1e-6) {
        compile(
            nodes,
            Interval {
                from,
                to: m,
                low,
                mid: m1,
                high: mid,
            },
            inverse_bpm,
            depth + 1,
        )?;
        compile(
            nodes,
            Interval {
                from: m,
                to,
                low: mid,
                mid: m3,
                high,
            },
            inverse_bpm,
            depth + 1,
        )?;
    } else {
        if nodes.len() == MAX_NODES {
            return Err(invalid(
                "clip tempo map exceeds the playback clock resolution limit",
            ));
        }
        nodes.push(Node {
            beat: to,
            seconds: nodes.last().unwrap().seconds + left + right,
        });
    }
    Ok(())
}
