// SPDX-License-Identifier: AGPL-3.0-only
// EQ band text and Fusion state follow Nota PresetService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::Arc;

use ndms_effects::EqAnnotations;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::{PresetPatch, UNSUPPORTED, read_node};
use crate::device::{
    code, eq::read_eq_annotation_state, get, get_mut, read_native_state_with_limit,
};
use crate::edit::{Candidate, object};
use crate::identity::DevicePosition;
use crate::{DeviceKind, ProjectSession, SessionError, TrackId};

const INVALID: SessionError = SessionError::InvalidEdit("invalid effect preset state");
const FUSION: i32 = 29;
pub const MAX_EFFECT_STATE_BYTES: usize = 1024 * 1024;

/// Effects whose presets replace the state too. A preset without state clears it.
pub(super) fn has_state(kind: DeviceKind, builtin: i32) -> bool {
    kind == DeviceKind::Audio && matches!(builtin, 0 | 13 | FUSION)
}

/// The bytes that the device itself keeps. Nota's Fusion ignores a restored state
/// (Device.h:92-93), and the NDMS Fusion refuses to play with one.
pub(super) fn stored(builtin: i32, state: &[u8]) -> &[u8] {
    if builtin == FUSION { &[] } else { state }
}

pub(super) fn validate(kind: DeviceKind, builtin: i32, state: &[u8]) -> Result<(), SessionError> {
    if state.is_empty() {
        return Ok(());
    }
    if !has_state(kind, builtin) || state.len() > MAX_EFFECT_STATE_BYTES {
        return Err(INVALID);
    }
    if builtin != FUSION {
        EqAnnotations::parse(Some(state)).map_err(|_| INVALID)?;
    }
    Ok(())
}

fn read(
    document: &ProjectDocument,
    node: &Value,
    builtin: i32,
) -> Result<Option<Vec<u8>>, SessionError> {
    if builtin == FUSION {
        read_native_state_with_limit(document, node, MAX_EFFECT_STATE_BYTES as u64)
    } else {
        read_eq_annotation_state(document, node)
    }
}

/// The band text of an EQ or the state of a Fusion. Other effects return an empty slice.
pub fn capture_effect_state(
    session: &ProjectSession,
    track: TrackId,
    index: usize,
) -> Result<Arc<[u8]>, SessionError> {
    let kind = DeviceKind::Audio;
    let node = read_node(session, track, kind, index).ok_or(UNSUPPORTED)?;
    let builtin = code(node, kind)?;
    if !has_state(kind, builtin) {
        return Ok([].into());
    }
    let state = read(session.document(), node, builtin)?.unwrap_or_default();
    validate(kind, builtin, &state)?;
    let blank = builtin != FUSION
        && EqAnnotations::parse(Some(&state))
            .map_err(|_| INVALID)?
            .iter()
            .all(|(label, note)| label.is_empty() && note.is_empty());
    Ok(if blank { [].into() } else { state.into() })
}

pub(super) fn apply(
    edit: &mut Candidate<'_>,
    pos: DevicePosition,
    state: &[u8],
) -> Result<(), SessionError> {
    let node = get(edit, pos);
    let builtin = code(node, pos.kind)?;
    let state = stored(builtin, state);
    let previous = node["state"].as_str().unwrap_or_default().to_owned();
    // Unreadable text is replaced as a whole. Undo still holds it.
    if !previous.is_empty()
        && read(&edit.document, node, builtin)
            .ok()
            .flatten()
            .as_deref()
            == Some(state)
    {
        return Ok(());
    }
    let reference = if state.is_empty() {
        None
    } else {
        Some(edit.stage_tracked_state(state)?)
    };
    if !previous.is_empty() {
        edit.state_prune_candidates.insert(previous);
    }
    let node = object(get_mut(edit, pos)?, "effect")?;
    match reference {
        Some(reference) => node.insert("state".into(), json!(reference)),
        None => node.remove("state"),
    };
    Ok(())
}

impl PresetPatch {
    /// Attach the band text of an EQ or the state from a Fusion preset file.
    pub fn with_effect_state(mut self, state: Arc<[u8]>) -> Option<Self> {
        validate(self.kind, self.builtin_kind, &state).ok()?;
        self.effect_state = state;
        Some(self)
    }

    pub fn effect_state(&self) -> &[u8] {
        &self.effect_state
    }
}
