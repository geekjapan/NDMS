// SPDX-License-Identifier: AGPL-3.0-only
// Rack preset semantics adapted from Nota DAW PresetService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::Path,
    sync::Arc,
};

use ndms_custom::SavedState;
use ndms_instruments::{mosaic_program_text, with_mosaic_program};
use ndms_media::Audio;
use ndms_plugins::{PluginId, PluginState};
use ndms_project::{MAX_STATE_BYTES, PreparedAudio, ProjectDocument, RackGrainAddress};
use ndms_racks::{Child, Payload, RackKind, RackState, links};
use serde_json::{Value, json};

use crate::{
    DeviceId, DeviceKind, EditPreview, ProjectSession, SessionError, Stamp, TrackId, TrackKind,
};
use crate::{
    device::{self, Location},
    edit::Candidate,
    identity::DevicePosition,
    rack_edit,
};

use super::mosaic::{embed_sample, remap_program};
use super::{PresetTarget, append, existing, locate};

mod custom;
mod grain;
pub use grain::RackGrainSample;

const UNSUPPORTED: SessionError = SessionError::InvalidEdit("expected a built-in rack");
const EXTERNAL_MOSAIC: SessionError =
    SessionError::InvalidEdit("rack preset needs Mosaic samples imported into the project");
const LIMIT: SessionError = SessionError::InvalidEdit("rack preset exceeds its size limit");
const NONPORTABLE: SessionError = SessionError::InvalidEdit("rack contains unsupported devices");
const PROTECTED: SessionError = SessionError::InvalidEdit("rack contains hosted or Custom devices");

#[derive(Clone, Debug, PartialEq)]
pub struct RackPreset {
    pub state: Vec<u8>,
    pub samples: Vec<Vec<u8>>,
    pub grain_samples: Vec<RackGrainSample>,
    pub custom_sources: BTreeMap<String, String>,
    pub bypassed: bool,
}

fn rack_kind(kind: DeviceKind, builtin: i32) -> Option<(RackKind, &'static str)> {
    Some(match (kind, builtin) {
        (DeviceKind::Instrument, 3) => (RackKind::Instrument, "Instrument Rack"),
        (DeviceKind::Instrument, 4) => (RackKind::Drum, "Drum Rack"),
        (DeviceKind::Audio, 5) => (RackKind::Audio, "Audio Effect Rack"),
        (DeviceKind::Midi, 6) => (RackKind::Midi, "MIDI Effect Rack"),
        _ => return None,
    })
}

pub fn rack_preset_label(kind: DeviceKind, builtin: i32) -> Option<&'static str> {
    rack_kind(kind, builtin).map(|(_, label)| label)
}

pub fn capture_rack(
    session: &ProjectSession,
    track: TrackId,
    kind: DeviceKind,
    index: usize,
) -> Result<RackPreset, SessionError> {
    if track != TrackId::MASTER && session.track_index(track).is_none() {
        return Err(SessionError::UnknownTrack(track));
    }
    let document = session.document();
    let position = locate(session, track, kind, index).ok_or(UNSUPPORTED)?;
    let node = position.node(document.manifest());
    let builtin = device::code(node, kind)?;
    rack_kind(kind, builtin).ok_or(UNSUPPORTED)?;
    let mut state = rack_edit::read_at(document, node, position)?;
    crate::rack_layout::share_names(&mut state, document.manifest());
    let mut custom_sources = BTreeMap::new();
    let mut remaining = MAX_STATE_BYTES;
    make_portable(&mut state, &mut |saved| {
        let digest = custom::fingerprint(saved);
        if let Entry::Vacant(slot) = custom_sources.entry(digest) {
            let source = custom::capture(document, slot.key())?;
            remaining = remaining
                .checked_sub(slot.key().len() + source.len())
                .ok_or(LIMIT)?;
            slot.insert(source);
        }
        Ok(())
    })?;
    if let Location::Track(position) = position {
        check_grain_sources(&state, document, position.track, None)?;
    }

    let mut samples = Vec::new();
    let mut embed = |reference: &str| -> Result<usize, SessionError> {
        samples.push(embed_sample(document, reference, &mut remaining, LIMIT)?);
        Ok(samples.len() - 1)
    };
    let mut slots = BTreeMap::new();
    visit_mosaic(&mut state, &mut |slot| {
        if let Some(&index) = slots.get(&slot) {
            return Ok(index);
        }
        let reference = node["mosaicSamples"][slot]["sample"]
            .as_str()
            .ok_or(EXTERNAL_MOSAIC)?;
        let index = embed(reference)?;
        slots.insert(slot, index);
        Ok(index)
    })?;
    let grain_samples = grain::capture(&state, &node["rackGrainSamples"], embed)?;
    let state = state.encode()?;
    remaining.checked_sub(state.len()).ok_or(LIMIT)?;
    Ok(RackPreset {
        state,
        samples,
        grain_samples,
        custom_sources,
        bypassed: node["bypassed"].as_bool().unwrap_or(false),
    })
}

