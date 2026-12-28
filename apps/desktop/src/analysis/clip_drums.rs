// SPDX-License-Identifier: AGPL-3.0-only
// Drum and slice conversion adapted from Nota AudioOnsets.cs and MainWindow.Convert.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ops::Range;

use ndms_analysis::{AnalysisError, Cancellation, Job, Progress, Stage};
use ndms_racks::{Chain, Child, EmbeddedSample, RackKind, RackState};
use ndms_session::{AudioAnalysisEdit, AudioClipAnalysis, SessionNote};
use ndms_transport::TempoMap;

use super::clip_midi::MidiInput;

const DRUM_PADS: [(u8, &str); 3] = [(36, "Kick"), (38, "Snare"), (42, "Hat")];

#[derive(Clone, Copy)]
pub(crate) enum DrumMidiMode {
    Drums,
    Slice,
}

pub(super) fn convert_drums_or_slices(
    source: AudioClipAnalysis,
    tempo: TempoMap,
    mode: DrumMidiMode,
    job: &mut Job<'_>,
) -> Result<AudioAnalysisEdit, AnalysisError> {
    (job.progress)(Progress {
        stage: Stage::PrepareAudio,
        completed: 0,
        total: 0,
    });
    let input = MidiInput::read(&source, tempo, job)?;
    let rate = input.audio.sample_rate as usize;
    let mut mono = Vec::new();
    mono.try_reserve_exact(input.audio.frames.len())
        .map_err(|_| AnalysisError::TooLarge)?;
    for block in input.audio.frames.chunks(8192) {
        job.cancellation.check()?;
        mono.extend(block.iter().map(|[left, right]| left * 0.5 + right * 0.5));
    }
    let onsets = detect(&mono, rate, job.cancellation)?;

    (job.progress)(Progress {
        stage: Stage::Decode,
        completed: 0,
        total: 0,
    });
    let clip = DrumInput {
        input: &input,
        mono: &mono,
        rate,
    };
    let (chains, notes) = match mode {
        DrumMidiMode::Drums => clip.drums(onsets, job.cancellation)?,
        DrumMidiMode::Slice => clip.slices(onsets, job.cancellation)?,
    };
    if notes.is_empty() {
        return Err(AnalysisError::Audio(match mode {
            DrumMidiMode::Drums => "no drum hits found in the audio clip",
            DrumMidiMode::Slice => "the clip has no playable slices",
        }));
    }
    let mut rack = RackState::empty(RackKind::Drum);
    rack.chains = chains;
    let edit = source
        .prepare_drum_midi(input.beats, notes, rack)
        .map_err(|_| AnalysisError::Audio("could not prepare the new Drum Rack track"))?;
    job.cancellation.check()?;
    Ok(edit)
}

struct DrumInput<'a> {
    input: &'a MidiInput,
    mono: &'a [f32],
    rate: usize,
}

