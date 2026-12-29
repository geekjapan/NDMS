// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Source analysis follows Nota SamplerModel at ea4778c2.

use std::{
    fs::File,
    path::Path,
    sync::{Arc, mpsc},
};

use eframe::egui::Context;
use ndms_media::{Audio, WavReader};
use ndms_project::ProjectDocument;
use ndms_racks::EmbeddedSample;

const MAX_FRAMES: usize = 16_000_000;
const BLOCK: usize = 64;
type Key = (u64, SourceId);

enum SourceId {
    Project(String),
    Embedded(Arc<EmbeddedSample>),
}

#[derive(Clone, Copy)]
pub(in crate::devices_editor) enum Input<'a> {
    Project(&'a ProjectDocument, &'a str),
    Embedded(&'a Arc<EmbeddedSample>),
}

impl SourceId {
    fn matches(&self, input: Input<'_>) -> bool {
        match (self, input) {
            (Self::Project(old), Input::Project(_, next)) => old == next,
            (Self::Embedded(old), Input::Embedded(next)) => {
                Arc::ptr_eq(old, next)
                    || (old.channels == next.channels
                        && old.sample_rate == next.sample_rate
                        && old.samples == next.samples)
            }
            _ => false,
        }
    }
}
type ResultSample = Result<Sample, String>;

#[derive(Default)]
pub(in crate::devices_editor) struct Source {
    current: Option<(Key, ResultSample)>,
    pending: Option<(Key, mpsc::Receiver<ResultSample>)>,
}

impl Source {
    pub(in crate::devices_editor) fn get(
        &mut self,
        ctx: &Context,
        generation: u64,
        input: Input<'_>,
    ) -> Option<Result<&mut Sample, &str>> {
        if let Some((_, receiver)) = &self.pending {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Waveform worker stopped".into()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                let (key, _) = self.pending.take().expect("completed waveform worker");
                self.current = Some((key, result));
            }
        }
        if self
            .current
            .as_ref()
            .is_some_and(|((project, source), _)| *project == generation && source.matches(input))
        {
            if let (Some(((_, SourceId::Embedded(old)), _)), Input::Embedded(next)) =
                (&mut self.current, input)
            {
                *old = Arc::clone(next);
            }
            return self
                .current
                .as_mut()
                .map(|(_, result)| result.as_mut().map_err(|err| err.as_str()));
        }
        self.current = None;
        if self.pending.is_none() {
            let (sender, receiver) = mpsc::channel();
            let ctx = ctx.clone();
            let worker = std::thread::Builder::new().name("sampler-waveform".into());
            let (key, worker) = match input {
                Input::Project(document, reference) => {
                    let document = document.clone();
                    let reference = reference.to_owned();
                    let key = (generation, SourceId::Project(reference.clone()));
                    let worker = worker.spawn(move || {
                        let _ = sender.send(Sample::read(&document, &reference));
                        ctx.request_repaint();
                    });
                    (key, worker)
                }
                Input::Embedded(sample) => {
                    let sample = Arc::clone(sample);
                    let key = (generation, SourceId::Embedded(Arc::clone(&sample)));
                    let worker = worker.spawn(move || {
                        let _ = sender.send(Sample::read_embedded(&sample));
                        ctx.request_repaint();
                    });
                    (key, worker)
                }
            };
            match worker {
                Ok(_) => self.pending = Some((key, receiver)),
                Err(error) => self.current = Some((key, Err(error.to_string()))),
            }
        }
        self.current
            .as_mut()
            .map(|(_, result)| result.as_mut().map_err(|err| err.as_str()))
    }
}

pub(in crate::devices_editor) struct Sample {
    pub(super) audio: Arc<Audio>,
    peaks: Vec<Vec<[f32; 2]>>,
    zeros: Vec<u32>,
    pub(super) pending: Option<super::slicing::Pending>,
    pub(super) window: super::slicing::Window,
    pub(super) trim: Option<[usize; 2]>,
}