pub(in crate::device) fn apply(
    edit: &mut Candidate<'_>,
    target: PresetTarget,
    kind: DeviceKind,
    builtin: i32,
    preset: &RackPreset,
) -> Result<(), SessionError> {
    apply_preset(edit, Placement::Standard(target), kind, builtin, preset)
}

enum Placement {
    Standard(PresetTarget),
    Reviewed(DeviceId),
}

impl ProjectSession {
    /// Prepare the exact same-kind rack edit for explicit desktop confirmation.
    pub fn preview_rack_replacement(
        &self,
        expected: Stamp,
        rack: DeviceId,
        kind: DeviceKind,
        builtin: i32,
        preset: &RackPreset,
    ) -> Result<EditPreview, SessionError> {
        self.check_stamp(expected)?;
        self.build_preview(
            expected,
            |edit| apply_preset(edit, Placement::Reviewed(rack), kind, builtin, preset),
            false,
        )
    }
}

fn apply_preset(
    edit: &mut Candidate<'_>,
    placement: Placement,
    kind: DeviceKind,
    builtin: i32,
    preset: &RackPreset,
) -> Result<(), SessionError> {
    let (rack_kind, label) = rack_kind(kind, builtin).ok_or(UNSUPPORTED)?;
    let (target, reviewed_before) = match placement {
        Placement::Standard(target) => (target, None),
        Placement::Reviewed(rack) => {
            let position = Location::resolve(&edit.ids, rack)?;
            let node = position.node(&edit.manifest);
            if position.kind() != kind || device::code(node, kind)? != builtin {
                return Err(UNSUPPORTED);
            }
            let before = rack_edit::read_at(&edit.document, node, position)?;
            if device::replaceable_rack(&before) {
                return Err(PROTECTED);
            }
            validate_known_leaves(&before)?;
            let mut portable = before.clone();
            let mut sources = BTreeSet::new();
            let mut remaining = MAX_STATE_BYTES;
            make_portable(&mut portable, &mut |saved| {
                let digest = custom::fingerprint(saved);
                if sources.insert(digest.clone()) {
                    let source = custom::capture(&edit.document, &digest)?;
                    remaining = remaining
                        .checked_sub(digest.len() + source.len())
                        .ok_or(LIMIT)?;
                }
                Ok(())
            })?;
            // Undo owns the original document and its assets. Check the referenced
            // slots without decoding or duplicating their PCM for the dialog.
            let check_sample = |reference: &str| {
                if edit
                    .document
                    .resident_sample(Path::new(reference))
                    .is_none()
                {
                    edit.document.resolve_sample(reference)?;
                }
                Ok(0)
            };
            visit_mosaic(&mut portable, &mut |slot| {
                let reference = node["mosaicSamples"][slot]["sample"]
                    .as_str()
                    .ok_or(EXTERNAL_MOSAIC)?;
                check_sample(reference)?;
                Ok(slot)
            })?;
            grain::capture(&portable, &node["rackGrainSamples"], check_sample)?;
            // The same plug-in in the same slot, even with identical saved bytes,
            // belongs to a new instance. Only Undo may recover the old identity.
            edit.ids.1.remove(&rack);
            let track = match position {
                Location::Track(position) => edit.ids.0[position.track].id,
                Location::Master(_) => TrackId::MASTER,
            };
            (
                PresetTarget::InPlace {
                    track,
                    index: position.index(),
                },
                Some(before),
            )
        }
    };
    let mut remaining = MAX_STATE_BYTES
        .checked_sub(preset.state.len())
        .ok_or(LIMIT)?;
    let mut state = RackState::decode(rack_kind, &preset.state)?;
    let reviewed = reviewed_before.is_some();
    if reviewed {
        validate_known_leaves(&state)?;
    }
    let mut used_sources = BTreeSet::new();
    make_portable(&mut state, &mut |saved| {
        let digest = custom::fingerprint(saved);
        if used_sources.insert(digest.clone()) {
            let source = preset.custom_sources.get(&digest).ok_or(custom::MISSING)?;
            remaining = remaining
                .checked_sub(digest.len() + source.len())
                .ok_or(LIMIT)?;
            custom::validate(&digest, source)?;
        }
        Ok(())
    })?;
    if used_sources.len() != preset.custom_sources.len() {
        return Err(custom::UNREFERENCED);
    }

    // The saved slot namespace is independent of both projects' sample paths.
    let mut used = vec![false; preset.samples.len()];
    visit_mosaic(&mut state, &mut |index| {
        *used.get_mut(index).ok_or(EXTERNAL_MOSAIC)? = true;
        Ok(index)
    })?;
    let grain_slots = grain::index(&state, &preset.grain_samples, &mut used)?;
    if !used.into_iter().all(|used| used) {
        return Err(EXTERNAL_MOSAIC);
    }
    let mut samples = Vec::with_capacity(preset.samples.len());
    let mut grains = Vec::with_capacity(preset.grain_samples.len());
    for (index, wav) in preset.samples.iter().enumerate() {
        if wav.len() > remaining {
            return Err(LIMIT);
        }
        let (audio, channels) = Audio::read_wav_bytes_with_decoded_limit(wav, remaining as u64)?;
        let size = audio
            .frames
            .len()
            .checked_mul(8)
            .and_then(|bytes| bytes.checked_add(44))
            .ok_or(LIMIT)?;
        remaining = remaining.checked_sub(size.max(wav.len())).ok_or(LIMIT)?;
        let asset = PreparedAudio::stage(Arc::new(audio), channels)?;
        let path = asset.path().to_str().ok_or(EXTERNAL_MOSAIC)?.to_owned();
        if let Some(bindings) = grain_slots.get(&index) {
            grain::restore(&mut grains, bindings, &asset)?;
        } else {
            samples.push(json!({"sample": path}));
        }
        edit.document =
            std::borrow::Cow::Owned(edit.document.with_prepared_audio_asset(asset.clone())?);
        edit.sample_prune_candidates.insert(path);
        edit.prepared_samples.push(asset);
    }

    let position = match target {
        PresetTarget::NewTrack if kind == DeviceKind::Instrument => {
            edit.create_track(TrackKind::Instrument, label)?;
            let track = edit.ids.0.len() - 1;
            let index = 0;
            device::insert(edit, track, kind, builtin, index)?;
            DevicePosition { track, kind, index }.into()
        }
        PresetTarget::Append(track) if kind != DeviceKind::Instrument => {
            append(edit, track, kind, builtin)?
        }
        PresetTarget::InPlace { track, index } => {
            let position = existing(edit, track, kind, index)?.ok_or(UNSUPPORTED)?;
            let node = position.node(&edit.manifest);
            if device::code(node, kind).ok() != Some(builtin) {
                return Err(UNSUPPORTED);
            }
            let before = match reviewed_before {
                Some(before) => before,
                None => {
                    let before = rack_edit::read_at(&edit.document, node, position)?;
                    if !device::replaceable_rack(&before) {
                        return Err(PROTECTED);
                    }
                    before
                }
            };
            if let Location::Track(position) = position {
                check_grain_sources(&before, &edit.document, position.track, None)?;
            }
            // Explicit replacement retires the old children and their assignments
            // even when the portable bytes happen to match.
            if !reviewed
                && before == state
                && samples.is_empty()
                && grains.is_empty()
                && node["mosaicSamples"].is_null()
                && node["rackGrainSamples"].is_null()
                && preset.bypassed == node["bypassed"].as_bool().unwrap_or(false)
            {
                return Ok(());
            }
            if !known_grouped_cards(&node[crate::rack_grouping::cards::FIELD]) {
                return Err(SessionError::InvalidEdit(
                    "rack has unknown grouped card data",
                ));
            }
            let old_samples: Vec<_> = ["mosaicSamples", "rackGrainSamples"]
                .into_iter()
                .filter_map(|field| node[field].as_array())
                .flatten()
                .filter_map(|row| row["sample"].as_str().map(str::to_owned))
                .collect();
            edit.sample_prune_candidates.extend(old_samples);
            let host = rack_edit::host(position)?;
            let removed = vec![None; before.chains.len()];
            links::remap_chains(&mut edit.manifest, position.owner(), host, &removed)?;
            // A MIDI map row cannot name the Master.
            if let Location::Track(position) = position {
                edit.sync_track_sidecars()?;
                clear_chain_mappings(edit.document.to_mut(), position.track, host, rack_kind)?;
            }
            position
        }
        _ => return Err(UNSUPPORTED),
    };
    for (digest, source) in &preset.custom_sources {
        custom::stage(edit, digest, source)?;
    }
    if let Placement::Reviewed(rack) = placement {
        rack_edit::stage_with_hosted(edit, position, rack, &state, None)?;
    } else {
        rack_edit::stage(edit, position, &state)?;
    }
    let row = crate::edit::object(position.get_mut(edit)?, "rack")?;
    // Ungroup must not restore old labels, bypass settings or parameters by slot.
    row.remove(crate::rack_grouping::cards::FIELD);
    row.insert("bypassed".into(), json!(preset.bypassed));
    if grains.is_empty() {
        row.remove("rackGrainSamples");
    } else {
        row.insert("rackGrainSamples".into(), Value::Array(grains));
    }
    if samples.is_empty() {
        row.remove("mosaicSamples");
    } else {
        row.insert("mosaicSamples".into(), Value::Array(samples));
    }
    Ok(())
}

