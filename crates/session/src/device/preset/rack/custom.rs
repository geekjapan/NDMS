// SPDX-License-Identifier: AGPL-3.0-only

use ndms_custom::{Kind, ProgramDigest, SavedState, compiler, inspect_bytes};
use ndms_project::ProjectDocument;
use ndms_racks::Child;
use serde_json::json;

use crate::program_authoring::{SCRIPT_LIMIT, STATE_LIMIT, script_rows, split_slots, unique_row};
use crate::{SessionError, device_patch, edit::Candidate};

pub(super) const MISSING: SessionError =
    SessionError::InvalidEdit("rack preset is missing an embedded Custom source");
pub(super) const UNREFERENCED: SessionError =
    SessionError::InvalidEdit("rack preset contains unreferenced Custom sources");
const UNSUPPORTED: SessionError =
    SessionError::InvalidEdit("rack preset needs a portable Custom Audio Effect source");

pub(super) fn make_dormant(
    child: &mut Child,
    visit: &mut impl FnMut(&SavedState) -> Result<(), SessionError>,
) -> Result<(), SessionError> {
    let bytes = child.payload.bytes().ok_or(UNSUPPORTED)?;
    if !child.plugin_id.is_empty() || bytes.len() > STATE_LIMIT {
        return Err(UNSUPPORTED);
    }
    child.preview.clear();
    child.bypassed = true;
    let bytes = child.payload.bytes().ok_or(UNSUPPORTED)?;
    // A device that never had a script has no state either.
    if bytes.is_empty() {
        return Ok(());
    }
    let saved = SavedState::from_bytes(bytes)?;
    if saved.sample_fingerprints().is_some() {
        return Err(SessionError::InvalidEdit(
            "rack preset cannot include Custom Audio Effect sample dependencies",
        ));
    }
    visit(&saved)
}

pub(super) fn fingerprint(state: &SavedState) -> String {
    ProgramDigest::from_bytes(*state.source_fingerprint()).to_string()
}

pub(super) fn validate(digest: &str, source: &str) -> Result<(), SessionError> {
    if source.len() > SCRIPT_LIMIT || source.contains('\0') {
        return Err(UNSUPPORTED);
    }
    let (text, slots) = split_slots(source)?;
    let program = inspect_bytes(&device_patch::compile(text, &slots).map_err(|_| UNSUPPORTED)?)?;
    if program.kind != Kind::Audio {
        return Err(UNSUPPORTED);
    }
    if ProgramDigest::from_bytes(program.source_fingerprint).to_string() == digest {
        return Ok(());
    }
    if slots.is_empty()
        && let Ok(fingerprint) = compiler::nota_audio_fingerprint(text)
        && ProgramDigest::from_bytes(fingerprint).to_string() == digest
    {
        return Ok(());
    }
    Err(UNSUPPORTED)
}

/// The source of a device's script. It is empty for a device that waits for its script.
pub(super) fn capture(document: &ProjectDocument, digest: &str) -> Result<String, SessionError> {
    let rows = document.manifest()["scripting"]["devices"].as_array();
    let rows = rows.map_or(&[][..], Vec::as_slice);
    let Some(index) = unique_row(rows, "fingerprint", digest)? else {
        return Ok(String::new());
    };
    let reference = format!("custom/{digest}.js");
    if rows[index]["file"].as_str() != Some(reference.as_str()) {
        return Err(UNSUPPORTED);
    }
    let source = document.read_custom_source(digest)?.ok_or(MISSING)?;
    validate(digest, &source)?;
    Ok(source)
}

pub(super) fn stage(
    edit: &mut Candidate<'_>,
    digest: &str,
    source: &str,
) -> Result<(), SessionError> {
    let reference = format!("custom/{digest}.js");
    let rows = script_rows(&mut edit.manifest, "devices")?;
    if let Some(index) = unique_row(rows, "fingerprint", digest)? {
        if rows[index]["file"].as_str() != Some(reference.as_str()) {
            return Err(UNSUPPORTED);
        }
    } else {
        rows.push(json!({"fingerprint": digest, "file": reference}));
    }
    edit.document = std::borrow::Cow::Owned(edit.document.with_custom_source(digest, source)?);
    Ok(())
}