impl Sample {
    fn read(document: &ProjectDocument, reference: &str) -> Result<Self, String> {
        let audio = if let Some((audio, _)) = document.resident_sample(Path::new(reference)) {
            Arc::clone(audio)
        } else {
            let path = document
                .resolve_sample(reference)
                .map_err(|error| error.to_string())?;
            let mut reader = File::open(path)
                .map_err(|error| error.into())
                .and_then(|file| WavReader::open_bounded(file, (MAX_FRAMES * 16) as u64))
                .map_err(|error| error.to_string())?;
            if reader.len() > MAX_FRAMES {
                return Err("Sample exceeds the waveform editor's frame limit".into());
            }
            let mut frames = Vec::new();
            frames
                .try_reserve_exact(reader.len())
                .map_err(|error| error.to_string())?;
            frames.resize(reader.len(), [0.0; 2]);
            reader
                .read_frames(0, &mut frames)
                .map_err(|error| error.to_string())?;
            Arc::new(Audio {
                sample_rate: reader.sample_rate(),
                frames,
            })
        };
        Self::new(audio)
    }

    fn read_embedded(sample: &EmbeddedSample) -> Result<Self, String> {
        let rate = sample.sample_rate.round();
        if !(1.0..=f64::from(u32::MAX)).contains(&rate)
            || !matches!(sample.channels, 1 | 2)
            || !(1..=MAX_FRAMES as i64).contains(&sample.frames)
        {
            return Err("Invalid embedded sample format or length".into());
        }
        let frames = sample
            .samples
            .chunks_exact(sample.channels as usize)
            .map(|frame| [frame[0], *frame.last().unwrap()])
            .collect();
        Self::new(Arc::new(Audio {
            sample_rate: rate as u32,
            frames,
        }))
    }

    pub(super) fn new(audio: Arc<Audio>) -> Result<Self, String> {
        let frames = &audio.frames;
        if frames.is_empty() || frames.len() > MAX_FRAMES {
            return Err("Sample has no frames or exceeds the waveform editor's frame limit".into());
        }
        let mut zeros = Vec::new();
        let mut previous = None;
        for (index, &[left, right]) in frames.iter().enumerate() {
            let mono = left * 0.5 + right * 0.5;
            if previous.is_some_and(|before: f32| {
                before != mono
                    && (before == 0.0
                        || mono == 0.0
                        || before.is_sign_positive() != mono.is_sign_positive())
            }) {
                zeros.push(index as u32);
            }
            previous = Some(mono);
        }
        let mut peaks = vec![frames.chunks(BLOCK).map(extrema).collect::<Vec<_>>()];
        while peaks.last().is_some_and(|level| level.len() > 1) {
            peaks.push(peaks.last().unwrap().chunks(2).map(extent).collect());
        }
        let [low, high] = peaks.last().unwrap()[0];
        let limit = (-low).max(high) * 10.0_f32.powf(-48.0 / 20.0);
        let audible = |&[l, r]: &[f32; 2]| l.abs().max(r.abs()) >= limit;
        let trim = if limit > 1e-6 * 10.0_f32.powf(-48.0 / 20.0) {
            frames
                .iter()
                .position(audible)
                .zip(frames.iter().rposition(audible))
                .map(|(a, b)| [a, b + 1])
        } else {
            None
        };
        Ok(Self {
            audio,
            peaks,
            zeros,
            pending: None,
            window: Default::default(),
            trim,
        })
    }

    /// Two silent frames, for a page whose sample has not arrived.
    pub(super) fn silent() -> Self {
        Self::new(Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![[0.0; 2]; 2],
        }))
        .expect("a sample with frames")
    }

    pub(in crate::devices_editor) fn frames(&self) -> usize {
        self.audio.frames.len()
    }

    pub(in crate::devices_editor) fn rate(&self) -> f64 {
        self.audio.sample_rate.into()
    }

    pub(super) fn snap(&self, target: usize, bounds: std::ops::RangeInclusive<usize>) -> usize {
        let [l, r] = self.audio.frames[target.min(self.frames() - 1)];
        if l * 0.5 + r * 0.5 == 0.0 {
            return target;
        }
        let at = self
            .zeros
            .partition_point(|&frame| (frame as usize) < target);
        [at.checked_sub(1), Some(at)]
            .into_iter()
            .flatten()
            .filter_map(|index| self.zeros.get(index).map(|&frame| frame as usize))
            .filter(|frame| bounds.contains(frame))
            .min_by_key(|frame| frame.abs_diff(target))
            .unwrap_or(target)
    }

    pub(in crate::devices_editor) fn peaks(&self, start: usize, end: usize) -> [f32; 2] {
        let start = start.min(self.frames() - 1);
        let end = end.clamp(start + 1, self.frames());
        let first = start.div_ceil(BLOCK);
        let last = end / BLOCK;
        if first >= last {
            return extrema(&self.audio.frames[start..end]);
        }
        let mut result = extent(&[
            extrema(&self.audio.frames[start..first * BLOCK]),
            extrema(&self.audio.frames[last * BLOCK..end]),
        ]);
        let mut at = first;
        while at < last {
            let count = last - at;
            let level = (count.ilog2()).min(at.trailing_zeros()) as usize;
            result = extent(&[result, self.peaks[level][at >> level]]);
            at += 1 << level;
        }
        result
    }
}

