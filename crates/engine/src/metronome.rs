// SPDX-License-Identifier: AGPL-3.0-only
// Click envelope, sample clock and mix placement adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{f64::consts::TAU, sync::Arc};

use ndms_media::Audio;

use ndms_midi::SessionMeter;
use ndms_mixer::AuxInput;
use ndms_transport::{ClickAccent, MeterMap, MeterMarker, TempoMap};

use crate::{Frame, MIX_FRAMES, instrument::ClockPoint};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub enum ClickDestination {
    #[default]
    Main,
    Cue,
    Both,
}

pub type ClickSounds = [Option<Arc<Audio>>; 2];

#[derive(Clone, Default)]
pub struct ClickVoice {
    remaining: u32,
    length: u32,
    phase: f64,
    phase_step: f64,
    sample: Option<(usize, f64)>,
}

impl ClickVoice {
    pub fn trigger(&mut self, accent: ClickAccent, rate: impl Into<f64>, sounds: &ClickSounds) {
        let rate = rate.into();
        *self = Self::default();
        let index = match accent {
            ClickAccent::Muted => return,
            ClickAccent::Normal => 0,
            ClickAccent::Strong => 1,
        };
        if sounds[index].is_some() {
            self.sample = Some((index, 0.0));
        } else {
            let frequency = [1000.0, 1500.0][index];
            self.phase_step = TAU * frequency / rate;
            self.length = click_length(rate);
            self.remaining = self.length;
        }
    }

    pub fn frame(&mut self, rate: impl Into<f64>, gain: f32, sounds: &ClickSounds) -> Frame {
        let rate = rate.into();
        if let Some((index, position)) = &mut self.sample {
            let Some(sound) = &sounds[*index] else {
                return [0.0; 2];
            };
            let index = *position as usize;
            let Some(&now) = sound.frames.get(index) else {
                return [0.0; 2];
            };
            let next = sound.frames.get(index + 1).copied().unwrap_or_default();
            let fraction = (*position - index as f64) as f32;
            *position += f64::from(sound.sample_rate) / rate;
            return std::array::from_fn(|channel| {
                (now[channel] + (next[channel] - now[channel]) * fraction) * gain
            });
        }
        if self.remaining == 0 {
            return [0.0; 2];
        }
        let decay = self.remaining as f32 / self.length as f32;
        let sample = self.phase.sin() as f32 * decay * 0.5 * gain;
        self.phase += self.phase_step;
        if self.phase >= TAU {
            self.phase -= TAU;
        }
        self.remaining -= 1;
        [sample; 2]
    }
}

/// The click of a host that switches it on at runtime. The host lends it to a renderer for each
/// block, so its pulse and its sounding voice outlive the graphs that the host replaces.
pub struct HostClick {
    metronome: Option<Box<Metronome>>,
    sounds: ClickSounds,
    /// Click frames for a stopped transport, which has no song position to count from.
    stopped: StoppedClick,
}

impl HostClick {
    pub fn new(meter: MeterMap, rate: f64) -> Self {
        Self {
            metronome: Some(Box::new(Metronome::new(meter, rate))),
            sounds: Default::default(),
            stopped: StoppedClick::default(),
        }
    }

    fn metronome(&mut self) -> &mut Metronome {
        self.metronome
            .as_mut()
            .expect("the renderer returned the click")
    }

    /// Follow an edited meter map or a new rate. A sounding click rings on.
    pub fn set_clock(&mut self, meter: MeterMap, rate: f64) {
        let metronome = self.metronome();
        metronome.meter = meter;
        metronome.rate = rate;
    }

    pub fn set_output(&mut self, destination: ClickDestination, gain: f32) {
        self.metronome().set_output(destination, gain);
    }

    /// Replace one sound. A click that plays the old sound stops.
    pub fn set_sound(&mut self, strong: bool, sound: Option<Arc<Audio>>) {
        let index = usize::from(strong);
        self.sounds[index] = sound;
        let voice = &mut self.metronome().voice;
        if voice.sample.is_some_and(|(playing, _)| playing == index) {
            *voice = ClickVoice::default();
        }
    }

