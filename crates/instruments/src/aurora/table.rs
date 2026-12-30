// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from Nota ea4778c2 WavetableSynth.cpp, WavetableParams.cpp and WavetableAsset.cpp.

use std::f64::consts::TAU;
use std::sync::{Arc, OnceLock};

use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::{InstrumentError, optional};

pub(super) const SIZE: usize = 2048;
const LEVELS: usize = 10;
pub(super) const BUILTIN_FRAMES: usize = 16;
pub(super) const MAX_FRAMES: usize = 256;
pub(super) const TAG: &[u8; 4] = b"AWT1";

pub(super) struct Table {
    frames: usize,
    levels: [Vec<f32>; LEVELS],
}

impl Table {
    fn new(base: Vec<f32>, frames: usize) -> Result<Self, InstrumentError> {
        if base.len() != frames * SIZE
            || base
                .iter()
                .any(|sample| !sample.is_finite() || sample.abs() > f32::MAX / 65_536.0)
        {
            return Err(InstrumentError::Invalid("Aurora table samples"));
        }
        let mut levels: [Vec<f32>; LEVELS] = std::array::from_fn(|k| {
            if k == 0 {
                Vec::new()
            } else {
                Vec::with_capacity(frames * mip_len(k))
            }
        });
        let mut spectrum = vec![[0.0; 2]; SIZE];
        let mut inverse = Vec::with_capacity(SIZE);
        for frame in base.chunks_exact(SIZE) {
            for (bin, sample) in spectrum.iter_mut().zip(frame) {
                *bin = [f64::from(*sample), 0.0];
            }
            fft(&mut spectrum, false);
            for (k, level) in levels.iter_mut().enumerate().skip(1) {
                let len = mip_len(k);
                let harmonics = (SIZE / 2) >> k;
                inverse.resize(len, [0.0; 2]);
                inverse.fill([0.0; 2]);
                inverse[0][0] = spectrum[0][0];
                for i in 1..harmonics.min(len / 2) {
                    let [real, imaginary] = spectrum[i];
                    inverse[i] = [real, imaginary];
                    inverse[len - i] = [real, -imaginary];
                }
                fft(&mut inverse, true);
                level.extend(inverse.iter().map(|bin| (bin[0] / SIZE as f64) as f32));
            }
        }
        levels[0] = base;
        Ok(Self { frames, levels })
    }

    pub(super) fn morph(&self, position: f32, effective_increment: f64) -> Morph<'_> {
        let mut level = 0;
        while level < LEVELS - 1 && (((SIZE / 2) >> level) as f64) * effective_increment > 0.45 {
            level += 1;
        }
        Morph::new(&self.levels[level], self.frames, mip_len(level), position)
    }
}

fn mip_len(level: usize) -> usize {
    ((2 * SIZE) >> level).clamp(256, SIZE)
}

fn fft(values: &mut [[f64; 2]], inverse: bool) {
    let n = values.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n / 2;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            values.swap(i, j);
        }
    }
    let mut span = 2;
    while span <= n {
        let (sine, cosine) = ((if inverse { TAU } else { -TAU }) / span as f64).sin_cos();
        let half = span / 2;
        for group in values.chunks_exact_mut(span) {
            let (left, right) = group.split_at_mut(half);
            let (mut wr, mut wi) = (1.0, 0.0);
            for (left, right) in left.iter_mut().zip(right) {
                let [ur, ui] = *left;
                let [rr, ri] = *right;
                let (vr, vi) = (rr * wr - ri * wi, rr * wi + ri * wr);
                *left = [ur + vr, ui + vi];
                *right = [ur - vr, ui - vi];
                (wr, wi) = (wr * cosine - wi * sine, wr * sine + wi * cosine);
            }
        }
        span *= 2;
    }
}

pub(super) struct Morph<'a> {
    frames: [&'a [f32]; 2],
    fraction: f32,
}

impl<'a> Morph<'a> {
    fn new(samples: &'a [f32], count: usize, len: usize, position: f32) -> Self {
        let position = position * (count - 1) as f32;
        let start = position as usize;
        let end = (start + 1).min(count - 1);
        let frame = |i| &samples[i * len..(i + 1) * len];
        Self {
            frames: [frame(start), frame(end)],
            fraction: position - start as f32,
        }
    }

    pub(super) fn read(&self, phase: f64) -> f32 {
        let len = self.frames[0].len();
        let index = phase * len as f64;
        let from = (index as usize) & (len - 1);
        let to = (from + 1) & (len - 1);
        let fraction = (index - index.floor()) as f32;
        let [a, b] = self
            .frames
            .map(|frame| frame[from] + (frame[to] - frame[from]) * fraction);
        a + (b - a) * self.fraction
    }
}

pub(super) fn builtin_morph(tables: &[f32], bank: usize, position: f32) -> Morph<'_> {
    let width = BUILTIN_FRAMES * SIZE;
    Morph::new(
        &tables[width * bank..width * (bank + 1)],
        BUILTIN_FRAMES,
        SIZE,
        position,
    )
}

