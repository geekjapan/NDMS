// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_effects::EqAnnotations;
use ndms_project::ProjectDocument;
use serde_json::Value;

use super::{code, get, get_mut, read_native_state_with_limit};
use crate::{
    DeviceKind, SessionError,
    edit::{Candidate, object},
    identity::DevicePosition,
};

pub(crate) fn labels(
    document: &ProjectDocument,
    pos: DevicePosition,
) -> Result<[String; 8], SessionError> {
    let node = super::node(document.manifest(), pos);
    let bytes = state(document, pos, node)?;
    Ok(parse(bytes.as_deref())?.labels().map(str::to_owned))
}

pub(super) fn set_text(
    edit: &mut Candidate<'_>,
    pos: DevicePosition,
    band: usize,
    expected: Option<&str>,
    label: Option<&str>,
    note: Option<&str>,
) -> Result<(), SessionError> {
    let node = get(edit, pos);
    let bytes = state(&edit.document, pos, node)?;
    let annotations = parse(bytes.as_deref())?;
    let labels = annotations.labels();
    let current = labels
        .get(band)
        .ok_or(SessionError::InvalidEdit("EQ band index is out of bounds"))?;
    if expected.is_some_and(|expected| *current != expected) {
        return Err(SessionError::InvalidEdit(
            "EQ band label changed since editing began",
        ));
    }
    let Some(new) = annotations.with_text(band, label, note).map_err(|_| {
        SessionError::InvalidEdit("Expected an EQ label of at most 24 printable characters and a note of at most 2000 characters")
    })?
    else {
        return Ok(());
    };
    let previous = node["state"]
        .as_str()
        .filter(|state| !state.is_empty())
        .map(str::to_owned);
    if let Some(previous) = previous {
        edit.state_prune_candidates.insert(previous);
    }
    let reference = if new.is_empty() {
        None
    } else {
        Some(edit.stage_tracked_state(&new)?)
    };
    let node = object(get_mut(edit, pos)?, "EQ device")?;
    if let Some(reference) = reference {
        node.insert("state".into(), Value::String(reference));
    } else {
        node.remove("state");
    }
    Ok(())
}

fn state(
    document: &ProjectDocument,
    pos: DevicePosition,
    node: &Value,
) -> Result<Option<Vec<u8>>, SessionError> {
    if pos.kind != DeviceKind::Audio {
        return Err(SessionError::InvalidEdit(
            "EQ labels require an EQ-8 or Dynamic EQ-8",
        ));
    }
    read_eq_annotation_state(document, node)
}

/// Read bounded binary state for the two native EQ devices. Use the EQ decoder to validate it.
pub fn read_eq_annotation_state(
    document: &ProjectDocument,
    node: &Value,
) -> Result<Option<Vec<u8>>, SessionError> {
    if !matches!(code(node, DeviceKind::Audio)?, 0 | 13) {
        return Err(SessionError::InvalidEdit(
            "EQ labels require an EQ-8 or Dynamic EQ-8",
        ));
    }
    read_native_state_with_limit(document, node, EqAnnotations::MAX_BYTES as u64)
}

fn parse(bytes: Option<&[u8]>) -> Result<EqAnnotations<'_>, SessionError> {
    EqAnnotations::parse(bytes)
        .map_err(|_| SessionError::InvalidEdit("unrecognized or malformed EQ annotations"))
}
