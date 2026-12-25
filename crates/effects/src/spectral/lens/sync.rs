// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Lens's beat-stamped scope history.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{RING, select};
use crate::{Frame, LayerWaves, ProcessContext, observation::WaveWriter};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};

const BINS: usize = 65_536;
const COLUMNS: usize = 1024;
const HEADER: usize = 8;
const VALUES: usize = HEADER + COLUMNS * 5;
const LANES: usize = 10;

pub(super) struct Capture {
    log: WaveWriter<LANES>,
    state: Arc<View>,
    size: usize,
    acc: Bucket,
    frames: usize,
    samples: u32,
    last_beat: Option<f64>,
    playing: bool,
    spb: f64,
}

pub(super) struct View {
    log: LayerWaves,
    rate: f64,
    beats_per_bar: AtomicU32,
    reset: AtomicU32,
    workspace: Mutex<Workspace>,
}

struct Workspace {
    bins: [Vec<f32>; LANES],
    raw: [Vec<f32>; 4],
    output: Vec<f32>,
    reset: u32,
}

#[derive(Clone, Copy)]
struct Bucket {
    beat: f64,
    spb: f64,
    sample: u32,
    flags: u32,
    range: [f32; 4],
}

impl Default for Bucket {
    fn default() -> Self {
        Self {
            beat: 0.0,
            spb: 0.0,
            sample: 0,
            flags: 0,
            range: [1.0e9, -1.0e9, 1.0e9, -1.0e9],
        }
    }
}

impl Capture {
    pub(super) fn new(rate: f64) -> Self {
        let size = (rate / 1500.0).round().max(16.0) as usize;
        let log = WaveWriter::new([BINS; LANES]);
        let state = Arc::new(View {
            rate,
            log: log.readback(),
            beats_per_bar: AtomicU32::new(4.0_f32.to_bits()),
            reset: AtomicU32::new(0),
            workspace: Mutex::new(Workspace {
                bins: std::array::from_fn(|_| Vec::with_capacity(BINS)),
                raw: std::array::from_fn(|_| vec![0.0; RING]),
                output: vec![0.0; VALUES],
                reset: 0,
            }),
        });
        Self {
            log,
            state,
            size,
            frames: 0,
            samples: 0,
            acc: Bucket::default(),
            last_beat: None,
            playing: false,
            spb: 0.0,
        }
    }

    pub(super) fn state(&self) -> Arc<View> {
        Arc::clone(&self.state)
    }

    pub(super) fn begin(&mut self, context: ProcessContext<'_>, enabled: bool) {
        self.spb = if context.bpm > 0.0 {
            60.0 * self.state.rate / context.bpm
        } else {
            0.0
        };
        self.playing = self.spb > 0.0
            && self
                .last_beat
                .is_none_or(|last| (last - context.beat).abs() > 1e-10);
        self.last_beat = Some(context.beat);
        self.state.beats_per_bar.store(
            (context.beats_per_bar.max(1.0) as f32).to_bits(),
            Ordering::Relaxed,
        );
        if enabled {
            self.log.begin();
        }
    }

    pub(super) fn sample(
        &mut self,
        frame: [Frame; 2],
        beat: f64,
        index: usize,
        selection: u32,
        enabled: bool,
    ) {
        let sample = self.samples;
        self.samples = self.samples.wrapping_add(1);
        if !enabled {
            self.frames = 0;
            return;
        }
        if self.frames == 0 {
            self.acc = Bucket {
                beat: if self.playing {
                    beat + index as f64 / self.spb
                } else {
                    beat
                },
                spb: self.spb,
                sample,
                flags: selection | (u32::from(self.playing) << 3),
                ..Bucket::default()
            };
        }
        for (pair, [l, r]) in frame.into_iter().enumerate() {
            let value = match selection {
                1 => l,
                2 => r,
                6 => 0.5 * (l - r),
                _ => 0.5 * (l + r),
            };
            self.acc.range[pair * 2] = self.acc.range[pair * 2].min(value);
            self.acc.range[pair * 2 + 1] = self.acc.range[pair * 2 + 1].max(value);
        }
        self.frames += 1;
        if self.frames == self.size {
            let beat = self.acc.beat.to_bits();
            let spb = self.acc.spb.to_bits();
            let header = [
                beat as u32,
                (beat >> 32) as u32,
                spb as u32,
                (spb >> 32) as u32,
                self.acc.sample,
                self.acc.flags,
            ]
            .map(f32::from_bits);
            for (lane, value) in header.into_iter().chain(self.acc.range).enumerate() {
                self.log.push(lane, value);
            }
            self.frames = 0;
        }
    }

    pub(super) fn end(&mut self, enabled: bool) {
        if enabled {
            self.log.end();
        }
    }