fn harmonic(bank: usize, position: f32, n: usize) -> f32 {
    let harmonic = 1.0 / n as f32;
    match bank {
        0 => {
            if n == 1 {
                1.0
            } else {
                position * harmonic
            }
        }
        1 => {
            if n == 1 {
                1.0
            } else if n.is_multiple_of(2) {
                0.0
            } else {
                position * harmonic
            }
        }
        2 => {
            let offset = (n as f32 - (1.0 + position * 16.0)) / (2.0 + position * 3.0);
            (-offset * offset).exp() + if n == 1 { 0.15 } else { 0.0 }
        }
        _ => {
            harmonic
                * (std::f32::consts::PI * n as f32 * (0.25 + 0.75 * position))
                    .cos()
                    .abs()
        }
    }
}

pub(super) fn builtins() -> &'static [f32] {
    static TABLES: OnceLock<Vec<f32>> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut tables = vec![0.0; 4 * BUILTIN_FRAMES * SIZE];
        for (index, frame) in tables.chunks_exact_mut(SIZE).enumerate() {
            let bank = index / BUILTIN_FRAMES;
            let pos = (index % BUILTIN_FRAMES) as f32 / (BUILTIN_FRAMES - 1) as f32;
            let harmonics: [f32; 64] = std::array::from_fn(|i| harmonic(bank, pos, i + 1));
            let mut peak = 1.0e-6_f32;
            for (sample, value) in frame.iter_mut().enumerate() {
                let phase = sample as f64 / SIZE as f64;
                *value = harmonics
                    .iter()
                    .enumerate()
                    .filter(|(_, amp)| **amp > 1.0e-5)
                    .map(|(i, &amp)| f64::from(amp) * (TAU * (i + 1) as f64 * phase).sin())
                    .sum::<f64>() as f32;
                peak = peak.max(value.abs());
            }
            let normalize = 1.0 / peak;
            for value in frame {
                *value *= normalize;
            }
        }
        tables
    })
}

/// Stable Aurora table identity and fallback serial source.
pub fn aurora_table_hash(samples: &[f32]) -> [u8; 16] {
    let mut a = 1469598103934665603_u64;
    let mut b = 1099511628211_u64 ^ 0x9e3779b97f4a7c15;
    for byte in samples.iter().flat_map(|value| value.to_le_bytes()) {
        a = (a ^ u64::from(byte)).wrapping_mul(1099511628211);
        b = (b ^ u64::from(byte))
            .wrapping_mul(0x100000001b3)
            .wrapping_add(0x2545f4914f6cdd1d);
    }
    let mut hash = [0; 16];
    hash[..8].copy_from_slice(&a.to_le_bytes());
    hash[8..].copy_from_slice(&b.to_le_bytes());
    hash
}

pub(super) struct Slot {
    pub(super) active: bool,
    table: Option<Arc<Table>>,
}

impl Slot {
    fn inactive() -> Self {
        Self {
            active: false,
            table: None,
        }
    }

    pub(super) fn serial(&self, saved: &Value) -> u32 {
        self.table.as_ref().map_or(0, |table| {
            saved
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or_else(|| {
                    let hash = aurora_table_hash(&table.levels[0]);
                    u32::from_le_bytes(hash[..4].try_into().unwrap()).max(1)
                })
        })
    }

    pub(super) fn selected(self) -> Option<Arc<Table>> {
        if self.active { self.table } else { None }
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], InstrumentError> {
        let (head, tail) = self
            .0
            .split_at_checked(len)
            .ok_or(InstrumentError::Invalid("truncated Aurora table state"))?;
        self.0 = tail;
        Ok(head)
    }

    fn flag(&mut self) -> Result<bool, InstrumentError> {
        match self.take(1)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(InstrumentError::Invalid("Aurora table state flag")),
        }
    }

    fn u32(&mut self) -> Result<u32, InstrumentError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn name(&mut self) -> Result<&'a str, InstrumentError> {
        let len = u16::from_le_bytes(self.take(2)?.try_into().unwrap());
        std::str::from_utf8(self.take(usize::from(len))?)
            .map_err(|_| InstrumentError::Invalid("Aurora table name"))
    }
}

pub(crate) fn split_parameter_state(bytes: &[u8]) -> Result<(&[u8], &[u8]), InstrumentError> {
    if !bytes.ends_with(TAG) {
        return Ok((bytes, &[]));
    }
    let footer = bytes
        .len()
        .checked_sub(8)
        .ok_or(InstrumentError::Invalid("Aurora state footer"))?;
    let length = u32::from_le_bytes(bytes[footer..footer + 4].try_into().unwrap()) as usize;
    let start = footer
        .checked_sub(length)
        .ok_or(InstrumentError::Invalid("Aurora state length"))?;
    if !bytes[start..footer].starts_with(TAG) {
        return Err(InstrumentError::Invalid("Aurora state tag"));
    }
    Ok(bytes.split_at(start))
}

