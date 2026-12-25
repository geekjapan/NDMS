// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 CustomDeviceService sample-sidecar conventions.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_custom::{Kind, ProgramDigest, SavedState};
use serde_json::json;

use super::{
    Candidate, DeviceId, SessionError, custom_kind, device, object, script_rows, state, unique_row,
};

const HEADER: usize = 44;
const LIMIT: usize = 16 * 1024 * 1024;

pub(super) fn set(
    edit: &mut Candidate<'_>,
    id: DeviceId,
    slot: u8,
    wav: Option<&[u8]>,
) -> Result<(), SessionError> {
    let slot = usize::from(slot);
    if slot >= 8 {
        return Err(SessionError::InvalidEdit(
            "custom sample slot must be between 0 and 7",
        ));
    }
    let pos = device::position(edit, id)?;
    let row = device::get(edit, pos);
    if custom_kind(pos.kind, row)? != Kind::Instrument {
        return Err(SessionError::InvalidEdit(
            "custom samples require an instrument",
        ));
    }
    let previous = state(&edit.document, row)?.ok_or(SessionError::InvalidEdit(
        "custom instrument has no authored source",
    ))?;
    let mut wanted = previous.sample_fingerprints().copied().unwrap_or_default();
    let mut staged = edit.document.clone().into_owned();
    if let Some(wav) = wav {
        let Some(size) = sample_bytes(wav) else {
            return Err(SessionError::InvalidEdit(
                "custom sample must be finite mono 32-bit float WAV, 8–384 kHz, at most 30 seconds",
            ));
        };
        let fingerprint = ProgramDigest::of(wav);
        let reference = format!("custom/samples/{fingerprint}.wav");
        let mut total = size;
        for (index, digest) in wanted.iter().enumerate() {
            if index == slot || *digest == [0; 32] {
                continue;
            }
            let existing = format!("custom/samples/{}.wav", ProgramDigest::from_bytes(*digest));
            let path = edit.document.resolve_bundle_file(&existing)?;
            let bytes = std::fs::metadata(path)?
                .len()
                .checked_sub(HEADER as u64)
                .and_then(|size| usize::try_from(size).ok())
                .ok_or(SessionError::InvalidEdit(
                    "invalid existing custom sample length",
                ))?;
            total = total.saturating_add(bytes);
        }
        if total > LIMIT {
            return Err(SessionError::InvalidEdit(
                "custom samples exceed 16 MiB per instrument",
            ));
        }
        staged = staged.with_script_sidecar(&reference, wav)?;
        let rows = script_rows(&mut edit.manifest, "samples")?;
        let digest = fingerprint.to_string();
        if let Some(index) = unique_row(rows, "fingerprint", &digest)? {
            let row = object(&mut rows[index], "custom sample")?;
            row.insert("file".into(), json!(reference));
        } else {
            rows.push(json!({"fingerprint":digest,"file":reference}));
        }
        wanted[slot] = *fingerprint.as_bytes();
    } else {
        wanted[slot] = [0; 32];
    }
    let saved = SavedState::from_parts(
        *previous.source_fingerprint(),
        previous.values().to_vec(),
        Some(wanted),
    )?;
    let (staged, reference) = staged.with_plugin_state(&saved.to_bytes())?;
    let row = object(device::get_mut(edit, pos)?, "custom instrument")?;
    row.insert("state".into(), json!(reference));
    edit.document = std::borrow::Cow::Owned(staged);
    Ok(())
}

fn sample_bytes(bytes: &[u8]) -> Option<usize> {
    let header = bytes.get(..HEADER)?;
    let data = &bytes[HEADER..];
    let word = |at| u16::from_le_bytes(header[at..at + 2].try_into().unwrap());
    let long = |at| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
    let rate = long(24);
    (data.len() <= LIMIT
        && !data.is_empty()
        && data.len().is_multiple_of(4)
        && &header[..4] == b"RIFF"
        && long(4) as usize == bytes.len() - 8
        && &header[8..16] == b"WAVEfmt "
        && long(16) == 16
        && word(20) == 3
        && word(22) == 1
        && (8_000..=384_000).contains(&rate)
        && long(28) == 4 * rate
        && word(32) == 4
        && word(34) == 32
        && &header[36..40] == b"data"
        && long(40) as usize == data.len()
        && data.len() / 4 <= rate as usize * 30
        && data
            .chunks_exact(4)
            .all(|frame| f32::from_le_bytes(frame.try_into().unwrap()).is_finite()))
    .then_some(data.len())
}
