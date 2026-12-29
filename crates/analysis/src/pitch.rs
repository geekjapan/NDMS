// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's PitchTranscriber at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{cmp::Ordering, collections::BinaryHeap, ops::Range};

use ndms_media::{Audio, WavReader};

use crate::{AnalysisError, Cancellation, Input, Job, Stage, TensorRunner, dsp, zeros};

const RATE: u32 = 22_050;
const WINDOW: usize = 43_844;
const HOP: usize = 256;
const FRAMES_PER_WINDOW: usize = 172;
const KEYS: usize = 88;
const FIRST_KEY: u8 = 21;
const LAST_KEY: u8 = FIRST_KEY + KEYS as u8 - 1;
const OVERLAP: usize = 30;
const STRIDE: usize = WINDOW - OVERLAP * HOP;
const BATCH: usize = 8;
const ENERGY_TOLERANCE: usize = 11;
const OUTPUTS: [&str; 2] = ["StatefulPartitionedCall:1", "StatefulPartitionedCall:2"];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PitchControls {
    pub onset_threshold: f32,
    pub frame_threshold: f32,
    /// Notes must be strictly longer than this many model frames.
    pub min_note_frames: usize,
    pub low_midi: u8,
    pub high_midi: u8,
    pub recover_without_onset: bool,
}

