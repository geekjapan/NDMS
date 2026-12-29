// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota AudioHarmony at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod spectrum;

use ndms_media::Audio;

use super::mono_audio;
use crate::{AnalysisError, Cancellation, Job, Note, Stage, detect_onsets, zeros};

const LOW: usize = 28;
const PITCHES: usize = 96 - LOW + 1;

struct Frame {
    top: f32,
    level: [f32; PITCHES],
    cents: [f32; PITCHES],
}

/// Track up to six simultaneous pitches on a shared tuning grid. For a
/// half-beat minimum, pass half the source duration divided by its beat length.
pub fn detect_harmony(
    audio: &Audio,
    min_note_seconds: f64,
    job: &mut Job<'_>,
) -> Result<Vec<Note>, AnalysisError> {
    if !min_note_seconds.is_finite() || min_note_seconds < 0.0 {
        return Err(AnalysisError::Controls("invalid harmony note duration"));
    }
    let mono = mono_audio(audio, job)?;
    let rate = audio.sample_rate as usize;
    let n = if rate > 60_000 { 16384 } else { 8192 };
    if mono.len() < n {
        return Ok(Vec::new());
    }
    let hop = n / 8;
    let frames = spectrum::measure(&mono, rate, n, hop, job)?;
    let peak = frames.iter().map(|f| f.top).fold(0.0, f32::max);
    if peak <= 0.0 {
        return Ok(Vec::new());
    }
    job.report(Stage::Decode, 0, PITCHES)?;
    let seconds = hop as f64 / rate as f64;
    let mut decoder = Decoder {
        frames: &frames,
        onsets: strong_onsets(&mono, rate, job.cancellation)?,
        hop,
        rate,
        peak,
        min_frames: ((min_note_seconds / seconds).round_ties_even() as usize).max(2),
        gap_frames: ((0.06 / seconds).round_ties_even() as usize).max(1),
        weak: zeros(frames.len())?,
        strong: zeros(frames.len())?,
        notes: Vec::new(),
    };
    for pitch in 0..PITCHES {
        decoder.collect(pitch, job.cancellation)?;
        job.report(Stage::Decode, pitch + 1, PITCHES)?;
    }
    decoder.notes.sort_unstable_by(|a, b| {
        a.start_seconds
            .total_cmp(&b.start_seconds)
            .then(a.midi.cmp(&b.midi))
    });
    job.cancellation.check()?;
    Ok(decoder.notes)
}

fn strong_onsets(
    mono: &[f32],
    rate: usize,
    cancel: &Cancellation,
) -> Result<Vec<usize>, AnalysisError> {
    let mut onsets = detect_onsets(mono, rate, cancel)?;
    let width = ((rate as f64 * 0.06) as usize).max(1);
    let energy = |s: &[f32]| s.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>();
    onsets.retain(|&i| {
        !cancel.is_cancelled()
            && i >= width
            && i + width <= mono.len()
            && energy(&mono[i..i + width]) >= 2.0 * energy(&mono[i - width..i])
    });
    cancel.check()?;
    Ok(onsets)
}

struct Decoder<'a> {
    frames: &'a [Frame],
    onsets: Vec<usize>,
    hop: usize,
    rate: usize,
    peak: f32,
    min_frames: usize,
    gap_frames: usize,
    weak: Vec<bool>,
    strong: Vec<bool>,
    notes: Vec<Note>,
}

