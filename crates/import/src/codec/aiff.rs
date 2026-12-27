// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};

use super::{AudioMetadata, InputFormat};
use crate::ImportError;

pub(super) struct AiffReader {
    input: BufReader<File>,
    data_offset: u64,
    sample_bytes: usize,
    metadata: AudioMetadata,
}

impl AiffReader {
    pub(super) fn open(file: File) -> Result<Self, ImportError> {
        let size = file.metadata()?.len();
        let mut input = BufReader::new(file);
        let header = read_bytes::<12>(&mut input)?;
        if &header[..4] != b"FORM" || &header[8..] != b"AIFF" {
            return Err(ImportError::Unsupported("expected uncompressed AIFF"));
        }
        let end = 8 + u64::from(be_u32(&header[4..8]));
        if end != size {
            return Err(ImportError::InvalidAudio("inconsistent AIFF FORM length"));
        }

        let mut common = None;
        let mut sound = None;
        let mut offset = 12;
        while offset < end {
            if end - offset < 8 {
                return Err(ImportError::InvalidAudio("truncated AIFF chunk header"));
            }
            let header = read_bytes::<8>(&mut input)?;
            let len = u64::from(be_u32(&header[4..]));
            let payload = offset + 8;
            offset = payload + len + len % 2;
            if offset > end {
                return Err(ImportError::InvalidAudio("truncated AIFF chunk or padding"));
            }
            match &header[..4] {
                b"COMM" if common.is_none() && len == 18 => {
                    common = Some(read_bytes::<18>(&mut input)?);
                }
                b"SSND" if sound.is_none() && len >= 8 => {
                    let fields = read_bytes::<8>(&mut input)?;
                    let skip = u64::from(be_u32(&fields[..4]));
                    if skip > len - 8 {
                        return Err(ImportError::InvalidAudio("invalid AIFF sound offset"));
                    }
                    sound = Some((payload + 8 + skip, len - 8 - skip));
                }
                b"COMM" | b"SSND" => {
                    return Err(ImportError::InvalidAudio("invalid or duplicate AIFF chunk"));
                }
                _ => {}
            }
            input.seek(SeekFrom::Start(offset))?;
        }

        let common = common.ok_or(ImportError::InvalidAudio("missing AIFF common chunk"))?;
        let (data_offset, data_len) =
            sound.ok_or(ImportError::InvalidAudio("missing AIFF sound chunk"))?;
        let channels = u16::from_be_bytes(common[..2].try_into().unwrap());
        if !matches!(channels, 1 | 2) {
            return Err(ImportError::Unsupported("expected mono or stereo"));
        }
        let frames = u64::from(be_u32(&common[2..6]));
        let bits = u16::from_be_bytes(common[6..8].try_into().unwrap());
        if !matches!(bits, 8 | 16 | 24 | 32) {
            return Err(ImportError::Unsupported("unsupported AIFF PCM bit depth"));
        }
        let sample_bytes = usize::from(bits / 8);
        if frames == 0 || frames * u64::from(channels) * sample_bytes as u64 != data_len {
            return Err(ImportError::InvalidAudio("inconsistent AIFF frame count"));
        }
        Ok(Self {
            input,
            data_offset,
            sample_bytes,
            metadata: AudioMetadata {
                format: InputFormat::Aiff,
                channels,
                sample_rate: sample_rate(&common[8..])?,
                frames: Some(frames),
                delay_frames: None,
                padding_frames: None,
            },
        })
    }

    pub(super) fn metadata(&self) -> AudioMetadata {
        self.metadata
    }

    pub(super) fn read_frames(
        &mut self,
        start: u64,
        out: &mut [[f32; 2]],
    ) -> Result<usize, ImportError> {
        let remaining = self.metadata.frames.unwrap().saturating_sub(start);
        let count = remaining.min(out.len() as u64) as usize;
        if count == 0 {
            return Ok(0);
        }

        let stride = self.sample_bytes * usize::from(self.metadata.channels);
        self.input
            .seek(SeekFrom::Start(self.data_offset + start * stride as u64))?;
        let mut buffer = [0; 8192];
        for output in out[..count].chunks_mut(buffer.len() / stride) {
            let bytes = &mut buffer[..output.len() * stride];
            self.input.read_exact(bytes)?;
            for (samples, frame) in bytes.chunks_exact(stride).zip(output) {
                let left = signed_pcm(&samples[..self.sample_bytes]);
                let right = signed_pcm(&samples[stride - self.sample_bytes..]);
                *frame = [left, right];
            }
        }
        Ok(count)
    }
}

fn sample_rate(bytes: &[u8]) -> Result<u32, ImportError> {
    let exponent = u16::from_be_bytes(bytes[..2].try_into().unwrap());
    let significand = u64::from_be_bytes(bytes[2..].try_into().unwrap());
    // Accept normalized positive values whose integer part fits the project rate type.
    if (0x3fff..=0x401e).contains(&exponent) && significand.leading_zeros() == 0 {
        let shift = 63 + 16383 - exponent;
        if significand.trailing_zeros() >= u32::from(shift) {
            return Ok((significand >> shift) as u32);
        }
    }
    Err(ImportError::InvalidAudio("invalid AIFF sample rate"))
}

fn signed_pcm(bytes: &[u8]) -> f32 {
    let mut sample = [0; 4];
    sample[..bytes.len()].copy_from_slice(bytes);
    i32::from_be_bytes(sample) as f32 / 2147483648.0
}

fn read_bytes<const N: usize>(input: &mut impl Read) -> Result<[u8; N], ImportError> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes.try_into().unwrap())
}
