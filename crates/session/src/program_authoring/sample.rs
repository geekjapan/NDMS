// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 CustomDeviceService sample-sidecar conventions.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_custom::{Kind, ProgramDigest, SavedState};
use serde_json::json;

use super::{
    Candidate, DeviceId, SessionError, custom_kind, device, object, script_rows, state, unique_row,
};

const HEADER: usize = 44;
// A serialized command still carries at most 30 seconds and 16 MiB of PCM.
const INLINE_LIMIT: usize = 16 * 1024 * 1024;

impl crate::CommandSnapshot {
    /// Build a revision-bound edit on the importing worker. Large WAVs never enter command JSON.
    pub fn preview_custom_sample(
        self,
        device: DeviceId,
        slot: u8,
        wav: &[u8],
    ) -> Result<crate::EditPreview, SessionError> {
        self.current.build_preview(
            self.stamp,
            |candidate| {
                candidate.automation_overrides = Some(&self.manual_automation);
                assign(
                    candidate,
                    device,
                    slot,
                    Some(wav),
                    ndms_custom::MAX_SAMPLE_PCM_BYTES,
                    ndms_custom::MAX_SAMPLE_SECONDS,
                )
            },
            false,
        )
    }
}

pub(super) fn set(
    edit: &mut Candidate<'_>,
    id: DeviceId,
    slot: u8,
    wav: Option<&[u8]>,
) -> Result<(), SessionError> {
    assign(edit, id, slot, wav, INLINE_LIMIT, 30)
}

pub(super) fn set_local(
    edit: &mut Candidate<'_>,
    id: DeviceId,
    samples: &[(u8, Vec<u8>)],
    replace: bool,
) -> Result<(), SessionError> {
    let mut seen = [false; 8];
    for &(slot, _) in samples {
        if slot >= 8 || std::mem::replace(&mut seen[usize::from(slot)], true) {
            return Err(SessionError::InvalidEdit(
                "invalid or duplicate custom sample slot",
            ));
        }
    }
    // Release all replaced slots before checking the combined instrument budget.
    if replace {
        for &(slot, _) in samples {
            set(edit, id, slot, None)?;
        }
    }
    for (slot, wav) in samples {
        assign(
            edit,
            id,
            *slot,
            Some(wav),
            ndms_custom::MAX_SAMPLE_PCM_BYTES,
            ndms_custom::MAX_SAMPLE_SECONDS,
        )?;
    }
    Ok(())
}

fn assign(
    edit: &mut Candidate<'_>,
    id: DeviceId,
    slot: u8,
    wav: Option<&[u8]>,
    limit: usize,
    seconds: usize,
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
    let prior_digest = wanted[slot];
    let prior_state = row["state"].as_str().map(str::to_owned);
    let mut staged = edit.document.clone().into_owned();
    if let Some(wav) = wav {
        let Some(size) = sample_bytes(wav, limit, seconds) else {
            return Err(SessionError::InvalidEdit(
                "custom sample must be a finite mono 32-bit float WAV, 8–384 kHz, within the sample limits",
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
        if total > limit {
            return Err(SessionError::InvalidEdit(if limit == INLINE_LIMIT {
                "inline samples exceed 16 MiB per instrument"
            } else {
                "custom samples exceed 128 MiB per instrument"
            }));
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
    let (mut staged, reference) = staged.with_plugin_state(&saved.to_bytes())?;
    let row = object(device::get_mut(edit, pos)?, "custom instrument")?;
    row.insert("state".into(), json!(reference));
    if let Some(reference) = prior_state {
        edit.state_prune_candidates.insert(reference);
    }
    if prior_digest != [0; 32] && !wanted.contains(&prior_digest) {
        let digest = ProgramDigest::from_bytes(prior_digest).to_string();
        let path = format!("custom/samples/{digest}.wav");
        // Only retire private, unsaved WAVs. Saved files can still back older versions.
        if staged.staged_script_sidecar(&path).is_some()
            && !references_sample(&edit.manifest, &staged, &prior_digest)
        {
            let rows = script_rows(&mut edit.manifest, "samples")?;
            rows.retain(|item| item["file"] != path || item["fingerprint"] != digest);
            staged = staged.without_staged_script_sidecar(&path);
        }
    }
    edit.document = std::borrow::Cow::Owned(staged);
    Ok(())
}

fn references_sample(
    row: &serde_json::Value,
    document: &ndms_project::ProjectDocument,
    digest: &[u8; 32],
) -> bool {
    if row["kind"].as_i64() == Some(20) && !row["state"].is_null() {
        match state(document, row) {
            Ok(Some(saved))
                if saved
                    .sample_fingerprints()
                    .is_none_or(|s| !s.contains(digest)) => {}
            _ => return true,
        }
    }
    match row {
        serde_json::Value::Array(items) => items
            .iter()
            .any(|item| references_sample(item, document, digest)),
        serde_json::Value::Object(items) => items
            .values()
            .any(|item| references_sample(item, document, digest)),
        _ => false,
    }
}

pub(crate) fn sample_bytes(bytes: &[u8], limit: usize, seconds: usize) -> Option<usize> {
    let data = bytes.get(HEADER..)?;
    let rate = ndms_custom::sample_wav::sample_rate(bytes, data.len())?;
    (data.len() <= limit
        && data.len() / 4 <= rate as usize * seconds
        && data
            .chunks_exact(4)
            .all(|frame| f32::from_le_bytes(frame.try_into().unwrap()).is_finite()))
    .then_some(data.len())
}
