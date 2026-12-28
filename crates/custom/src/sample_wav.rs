// SPDX-License-Identifier: AGPL-3.0-only
//! Canonical mono, little-endian float WAV sidecars stored by a custom instrument.
use std::io::{self, Read};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::{MAX_SAMPLE_PCM_BYTES, MAX_SAMPLE_SECONDS, ProgramDigest};

pub const HEADER: usize = 44;

pub fn sample_rate(header: &[u8], bytes: usize) -> Option<u32> {
    let header = header.get(..HEADER)?;
    let u32_at = |n| u32::from_le_bytes(header[n..n + 4].try_into().unwrap());
    let rate = u32_at(24);
    (bytes > 0
        && bytes <= MAX_SAMPLE_PCM_BYTES
        && bytes.is_multiple_of(4)
        && &header[..4] == b"RIFF"
        && u32_at(4) as usize == bytes + HEADER - 8
        && &header[8..16] == b"WAVEfmt "
        && u32_at(16) == 16
        && header[20..24] == [3, 0, 1, 0]
        && (8_000..=384_000).contains(&rate)
        && u32_at(28) == 4 * rate
        && header[32..36] == [4, 0, 32, 0]
        && &header[36..40] == b"data"
        && u32_at(40) as usize == bytes
        && bytes / 4 <= rate as usize * MAX_SAMPLE_SECONDS)
        .then_some(rate)
}

/// Check the fingerprint against the same bytes supplied to playback.
pub fn read_verified(
    mut input: impl Read,
    size: usize,
    expected: ProgramDigest,
) -> io::Result<(u32, Arc<[f32]>)> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid custom sample WAV");
    let mut header = [0; HEADER];
    input.read_exact(&mut header)?;
    let bytes = size
        .checked_sub(HEADER)
        .filter(|&n| n >= 8)
        .ok_or_else(invalid)?;
    let rate = sample_rate(&header, bytes).ok_or_else(invalid)?;
    let mut hash = Sha256::new();
    hash.update(header);
    let mut pcm: Arc<[f32]> = std::iter::repeat_n(0.0, bytes / 4).collect();
    let mut buffer = [0; 16 * 1024];
    for block in Arc::get_mut(&mut pcm).unwrap().chunks_mut(buffer.len() / 4) {
        let raw = &mut buffer[..block.len() * 4];
        input.read_exact(raw)?;
        hash.update(&*raw);
        for (value, frame) in block.iter_mut().zip(raw.chunks_exact(4)) {
            *value = f32::from_le_bytes(frame.try_into().unwrap());
            if !value.is_finite() {
                return Err(invalid());
            }
        }
    }
    if input.read(&mut [0])? != 0 {
        return Err(invalid());
    }
    if ProgramDigest::from_bytes(hash.finalize().into()) != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "WAV fingerprint does not match the saved sample",
        ));
    }
    Ok((rate, pcm))
}
