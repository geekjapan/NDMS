// SPDX-License-Identifier: AGPL-3.0-only
// Portable wire formats follow Nota's AsioSampleFormat.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use thiserror::Error;

/// A scalar ASIO wire format supported by the portable converter.
/// The numeric codes are the ASIO wire identifiers, independent of host byte order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum SampleFormat {
    Int16Lsb = 16,
    Int24Lsb = 17,
    Int32Lsb = 18,
    Float32Lsb = 19,
    Float64Lsb = 20,
    Int32Lsb16 = 24,
    Int32Lsb18 = 25,
    Int32Lsb20 = 26,
    Int32Lsb24 = 27,
}

#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferError {
    #[error("ASIO sample buffer or stride cannot hold the requested frames")]
    Bounds,
    #[error("ASIO sample type has no supported scalar width")]
    Unsupported,
}

impl SampleFormat {
    pub fn from_code(code: i32) -> Option<Self> {
        Some(match code {
            16 => Self::Int16Lsb,
            17 => Self::Int24Lsb,
            18 => Self::Int32Lsb,
            19 => Self::Float32Lsb,
            20 => Self::Float64Lsb,
            24 => Self::Int32Lsb16,
            25 => Self::Int32Lsb18,
            26 => Self::Int32Lsb20,
            27 => Self::Int32Lsb24,
            _ => return None,
        })
    }

    pub fn bytes_per_sample(self) -> usize {
        match self {
            Self::Int16Lsb => 2,
            Self::Int24Lsb => 3,
            Self::Float64Lsb => 8,
            _ => 4,
        }
    }

    fn integer_bits(self) -> u32 {
        match self {
            Self::Int16Lsb | Self::Int32Lsb16 => 16,
            Self::Int24Lsb | Self::Int32Lsb24 => 24,
            Self::Int32Lsb18 => 18,
            Self::Int32Lsb20 => 20,
            _ => 32,
        }
    }

    /// Encode one planar wire buffer from a strided f32 channel.
    pub fn encode(
        self,
        input: &[f32],
        stride: usize,
        output: &mut [u8],
        frames: usize,
    ) -> Result<(), BufferError> {
        let width = self.bytes_per_sample();
        check_buffers(input.len(), output.len(), frames, stride, width)?;
        let scale = (1_u64 << (self.integer_bits() - 1)) as f64;
        for (&sample, bytes) in input
            .iter()
            .step_by(stride)
            .zip(output.chunks_exact_mut(width))
            .take(frames)
        {
            match self {
                Self::Float32Lsb => bytes.copy_from_slice(&sample.to_le_bytes()),
                Self::Float64Lsb => bytes.copy_from_slice(&f64::from(sample).to_le_bytes()),
                _ => {
                    let normalized = if sample.is_nan() {
                        0.0
                    } else {
                        f64::from(sample)
                    };
                    let value = (normalized * scale)
                        .round_ties_even()
                        .clamp(-scale, scale - 1.0) as i32;
                    bytes.copy_from_slice(&value.to_le_bytes()[..width]);
                }
            }
        }
        Ok(())
    }

    /// Decode one planar wire buffer into a strided f32 channel.
    pub fn decode(
        self,
        input: &[u8],
        output: &mut [f32],
        stride: usize,
        frames: usize,
    ) -> Result<(), BufferError> {
        let width = self.bytes_per_sample();
        check_buffers(output.len(), input.len(), frames, stride, width)?;
        let scale = (1_u64 << (self.integer_bits() - 1)) as f64;
        for (bytes, sample) in input
            .chunks_exact(width)
            .zip(output.iter_mut().step_by(stride))
            .take(frames)
        {
            *sample = match self {
                Self::Float32Lsb => f32::from_le_bytes(bytes.try_into().expect("four bytes")),
                Self::Float64Lsb => {
                    f64::from_le_bytes(bytes.try_into().expect("eight bytes")) as f32
                }
                _ => {
                    let sign = if bytes[width - 1] & 128 == 0 { 0 } else { 255 };
                    let mut signed = [sign; 4];
                    signed[..width].copy_from_slice(bytes);
                    (f64::from(i32::from_le_bytes(signed)) / scale) as f32
                }
            };
        }
        Ok(())
    }
}