// Only discard the metadata that rack_grouping::cards can reconstruct.
fn known_grouped_cards(group: &Value) -> bool {
    let card = |value: &Value| {
        value.is_null()
            || value.as_object().is_some_and(|fields| {
                fields.iter().all(|(key, value)| match key.as_str() {
                    "kind" | "pluginId" | "pluginName" | "folded" | "bypassed" => {
                        !value.is_object() && !value.is_array()
                    }
                    "params" => value
                        .as_array()
                        .is_some_and(|items| items.iter().all(Value::is_number)),
                    "preset" => value.as_object().is_some_and(|tag| {
                        tag.iter().all(|(key, field)| match key.as_str() {
                            "id" | "name" => field.is_string(),
                            "loaded" => field
                                .as_array()
                                .is_some_and(|items| items.iter().all(Value::is_number)),
                            _ => false,
                        })
                    }),
                    _ => false,
                })
            })
    };
    group.is_null()
        || group.as_object().is_some_and(|sections| {
            sections.iter().all(|(key, value)| match key.as_str() {
                "instrument" => card(value),
                "devices" | "midiEffects" => {
                    value.as_array().is_some_and(|items| items.iter().all(card))
                }
                _ => false,
            })
        })
}

// MidiLearn.cs stores chain gain/mute/solo by rack address, child parameters
// by rack address and Sub, and nested pad parameters by outer chain instead.
// The rack itself survives the edit, so its volume and macro bindings stay.
fn clear_chain_mappings(
    document: &mut ProjectDocument,
    track: usize,
    host: i32,
    kind: RackKind,
) -> Result<(), SessionError> {
    let removed = |row: &Value| {
        if crate::launch_mapping::row_index(row, "TrackIndex") != Some(track) {
            return false;
        }
        let address = row["DeviceIndex"].as_i64();
        match row["Kind"].as_u64() {
            Some(12..=14) => address == Some(i64::from(host)) && row["ParamIndex"].is_u64(),
            Some(23 | 24) => address == Some(i64::from(host)) && row["Sub"].is_u64(),
            Some(27 | 29) => {
                kind == RackKind::Instrument && row["DeviceIndex"].is_u64() && row["Sub"].is_u64()
            }
            _ => false,
        }
    };
    if document.midi_map_rows().iter().any(removed) {
        crate::launch_mapping::editable(document)?.retain(|row| !removed(row));
    }
    Ok(())
}

