// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's RenderSessionAndMonitor.cpp (#563).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::{Connections, FEEDBACK_FRAMES, Frame, MixerError, Strip, reachable, zeroed};
use serde_json::Value;

const RING: usize = 2 * FEEDBACK_FRAMES;

#[derive(Debug)]
enum Input {
    Arrangement,
    Silent,
    Tap(usize),
}

#[derive(Debug)]
pub(crate) struct TrackMonitor {
    inputs: Vec<Input>,
    rings: Vec<Vec<Frame>>,
    cursor: usize,
    lag: usize,
    previous: usize,
    peak: usize,
    window: usize,
    fade: usize,
    elapsed: usize,
}

impl TrackMonitor {
    pub(super) fn prepare(
        doc: &Value,
        strips: &[Strip],
        routes: &mut Connections,
    ) -> Result<Option<Box<Self>>, MixerError> {
        let Some(tracks) = doc["tracks"].as_array() else {
            return Ok(None);
        };
        let source = |track: &Value| {
            (track["monitor"] == true && track["type"].as_i64().unwrap_or(0) == 0)
                .then(|| track["recordInput"].as_u64()?.checked_sub(2))
                .flatten()
        };
        if !tracks.iter().any(|t| source(t).is_some()) {
            return Ok(None);
        }
        let mut inputs = Vec::with_capacity(tracks.len());
        let mut rings = vec![Vec::new(); tracks.len()];
        let mut allocated = 0;
        let mut visited = vec![false; routes.targets.len()];
        let mut pending = Vec::with_capacity(routes.targets.len());
        for (index, track) in tracks.iter().enumerate() {
            let Some(id) = source(track) else {
                inputs.push(Input::Arrangement);
                continue;
            };
            let Ok(id) = usize::try_from(id) else {
                inputs.push(Input::Silent);
                continue;
            };
            if id >= tracks.len()
                || routes.ancestors[index].contains(&id)
                || routes.muted(strips, id)
                || reachable(&routes.targets, index, id, &mut visited, &mut pending)
            {
                inputs.push(Input::Silent);
                continue;
            }
            if rings[id].is_empty() {
                // Nota has 16 route slots, shared by tracks monitoring the same source.
                if allocated == 16 {
                    return Err(MixerError::InvalidSetting(
                        "too many monitor sources".into(),
                    ));
                }
                rings[id] = zeroed(RING)?;
                allocated += 1;
            }
            // Subsequent monitors must also account for feedback through this tap.
            routes.targets[id].push(index);
            inputs.push(Input::Tap(id));
        }
        Ok(Some(Box::new(Self {
            inputs,
            rings,
            cursor: 0,
            lag: 0,
            previous: 0,
            peak: 0,
            window: 0,
            fade: 0,
            elapsed: 0,
        })))
    }

    pub(super) fn continue_from(
        &mut self,
        previous: &mut Self,
        track_before: impl Fn(usize) -> Option<usize>,
    ) {
        for (track, ring) in self.rings.iter_mut().enumerate() {
            if let Some(old) = track_before(track).and_then(|track| previous.rings.get_mut(track))
                && old.len() == ring.len()
            {
                std::mem::swap(ring, old);
            }
        }
        self.cursor = previous.cursor;
        self.lag = previous.lag;
        self.previous = previous.previous;
        self.peak = previous.peak;
        self.window = previous.window;
        self.fade = previous.fade;
        self.elapsed = previous.elapsed;
    }

    /// How many inputs hear another track, and how far each of them is behind it.
    pub(crate) fn taps(&self) -> (usize, usize) {
        let taps = self.inputs.iter();
        let taps = taps.filter(|input| matches!(input, Input::Tap(_))).count();
        (taps, self.lag)
    }

    pub(crate) fn reset(&mut self) {
        for ring in &mut self.rings {
            ring.fill([0.0; 2]);
        }
        self.lag = 0;
        self.peak = 0;
        self.window = 0;
        self.fade = 0;
        self.cursor = 0;
    }

    pub(crate) fn begin(&mut self, frames: usize, rate: f64) {
        let frames = frames.min(FEEDBACK_FRAMES);
        let mut lag = self.lag.max(frames);
        self.peak = self.peak.max(frames);
        self.window += frames;
        if self.window as f64 >= rate {
            lag = self.peak;
            self.window = 0;
            self.peak = 0;
        }
        if lag != self.lag {
            self.previous = self.lag;
            self.lag = lag;
            self.elapsed = 0;
            self.fade = (rate * 0.01) as usize;
            if lag > self.previous {
                self.fade = self.fade.min(self.previous);
            }
        }
    }

    /// Whether read replaces the track's own source.
    pub(crate) fn replaces(&self, track: usize) -> bool {
        !matches!(self.inputs[track], Input::Arrangement)
    }

    pub(crate) fn read(&self, track: usize, block: &mut [Frame]) -> bool {
        let id = match self.inputs[track] {
            Input::Arrangement => return false,
            Input::Silent => return true,
            Input::Tap(id) => id,
        };
        let ring = &self.rings[id];
        for (i, out) in block.iter_mut().enumerate() {
            let position = self.cursor + RING + i;
            *out = ring[(position - self.lag) % RING];
            if self.elapsed + i < self.fade {
                let before = ring[(position - self.previous) % RING];
                let weight = (self.elapsed + i) as f32 / self.fade as f32;
                for (value, old) in out.iter_mut().zip(before) {
                    *value = weight * *value + (1.0 - weight) * old;
                }
            }
        }
        true
    }

    pub(crate) fn write(&mut self, track: usize, block: &[Frame]) {
        let ring = &mut self.rings[track];
        if !ring.is_empty() {
            for (i, frame) in block.iter().enumerate() {
                ring[(self.cursor + i) % RING] = *frame;
            }
        }
    }

    pub(crate) fn advance(&mut self, frames: usize) {
        self.cursor = (self.cursor + frames) % RING;
        self.elapsed = (self.elapsed + frames).min(self.fade);
    }
}