impl Default for PitchControls {
    fn default() -> Self {
        Self {
            onset_threshold: 0.5,
            frame_threshold: 0.3,
            min_note_frames: 11,
            low_midi: FIRST_KEY,
            high_midi: LAST_KEY,
            recover_without_onset: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Note {
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub midi: u8,
    pub amplitude: f32,
}

pub fn transcribe(
    audio: &Audio,
    model: &mut impl TensorRunner,
    job: &mut Job<'_>,
) -> Result<Vec<Note>, AnalysisError> {
    transcribe_with(audio, model, PitchControls::default(), job)
}

pub fn transcribe_with(
    audio: &Audio,
    model: &mut impl TensorRunner,
    controls: PitchControls,
    job: &mut Job<'_>,
) -> Result<Vec<Note>, AnalysisError> {
    if !(0.0..=1.0).contains(&controls.onset_threshold)
        || !(0.0..=1.0).contains(&controls.frame_threshold)
        || !(FIRST_KEY..=LAST_KEY).contains(&controls.low_midi)
        || !(controls.low_midi..=LAST_KEY).contains(&controls.high_midi)
    {
        return Err(AnalysisError::Controls("pitch thresholds or key range"));
    }
    let mono = dsp::convert(audio, RATE, |frame| [dsp::mono(frame)], job)?;
    transcribe_blocks(
        mono.len(),
        |range, _| Ok(mono[range].to_vec()),
        model,
        controls,
        job,
    )
}

/// Read only the source frames needed by each batch of overlapping Basic Pitch windows.
pub fn transcribe_wav(
    reader: &mut WavReader,
    region: Range<usize>,
    model: &mut impl TensorRunner,
    job: &mut Job<'_>,
) -> Result<Vec<Note>, AnalysisError> {
    let mut signal = dsp::ConvertedWav::new(reader, region, RATE)?;
    transcribe_blocks(
        signal.len,
        |range, cancel| signal.read(range, |frame| [dsp::mono(frame)], cancel),
        model,
        PitchControls::default(),
        job,
    )
}

fn transcribe_blocks(
    len: usize,
    mut read: impl FnMut(Range<usize>, &Cancellation) -> Result<Vec<[f32; 1]>, AnalysisError>,
    model: &mut impl TensorRunner,
    controls: PitchControls,
    job: &mut Job<'_>,
) -> Result<Vec<Note>, AnalysisError> {
    let input_name = model
        .first_input_name()
        .ok_or(AnalysisError::Tensor("missing audio input"))?
        .to_owned();
    let total = len.checked_mul(86).ok_or(AnalysisError::TooLarge)? / RATE as usize;
    if total == 0 {
        job.report(Stage::Decode, 0, 0)?;
        return Ok(Vec::new());
    }
    let windows = len
        .checked_add(OVERLAP * HOP / 2)
        .ok_or(AnalysisError::TooLarge)?
        .div_ceil(STRIDE)
        .max(1);
    let kept = FRAMES_PER_WINDOW - OVERLAP;
    let values = total.checked_mul(KEYS).ok_or(AnalysisError::TooLarge)?;
    let mut note = zeros::<f32>(values)?;
    let mut onset = zeros::<f32>(values)?;
    let mut input = zeros::<f32>(BATCH * WINDOW)?;
    job.report(Stage::Inference, 0, windows)?;

    for first in (0..windows).step_by(BATCH) {
        let batch = (windows - first).min(BATCH);
        let margin = OVERLAP * HOP / 2;
        let base = (first * STRIDE).saturating_sub(margin);
        let end = ((first + batch - 1) * STRIDE + WINDOW - margin).min(len);
        let mono = read(base..end, job.cancellation)?;
        for (offset, window) in input[..batch * WINDOW].chunks_exact_mut(WINDOW).enumerate() {
            let start =
                (first + offset) as isize * STRIDE as isize - margin as isize - base as isize;
            for (i, sample) in window.iter_mut().enumerate() {
                *sample = mono
                    .get((start + i as isize) as usize)
                    .map_or(0.0, |sample| sample[0]);
            }
        }
        let outputs = model.run(
            &[Input {
                name: &input_name,
                shape: &[batch, WINDOW, 1],
                data: &input[..batch * WINDOW],
            }],
            &OUTPUTS,
            job.cancellation,
        )?;
        let [note_output, onset_output] = outputs.as_slice() else {
            return Err(AnalysisError::Tensor("expected note and onset outputs"));
        };
        let shape = [batch, FRAMES_PER_WINDOW, KEYS];
        let (notes, onsets) = (
            note_output.validate(&shape)?,
            onset_output.validate(&shape)?,
        );
        for window in 0..batch {
            let target = ((first + window) * kept).min(total);
            let len = (total - target).min(kept) * KEYS;
            let src = (window * FRAMES_PER_WINDOW + OVERLAP / 2) * KEYS;
            let dst = target * KEYS;
            note[dst..dst + len].copy_from_slice(&notes[src..src + len]);
            onset[dst..dst + len].copy_from_slice(&onsets[src..src + len]);
        }
        job.report(Stage::Inference, first + batch, windows)?;
    }
    job.report(Stage::Decode, 0, total)?;
    let decoded = decode(&note, &mut onset, controls, job)?;
    job.report(Stage::Decode, total, total)?;
    Ok(decoded)
}

fn frame_time(frame: usize) -> f64 {
    let seconds_per_hop = HOP as f64 / f64::from(RATE);
    let offset = seconds_per_hop * (FRAMES_PER_WINDOW as f64 - WINDOW as f64 / HOP as f64) + 0.0018;
    frame as f64 * seconds_per_hop - offset * (frame / FRAMES_PER_WINDOW) as f64
}

fn clear_key(energy: &mut [f32], frame: usize, key: usize) {
    let from = frame * KEYS + key.saturating_sub(1);
    let to = frame * KEYS + (key + 2).min(KEYS);
    energy[from..to].fill(0.0);
}

#[derive(Clone, Copy)]
struct Peak {
    value: f32,
    position: usize,
}

impl PartialEq for Peak {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Peak {}
impl PartialOrd for Peak {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Peak {
    fn cmp(&self, other: &Self) -> Ordering {
        self.value
            .total_cmp(&other.value)
            .then_with(|| other.position.cmp(&self.position))
    }
}

fn decode(
    frames: &[f32],
    onsets: &mut [f32],
    c: PitchControls,
    job: &mut Job<'_>,
) -> Result<Vec<Note>, AnalysisError> {
    let count = frames.len() / KEYS;
    if count < 3 {
        return Ok(Vec::new());
    }
    let mut notes = Vec::new();
    let mut energy = zeros::<f32>(frames.len())?;
    energy.copy_from_slice(frames);
    let low = usize::from(c.low_midi - FIRST_KEY);
    let high = usize::from(c.high_midi - FIRST_KEY);
    let max_onset = onsets.iter().copied().fold(0.0, f32::max);
    let mut max_diff = 0.0_f32;
    let rise = |j: usize| {
        (frames[j] - frames[j - KEYS])
            .min(frames[j] - frames[j - 2 * KEYS])
            .max(0.0)
    };
    for first in (2 * KEYS..frames.len()).step_by(4096) {
        job.cancellation.check()?;
        for j in first..(first + 4096).min(frames.len()) {
            max_diff = max_diff.max(rise(j));
        }
    }
    if max_diff > 0.0 {
        let scale = max_onset / max_diff;
        for (j, onset) in onsets.iter_mut().enumerate().skip(2 * KEYS) {
            if j % 4096 == 0 {
                job.cancellation.check()?;
            }
            *onset = onset.max(rise(j) * scale);
        }
    }
    let mut push = |start: usize, end: usize, key: usize| {
        let sum = (start..end)
            .map(|frame| f64::from(frames[frame * KEYS + key]))
            .sum::<f64>();
        notes.push(Note {
            start_seconds: frame_time(start),
            end_seconds: frame_time(end),
            midi: key as u8 + FIRST_KEY,
            amplitude: (sum / (end - start) as f64) as f32,
        });
    };
    for start in (1..count - 1).rev() {
        if start % 64 == 0 {
            job.cancellation.check()?;
        }
        for key in (low..=high).rev() {
            let position = start * KEYS + key;
            let v = onsets[position];
            if v < c.onset_threshold || v <= onsets[position - KEYS] || v <= onsets[position + KEYS]
            {
                continue;
            }
            let mut end = start + 1;
            let mut quiet = 0;
            while end < count - 1 && quiet < ENERGY_TOLERANCE {
                if end % 4096 == 0 {
                    job.cancellation.check()?;
                }
                quiet = if energy[end * KEYS + key] < c.frame_threshold {
                    quiet + 1
                } else {
                    0
                };
                end += 1;
            }
            end -= quiet;
            if end - start > c.min_note_frames {
                for row in start..end {
                    clear_key(&mut energy, row, key);
                }
                push(start, end, key);
            }
        }
    }
    if c.recover_without_onset {
        let mut pending = Vec::new();
        for (position, &value) in energy.iter().enumerate() {
            if position % 4096 == 0 {
                job.cancellation.check()?;
            }
            if (low..=high).contains(&(position % KEYS)) && value > c.frame_threshold {
                pending.push(Peak { value, position });
            }
        }
        let mut heap = BinaryHeap::from(pending);
        while let Some(Peak { position, .. }) = heap.pop() {
            if heap.len() % 1024 == 0 {
                job.cancellation.check()?;
            }
            if energy[position] <= c.frame_threshold {
                continue;
            }
            let (mid, key) = (position / KEYS, position % KEYS);
            energy[position] = 0.0;
            let mut right = mid + 1;
            let mut quiet = 0;
            while right < count - 1 && quiet < ENERGY_TOLERANCE {
                if right % 4096 == 0 {
                    job.cancellation.check()?;
                }
                quiet = if energy[right * KEYS + key] < c.frame_threshold {
                    quiet + 1
                } else {
                    0
                };
                clear_key(&mut energy, right, key);
                right += 1;
            }
            let end = right - 1 - quiet;
            let mut left = mid.saturating_sub(1);
            quiet = 0;
            while left > 0 && quiet < ENERGY_TOLERANCE {
                if left % 4096 == 0 {
                    job.cancellation.check()?;
                }
                quiet = if energy[left * KEYS + key] < c.frame_threshold {
                    quiet + 1
                } else {
                    0
                };
                clear_key(&mut energy, left, key);
                left -= 1;
            }
            let start = left + 1 + quiet;
            if end.saturating_sub(start) > c.min_note_frames {
                push(start, end, key);
            }
        }
    }
    notes.sort_by(|a, b| {
        a.start_seconds
            .total_cmp(&b.start_seconds)
            .then_with(|| a.midi.cmp(&b.midi))
    });
    Ok(notes)
}
