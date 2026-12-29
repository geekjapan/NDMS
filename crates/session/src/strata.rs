// SPDX-License-Identifier: AGPL-3.0-only
// Strata state follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::io::Read;

use ndms_project::MAX_STATE_BYTES;
use ndms_racks::Payload;
use serde_json::{Value, json};

use crate::edit::{Candidate, object};
use crate::identity::DevicePosition;
use crate::{
    Command, CommandSnapshot, DeviceId, DeviceKind, EditPreview, ProjectSession, SessionError,
    Stamp, device, rack_edit, rack_transactions,
};

const STRATA: i32 = 15;
const MAX_RATE: i32 = 384_000;
const MAX_LAYERS: i32 = 8;
const HEADER_BYTES: usize = 20;
const LAYER_BYTES: usize = 12;
const FRAME_BYTES: usize = 8;

pub use ndms_effects::STRATA_LAYER_GAIN_DB;

/// The Strata whose loop an edit stores.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StrataTarget {
    Insert(DeviceId),
    /// An effect of a rack chain, or of a Drum Rack inside chain `outer_chain`.
    Rack {
        rack: DeviceId,
        outer_chain: Option<usize>,
        chain: usize,
        slot: usize,
    },
}

impl From<DeviceId> for StrataTarget {
    fn from(device: DeviceId) -> Self {
        Self::Insert(device)
    }
}

impl StrataTarget {
    fn read(self, candidate: &Candidate<'_>) -> Result<Option<Vec<u8>>, SessionError> {
        match self {
            Self::Insert(device) => {
                let pos = insert(candidate, device)?;
                read_state(&candidate.document, device::get(candidate, pos))
            }
            Self::Rack {
                rack,
                outer_chain,
                chain,
                slot,
            } => {
                let pos = device::Location::resolve(&candidate.ids, rack)?;
                let row = pos.node(&candidate.manifest);
                let mut state = rack_edit::read_at(&candidate.document, row, pos)?;
                let child = rack_transactions::builtin_effect(
                    &mut state,
                    outer_chain,
                    chain,
                    slot,
                    STRATA,
                )?;
                Ok(child
                    .payload
                    .bytes()
                    .filter(|bytes| !bytes.is_empty())
                    .map(<[u8]>::to_vec))
            }
        }
    }

    fn store(
        self,
        candidate: &mut Candidate<'_>,
        bytes: Option<&[u8]>,
    ) -> Result<(), SessionError> {
        match self {
            Self::Insert(device) => {
                let pos = insert(candidate, device)?;
                replace_state(candidate, pos, bytes)
            }
            Self::Rack {
                rack,
                outer_chain,
                chain,
                slot,
            } => {
                let pos = device::Location::resolve(&candidate.ids, rack)?;
                let row = pos.node(&candidate.manifest);
                let previous = row["state"].as_str().map(str::to_owned);
                let mut state = rack_edit::read_at(&candidate.document, row, pos)?;
                rack_transactions::builtin_effect(&mut state, outer_chain, chain, slot, STRATA)?
                    .payload = Payload::Bytes(bytes.unwrap_or_default().to_vec());
                candidate.state_prune_candidates.extend(previous);
                rack_edit::stage_with_hosted(candidate, pos, rack, &state, None)
            }
        }
    }
}

