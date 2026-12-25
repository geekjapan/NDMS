// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::ops::Range;

use crate::dsp::VOICES;
use crate::{InstrumentError, decode_params};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Policy {
    #[default]
    Trigger,
    Gate,
    Thru,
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

pub struct Program {
    pub sliced: bool,
    pub one_shot_pad: bool,
    pub policy: Policy,
    pub loop_mode: LoopMode,
    pub voice_limit: usize,
    pub fade_in: f64,
    pub fade_out: f64,
    first_note: u8,
    cuts: Vec<f64>,
}

impl Default for Program {
    fn default() -> Self {
        Self {
            sliced: false,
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
            if flags >> 11 != 0
                || (flags >> 7) & 7 > 4
                || voice_limit as usize > VOICES
                || warp_count > 64
                || !(0.0..=0.5).contains(&fade_in)
                || !(0.0..=0.5).contains(&fade_out)
                || !(-12.0..=12.0).contains(&formant)
                || u32_at(44) != 0
            {
                return Err(InstrumentError::Invalid("sampler v2 program bounds"));
            }
            program.voice_limit = if voice_limit == 0 {
                VOICES
            } else {
                voice_limit as usize
            };
            program.fade_in = fade_in.into();
            program.fade_out = fade_out.into();
            ((flags >> 3) & 3, warp_count)
        };
        match playback {
            0 => {}
            1 | 2 => {
                return Err(InstrumentError::Unsupported(
                    "sampler Stretch or Sync playback",
                ));
            }
            _ => return Err(InstrumentError::Invalid("sampler playback mode")),
        }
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
            program.cuts.push(frame as f64);
        }
        let (mut last_frame, mut last_beat) = (-1, -1.0);
        for offset in (warp_start..params_start).step_by(16) {
            let frame = u64_at(offset) as i64;
            let beat = f64::from_bits(u64_at(offset + 8));
            if frame <= last_frame || !beat.is_finite() || beat <= last_beat || beat < 0.0 {
                return Err(InstrumentError::Invalid("unordered sampler warp markers"));
            }
            (last_frame, last_beat) = (frame, beat);
        }
        Ok((
            program,
            decode_params(&bytes[params_start..], parameters, false)?,
        ))
    }

    pub fn region(&self, pitch: u8, range: Range<f64>, reverse: bool) -> Option<Range<f64>> {
        let cuts = self
            .cuts
            .iter()
            .copied()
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