impl DrumInput<'_> {
    fn drums(
        &self,
        onsets: Vec<usize>,
        cancel: &Cancellation,
    ) -> Result<(Vec<Chain>, Vec<SessionNote>), AnalysisError> {
        let mut notes = Vec::with_capacity(onsets.len());
        let mut strongest = [None::<(usize, f32)>; DRUM_PADS.len()];
        for onset in onsets {
            cancel.check()?;
            let strength = self.mono[onset..(onset + self.rate * 30 / 1000).min(self.mono.len())]
                .iter()
                .map(|sample| sample.abs())
                .fold(0.0, f32::max)
                .min(1.0);
            if strength == 0.0 {
                continue;
            }
            let class = classify(self.mono, self.rate, onset);
            let (pitch, _) = DRUM_PADS[class];
            let start = self.beat(onset);
            if let Some(note) = self.note(pitch, start, 0.1, 0.3 + 0.7 * f64::from(strength)) {
                notes.push(note);
                if strongest[class].is_none_or(|(_, peak)| strength > peak) {
                    strongest[class] = Some((onset, strength));
                }
            }
        }
        let chains = DRUM_PADS
            .into_iter()
            .zip(strongest)
            .filter_map(|((pitch, name), hit)| {
                let (start, _) = hit?;
                let end = (start + self.rate / 5).min(self.mono.len());
                Some(self.pad(pitch, name.into(), start..end))
            })
            .collect();
        Ok((chains, notes))
    }

    fn slices(
        &self,
        mut cuts: Vec<usize>,
        cancel: &Cancellation,
    ) -> Result<(Vec<Chain>, Vec<SessionNote>), AnalysisError> {
        let frames = self.mono.len();
        if cuts.first().is_none_or(|&first| first > self.rate / 100) {
            cuts.insert(0, 0);
        }
        if cuts.len() < 2 {
            cuts = (0..16).map(|part| frames * part / 16).collect();
        }
        cuts.push(frames);
        let mut notes = Vec::new();
        let mut chains = Vec::new();
        for range in cuts.windows(2) {
            cancel.check()?;
            let [start, end] = [range[0], range[1]];
            if end - start < self.rate / 200 {
                continue;
            }
            let beat = self.beat(start);
            let length = (self.beat(end) - beat).max(0.05);
            let pitch = 36 + chains.len() as u8;
            if let Some(note) = self.note(pitch, beat, length, 0.9) {
                chains.push(self.pad(pitch, format!("Slice {}", chains.len() + 1), start..end));
                notes.push(note);
                if chains.len() == 64 {
                    break;
                }
            }
        }
        Ok((chains, notes))
    }

    fn beat(&self, frame: usize) -> f64 {
        self.input
            .beat_at(frame as f64 / self.rate as f64)
            .clamp(0.0, self.input.beats)
    }

    fn note(&self, pitch: u8, start: f64, length: f64, velocity: f64) -> Option<SessionNote> {
        let length = length.min(self.input.beats - start);
        (length > 0.0).then_some(SessionNote {
            pitch,
            start,
            length,
            velocity,
            articulation: 0,
        })
    }

    fn pad(&self, pitch: u8, name: String, range: Range<usize>) -> Chain {
        Chain {
            trigger: i32::from(pitch),
            name,
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            sampler: Some(EmbeddedSample {
                root: i32::from(pitch),
                loop_enabled: false,
                channels: 1,
                frames: range.len() as i64,
                sample_rate: self.rate as f64,
                samples: self.mono[range].to_vec(),
            }),
            ..Chain::default()
        }
    }
}

fn detect(mono: &[f32], rate: usize, cancel: &Cancellation) -> Result<Vec<usize>, AnalysisError> {
    let hop = rate / 200;
    let window = rate / 50;
    let frames = mono.len().saturating_sub(window) / hop;
    if frames <= 2 {
        return Ok(if mono.iter().any(|sample| *sample != 0.0) {
            vec![0]
        } else {
            Vec::new()
        });
    }

    let mut flux = Vec::with_capacity(frames);
    let mut previous = 0.0;
    for i in 0..frames {
        cancel.check()?;
        let energy: f64 = mono[i * hop..i * hop + window]
            .iter()
            .map(|&sample| f64::from(sample).powi(2))
            .sum();
        let envelope = (1e-9 + energy / window as f64).ln();
        flux.push(if i == 0 {
            0.0
        } else {
            (envelope - previous).max(0.0)
        });
        previous = envelope;
    }

    let gap = (rate / 20) / hop;
    let mean_radius = (rate * 120 / 1000) / hop;
    let mut onsets = Vec::new();
    let mut next = 1;
    for i in 1..frames - 1 {
        if i < next || flux[i] < flux[i - 1] || flux[i] <= flux[i + 1] {
            continue;
        }
        let nearby = &flux[i.saturating_sub(mean_radius)..=(i + mean_radius).min(frames - 1)];
        let mean = nearby.iter().sum::<f64>() / nearby.len() as f64;
        if flux[i] > mean + 0.20 {
            onsets.push(i * hop);
            next = i + gap;
        }
    }
    Ok(onsets)
}

fn classify(mono: &[f32], rate: usize, onset: usize) -> usize {
    let end = (onset + (rate / 25).max(64)).min(mono.len());
    let after = &mono[onset..end];
    if after.len() < 8 {
        return 1;
    }
    let coefficient = 1.0 - (-std::f64::consts::TAU * 150.0 / rate as f64).exp();
    let (mut low, mut low_energy, mut total_energy) = (0.0, 0.0, 0.0);
    let (mut crossings, mut positive) = (0, true);
    for &sample in after {
        let sample = f64::from(sample);
        low += coefficient * (sample - low);
        low_energy += low * low;
        total_energy += sample * sample;
        let sign = sample >= 0.0;
        if sign != positive {
            crossings += 1;
        }
        positive = sign;
    }
    let zcr = f64::from(crossings) / after.len() as f64;
    if zcr > 0.18 {
        2
    } else if zcr < 0.06 && total_energy > 1e-12 && low_energy / total_energy > 0.55 {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests;