fn insert(candidate: &Candidate<'_>, device: DeviceId) -> Result<DevicePosition, SessionError> {
    let pos = device::position(candidate, device)?;
    require_strata(device::get(candidate, pos), pos.kind)?;
    Ok(pos)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StrataLayerEdit {
    GainDb(f32),
    Muted(bool),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrataLayerInfo {
    pub gain_db: f32,
    pub muted: bool,
    pub recording: bool,
}

/// The version 1 Strata header and layer table, without the audio.
#[derive(Debug, PartialEq)]
pub struct StrataStateInfo {
    pub sample_rate: u32,
    pub frames: usize,
    pub bars: u32,
    pub layers: Vec<StrataLayerInfo>,
}

impl StrataStateInfo {
    /// Reads metadata and checks the declared file size, leaving the reader at the first PCM frame.
    pub fn read(reader: &mut impl Read, size: u64) -> Result<Self, SessionError> {
        if !(HEADER_BYTES as u64..=MAX_STATE_BYTES as u64).contains(&size) {
            return Err(invalid_state());
        }
        let [version, rate, frames, bars, count] = words(reader)?.map(i32::from_le_bytes);
        if version != 1 || !(1..=MAX_RATE).contains(&rate) {
            return Err(invalid_state());
        }
        // The writer rounds the rate to Hz but sizes the buffer from the actual fractional rate.
        let max_frames = (rate * 16 + 8).min(MAX_RATE * 16);
        if !(0..=max_frames).contains(&frames) || bars < 1 || !(0..=MAX_LAYERS).contains(&count) {
            return Err(invalid_state());
        }
        let frames = frames as usize;
        let count = count as usize;
        let expected = HEADER_BYTES + count * (LAYER_BYTES + frames * FRAME_BYTES);
        if size != expected as u64 {
            return Err(invalid_state());
        }
        let mut layers = Vec::with_capacity(count);
        for _ in 0..count {
            let [gain, muted, status] = words(reader)?;
            let gain_db = f32::from_le_bytes(gain);
            let muted = i32::from_le_bytes(muted);
            let status = i32::from_le_bytes(status);
            if !gain_db.is_finite() || !(0..=1).contains(&muted) || !(0..=2).contains(&status) {
                return Err(invalid_state());
            }
            layers.push(StrataLayerInfo {
                gain_db,
                muted: muted != 0,
                recording: status == 2,
            });
        }
        Ok(Self {
            sample_rate: rate as u32,
            frames,
            bars: bars as u32,
            layers,
        })
    }

    /// Returns the byte offset of a layer's loop-aligned stereo float PCM.
    pub fn layer_pcm_offset(&self, index: usize) -> Option<u64> {
        self.layers.get(index)?;
        let header = self
            .layers
            .len()
            .checked_mul(LAYER_BYTES)?
            .checked_add(HEADER_BYTES)?;
        let offset = index.checked_mul(self.frames)?.checked_mul(FRAME_BYTES)?;
        Some(header.checked_add(offset)? as u64)
    }
}

impl ProjectSession {
    /// Reads the stored Strata blob by stable device ID, without decoding the PCM.
    pub fn strata_state(&self, device: DeviceId) -> Result<Option<Vec<u8>>, SessionError> {
        let pos = self
            .current
            .ids
            .device_position(device)
            .ok_or(SessionError::UnknownDevice(device))?;
        let node = device::node(self.document().manifest(), pos);
        require_strata(node, pos.kind)?;
        read_state(self.document(), node)
    }

    /// Stores a captured Strata state in one undoable edit, or clears it with `None`.
    pub fn set_strata_state(
        &mut self,
        expected: Stamp,
        device: DeviceId,
        bytes: Option<&[u8]>,
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let preview = self
            .command_snapshot()
            .preview_strata_state(device, bytes)?;
        self.commit_preview(preview)
    }

    /// Edits one stored layer while preserving PCM, loop geometry, and other layers.
    pub fn set_strata_layer(
        &mut self,
        expected: Stamp,
        device: DeviceId,
        layer: usize,
        edit: StrataLayerEdit,
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let preview = self
            .command_snapshot()
            .preview_strata_layer(device, layer, edit)?;
        self.commit_preview(preview)
    }
}

impl CommandSnapshot {
    pub fn preview_strata_state(
        self,
        target: impl Into<StrataTarget>,
        bytes: Option<&[u8]>,
    ) -> Result<EditPreview, SessionError> {
        self.preview_strata_capture(target, bytes, None)
    }

    /// Stages the loop and optional baseline tempo in one undoable edit.
    pub fn preview_strata_capture(
        self,
        target: impl Into<StrataTarget>,
        bytes: Option<&[u8]>,
        bpm: Option<f64>,
    ) -> Result<EditPreview, SessionError> {
        let target = target.into();
        self.current.build_preview(
            self.stamp,
            |candidate| {
                let bytes = if let Some(bytes) = bytes {
                    let info = validate_state(bytes)?;
                    if (info.frames == 0) != info.layers.is_empty() {
                        return Err(invalid_state());
                    }
                    (!info.layers.is_empty()).then_some(bytes)
                } else {
                    None
                };
                if let (Some(bpm), Some(_)) = (bpm, bytes) {
                    candidate.apply_all(&[Command::SetTempo { bpm }])?;
                }
                target.store(candidate, bytes)
            },
            false,
        )
    }

    pub fn preview_strata_layer(
        self,
        target: impl Into<StrataTarget>,
        layer: usize,
        edit: StrataLayerEdit,
    ) -> Result<EditPreview, SessionError> {
        let target = target.into();
        self.current.build_preview(
            self.stamp,
            |candidate| {
                let mut bytes = target
                    .read(candidate)?
                    .ok_or(SessionError::InvalidEdit("Strata has no stored layers"))?;
                let info = validate_state(&bytes)?;
                let current = info
                    .layers
                    .get(layer)
                    .filter(|layer| !layer.recording && info.frames > 0)
                    .ok_or(SessionError::InvalidEdit(
                        "Strata layer is not a completed take",
                    ))?;
                let base = HEADER_BYTES + layer * LAYER_BYTES;
                let (offset, word) = match edit {
                    StrataLayerEdit::GainDb(gain) if !STRATA_LAYER_GAIN_DB.contains(&gain) => {
                        return Err(SessionError::InvalidEdit(
                            "Strata gain is outside its range",
                        ));
                    }
                    StrataLayerEdit::GainDb(gain) if gain != current.gain_db => {
                        (base, gain.to_le_bytes())
                    }
                    StrataLayerEdit::Muted(muted) if muted != current.muted => {
                        (base + 4, i32::from(muted).to_le_bytes())
                    }
                    _ => return Ok(()),
                };
                bytes[offset..offset + word.len()].copy_from_slice(&word);
                target.store(candidate, Some(&bytes))
            },
            false,
        )
    }
}

fn read_state(
    document: &ndms_project::ProjectDocument,
    node: &Value,
) -> Result<Option<Vec<u8>>, SessionError> {
    device::read_native_state_with_limit(document, node, MAX_STATE_BYTES as u64)
}

fn require_strata(node: &Value, kind: DeviceKind) -> Result<(), SessionError> {
    if kind != DeviceKind::Audio || device::code(node, kind)? != STRATA {
        return Err(SessionError::InvalidEdit(
            "expected a built-in Strata effect",
        ));
    }
    Ok(())
}

fn replace_state(
    candidate: &mut Candidate<'_>,
    pos: DevicePosition,
    bytes: Option<&[u8]>,
) -> Result<(), SessionError> {
    let node = device::get(candidate, pos);
    if bytes.is_none() && (node["state"].is_null() || node["state"].as_str() == Some("")) {
        return Ok(());
    }
    let previous = node["state"].as_str().map(str::to_owned);
    let reference = bytes
        .map(|bytes| candidate.stage_tracked_state(bytes))
        .transpose()?;
    let fields = object(device::get_mut(candidate, pos)?, "Strata effect")?;
    if let Some(reference) = reference {
        fields.insert("state".into(), json!(reference));
    } else {
        fields.remove("state");
    }
    if let Some(previous) = previous {
        candidate.state_prune_candidates.insert(previous);
    }
    Ok(())
}

fn validate_state(bytes: &[u8]) -> Result<StrataStateInfo, SessionError> {
    let mut pcm = bytes;
    let info = StrataStateInfo::read(&mut pcm, bytes.len() as u64)?;
    if pcm
        .chunks_exact(4)
        .any(|sample| !f32::from_le_bytes(sample.try_into().unwrap()).is_finite())
    {
        return Err(invalid_state());
    }
    Ok(info)
}

fn words<const N: usize>(reader: &mut impl Read) -> Result<[[u8; 4]; N], SessionError> {
    let mut words = [[0; 4]; N];
    for word in &mut words {
        reader.read_exact(word)?;
    }
    Ok(words)
}

fn invalid_state() -> SessionError {
    SessionError::InvalidEdit("invalid Strata layer state")
}