/// Clear the wire buffer of a known PCM ASIO type, even when decoding it is unsupported.
pub fn clear(code: i32, output: &mut [u8], frames: usize) -> Result<(), BufferError> {
    let width = SampleFormat::from_code(code)
        .map(SampleFormat::bytes_per_sample)
        .or(match code {
            0 => Some(2),
            1 => Some(3),
            2 | 3 | 8..=11 => Some(4),
            4 => Some(8),
            _ => None,
        })
        .ok_or(BufferError::Unsupported)?;
    let bytes = frames.checked_mul(width).ok_or(BufferError::Bounds)?;
    output.get_mut(..bytes).ok_or(BufferError::Bounds)?.fill(0);
    Ok(())
}

fn check_buffers(
    floats: usize,
    bytes: usize,
    frames: usize,
    stride: usize,
    width: usize,
) -> Result<(), BufferError> {
    if stride == 0
        || frames.checked_mul(width).is_none_or(|size| size > bytes)
        || frames
            .checked_sub(1)
            .is_some_and(|last| last.checked_mul(stride).is_none_or(|index| index >= floats))
    {
        return Err(BufferError::Bounds);
    }
    Ok(())
}

/// Run portable wire-format and shared-clock monitor checks without an ASIO driver.
pub fn selftest() -> bool {
    format_matrix_selftest() && super::monitor::shared_clock_selftest()
}

fn format_matrix_selftest() -> bool {
    let source = [-0.5, 99.0, 0.0, 99.0, 0.25, 99.0, 0.5, 99.0];
    let exact = [-0.5, 0.0, 0.25, 0.5];
    for (code, width) in [
        (16, 2),
        (17, 3),
        (18, 4),
        (19, 4),
        (20, 8),
        (24, 4),
        (25, 4),
        (26, 4),
        (27, 4),
    ] {
        let Some(format) = SampleFormat::from_code(code) else {
            return false;
        };
        let mut wire = [0xA5; 33];
        let mut result = [99.0; 8];
        if format.bytes_per_sample() != width
            || format.encode(&source, 2, &mut wire, 4).is_err()
            || format.decode(&wire, &mut result, 2, 4).is_err()
            || !result.iter().step_by(2).copied().eq(exact)
            || !result
                .iter()
                .skip(1)
                .step_by(2)
                .all(|sample| *sample == 99.0)
            || wire[width * 4] != 0xA5
        {
            return false;
        }
        if code == 17 && wire[..12] != [0, 0, 0xc0, 0, 0, 0, 0, 0, 0x20, 0, 0, 0x40] {
            return false;
        }
    }
    [0, 1, 2, 3, 4, 8, 9, 10, 11, 32, 33, 40, -1]
        .into_iter()
        .all(|code| SampleFormat::from_code(code).is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asio_wire_formats_roundtrip_through_the_shared_monitor_path() {
        assert!(selftest());
    }

    #[test]
    fn integer_ties_saturate_and_short_buffers_leave_the_destination_unchanged() {
        let format = SampleFormat::Int16Lsb;
        let mut wire = [0xaa; 10];
        let half = 0.5 / 32768.0;
        let one_and_half = 1.5 / 32768.0;
        assert_eq!(
            format.encode(&[1.5, -1.5, half, one_and_half], 1, &mut wire, 4),
            Ok(())
        );
        assert_eq!(wire, [255, 127, 0, 128, 0, 0, 2, 0, 0xaa, 0xaa]);
        assert_eq!(
            format.encode(&[0.5], 2, &mut wire, 2),
            Err(BufferError::Bounds)
        );
        let mut floats = [5.0; 2];
        assert_eq!(
            format.decode(&wire[..1], &mut floats, 1, 1),
            Err(BufferError::Bounds)
        );
        assert_eq!(floats, [5.0; 2]);
        assert_eq!(clear(1, &mut wire, 2), Ok(()));
        assert_eq!(wire, [0, 0, 0, 0, 0, 0, 2, 0, 0xaa, 0xaa]);
        assert_eq!(clear(32, &mut wire, 1), Err(BufferError::Unsupported));
    }
}
