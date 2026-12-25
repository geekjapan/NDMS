// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Native SamplerState.cpp and the SLC1/SLC2 layouts at Nota ea4778c2.

use std::{fs::File, io::Read};

use ndms_project::ProjectDocument;

use crate::NotaResult;

use super::{BAD, MAX_STATE_BYTES};

pub(super) fn without_sample_timing(
    document: &ProjectDocument,
    reference: &str,
) -> Result<Option<Vec<u8>>, NotaResult> {
    let path = document.resolve_bundle_file(reference).map_err(|_| BAD)?;
    let mut state = Vec::new();
    File::open(path)
        .and_then(|file| {
            file.take(MAX_STATE_BYTES as u64 + 1)
                .read_to_end(&mut state)
        })
        .map_err(|_| BAD)?;
    if state.len() > MAX_STATE_BYTES {
        return Err(BAD);
    }
    let changed = reset_sample_timing(&mut state)?;
    Ok(changed.then_some(state))
}

fn reset_sample_timing(state: &mut Vec<u8>) -> Result<bool, NotaResult> {
    let (header, playback_shift) = match state.get(..4) {
        Some(b"SLC1") => (24, 2),
        Some(b"SLC2") => (48, 3),
        _ => return Err(BAD),
    };
    let read32 = |offset| {
        state
            .get(offset..offset + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u32::from_le_bytes)
            .ok_or(BAD)
    };
    let cuts = read32(12)? as usize;
    let warps = if header == 48 {
        read32(28)? as usize
    } else {
        0
    };
    let bpm = f64::from_le_bytes(state.get(16..24).ok_or(BAD)?.try_into().map_err(|_| BAD)?);
    if cuts > 63 || warps > 64 || !bpm.is_finite() || state.len() < header + cuts * 8 + warps * 16 {
        return Err(BAD);
    }
    if cuts == 0 && warps == 0 && bpm <= 0.0 {
        return Ok(false);
    }
    let flags = read32(4)?;
    let playback_mask = 3 << playback_shift;
    if (flags & playback_mask) >> playback_shift == 2 {
        let flags = (flags & !playback_mask) | (1 << playback_shift);
        state[4..8].copy_from_slice(&flags.to_le_bytes());
    }
    state[12..24].fill(0);
    if header == 48 {
        state[28..32].fill(0);
    }
    drop(state.drain(header..header + cuts * 8 + warps * 16));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_sample_discards_only_the_shape_and_downgrades_sync() {
        let mut data = vec![0; 48];
        data[..4].copy_from_slice(b"SLC2");
        data[4..8].copy_from_slice(&((2u32 << 3) | (1 << 10)).to_le_bytes());
        data[8..12].copy_from_slice(&40u32.to_le_bytes());
        data[12..16].copy_from_slice(&1u32.to_le_bytes());
        data[16..24].copy_from_slice(&120.0f64.to_le_bytes());
        data[28..32].copy_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&30u64.to_le_bytes());
        data.extend_from_slice(&[0; 16]);
        data.extend_from_slice(&0.5f32.to_le_bytes());
        assert_eq!(reset_sample_timing(&mut data), Ok(true));
        assert_eq!(data.len(), 52);
        assert_eq!(data[4..8], ((1u32 << 3) | (1 << 10)).to_le_bytes());
        assert_eq!(data[8..12], 40u32.to_le_bytes());
        assert!(data[12..24].iter().all(|&byte| byte == 0));
        assert_eq!(data[28..32], [0; 4]);
        assert_eq!(data[48..], 0.5f32.to_le_bytes());
        assert_eq!(reset_sample_timing(&mut data), Ok(false));
    }
}
