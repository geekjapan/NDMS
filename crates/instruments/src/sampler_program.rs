// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::ops::{Range, RangeInclusive};

use crate::dsp::VOICES;
use crate::{InstrumentError, decode_params};

pub(super) const STRETCH_RATIO: RangeInclusive<f64> = 0.1..=10.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Policy {
    #[default]
    Trigger,
    Gate,
    Thru,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Playback {
    #[default]
    Repitch,
    Stretch,
    Sync,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoopMode {
    #[default]
    Off,
    Forward,
    PingPong,
}

impl LoopMode {
    pub fn from_index(value: u32) -> Result<Self, InstrumentError> {
        match value {
            0 => Ok(Self::Off),
            1 => Ok(Self::Forward),
            2 => Ok(Self::PingPong),
            _ => Err(InstrumentError::Invalid("sampler loop mode")),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub sliced: bool,
    pub playback: Playback,
    pub source_bpm: f64,
    pub warp_mode: usize,
    pub formant: f32,
    warp: Vec<[f64; 2]>,
    pub one_shot_pad: bool,
    pub policy: Policy,
    pub loop_mode: LoopMode,
    pub voice_limit: usize,
    pub fade_in: f64,
    pub fade_out: f64,
    pub first_note: u8,
    cuts: Vec<i64>,
}

impl Default for Program {
    fn default() -> Self {
        Self {
            sliced: false,
            playback: Playback::Repitch,
            source_bpm: 0.0,
            warp_mode: 0,
            formant: 0.0,
            warp: Vec::new(),
            one_shot_pad: false,
            policy: Policy::Trigger,
            loop_mode: LoopMode::Off,
            voice_limit: VOICES,
            fade_in: f64::from(0.001_f32),
            fade_out: f64::from(0.001_f32),
            first_note: 36,
            cuts: Vec::new(),
        }
    }
}

impl Program {
    /// Strict check for incoming edits and callers that access the binary header directly.
    pub fn validate_state(bytes: &[u8]) -> Result<(), InstrumentError> {
        Self::decode(bytes, &mut [0.; crate::sampler::PARAMETERS.len()]).map(drop)
    }

    pub fn decode(bytes: &[u8], parameters: &mut [f32]) -> Result<(Self, usize), InstrumentError> {
        let header = match bytes.get(..4) {
            Some(b"SLC1") => 24,
            Some(b"SLC2") => 48,
            _ => return Err(InstrumentError::Invalid("sampler state magic")),
        };
        if bytes.len() < header {
            return Err(InstrumentError::Invalid("truncated sampler header"));
        }

        let u32_at = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let u64_at = |offset| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
        let flags = u32_at(4);
        let first_note = u32_at(8);
        let count = u32_at(12) as usize;
        let bpm = f64::from_bits(u64_at(16));
        if first_note > 127 || count > 63 || (bpm != 0.0 && !(20.0..=400.0).contains(&bpm)) {
            return Err(InstrumentError::Invalid("sampler program bounds"));
        }
        let mut program = Self {
            first_note: first_note as u8,
            sliced: flags & 1 != 0,
            source_bpm: bpm,
            ..Self::default()
        };
        let (playback, warp_count) = if header == 24 {
            if flags & 2 != 0 {
                program.policy = Policy::Gate;
            }
            (flags >> 2, 0)
        } else {
            program.policy = match (flags >> 1) & 3 {
                0 => Policy::Trigger,
                1 => Policy::Gate,
                2 => Policy::Thru,
                _ => return Err(InstrumentError::Invalid("sampler slice policy")),
            };
            program.loop_mode = LoopMode::from_index((flags >> 5) & 3)?;
            program.one_shot_pad = flags & (1 << 10) != 0;
            let voice_limit = u32_at(24);
            let warp_count = u32_at(28) as usize;
            let fade_in = f32::from_bits(u32_at(32));
            let fade_out = f32::from_bits(u32_at(36));
            let formant = f32::from_bits(u32_at(40));
            // Both Nota decoders ignore unused flag bits and the reserved word at offset 44.
            if (flags >> 7) & 7 > 4
                || voice_limit as usize > VOICES
                || warp_count > 64
                || !(0.0..=0.5).contains(&fade_in)
                || !(0.0..=0.5).contains(&fade_out)
                || !(-12.0..=12.0).contains(&formant)
            {
                return Err(InstrumentError::Invalid("sampler v2 program bounds"));
            }
            program.voice_limit = if voice_limit == 0 {
                VOICES
            } else {
                voice_limit as usize
            };
            program.warp_mode = ((flags >> 7) & 7) as usize;
            program.formant = formant;
            program.fade_in = fade_in.into();
            program.fade_out = fade_out.into();
            ((flags >> 3) & 3, warp_count)
        };
        program.playback = match playback {
            0 => Playback::Repitch,
            1 => Playback::Stretch,
            2 => Playback::Sync,
            _ => return Err(InstrumentError::Invalid("sampler playback mode")),
        };
        let warp_start = header + count * 8;
        let params_start = warp_start + warp_count * 16;
        if bytes.len() < params_start {
            return Err(InstrumentError::Invalid("truncated sampler program"));
        }
        let mut last = 0;
        for offset in (header..warp_start).step_by(8) {
            let frame = (u64_at(offset) as i64)
                .checked_abs()
                .filter(|&frame| frame > last)
                .ok_or(InstrumentError::Invalid("unordered sampler cuts"))?;
            last = frame;
            program.cuts.push(u64_at(offset) as i64);
        }
        let (mut last_frame, mut last_beat) = (-1, -1.0);
        for offset in (warp_start..params_start).step_by(16) {
            let frame = u64_at(offset) as i64;
            let beat = f64::from_bits(u64_at(offset + 8));
            if frame <= last_frame || !beat.is_finite() || beat <= last_beat || beat < 0.0 {
                return Err(InstrumentError::Invalid("unordered sampler warp markers"));
            }
            (last_frame, last_beat) = (frame, beat);
            program.warp.push([frame as f64, beat]);
        }
        Ok((
            program,
            decode_params(&bytes[params_start..], parameters, false)?,
        ))
    }

    /// Nota stores manual cuts as positive frames and generated cuts as negative frames.
    pub fn cuts(&self) -> &[i64] {
        &self.cuts
    }

    pub fn set_cuts(&mut self, cuts: Vec<i64>) {
        self.cuts = cuts;
    }

    pub fn warp_markers(&self) -> &[[f64; 2]] {
        &self.warp
    }

    pub fn set_warp_markers(&mut self, markers: Vec<[f64; 2]>) {
        self.warp = markers;
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let mut bytes = b"SLC2".to_vec();
        let flags = u32::from(self.sliced)
            | ((self.policy as u32) << 1)
            | ((self.playback as u32) << 3)
            | ((self.loop_mode as u32) << 5)
            | ((self.warp_mode as u32) << 7)
            | (u32::from(self.one_shot_pad) << 10);
        for word in [flags, self.first_note.into(), self.cuts.len() as u32] {
            bytes.extend(word.to_le_bytes());
        }
        bytes.extend(self.source_bpm.to_le_bytes());
        for word in [
            self.voice_limit as u32,
            self.warp.len() as u32,
            (self.fade_in as f32).to_bits(),
            (self.fade_out as f32).to_bits(),
            self.formant.to_bits(),
            0,
        ] {
            bytes.extend(word.to_le_bytes());
        }
        for cut in &self.cuts {
            bytes.extend(cut.to_le_bytes());
        }
        for &[frame, beat] in &self.warp {
            bytes.extend((frame as i64).to_le_bytes());
            bytes.extend(beat.to_le_bytes());
        }
        bytes
    }

    // Bidirectional piecewise linear source warp. Extrapolate at source BPM
    // beyond the markers, as Nota does for start/end trim and reverse playback.
    fn warp_position(&self, value: f64, axis: usize, slope: f64) -> f64 {
        let other = 1 - axis;
        let index = self.warp.partition_point(|marker| marker[axis] <= value);
        if index == 0 || index == self.warp.len() {
            let marker = self.warp[index.saturating_sub(1)];
            return marker[other] + (value - marker[axis]) * slope;
        }
        let a = self.warp[index - 1];
        let b = self.warp[index];
        let fraction = (value - a[axis]) / (b[axis] - a[axis]);
        a[other] + fraction * (b[other] - a[other])
    }

    /// Whether Sync can follow every marker segment without clamping its speed.
    pub fn supports_sync_tempo(&self, source_rate: u32, tempo: RangeInclusive<f64>) -> bool {
        self.warp.array_windows().all(|[a, b]| {
            let frames_per_beat = (b[0] - a[0]) / (b[1] - a[1]);
            let speed = frames_per_beat / (60.0 * f64::from(source_rate));
            STRETCH_RATIO.contains(&(speed * tempo.start()))
                && STRETCH_RATIO.contains(&(speed * tempo.end()))
        })
    }

    pub fn stretch_ratio(
        &self,
        rates: (f64, f64),
        samples_per_beat: f64,
        position: f64,
        direction: f64,
        chunk: usize,
    ) -> f64 {
        self.next_stretch_ratio(
            rates,
            samples_per_beat,
            position,
            direction,
            chunk,
            &mut None,
        )
    }

    pub(super) fn next_stretch_ratio(
        &self,
        (source_rate, output_rate): (f64, f64),
        samples_per_beat: f64,
        position: f64,
        direction: f64,
        chunk: usize,
        warp_beat: &mut Option<f64>,
    ) -> f64 {
        let bpm = if self.source_bpm > 0.0 {
            self.source_bpm
        } else {
            120.0
        };
        let nominal_spb = output_rate * 60.0 / bpm;
        let spb = if self.playback == Playback::Sync {
            samples_per_beat
        } else {
            nominal_spb
        };
        if self.sliced || self.warp.len() < 2 {
            return if self.source_bpm == 0.0 {
                1.0
            } else {
                nominal_spb / spb
            };
        }
        let source_frames_per_beat = if self.source_bpm > 0.0 {
            source_rate * 60.0 / bpm
        } else {
            spb * source_rate / output_rate
        };
        // Sampler.cpp advances musical time independently of the speed-limited PCM cursor.
        let base = self.warp[0][1];
        let beat = warp_beat.get_or_insert_with(|| {
            self.warp_position(position, 0, source_frames_per_beat.recip()) - base
        });
        let first = self.warp_position(base + *beat, 1, source_frames_per_beat);
        *beat += direction * (chunk as f64 / spb);
        let next = self.warp_position(base + *beat, 1, source_frames_per_beat);
        ((next - first) * direction / (chunk as f64 * (source_rate / output_rate)))
            .clamp(*STRETCH_RATIO.start(), *STRETCH_RATIO.end())
    }

    /// Ordered, non-overlapping source regions for MIDI and Drum Rack export.
    pub fn slice_regions(&self, range: Range<usize>) -> impl Iterator<Item = (u8, Range<usize>)> {
        let cuts = self
            .cuts
            .iter()
            .map(|cut| cut.unsigned_abs())
            .filter_map(|frame| usize::try_from(frame).ok())
            .filter(move |&frame| range.start < frame && frame < range.end);
        let first = usize::from(self.first_note).min(127 - cuts.clone().count());
        std::iter::once(range.start)
            .chain(cuts.clone())
            .zip(cuts.chain(std::iter::once(range.end)))
            .enumerate()
            .map(move |(i, (start, end))| ((first + i) as u8, start..end))
    }

    /// Convert the program to a rack pad whose PCM starts at the slice boundary.
    pub fn rack_pad(&self, range: Range<usize>) -> Self {
        let mut pad = self.clone();
        pad.sliced = false;
        pad.one_shot_pad = self.policy != Policy::Gate;
        pad.first_note = 60;
        pad.cuts.clear();

        if let [first, .., last] = self.warp.as_slice() {
            let start = range.start as f64;
            let end = range.end as f64;
            pad.warp
                .retain(|&[frame, _]| start <= frame && frame <= end);
            // Add a boundary marker where trimming drops one side of a warp segment.
            if first[0] < start
                && start < last[0]
                && pad.warp.first().is_none_or(|marker| marker[0] > start)
            {
                pad.warp
                    .insert(0, [start, self.warp_position(start, 0, 0.0)]);
            }
            if first[0] < end
                && end < last[0]
                && pad.warp.last().is_none_or(|marker| marker[0] < end)
            {
                pad.warp.push([end, self.warp_position(end, 0, 0.0)]);
            }
            let first_beat = pad.warp.first().map_or(0.0, |marker| marker[1]);
            for [frame, beat] in &mut pad.warp {
                *frame -= start;
                *beat -= first_beat;
            }
        } else {
            pad.warp.clear();
        }
        pad
    }

    pub fn region(&self, pitch: u8, range: Range<f64>, reverse: bool) -> Option<Range<f64>> {
        let cuts = self
            .cuts
            .iter()
            .map(|cut| cut.abs() as f64)
            .filter(|&cut| range.contains(&cut) && cut > range.start);
        let count = cuts.clone().count() + 1;
        let base = (self.first_note as usize).min(128 - count);
        let index = usize::from(pitch).checked_sub(base)?;
        if index >= count {
            return None;
        }
        let start = if index == 0 || (self.policy == Policy::Thru && reverse) {
            range.start
        } else {
            cuts.clone().nth(index - 1)?
        };
        let end = if self.policy == Policy::Thru && !reverse {
            range.end
        } else {
            cuts.clone().nth(index).unwrap_or(range.end)
        };
        Some(start..end)
    }
}