    /// Playback goes on from `beat`, which clicks when it is on a pulse.
    pub fn reset_pulse(&mut self, beat: f64, session_meter: Option<SessionMeter>) {
        self.metronome().reset_pulse(beat, session_meter);
    }

    pub fn silence(&mut self) {
        self.metronome().voice = ClickVoice::default();
    }

    /// Prepare the click for the next `frames` frames of a stopped transport. `pulse` names the
    /// accent of a frame that starts a click.
    pub fn count(&mut self, frames: usize, mut pulse: impl FnMut() -> Option<ClickAccent>) {
        let metronome = self
            .metronome
            .as_mut()
            .expect("the renderer returned the click");
        self.stopped.clear();
        for _ in 0..frames {
            if let Some(accent) = pulse() {
                metronome
                    .voice
                    .trigger(accent, metronome.rate, &self.sounds);
            }
            let click = metronome
                .voice
                .frame(metronome.rate, metronome.gain, &self.sounds);
            self.stopped.push(metronome.destination, click);
        }
    }

    /// Play the prepared frames without a graph around them.
    pub fn mix_stopped(&mut self, main: &mut [Frame], cue: Option<&mut [Frame]>) {
        let Some(aux) = self.stopped.take(main.len()) else {
            return;
        };
        for (output, click) in [(Some(main), aux.main), (cue, aux.cue)] {
            for (frame, click) in output
                .into_iter()
                .flatten()
                .zip(click.into_iter().flatten())
            {
                for (sample, click) in frame.iter_mut().zip(click) {
                    *sample = (*sample + click).clamp(-1.0, 1.0);
                }
            }
        }
    }

    pub(crate) fn swap(
        &mut self,
        metronome: &mut Option<Box<Metronome>>,
        sounds: &mut ClickSounds,
        stopped: &mut StoppedClick,
    ) {
        std::mem::swap(&mut self.metronome, metronome);
        std::mem::swap(&mut self.sounds, sounds);
        std::mem::swap(&mut self.stopped, stopped);
    }
}

/// The click of the next stopped frames, for Main and for Cue.
#[derive(Default)]
pub(crate) struct StoppedClick {
    buses: [Vec<Frame>; 2],
    taken: usize,
}

impl StoppedClick {
    /// Room for the frames that a device hands over at once.
    pub(crate) fn with_room() -> Self {
        Self {
            buses: std::array::from_fn(|_| Vec::with_capacity(MIX_FRAMES)),
            taken: 0,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.taken == self.buses[0].len()
    }

    fn clear(&mut self) {
        self.buses.iter_mut().for_each(Vec::clear);
        self.taken = 0;
    }

    pub(crate) fn push(&mut self, destination: ClickDestination, click: Frame) {
        let [main, cue] = &mut self.buses;
        main.push(if destination == ClickDestination::Cue {
            [0.0; 2]
        } else {
            click
        });
        cue.push(if destination == ClickDestination::Main {
            [0.0; 2]
        } else {
            click
        });
    }

    /// Replace the frames. The shorter bus stays silent to the end of the longer one.
    pub(crate) fn fill(&mut self, main: &[Frame], cue: &[Frame]) {
        self.clear();
        let frames = main.len().max(cue.len());
        for (bus, click) in self.buses.iter_mut().zip([main, cue]) {
            bus.extend_from_slice(click);
            bus.resize(frames, [0.0; 2]);
        }
    }

    pub(crate) fn take(&mut self, frames: usize) -> Option<AuxInput<'_>> {
        let range = self.taken..self.taken + frames;
        let main = self.buses[0].get(range.clone())?;
        let cue = self.buses[1].get(range.clone())?;
        self.taken = range.end;
        Some(AuxInput {
            main: Some(main),
            cue: Some(cue),
            main_gains: [None; 2],
        })
    }
}