    pub(super) fn reset(&mut self) {
        self.log.reset();
        self.frames = 0;
        self.samples = 0;
        self.last_beat = None;
        self.state.reset.fetch_add(1, Ordering::Release);
    }
}

impl Bucket {
    fn read(values: &[Vec<f32>; LANES], index: usize) -> Self {
        let lo = |field: usize| values[field][index].to_bits();
        let wide = |field| f64::from_bits(u64::from(lo(field)) | (u64::from(lo(field + 1)) << 32));
        Self {
            beat: wide(0),
            spb: wide(2),
            sample: lo(4),
            flags: lo(5),
            range: std::array::from_fn(|i| values[6 + i][index]),
        }
    }

    fn playing(self) -> bool {
        self.flags & 8 != 0
    }

    fn continuous(self, later: f64, size: f64, fallback: f64) -> bool {
        let distance = later - self.beat;
        let spb = if self.spb > 0.0 { self.spb } else { fallback };
        self.playing() && distance > 0.0 && distance < 1.5 * size / spb + 1e-9
    }
}

impl View {
    pub(super) fn read(
        &self,
        waves: &LayerWaves,
        config: [f32; 43],
        key: bool,
        output: &mut [f32],
    ) -> usize {
        let Ok(mut state) = self.workspace.lock() else {
            return 0;
        };
        let Workspace {
            bins,
            raw,
            output: current,
            reset,
        } = &mut *state;
        let latest = self.reset.load(Ordering::Acquire);
        if latest != *reset {
            current.fill(0.0);
            *reset = latest;
        }
        let count = output.len().min(VALUES);
        if config[1] >= 0.5 || config[37] < 0.5 {
            output[..count].copy_from_slice(&current[..count]);
            return count;
        }
        let bpb = f64::from(f32::from_bits(self.beats_per_bar.load(Ordering::Relaxed))).max(1.0);
        let span =
            [0.25, 0.5, 1.0, 2.0, bpb, 2.0 * bpb, 4.0 * bpb][(config[38] * 6.0).round() as usize];
        let selection = ((config[2] * 2.0).round() as u32) | if config[3] >= 0.5 { 4 } else { 0 };
        let size = (self.rate / 1500.0).round().max(16.0);
        // Read the newest metadata first to limit the subsequent aligned history copy.
        let mut one = [0.0; 1];
        self.log.read(2, &mut one);
        let lo = one[0].to_bits();
        self.log.read(3, &mut one);
        let spb = f64::from_bits(u64::from(lo) | (u64::from(one[0].to_bits()) << 32));
        let estimated = if spb.is_finite() && spb > 0.0 {
            spb
        } else {
            0.5 * self.rate
        };
        let wanted = ((2.0 * span * estimated / size).ceil() as usize)
            .saturating_add(8)
            .clamp(8, BINS - 1);
        for lane in &mut *bins {
            lane.resize(wanted, 0.0);
        }
        let Some(head) = self.log.read_aligned(bins) else {
            output[..count].copy_from_slice(&current[..count]);
            return count;
        };
        current[HEADER..].fill(f32::NAN);
        current[..HEADER].copy_from_slice(&[
            0.0,
            1.0,
            120.0,
            bpb as f32,
            span as f32,
            0.0,
            f32::from(u8::from(key)),
            0.0,
        ]);
        if head > 0 {
            let depth = head.min(wanted);
            let newest = Bucket::read(bins, wanted - 1);
            let spb = if newest.spb > 0.0 {
                newest.spb
            } else {
                self.rate * 0.5
            };
            current[2] = (60.0 * self.rate / spb) as f32;
            let recent = |offset| Bucket::read(bins, wanted - 1 - offset);
            let span_samples = spb * span;
            let raw_available =
                (if newest.playing() { 2.0 } else { 1.0 }) * span_samples + 64.0 < RING as f64;
            let raw_head = if raw_available {
                waves.read_aligned(raw).map(|head| head as u32)
            } else {
                None
            };
            if newest.playing() {
                let beat = newest.beat + size / spb;
                let start = (beat / span + 1e-9).floor() * span;
                let play = ((beat - start) / span).clamp(0.0, 1.0);
                current[0] = 1.0;
                current[1] = play as f32;
                current[5] = start as f32;
                let mut valid = newest.beat;
                let mut previous = valid;
                for offset in 1..depth {
                    let bin = recent(offset);
                    if !bin.continuous(previous, size, spb) {
                        break;
                    }
                    previous = bin.beat;
                    valid = bin.beat;
                    if valid < start - span {
                        break;
                    }
                }
                if let Some(head) = raw_head {
                    for pass in 0..2 {
                        let base = start - pass as f64 * span;
                        for column in 0..COLUMNS {
                            let a = column as f64 / COLUMNS as f64;
                            let b = (column + 1) as f64 / COLUMNS as f64;
                            if pass == 0 && a >= play {
                                break;
                            }
                            if pass == 1 && b <= play {
                                continue;
                            }
                            let lower = base + a * span;
                            if lower < valid {
                                continue;
                            }
                            let upper = base + b.min(if pass == 0 { play } else { 1.0 }) * span;
                            let start = ((lower - newest.beat) * spb + 1e-6).floor() as i64;
                            let end = (((upper - newest.beat) * spb + 1e-6).floor() as i64)
                                .max(start + 1);
                            let from = newest.sample.wrapping_add(start as u32);
                            let to = newest.sample.wrapping_add(end as u32);
                            if let Some(range) = read_raw(raw, head, from, to, selection) {
                                put(current, column, range, pass as f32);
                            }
                        }
                    }
                } else {
                    previous = newest.beat;
                    for offset in 0..depth {
                        let bin = recent(offset);
                        if bin.flags & 7 != selection
                            || (offset > 0 && !bin.continuous(previous, size, spb))
                            || bin.beat < start - span
                        {
                            break;
                        }
                        previous = bin.beat;
                        let end = bin.beat + size / if bin.spb > 0.0 { bin.spb } else { spb };
                        if end > start {
                            place(
                                current,
                                (bin.beat - start) / span,
                                (end - start) / span,
                                0,
                                play,
                                bin.range,
                            );
                        }
                        if bin.beat < start {
                            place(
                                current,
                                (bin.beat - (start - span)) / span,
                                (end - (start - span)) / span,
                                1,
                                play,
                                bin.range,
                            );
                        }
                    }
                }
            } else if let Some(head) = raw_head {
                let samples = span_samples.round().max(1.0) as u32;
                let start = newest
                    .sample
                    .wrapping_add(size as u32)
                    .wrapping_sub(samples);
                for column in 0..COLUMNS {
                    let from = (u64::from(samples) * column as u64 / COLUMNS as u64) as u32;
                    let to = ((u64::from(samples) * (column + 1) as u64 / COLUMNS as u64) as u32)
                        .max(from + 1);
                    if let Some(range) = read_raw(
                        raw,
                        head,
                        start.wrapping_add(from),
                        start.wrapping_add(to),
                        selection,
                    ) {
                        put(current, column, range, 0.0);
                    }
                }
            } else {
                let bins = (span_samples / size).max(1.0) as usize;
                for offset in 0..depth.min(bins) {
                    let bin = recent(offset);
                    if bin.flags & 7 != selection {
                        break;
                    }
                    place(
                        current,
                        1.0 - (offset + 1) as f64 / bins as f64,
                        1.0 - offset as f64 / bins as f64,
                        0,
                        1.0,
                        bin.range,
                    );
                }
            }
        }
        output[..count].copy_from_slice(&current[..count]);
        count
    }
}