impl Decoder<'_> {
    // The FFT is eight hops wide and timestamps refer to its center.
    const REACH: usize = 4;

    fn frame_of(&self, sample: usize) -> usize {
        ((sample as f64 - (Self::REACH * self.hop) as f64) / self.hop as f64).round_ties_even()
            as usize
    }

    // Median-filter weak support. A tie at a truncated edge stays off.
    fn active(&self, i: usize) -> bool {
        let span = &self.weak[i.saturating_sub(2)..(i + 3).min(self.weak.len())];
        span.iter().filter(|&&v| v).count() * 2 > span.len()
    }

    fn collect(&mut self, pitch: usize, cancel: &Cancellation) -> Result<(), AnalysisError> {
        let mut present = false;
        for (i, frame) in self.frames.iter().enumerate() {
            if i.is_multiple_of(8192) {
                cancel.check()?;
            }
            let level = frame.level[pitch];
            self.weak[i] = level > 0.0 && level >= 0.01 * self.peak;
            self.strong[i] = level >= 0.2 * frame.top && level >= 0.04 * self.peak;
            present |= self.strong[i];
        }
        if !present {
            return Ok(());
        }

        let mut i = 0;
        while i < self.frames.len() {
            if !self.active(i) {
                i += 1;
                continue;
            }
            let start = i;
            let mut end = i;
            i += 1;
            while i < self.frames.len() {
                if self.active(i) {
                    end = i;
                } else if i - end > self.gap_frames {
                    break;
                }
                i += 1;
            }
            if end - start + 1 < self.min_frames || !self.strong[start..=end].contains(&true) {
                continue;
            }
            let mut deviation = 0.0;
            let mut voiced = 0;
            for frame in &self.frames[start..=end] {
                if frame.level[pitch] > 0.0 {
                    deviation += f64::from(frame.cents[pitch].abs());
                    voiced += 1;
                }
            }
            if voiced > 0 && deviation / f64::from(voiced) <= 20.0 {
                self.emit_run(pitch, start, end)?;
            }
        }
        Ok(())
    }

    fn snap_start(&self, first: usize) -> usize {
        if first == 0 {
            return 0;
        }
        let estimate = (first + Self::REACH) * self.hop - self.hop / 2;
        let radius = Self::REACH * self.hop;
        let from = self
            .onsets
            .partition_point(|&i| i < estimate.saturating_sub(radius));
        self.onsets[from..]
            .iter()
            .copied()
            .take_while(|&i| i <= estimate + radius)
            .min_by_key(|&i| i.abs_diff(estimate))
            .unwrap_or(estimate)
    }

    fn emit_run(&mut self, pitch: usize, first: usize, last: usize) -> Result<(), AnalysisError> {
        let mut start = self.snap_start(first);
        let mut previous = first;
        let mut index = self
            .onsets
            .partition_point(|&i| self.frame_of(i) < first + Self::REACH);
        while let Some(&onset) = self.onsets.get(index) {
            index += 1;
            let frame = self.frame_of(onset);
            if frame + Self::REACH > last {
                break;
            }
            if frame - previous < self.min_frames || last - frame + 1 < self.min_frames {
                continue;
            }
            // Count a new attack only when this pitch gets louder, so another
            // voice entering a sustained chord does not split all its notes.
            let before = self.frames[frame - Self::REACH].level[pitch];
            let after = self.frames[frame + Self::REACH].level[pitch];
            if after > 1.5 * before {
                self.emit(pitch, start, onset, frame)?;
                previous = frame;
                start = onset;
            }
        }
        let end = (last + Self::REACH) * self.hop + self.hop / 2;
        self.emit(pitch, start, end, last)
    }

    fn emit(
        &mut self,
        pitch: usize,
        start: usize,
        end: usize,
        last: usize,
    ) -> Result<(), AnalysisError> {
        if end <= start {
            return Ok(());
        }
        let first = self.frame_of(start);
        let peak = (first..=last)
            .map(|f| self.frames[f].level[pitch])
            .fold(0.0, f32::max);
        self.notes
            .try_reserve(1)
            .map_err(|_| AnalysisError::TooLarge)?;
        self.notes.push(Note {
            midi: (LOW + pitch) as u8,
            start_seconds: start as f64 / self.rate as f64,
            end_seconds: end as f64 / self.rate as f64,
            amplitude: (0.25 + 0.75 * (peak / self.peak).sqrt()).clamp(0.25, 1.0),
        });
        Ok(())
    }
}