#[derive(Clone, Copy)]
pub(super) struct StoredTable<'a> {
    pub name: &'a str,
    pub origin: u8,
    pub truncated_length: bool,
    pub truncated_frames: bool,
    pub bytes: &'a [u8],
}

impl StoredTable<'_> {
    pub fn samples(&self) -> impl Iterator<Item = f32> + '_ {
        Self::floats(self.bytes)
    }

    pub fn floats(bytes: &[u8]) -> impl Iterator<Item = f32> + '_ {
        bytes
            .chunks_exact(4)
            .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()))
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct StoredSlot<'a> {
    pub active: bool,
    pub missing: &'a str,
    pub table: Option<StoredTable<'a>>,
}

pub(super) fn decode_state(bytes: &[u8]) -> Result<(&[u8], [StoredSlot<'_>; 2]), InstrumentError> {
    let mut slots = [StoredSlot::default(); 2];
    let (params, trailer) = split_parameter_state(bytes)?;
    if trailer.is_empty() {
        return Ok((params, slots));
    }
    let footer = trailer.len() - 8;
    let trailer = trailer[..footer]
        .strip_prefix(TAG)
        .ok_or(InstrumentError::Invalid("Aurora state tag"))?;
    let mut reader = Reader(trailer);
    if reader.u32()? != 1 {
        return Err(InstrumentError::Unsupported("Aurora table state version"));
    }
    for slot in &mut slots {
        slot.active = reader.flag()?;
    }
    for i in 0..slots.len() {
        let present = reader.flag()?;
        slots[i].missing = reader.name()?;
        if present {
            slots[i].table = if i == 1 && reader.flag()? {
                Some(
                    slots[0]
                        .table
                        .ok_or(InstrumentError::Invalid("missing shared Aurora table"))?,
                )
            } else {
                let name = reader.name()?;
                let origin = reader.take(1)?[0];
                let truncated_length = reader.flag()?;
                let truncated_frames = reader.flag()?;
                let frames = reader.u32()? as usize;
                if !(1..=MAX_FRAMES).contains(&frames) {
                    return Err(InstrumentError::Invalid("Aurora table frame count"));
                }
                let bytes = reader.take(frames * SIZE * 4)?;
                Some(StoredTable {
                    name,
                    origin,
                    truncated_length,
                    truncated_frames,
                    bytes,
                })
            };
        }
    }
    if !reader.0.is_empty() {
        return Err(InstrumentError::Invalid("extra Aurora table state data"));
    }
    Ok((params, slots))
}

pub(super) fn load<'a>(
    doc: &ProjectDocument,
    instrument: &Value,
    state: &'a [u8],
) -> Result<(&'a [u8], [Slot; 2]), InstrumentError> {
    let (params, stored) = decode_state(state)?;
    let mut slots = [Slot::inactive(), Slot::inactive()];
    for (index, raw) in stored.iter().enumerate() {
        slots[index].active = raw.active;
        if let Some(table) = raw.table {
            slots[index].table = if index == 1
                && stored[0]
                    .table
                    .is_some_and(|first| std::ptr::eq(first.bytes, table.bytes))
            {
                slots[0].table.clone()
            } else {
                Some(Arc::new(Table::new(
                    table.samples().collect(),
                    table.bytes.len() / (SIZE * 4),
                )?))
            };
        }
    }
    if let Some(entries) = optional(instrument, "wavetables", Value::as_array)? {
        let mut seen = [false; 2];
        for entry in entries {
            let osc = optional(entry, "osc", Value::as_u64)?.unwrap_or(0) as usize;
            if osc >= slots.len() || seen[osc] {
                return Err(InstrumentError::Invalid("Aurora table oscillator"));
            }
            seen[osc] = true;
            let active = optional(entry, "useCustom", Value::as_bool)?.unwrap_or(true);
            if optional(entry, "missing", Value::as_bool)?.unwrap_or(false) {
                slots[osc] = Slot {
                    active,
                    table: None,
                };
                continue;
            }
            let frames = optional(entry, "frames", Value::as_u64)?.unwrap_or(0);
            if !(1..=MAX_FRAMES as u64).contains(&frames) {
                return Err(InstrumentError::Invalid("Aurora table frame count"));
            }
            let reference = optional(entry, "sample", Value::as_str)?
                .filter(|reference| !reference.is_empty())
                .ok_or(InstrumentError::Invalid("Aurora table sample path"))?;
            let path = doc.resolve_sample(reference)?;
            let (wav, channels) = Audio::read_with_channels(&path)?;
            if channels != 1 && channels != 2 {
                return Err(InstrumentError::Invalid("Aurora table channels"));
            }
            let base = wav.frames.into_iter().map(|[l, r]| 0.5 * (l + r)).collect();
            slots[osc] = Slot {
                active,
                table: Some(Arc::new(Table::new(base, frames as usize)?)),
            };
        }
    }
    Ok((params, slots))
}