fn aux(pcm: &[Frame], destination: ClickDestination) -> AuxInput<'_> {
    AuxInput {
        main: (destination != ClickDestination::Cue).then_some(pcm),
        cue: (destination != ClickDestination::Main).then_some(pcm),
        main_gains: [None; 2],
    }
}

fn click_length(rate: f64) -> u32 {
    (0.03 * rate) as u32
}

pub(crate) struct Metronome {
    meter: MeterMap,
    destination: ClickDestination,
    gain: f32,
    rate: f64,
    last: Option<(u32, u64)>,
    voice: ClickVoice,
    pcm: [Frame; MIX_FRAMES],
}

impl Metronome {
    pub(crate) fn new(meter: MeterMap, rate: f64) -> Self {
        Self {
            meter,
            destination: ClickDestination::Main,
            gain: 1.0,
            rate,
            last: None,
            voice: ClickVoice::default(),
            pcm: [[0.0; 2]; MIX_FRAMES],
        }
    }

    pub(crate) fn set_output(&mut self, destination: ClickDestination, gain: f32) {
        self.destination = destination;
        self.gain = gain.clamp(0.0, 2.0);
    }

    pub(crate) fn output(&self) -> (ClickDestination, f32) {
        (self.destination, self.gain)
    }

    /// Let the sounding click ring out in the volume of this graph.
    pub(crate) fn continue_from(&mut self, previous: &Self) {
        self.voice = previous.voice.clone();
    }

    /// A flat tempo can put the playhead into another pulse, which then sounds at once
    /// (render/RenderSessionAndMonitor.cpp 576-592).
    pub(crate) fn continue_pulse_from(&mut self, previous: &Self) {
        self.last = previous.last;
    }

    pub(crate) fn seek(&mut self, beat: f64, session_meter: Option<SessionMeter>) {
        self.voice = ClickVoice::default();
        self.reset_pulse(beat, session_meter);
    }

    pub(crate) fn reset_pulse(&mut self, beat: f64, session_meter: Option<SessionMeter>) {
        let (bar, local, _) = self.pulse(beat, session_meter);
        self.last = (local - local.floor() >= 1e-8).then_some((bar, local as u64));
    }

    fn pulse(&self, beat: f64, session_meter: Option<SessionMeter>) -> (u32, f64, ClickAccent) {
        let (marker, start_beat) = match session_meter {
            Some(meter) if !self.meter.has_markers() => (
                MeterMarker::new(0, meter.numerator.into(), meter.denominator.into()),
                0.0,
            ),
            _ => {
                let region = self.meter.at_beat(beat);
                (region.marker, region.start_beat)
            }
        };
        let local = (beat - start_beat).max(0.0) * f64::from(marker.pulses_per_bar())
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
        session_meter: Option<SessionMeter>,
        sounds: &ClickSounds,
    ) -> AuxInput<'_> {
        let mut clock = 0;
        for offset in 0..len {
            while clocks
                .get(clock + 1)
                .is_some_and(|next| next.offset <= offset)
            {
                clock += 1;
            }
            let point = clocks.get(clock);
            let beat = if let Some(point) = point.filter(|_| !tempo.has_tempo_lane()) {
                point.beat + (offset - point.offset) as f64 * point.bpm / (60.0 * self.rate)
            } else {
                tempo.beat_at_sample(frame.saturating_add(offset as u64) as f64, self.rate)
            };
            let meter = point.map_or(session_meter, |point| point.meter);
            let (bar, local, accent) = self.pulse(beat, meter);
            let key = (bar, (local + 1e-10) as u64);
            if self.last != Some(key) {
                self.last = Some(key);
                self.voice.trigger(accent, self.rate, sounds);
            }
            self.pcm[offset] = self.voice.frame(self.rate, self.gain, sounds);
        }

        aux(&self.pcm[..len], self.destination)
    }
}