fn read_raw(raw: &[Vec<f32>], head: u32, from: u32, to: u32, selection: u32) -> Option<[f32; 4]> {
    let start = head.wrapping_sub(from) as usize;
    let end = head.wrapping_sub(to) as usize;
    if end >= start || start > RING - 16 {
        return None;
    }
    let mut range = [1.0e9_f32, -1.0e9, 1.0e9, -1.0e9];
    for index in (RING - start)..(RING - end) {
        for pair in 0..2 {
            let value = select(
                raw,
                pair * 2,
                index,
                selection & 4 != 0,
                (selection & 3) as usize,
            );
            range[pair * 2] = range[pair * 2].min(value);
            range[pair * 2 + 1] = range[pair * 2 + 1].max(value);
        }
    }
    Some(range)
}

fn put(output: &mut [f32], column: usize, range: [f32; 4], age: f32) {
    let from = HEADER + column * 5;
    let values = &mut output[from..from + 5];
    if values[4].is_nan() {
        values[..4].copy_from_slice(&range);
        values[4] = age;
    } else {
        for (pair, [low, high]) in range.as_chunks::<2>().0.iter().enumerate() {
            values[pair * 2] = values[pair * 2].min(*low);
            values[pair * 2 + 1] = values[pair * 2 + 1].max(*high);
        }
    }
}

fn place(output: &mut [f32], from: f64, to: f64, age: usize, play: f64, range: [f32; 4]) {
    if to <= 0.0 || from >= 1.0 {
        return;
    }
    let a = (from.max(0.0) * COLUMNS as f64) as usize;
    let b = (((to * COLUMNS as f64).ceil() as usize).saturating_sub(1)).clamp(a, COLUMNS - 1);
    let a = if age == 1 {
        a.max((play * COLUMNS as f64).ceil() as usize)
    } else {
        a
    };
    for column in a..=b {
        put(output, column, range, age as f32);
    }
}
