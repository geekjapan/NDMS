// SPDX-License-Identifier: AGPL-3.0-only
// Click envelope, sample clock and mix placement adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::TAU;

use ndms_mixer::AuxInput;
use ndms_transport::{ClickAccent, MeterMap, TempoMap};

use crate::{Frame, MIX_FRAMES, instrument::ClockPoint};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ClickDestination {
    #[default]
    Main,
    Cue,
    Both,
}

pub(crate) struct Metronome {
    meter: MeterMap,
    destination: ClickDestination,
    gain: f32,
    rate: u32,
    length: u32,
    last: Option<(u32, u64)>,
    phase: f64,
    phase_step: f64,
    remaining: u32,
    pcm: [Frame; MIX_FRAMES],
}

impl Metronome {
    pub(crate) fn new(meter: MeterMap, rate: u32) -> Self {
        Self {
            meter,
            destination: ClickDestination::Main,
            gain: 1.0,
            rate,
            length: (0.03 * f64::from(rate)) as u32,
            last: None,
            phase: 0.0,
            phase_step: 0.0,
            remaining: 0,
            pcm: [[0.0; 2]; MIX_FRAMES],
        }
    }

    pub(crate) fn set_output(&mut self, destination: ClickDestination, gain: f32) {
        self.destination = destination;
        self.gain = gain.clamp(0.0, 2.0);
    }

    pub(crate) fn seek(&mut self, beat: f64) {
        self.remaining = 0;
        self.reset_pulse(beat);
    }

    pub(crate) fn reset_pulse(&mut self, beat: f64) {
        let (bar, local, _) = self.pulse(beat);
        self.last = (local - local.floor() >= 1e-8).then_some((bar, local as u64));
    }

    fn pulse(&self, beat: f64) -> (u32, f64, ClickAccent) {
        let region = self.meter.at_beat(beat);
        let marker = region.marker;
        let local = (beat - region.start_beat).max(0.0) * f64::from(marker.pulses_per_bar())
            / marker.beats_per_bar();
        (
            marker.bar,
            local,
            marker.click_accent((local + 1e-10) as u64),
        )
    }

    pub(crate) fn render(
        &mut self,
        frame: u64,
        len: usize,
        tempo: &TempoMap,
        clocks: &[ClockPoint],
    ) -> AuxInput<'_> {
        let mut clock = 0;
        for offset in 0..len {
            let beat = if clocks.is_empty() || tempo.has_tempo_lane() {
                tempo.frame_to_beat(frame.saturating_add(offset as u64), self.rate)
            } else {
                while clocks
                    .get(clock + 1)
                    .is_some_and(|next| next.offset <= offset)
                {
                    clock += 1;
                }
                let point = &clocks[clock];
                point.beat
                    + (offset - point.offset) as f64 * point.bpm / (60.0 * f64::from(self.rate))
            };
            let (bar, local, accent) = self.pulse(beat);
            let key = (bar, (local + 1e-10) as u64);
            if self.last != Some(key) {
                self.last = Some(key);
                self.phase = 0.0;
                self.remaining = match accent {
                    ClickAccent::Muted => 0,
                    ClickAccent::Normal => {
                        self.phase_step = TAU * 1_000.0 / f64::from(self.rate);
                        self.length
                    }
                    ClickAccent::Strong => {
                        self.phase_step = TAU * 1_500.0 / f64::from(self.rate);
                        self.length
                    }
                };
            }
            let sample = if self.remaining == 0 {
                0.0
            } else {
                let decay = self.remaining as f32 / self.length as f32;
                let sample = self.phase.sin() as f32 * decay * 0.5 * self.gain;
                self.phase += self.phase_step;
                if self.phase >= TAU {
                    self.phase -= TAU;
                }
                self.remaining -= 1;
                sample
            };
            self.pcm[offset] = [sample; 2];
        }

        let pcm = &self.pcm[..len];
        AuxInput {
            main: (self.destination != ClickDestination::Cue).then_some(pcm),
            cue: (self.destination != ClickDestination::Main).then_some(pcm),
        }
    }
}
