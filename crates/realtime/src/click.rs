// SPDX-License-Identifier: AGPL-3.0-only
// Metronome pattern audition adapted from Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicU64, Ordering::*},
};

use ndms_engine::{ClickAccent, ClickDestination, ClickSounds, ClickVoice, Renderer};
use rtrb::{Consumer, Producer, RingBuffer};

use super::Mailbox;

/// The pulses of one bar, auditioned at the tempo under the stopped playhead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClickPreview {
    pub beats_per_bar: f64,
    pub pulses: u32,
    /// Packed two-bit accents, or the default strong downbeat followed by normal clicks.
    pub accents: Option<u64>,
    pub bpm: f64,
}

impl ClickPreview {
    pub(crate) fn valid(self) -> bool {
        self.beats_per_bar.is_finite()
            && self.beats_per_bar > 0.0
            && self.bpm.is_finite()
            && self.bpm > 0.0
            && (self.bpm / self.beats_per_bar).is_finite()
            && self.pulses > 0
            && self.accents.is_none_or(|accents| {
                self.pulses <= 32 && (0..self.pulses).all(|index| (accents >> (2 * index)) & 3 != 3)
            })
    }

    fn accent(self, pulse: u32) -> ClickAccent {
        match self.accents.map(|accents| (accents >> (pulse * 2)) & 3) {
            None if pulse == 0 => ClickAccent::Strong,
            None | Some(1) => ClickAccent::Normal,
            Some(2) => ClickAccent::Strong,
            _ => ClickAccent::Muted,
        }
    }
}

struct Shared {
    request: Mailbox<6>,
    step: AtomicU32,
    output: AtomicU64,
}

pub(super) struct Control {
    shared: Arc<Shared>,
    sounds: Producer<ClickSounds>,
    retired: Consumer<ClickSounds>,
}

pub(super) struct Audio {
    shared: Arc<Shared>,
    sounds: Consumer<ClickSounds>,
    retired: Producer<ClickSounds>,
    pattern: Option<(u64, ClickPreview)>,
    output: Option<(ClickDestination, f32)>,
    phase: f64,
    last: Option<u32>,
    voice: ClickVoice,
}

pub(super) fn connect() -> (Control, Audio) {
    let shared = Arc::new(Shared {
        request: Mailbox::new([0; 6]),
        step: AtomicU32::new(0),
        output: AtomicU64::new(0),
    });
    let (send, sounds) = RingBuffer::new(2);
    let (retired, receive) = RingBuffer::new(2);
    (
        Control {
            shared: shared.clone(),
            sounds: send,
            retired: receive,
        },
        Audio {
            shared,
            sounds,
            retired,
            pattern: None,
            output: None,
            phase: 0.0,
            last: None,
            voice: ClickVoice::default(),
        },
    )
}

impl Control {
    pub(super) fn set_output(&self, destination: ClickDestination, gain: f32) {
        if !gain.is_finite() {
            return;
        }
        let gain = gain.clamp(0.0, 2.0);
        let destination = match destination {
            ClickDestination::Main => 1,
            ClickDestination::Cue => 2,
            ClickDestination::Both => 3,
        };
        self.shared
            .output
            .store((u64::from(gain.to_bits()) << 2) | destination, Relaxed);
    }

    pub(super) fn preview(&self, generation: u64, pattern: Option<ClickPreview>) {
        let words = pattern.map_or([0; 6], |pattern| {
            [
                generation,
                pattern.beats_per_bar.to_bits(),
                u64::from(pattern.pulses),
                pattern.bpm.to_bits(),
                pattern.accents.unwrap_or_default(),
                u64::from(pattern.accents.is_some()),
            ]
        });
        self.shared.request.write(words);
    }

    pub(super) fn requested(&self) -> bool {
        self.shared
            .request
            .read()
            .is_some_and(|words| words[2] != 0)
    }

