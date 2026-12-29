// SPDX-License-Identifier: AGPL-3.0-only

mod resample;
mod scratch;
mod wav;

pub use scratch::ScratchAudio;
use std::{fmt, io};
pub use wav::{DiskAudio, Encoding as WavEncoding, WavReader};

/// Only signed zeros are silent. Keep subnormals and non-finite samples on the normal path.
#[inline]
pub fn is_silent(frames: &[[f32; 2]]) -> bool {
    let Some((&first, tail)) = frames.split_first() else {
        return true;
    };
    let magnitude = |[l, r]: [f32; 2]| (l.to_bits() | r.to_bits()) & 0x7fff_ffff;
    magnitude(first) == 0 && tail.iter().fold(0, |bits, frame| bits | magnitude(*frame)) == 0
}

/// Audio frames in left/right order. A decoded mono sample fills both channels.
#[derive(Clone, Debug)]
pub struct Audio<Rate = u32> {
    pub sample_rate: Rate,
    pub frames: Vec<[f32; 2]>,
}

#[derive(Clone, Copy, Debug)]
pub enum OutputFormat {
    /// Stereo IEEE float32 WAV.
    Wav,
    /// Stereo PCM16 WAV without dither.
    Pcm16,
    /// Headerless interleaved stereo little-endian float32.
    F32le,
}

#[derive(Debug)]
pub enum MediaError {
    Io(io::Error),
    InvalidWav(&'static str),
    UnsupportedWav(&'static str),
    InvalidSampleRate(u32),
    NonFiniteSample { frame: usize, channel: usize },
    FrameCountMismatch,
    TooLarge,
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::InvalidWav(reason) => write!(f, "invalid WAV: {reason}"),
            Self::UnsupportedWav(reason) => write!(f, "unsupported WAV: {reason}"),
            Self::InvalidSampleRate(rate) => write!(f, "invalid sample rate: {rate}"),
            Self::NonFiniteSample { frame, channel } => {
                write!(f, "non-finite sample at frame {frame}, channel {channel}")
            }
            Self::FrameCountMismatch => {
                f.write_str("iterator did not yield the declared frame count")
            }
            Self::TooLarge => f.write_str("audio exceeds the size or allocation limit"),
        }
    }
}

impl std::error::Error for MediaError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for MediaError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl Audio {
    pub fn validate(&self) -> Result<(), MediaError> {
        if self.sample_rate == 0 {
            return Err(MediaError::InvalidSampleRate(self.sample_rate));
        }
        for (frame, samples) in self.frames.iter().enumerate() {
            validate_frame(*samples, frame)?;
        }
        Ok(())
    }
}

fn validate_frame<const N: usize>(samples: [f32; N], frame: usize) -> Result<(), MediaError> {
    for (channel, sample) in samples.into_iter().enumerate() {
        if !sample.is_finite() {
            return Err(MediaError::NonFiniteSample { frame, channel });
        }
    }
    Ok(())
}

fn allocate_frames(count: usize) -> Result<Vec<[f32; 2]>, MediaError> {
    let mut frames = Vec::new();
    frames
        .try_reserve_exact(count)
        .map_err(|_| MediaError::TooLarge)?;
    Ok(frames)
}