fn extrema(frames: &[[f32; 2]]) -> [f32; 2] {
    frames.iter().fold([0.0_f32; 2], |[low, high], &[l, r]| {
        [low.min(l).min(r), high.max(l).max(r)]
    })
}

fn extent(values: &[[f32; 2]]) -> [f32; 2] {
    values.iter().fold([0.0_f32; 2], |[low, high], &[l, h]| {
        [low.min(l), high.max(h)]
    })
}

// AudioOnsets.Detect + SamplerAnalysis.Transients at ea4778c2. Windows and
// the refractory gap are relative to the selected PCM, not the whole source.
pub(super) fn transients(audio: &Audio, start: usize, end: usize, sensitivity: u8) -> Vec<i64> {
    let frames = &audio.frames[start..end];
    let rate = f64::from(audio.sample_rate);
    let hop = ((rate * 0.005) as usize).max(1);
    let width = ((rate * 0.020) as usize).max(hop);
    let count = frames.len().saturating_sub(width) / hop;
    let amplitude = |[l, r]: &[f32; 2]| l.abs().max(r.abs());
    let search = ((rate * 0.025).round_ties_even() as usize).max(1);
    let refine = |early: usize| {
        let neighborhood = &frames[early..(early + search + 1).min(frames.len())];
        let peak = neighborhood.iter().map(amplitude).fold(0., f32::max);
        if peak < 1e-5 {
            return None;
        }
        let offset = neighborhood
            .iter()
            .position(|frame| amplitude(frame) >= 0.12 * peak)?;
        (early + offset > 0).then_some((start + early + offset) as i64)
    };
    if count <= 2 {
        return refine(0).into_iter().collect();
    }
    let mut previous = 0.;
    let mut flux = Vec::with_capacity(count);
    for i in 0..count {
        let energy: f64 = frames[i * hop..i * hop + width]
            .iter()
            .map(|frame| f64::from(amplitude(frame)).powi(2))
            .sum();
        let envelope = (1e-9 + energy / width as f64).ln();
        flux.push(if i == 0 {
            0.
        } else {
            (envelope - previous).max(0.)
        });
        previous = envelope;
    }
    let radius = ((0.120 * rate / hop as f64) as usize).max(3);
    let gap = ((0.050 * rate / hop as f64) as usize).max(1);
    let margin = 0.75 - 0.69 * (f64::from(sensitivity) / 100.);
    let mut next = 1;
    let mut cuts = Vec::new();
    for i in 1..count - 1 {
        if i < next || flux[i] < flux[i - 1] || flux[i] <= flux[i + 1] {
            continue;
        }
        let local = &flux[i.saturating_sub(radius)..=(i + radius).min(count - 1)];
        if flux[i] > local.iter().sum::<f64>() / local.len() as f64 + margin {
            next = i + gap;
            if let Some(frame) = refine(i * hop)
                && cuts.last().is_none_or(|&last| frame > last)
            {
                cuts.push(frame);
            }
        }
    }
    cuts
}

pub(super) fn tempo(onsets: &[i64], rate: f64) -> Option<f64> {
    if onsets.len() < 2 {
        return None;
    }
    let mut best = 0.;
    let mut best_score = 0.;
    for bpm in 60..=180 {
        let bpm = f64::from(bpm);
        let period = 60. * rate / bpm;
        let mut score = 0.;
        for &[a, b] in onsets.array_windows() {
            let beats = (b - a) as f64 / period;
            let division = (beats * 4.).round_ties_even().max(1.) * 0.25;
            let weight = if matches!(division, 0.5 | 1.) {
                1.
            } else {
                0.55
            };
            score += (1. - (division - beats).abs() * 16.).max(0.) * weight;
        }
        score *= 1. - (120. - bpm).abs() / 400.;
        if score > best_score {
            best_score = score;
            best = bpm;
        }
    }
    (best_score >= (onsets.len() - 1) as f64 * 0.4).then_some(best)
}