// Hosted and Custom state is checked and bypassed by make_portable.
// Keep opaque native state outside the reviewed replacement path.
fn validate_known_leaves(rack: &RackState) -> Result<(), SessionError> {
    let plain = |child: &Child| {
        child.preview.is_empty()
            && child.plugin_id.is_empty()
            && child.payload.bytes().is_some_and(<[u8]>::is_empty)
    };
    for chain in &rack.chains {
        let instrument = &chain.instrument;
        if rack.kind == RackKind::Audio && instrument.kind != -1 {
            return Err(NONPORTABLE);
        }
        if let Some(nested) = instrument.payload.rack() {
            if !instrument.preview.is_empty() {
                return Err(NONPORTABLE);
            }
            validate_known_leaves(nested)?;
        } else if instrument.kind >= 0 {
            let state = instrument.payload.bytes().ok_or(NONPORTABLE)?;
            if !instrument.preview.is_empty() || !instrument.plugin_id.is_empty() {
                return Err(NONPORTABLE);
            }
            if !state.is_empty() {
                ndms_instruments::parameter_values(instrument.kind, Some(state))?;
            }
        } else if instrument.plugin_id.is_empty() && !plain(instrument) {
            return Err(NONPORTABLE);
        }
        if !chain.midi.iter().all(plain) {
            return Err(NONPORTABLE);
        }
        for child in &chain.effects {
            if (child.kind == -1 && !child.plugin_id.is_empty()) || child.kind == 28 {
                continue;
            }
            if child.kind == -1 || !plain(child) {
                return Err(NONPORTABLE);
            }
        }
    }
    Ok(())
}

