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
    ) -> Option<Result<&Sample, &str>> {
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
                .as_ref()
                .map(|(_, result)| result.as_ref().map_err(String::as_str));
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
            .as_ref()
            .map(|(_, result)| result.as_ref().map_err(String::as_str))
    }
}

pub(in crate::devices_editor) struct Sample {
    audio: Arc<Audio>,
    peaks: Vec<Vec<[f32; 2]>>,
    zeros: Vec<u32>,
    transients: Vec<usize>,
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
        let transients = transients(&audio);
        Ok(Self {
            audio,
            peaks,
            zeros,
            transients,
            trim,
        })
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

    pub(super) fn transient_cuts(&self, start: usize, end: usize) -> Vec<i64> {
        self.transients
            .iter()
            .copied()
            .skip_while(|&frame| frame <= start)
            .take_while(|&frame| frame < end)
            .take(63)
            .map(|frame| frame as i64)
            .collect()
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

// Nota's time-domain detector compares 20 ms log-energy windows using a 5 ms
// hop, then locates the first sample of each attack. The loader runs it once.
fn transients(audio: &Audio) -> Vec<usize> {
    let rate = f64::from(audio.sample_rate);
    let hop = ((rate * 0.005) as usize).max(16);
    let width = ((rate * 0.020) as usize).max(hop);
    if audio.frames.len() < width.saturating_add(3 * hop) {
        return Vec::new();
    }
    let amplitude = |[left, right]: [f32; 2]| f64::from(left.abs().max(right.abs()));
    let power = |frame| amplitude(frame).powi(2);
    let mut energy = audio.frames[..width]
        .iter()
        .copied()
        .map(power)
        .sum::<f64>();
    let mut previous = (1e-9 + energy / width as f64).ln();
    let mut flux = vec![0.0];
    for start in (hop..=audio.frames.len() - width).step_by(hop) {
        let offset = start + width - hop;
        let old = audio.frames[start - hop..start]
            .iter()
            .copied()
            .map(power)
            .sum::<f64>();
        let new = audio.frames[offset..offset + hop]
            .iter()
            .copied()
            .map(power)
            .sum::<f64>();
        energy = (energy - old + new).max(0.0);
        let envelope = (1e-9 + energy / width as f64).ln();
        flux.push((envelope - previous).max(0.0));
        previous = envelope;
    }
    let mean_radius = ((0.120 * rate / hop as f64) as usize).max(3);
    let gap = ((0.050 * rate) as usize).max(hop);
    let search = ((0.025 * rate).round() as usize).max(1);
    let mut transients = Vec::new();
    for i in 1..flux.len() - 1 {
        let early = i * hop;
        if flux[i] < flux[i - 1]
            || flux[i] <= flux[i + 1]
            || transients.last().is_some_and(|&frame| early < frame + gap)
        {
            continue;
        }
        let local = &flux[i.saturating_sub(mean_radius)..=(i + mean_radius).min(flux.len() - 1)];
        if flux[i] <= local.iter().sum::<f64>() / local.len() as f64 + (0.75 - 0.69 * 0.55) {
            continue;
        }
        let neighborhood = &audio.frames[early..(early + search + 1).min(audio.frames.len())];
        let peak = neighborhood
            .iter()
            .copied()
            .map(amplitude)
            .fold(0.0, f64::max);
        if peak >= 1e-5
            && let Some(offset) = neighborhood
                .iter()
                .copied()
                .position(|frame| amplitude(frame) >= peak * 0.12)
        {
            transients.push(early + offset);
        }
    }
    transients
}