    pub(super) fn step(&self) -> Option<u32> {
        self.shared.step.load(Acquire).checked_sub(1)
    }

    pub(super) fn set_sounds(&mut self, samples: ClickSounds) -> bool {
        while self.retired.pop().is_ok() {}
        self.sounds.push(samples).is_ok()
    }
}

impl Audio {
    pub(super) fn apply_output(&mut self, renderer: &mut Renderer) {
        let output = self.shared.output.load(Relaxed);
        let destination = match output & 3 {
            1 => ClickDestination::Main,
            2 => ClickDestination::Cue,
            3 => ClickDestination::Both,
            _ => return,
        };
        let gain = f32::from_bits((output >> 2) as u32);
        self.output = Some((destination, gain));
        renderer.set_click_output(destination, gain);
    }

    pub(super) fn output(&self, renderer: &Renderer) -> (ClickDestination, f32) {
        self.output.unwrap_or_else(|| renderer.click_output())
    }

    pub(super) fn active(&self) -> bool {
        self.pattern.is_some()
    }

    pub(super) fn sync(&mut self, generation: u64, stopped: bool) {
        let pattern = if stopped {
            match self.shared.request.read() {
                Some([requested, beats, pulses, bpm, accents, custom])
                    if requested == generation && pulses != 0 =>
                {
                    Some((
                        generation,
                        ClickPreview {
                            beats_per_bar: f64::from_bits(beats),
                            pulses: pulses as u32,
                            accents: (custom != 0).then_some(accents),
                            bpm: f64::from_bits(bpm),
                        },
                    ))
                }
                None if self.pattern.is_some_and(|(active, _)| active == generation) => return,
                _ => None,
            }
        } else {
            None
        };
        // An edit of a running preview keeps the place in the bar, and the next click has the new
        // pattern (Nota RenderSessionAndMonitor.cpp 590-606).
        let continues = (self.pattern.zip(pattern)).is_some_and(|(old, new)| old.0 == new.0);
        self.pattern = pattern;
        if !continues {
            self.phase = 0.0;
            self.last = None;
            self.voice = ClickVoice::default();
            self.shared.step.store(0, Release);
        }
    }

    pub(super) fn apply_sounds(&mut self, renderer: &mut Renderer) {
        while let Ok(slot) = self.retired.write_chunk_uninit(1) {
            let Ok(mut samples) = self.sounds.pop() else {
                break;
            };
            renderer.swap_click_sounds(&mut samples);
            slot.fill_from_iter([samples]);
        }
    }

    pub(super) fn render(
        &mut self,
        renderer: &Renderer,
        main: &mut [[f32; 2]],
        mut cue: Option<&mut [[f32; 2]]>,
    ) {
        let Some((_, pattern)) = self.pattern else {
            return;
        };
        let rate = renderer.sample_rate();
        let (destination, gain) = self.output(renderer);
        let cue_gain = renderer.cue_gain();
        let sounds = renderer.click_sounds();
        let phase_step = pattern.bpm / (60.0 * rate * pattern.beats_per_bar);
        for (index, frame) in main.iter_mut().enumerate() {
            let step =
                ((self.phase * f64::from(pattern.pulses) + 1e-9) as u32).min(pattern.pulses - 1);
            if self.last != Some(step) {
                self.voice.trigger(pattern.accent(step), rate, sounds);
                self.last = Some(step);
                self.shared.step.store(step + 1, Release);
            }
            let [left, right] = self.voice.frame(rate, gain, sounds);
            if destination != ClickDestination::Cue {
                frame[0] += left;
                frame[1] += right;
            }
            if destination != ClickDestination::Main
                && let Some(cue) = &mut cue
            {
                cue[index][0] += left * cue_gain;
                cue[index][1] += right * cue_gain;
            }
            self.phase += phase_step;
            if self.phase >= 1.0 - 1e-10 {
                self.phase = (self.phase - 1.0).max(0.0).fract();
                self.last = None;
            }
        }
    }
}