fn make_portable(
    rack: &mut RackState,
    visit_custom: &mut impl FnMut(&SavedState) -> Result<(), SessionError>,
) -> Result<(), SessionError> {
    if rack.kind == RackKind::Midi {
        return device::replaceable_rack(rack)
            .then_some(())
            .ok_or(NONPORTABLE);
    }
    let instruments = matches!(rack.kind, RackKind::Instrument | RackKind::Drum);
    for chain in &mut rack.chains {
        if instruments {
            let instrument = &mut chain.instrument;
            if let Payload::Rack(nested) = &mut instrument.payload {
                make_portable(nested, visit_custom)?;
            } else if instrument.kind == -1 {
                if !instrument.plugin_id.is_empty() {
                    make_hosted_portable(instrument, DeviceKind::Instrument)?;
                }
            } else if !DeviceKind::supports_builtin_instrument(instrument.kind as u32) {
                return Err(NONPORTABLE);
            }
        }
        for child in &mut chain.effects {
            if child.kind == -1 {
                make_hosted_portable(child, DeviceKind::Audio)?;
            } else if child.kind == 28 {
                custom::make_dormant(child, visit_custom)?;
            } else if !ndms_effects::builtin_is_supported(child.kind as u32) {
                return Err(NONPORTABLE);
            }
        }
    }
    Ok(())
}

fn make_hosted_portable(child: &mut Child, kind: DeviceKind) -> Result<(), SessionError> {
    let id: PluginId = child.plugin_id.parse().map_err(|_| NONPORTABLE)?;
    if !id.supports_role(kind == DeviceKind::Instrument) {
        return Err(NONPORTABLE);
    }
    let state = child.payload.bytes().ok_or(NONPORTABLE)?;
    if !state.is_empty() {
        PluginState::from_bytes(id, state.to_vec())?;
    }
    child.plugin_id = id.to_string();
    child.preview.clear();
    // NRK1 stores effect bypass. Instrument processing requires its own session approval.
    if kind == DeviceKind::Audio {
        child.bypassed = true;
    }
    Ok(())
}

fn check_grain_sources(
    rack: &RackState,
    document: &ProjectDocument,
    track: usize,
    drum: Option<usize>,
) -> Result<(), SessionError> {
    for (index, chain) in rack.chains.iter().enumerate() {
        if chain.instrument.kind == 10
            && document
                .rack_grain_source(RackGrainAddress {
                    track,
                    drum,
                    chain: index,
                })
                .is_some()
        {
            return Err(SessionError::InvalidEdit(
                "rack Grain sample exists only in the current session",
            ));
        }
        if let Some(nested) = chain.instrument.payload.rack() {
            check_grain_sources(nested, document, track, Some(index))?;
        }
    }
    Ok(())
}

fn visit_mosaic(
    rack: &mut RackState,
    slot: &mut impl FnMut(usize) -> Result<usize, SessionError>,
) -> Result<(), SessionError> {
    for chain in &mut rack.chains {
        let child = &mut chain.instrument;
        if let Payload::Rack(nested) = &mut child.payload {
            visit_mosaic(nested, slot)?;
        } else if child.kind == 17 {
            let bytes = child.payload.bytes().ok_or(EXTERNAL_MOSAIC)?;
            let program = mosaic_program_text(Some(bytes))?;
            if program.is_empty() {
                continue;
            }
            let rewritten = remap_program(program, EXTERNAL_MOSAIC, slot)?;
            if rewritten != program {
                child.payload = Payload::Bytes(with_mosaic_program(Some(bytes), &rewritten)?);
            }
        }
    }
    Ok(())
}
