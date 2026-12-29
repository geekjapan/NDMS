// SPDX-License-Identifier: AGPL-3.0-only
//! Microsoft and IMA ADPCM, the block-coded WAV kinds that Nota reads through dr_wav
//! (WavCodec.cpp:42-78). A block starts with the state of the decoder, so any block can be
//! read on its own.

use crate::MediaError;

const DAMAGED: MediaError = MediaError::InvalidWav("damaged ADPCM block");

const MS_COEFFICIENTS: [[i32; 2]; 7] = [
    [256, 0],
    [512, -256],
    [0, 0],
    [192, 64],
    [240, 0],
    [460, -208],
    [392, -232],
];
const MS_ADAPTATION: [i32; 16] = [
    230, 230, 230, 230, 307, 409, 512, 614, 768, 614, 512, 409, 307, 230, 230, 230,
];
const IMA_INDEX: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];
const IMA_STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Microsoft,
    Ima,
}

/// Blocks of `align` bytes for one or two channels.
#[derive(Debug, Clone, Copy)]
pub(super) struct Blocks {
    kind: Kind,
    channels: usize,
    align: usize,
}

impl Blocks {
    pub(super) fn new(kind: Kind, channels: u16, align: u16) -> Result<Self, MediaError> {
        let blocks = Self {
            kind,
            channels: usize::from(channels),
            align: usize::from(align),
        };
        let payload = blocks.align.checked_sub(blocks.header());
        if payload.is_none_or(|bytes| kind == Kind::Ima && bytes % (4 * blocks.channels) != 0) {
            return Err(MediaError::InvalidWav("invalid ADPCM block size"));
        }
        Ok(blocks)
    }

    fn header(self) -> usize {
        self.channels
            * match self.kind {
                Kind::Microsoft => 7,
                Kind::Ima => 4,
            }
    }

    /// Frames in a block of which `bytes` are present.
    fn frames_in(self, bytes: usize) -> usize {
        let Some(payload) = bytes.checked_sub(self.header()) else {
            return 0;
        };
        match self.kind {
            Kind::Microsoft => 2 + payload * 2 / self.channels,
            Kind::Ima => 1 + payload / (4 * self.channels) * 8,
        }
    }

    pub(super) fn frames(self, bytes: usize) -> usize {
        bytes / self.align * self.frames_in(self.align) + self.frames_in(bytes % self.align)
    }

    /// The bytes of the block that holds `frame`, and the place of the frame in it.
    pub(super) fn locate(self, frame: usize, bytes: usize) -> (std::ops::Range<usize>, usize) {
        let frames = self.frames_in(self.align);
        let start = frame / frames * self.align;
        (start..bytes.min(start + self.align), frame % frames)
    }

    /// Replace `out` with the frames of one block. Mono fills both sides.
    pub(super) fn decode(self, block: &[u8], out: &mut Vec<[i16; 2]>) -> Result<(), MediaError> {
        out.clear();
        if block.len() < self.header() {
            return Err(DAMAGED);
        }
        out.resize(self.frames_in(block.len()), [0; 2]);
        for channel in 0..self.channels {
            match self.kind {
                Kind::Microsoft => self.microsoft(block, channel, out)?,
                Kind::Ima => self.ima(block, channel, out)?,
            }
        }
        if self.channels == 1 {
            for frame in out {
                frame[1] = frame[0];
            }
        }
        Ok(())
    }

    fn microsoft(
        self,
        block: &[u8],
        channel: usize,
        out: &mut [[i16; 2]],
    ) -> Result<(), MediaError> {
        let field = |index: usize| {
            let at = self.channels * (2 * index - 1) + 2 * channel;
            i16::from_le_bytes([block[at], block[at + 1]])
        };
        let [first, second] = *MS_COEFFICIENTS
            .get(usize::from(block[channel]))
            .ok_or(DAMAGED)?;
        let mut delta = i32::from(field(1));
        let mut last = i32::from(field(2));
        let mut earlier = i32::from(field(3));
        out[0][channel] = earlier as i16;
        out[1][channel] = last as i16;
        let codes = &block[self.header()..];
        for (index, frame) in out[2..].iter_mut().enumerate() {
            let at = index * self.channels + channel;
            let code = if at.is_multiple_of(2) {
                codes[at / 2] >> 4
            } else {
                codes[at / 2] & 15
            };
            let signed = (i32::from(code) ^ 8) - 8;
            let predicted = (last * first + earlier * second) >> 8;
            let sample = clamp(predicted + signed * delta);
            // Loud codes triple the step each time, so a damaged file needs an upper limit.
            delta = ((MS_ADAPTATION[usize::from(code)] * delta) >> 8).clamp(16, i32::MAX / 768);
            earlier = last;
            last = sample;
            frame[channel] = sample as i16;
        }
        Ok(())
    }

    fn ima(self, block: &[u8], channel: usize, out: &mut [[i16; 2]]) -> Result<(), MediaError> {
        let header = &block[4 * channel..];
        let mut sample = i32::from(i16::from_le_bytes([header[0], header[1]]));
        let mut index = i32::from(header[2]);
        if index as usize >= IMA_STEPS.len() {
            return Err(DAMAGED);
        }
        out[0][channel] = sample as i16;
        let groups = block[self.header()..].chunks_exact(4 * self.channels);
        let codes = groups
            .flat_map(|group| &group[4 * channel..4 * channel + 4])
            .flat_map(|byte| [byte & 15, byte >> 4]);
        for (frame, code) in out[1..].iter_mut().zip(codes) {
            let step = IMA_STEPS[index as usize];
            let mut change = step >> 3;
            for (bit, part) in [(1, step >> 2), (2, step >> 1), (4, step)] {
                if code & bit != 0 {
                    change += part;
                }
            }
            sample = clamp(if code & 8 == 0 {
                sample + change
            } else {
                sample - change
            });
            index = (index + IMA_INDEX[usize::from(code & 7)]).clamp(0, 88);
            frame[channel] = sample as i16;
        }
        Ok(())
    }
}

fn clamp(sample: i32) -> i32 {
    sample.clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}
