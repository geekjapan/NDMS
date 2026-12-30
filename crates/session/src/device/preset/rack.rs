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
use ndms_plugins::{PluginDescriptor, PluginId, PluginState};
use ndms_project::{MAX_STATE_BYTES, PreparedAudio, ProjectDocument, RackGrainAddress};
use ndms_racks::{Child, Payload, RackKind, RackState, grouping::DRUM_BASE, links};
use serde_json::{Value, json};

use crate::device::{self, Location};
use crate::hosted::{NotaPlugin, STATE_LIMIT};
use crate::{
    DeviceId, DeviceKind, EditPreview, ProjectSession, SessionError, Stamp, TrackId, TrackKind,
};
use crate::{
    edit::Candidate, identity::DevicePosition, mosaic_authoring::MAX_PROGRAM_FILES, rack_edit,
};

use super::PresetTarget;
use super::mosaic::{Samples, is_complete, renumber};

mod custom;
mod grain;
pub use grain::RackGrainSample;

const UNSUPPORTED: SessionError = SessionError::InvalidEdit("expected a built-in rack");
const NOT_BUNDLED: &str = "rack preset needs Mosaic samples imported into the project";
const EXTERNAL_MOSAIC: SessionError = SessionError::InvalidEdit(NOT_BUNDLED);
const TOO_LARGE: &str = "rack preset exceeds its size limit";
const LIMIT: SessionError = SessionError::InvalidEdit(TOO_LARGE);
const NONPORTABLE: SessionError = SessionError::InvalidEdit("rack contains unsupported devices");
const PROTECTED: SessionError = SessionError::InvalidEdit("rack contains hosted or Custom devices");

/// A preset that holds macro values and no rack contents starts with this tag.
const MACROS: &[u8; 8] = b"NDMSMACR";

#[derive(Clone, Debug, PartialEq)]
pub struct RackPreset {
    /// The native rack state, or `RackPreset::macros` values for a file without one.
    pub state: Vec<u8>,
    pub samples: Vec<Vec<u8>>,
    pub grain_samples: Vec<RackGrainSample>,
    /// The scripts of Custom devices by fingerprint. An empty source is a script that the
    /// preset file did not have. Its device stays off.
    pub custom_sources: BTreeMap<String, String>,
    pub bypassed: bool,
}

/// A checked preset, ready to place.
struct Contents<'a> {
    state: RackState,
    remaining: usize,
    grains: BTreeMap<usize, Vec<&'a RackGrainSample>>,
}

impl RackPreset {
    /// A preset file without rack contents (PresetService.cs:385-407, 484-491 and 907-912).
    /// It fills no chains: a new rack is empty, and a rack in place keeps its chains.
    /// A macro without a value stays where it is.
    pub fn macros(values: [Option<f32>; 8]) -> Self {
        let mut state = MACROS.to_vec();
        for value in values {
            state.extend(value.unwrap_or(f32::NAN).clamp(0., 1.).to_le_bytes());
        }
        Self {
            state,
            samples: Vec::new(),
            grain_samples: Vec::new(),
            custom_sources: BTreeMap::new(),
            bypassed: false,
        }
    }

    /// The macro values of a preset without rack contents.
    pub fn macro_values(&self) -> Option<[Option<f32>; 8]> {
        let bytes = self.state.strip_prefix(MACROS)?;
        let (values, rest) = bytes.as_chunks::<4>();
        if values.len() != 8 || !rest.is_empty() {
            return None;
        }
        let values = std::array::from_fn(|index| {
            let value = f32::from_le_bytes(values[index]);
            (!value.is_nan()).then_some(value)
        });
        let valid = |value: &f32| (0.0..=1.0).contains(value);
        values.iter().flatten().all(valid).then_some(values)
    }

    /// Read the rack of a preset file. `mosaic` points each program at the samples that the
    /// caller embeds. The caller adds these samples, and those of the Grain chains.
    ///
    /// Also counts the plug-ins whose saved settings are too large for NDMS. They keep their
    /// place in the rack and start with their own settings.
    pub fn from_state(
        kind: DeviceKind,
        builtin: i32,
        state: &[u8],
        scripts: &BTreeMap<String, String>,
        mosaic: &mut impl FnMut(&str) -> Result<String, SessionError>,
    ) -> Result<(Self, usize), SessionError> {
        let (rack_kind, _) = rack_kind(kind, builtin).ok_or(UNSUPPORTED)?;
        let mut state = RackState::decode(rack_kind, state)?;
        let mut reset = 0;
        visit_hosted(&mut state, &mut |child, _| {
            if child
                .payload
                .bytes()
                .is_some_and(|state| state.len() > STATE_LIMIT)
            {
                child.payload = Payload::Bytes(Vec::new());
                reset += 1;
            }
        });
        let mut custom_sources = BTreeMap::new();
        make_portable(&mut state, &mut |saved| {
            let digest = custom::fingerprint(saved);
            let source = scripts
                .get(&digest)
                .filter(|source| custom::validate(&digest, source).is_ok());
            custom_sources.insert(digest, source.cloned().unwrap_or_default());
            Ok(())
        })?;
        visit_mosaic(&mut state, mosaic)?;
        let preset = Self {
            state: state.encode()?,
            samples: Vec::new(),
            grain_samples: Vec::new(),
            custom_sources,
            bypassed: false,
        };
        Ok((preset, reset))
    }

    /// Point the Mosaic programs of a rack state at other references. Preset files name samples
    /// by path.
    pub fn map_mosaic(
        kind: DeviceKind,
        builtin: i32,
        state: &[u8],
        mosaic: &mut impl FnMut(&str) -> Result<String, SessionError>,
    ) -> Result<Vec<u8>, SessionError> {
        let (rack_kind, _) = rack_kind(kind, builtin).ok_or(UNSUPPORTED)?;
        let mut state = RackState::decode(rack_kind, state)?;
        visit_mosaic(&mut state, mosaic)?;
        Ok(state.encode()?)
    }

    /// Rewrite the identifiers and states of the plug-ins in a rack state. The order of the calls
    /// stays the same for one rack.
    pub fn map_plugins(
        kind: DeviceKind,
        builtin: i32,
        state: &[u8],
        rewrite: &mut impl FnMut(&mut String, &mut Vec<u8>, DeviceKind),
    ) -> Result<Vec<u8>, SessionError> {
        let (rack_kind, _) = rack_kind(kind, builtin).ok_or(UNSUPPORTED)?;
        let mut state = RackState::decode(rack_kind, state)?;
        visit_hosted(&mut state, &mut |child, kind| {
            if let Payload::Bytes(state) = &mut child.payload {
                rewrite(&mut child.plugin_id, state, kind);
            }
        });
        Ok(state.encode()?)
    }

    /// The names and values of the eight macros, as Nota's preset files list them.
    pub fn named_macros(
        &self,
        kind: DeviceKind,
        builtin: i32,
    ) -> Result<BTreeMap<String, f32>, SessionError> {
        let (rack_kind, _) = rack_kind(kind, builtin).ok_or(UNSUPPORTED)?;
        let state = match self.macro_values() {
            Some(values) => {
                let state = RackState::empty(rack_kind);
                return Ok(values
                    .into_iter()
                    .enumerate()
                    .filter_map(|(index, value)| Some((macro_name(&state, index), value?)))
                    .collect());
            }
            None => RackState::decode(rack_kind, &self.state)?,
        };
        Ok(state
            .macro_values
            .into_iter()
            .enumerate()
            .map(|(index, value)| (macro_name(&state, index), value))
            .collect())
    }

    /// Read macro values by the names that a new rack of this kind has. The other macros return
    /// to zero, except in a MIDI rack preset without any names (PresetService.cs:385-401, 849-853).
    pub fn from_macros(
        kind: DeviceKind,
        builtin: i32,
        named: &BTreeMap<String, f32>,
    ) -> Result<Self, SessionError> {
        let (rack_kind, _) = rack_kind(kind, builtin).ok_or(UNSUPPORTED)?;
        let state = RackState::empty(rack_kind);
        let keep = rack_kind == RackKind::Midi && named.is_empty();
        Ok(Self::macros(std::array::from_fn(|index| {
            let value = named.get(&macro_name(&state, index));
            (!keep).then(|| value.copied().unwrap_or_default())
        })))
    }

    /// A Grain chain of this rack can take the sample.
    pub fn accepts_grain(&self, kind: DeviceKind, builtin: i32, sample: &RackGrainSample) -> bool {
        let state = rack_kind(kind, builtin)
            .and_then(|(rack_kind, _)| RackState::decode(rack_kind, &self.state).ok());
        state.is_some_and(|state| sample.fits(&state))
    }

    /// Check the whole preset without placing it.
    pub fn check(&self, kind: DeviceKind, builtin: i32) -> Result<(), SessionError> {
        let (rack_kind, _) = rack_kind(kind, builtin).ok_or(UNSUPPORTED)?;
        if self.macro_values().is_some() {
            return Ok(());
        }
        self.contents(rack_kind, false).map(|_| ())
    }

    /// Every script and every Mosaic sample is in the preset, and NDMS knows its plug-ins.
    pub fn is_complete(&self, kind: DeviceKind, builtin: i32) -> bool {
        let mut complete = self
            .custom_sources
            .values()
            .all(|source| !source.is_empty());
        if let Some((rack_kind, _)) = rack_kind(kind, builtin)
            && let Ok(mut state) = RackState::decode(rack_kind, &self.state)
        {
            visit_hosted(&mut state, &mut |child, _| {
                complete &= child.plugin_id.parse::<PluginId>().is_ok();
            });
        }
        let read = Self::map_mosaic(kind, builtin, &self.state, &mut |program| {
            complete &= is_complete(program);
            Ok(program.to_owned())
        });
        read.is_ok() && complete
    }

    /// Point the plug-ins that a Nota file named at the approved ones that match. Nothing else
    /// changes, and a plug-in still needs its usual approval to run.
    pub fn link_plugins(
        &self,
        kind: DeviceKind,
        builtin: i32,
        approved: &[PluginDescriptor],
    ) -> Option<Self> {
        let (rack_kind, _) = rack_kind(kind, builtin)?;
        let mut state = RackState::decode(rack_kind, &self.state).ok()?;
        let mut linked = false;
        visit_hosted(&mut state, &mut |child, kind| {
            let instrument = kind == DeviceKind::Instrument;
            let found = NotaPlugin::parse(&child.plugin_id)
                .and_then(|plugin| plugin.find(approved, instrument));
            if let Some(id) = found {
                child.plugin_id = id.to_string();
                linked = true;
            }
        });
        linked.then_some(())?;
        Some(Self {
            state: state.encode().ok()?,
            ..self.clone()
        })
    }

    fn contents(&self, kind: RackKind, reviewed: bool) -> Result<Contents<'_>, SessionError> {
        let mut remaining = MAX_STATE_BYTES.checked_sub(self.state.len()).ok_or(LIMIT)?;
        let mut state = RackState::decode(kind, &self.state)?;
        if reviewed {
            validate_known_leaves(&state)?;
        }
        let mut used_sources = BTreeSet::new();
        make_portable(&mut state, &mut |saved| {
            let digest = custom::fingerprint(saved);
            if used_sources.insert(digest.clone()) {
                let source = self.custom_sources.get(&digest).ok_or(custom::MISSING)?;
                remaining = remaining
                    .checked_sub(digest.len() + source.len())
                    .ok_or(LIMIT)?;
                if !source.is_empty() {
                    custom::validate(&digest, source)?;
                }
            }
            Ok(())
        })?;
        if used_sources.len() != self.custom_sources.len() {
            return Err(custom::UNREFERENCED);
        }

        // The saved slot namespace is independent of both projects' sample paths.
        let mut used = vec![false; self.samples.len()];
        visit_mosaic(&mut state, &mut |program| {
            renumber(program, &mut |index| {
                *used.get_mut(index).ok_or(EXTERNAL_MOSAIC)? = true;
                Ok(index)
            })
        })?;
        let grains = grain::index(&state, &self.grain_samples, &mut used)?;
        if !used.into_iter().all(|used| used) {
            return Err(EXTERNAL_MOSAIC);
        }
        Ok(Contents {
            state,
            remaining,
            grains,
        })
    }
}

/// RackCore.h:392-407 and MidiRack.cpp:42.
fn macro_name(state: &RackState, index: usize) -> String {
    match state.kind {
        RackKind::Instrument | RackKind::Drum => format!("macro{}", index + 1),
        RackKind::Midi if !state.macro_names[index].is_empty() => state.macro_names[index].clone(),
        RackKind::Audio | RackKind::Midi => format!("Macro {}", index + 1),
    }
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
    let track = session
        .track_index(track)
        .ok_or(SessionError::UnknownTrack(track))?;
    let document = session.document();
    let position = DevicePosition { track, kind, index };
    let node = device::node(document.manifest(), position);
    let builtin = device::code(node, kind)?;
    rack_kind(kind, builtin).ok_or(UNSUPPORTED)?;
    let mut state = rack_edit::read_at(document, node, position)?;
    state.forget_damage();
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
    check_grain_sources(&state, document, track, None)?;

    let mut samples = Samples::new(document, remaining, NOT_BUNDLED, TOO_LARGE);
    visit_mosaic(&mut state, &mut |program| {
        samples.program(program, &node["mosaicSamples"])
    })?;
    let grain_samples = grain::capture(&state, &node["rackGrainSamples"], |reference| {
        samples.embed(reference)
    })?;
    let state = state.encode()?;
    samples.remaining.checked_sub(state.len()).ok_or(LIMIT)?;
    Ok(RackPreset {
        state,
        samples: samples.files,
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
            let position = device::position(edit, rack)?;
            let node = device::get(edit, position);
            if position.kind != kind || device::code(node, kind)? != builtin {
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
            visit_mosaic(&mut portable, &mut |program| {
                renumber(program, &mut |slot| {
                    let reference = node["mosaicSamples"][slot]["sample"]
                        .as_str()
                        .ok_or(EXTERNAL_MOSAIC)?;
                    check_sample(reference)?;
                    Ok(slot)
                })
            })?;
            grain::capture(&portable, &node["rackGrainSamples"], check_sample)?;
            // The same plug-in in the same slot, even with identical saved bytes,
            // belongs to a new instance. Only Undo may recover the old identity.
            edit.ids.1.remove(&rack);
            let track = edit.ids.0[position.track].id;
            (
                PresetTarget::InPlace {
                    track,
                    index: position.index,
                },
                Some(before),
            )
        }
    };
    if let Some(values) = preset.macro_values() {
        return apply_macros(edit, target, kind, builtin, label, values);
    }
    let reviewed = reviewed_before.is_some();
    let Contents {
        state,
        mut remaining,
        grains: grain_slots,
    } = preset.contents(rack_kind, reviewed)?;
    let (samples, grains) = stage_samples(edit, preset, &mut remaining, &grain_slots)?;

    let position = match target {
        PresetTarget::NewTrack if kind == DeviceKind::Instrument => {
            new_track(edit, kind, builtin, label)?
        }
        PresetTarget::Append(track) if kind != DeviceKind::Instrument => {
            append(edit, track, kind, builtin)?
        }
        PresetTarget::InPlace { track, index } => {
            let track = edit.track_index(track)?;
            if index >= edit.ids.0[track].devices(kind).len() {
                return Err(UNSUPPORTED);
            }
            let position = DevicePosition { track, kind, index };
            let node = device::get(edit, position);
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
            check_grain_sources(&before, &edit.document, track, None)?;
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
            links::remap_chains(
                &mut edit.manifest,
                links::LinkOwner::Track(track),
                host,
                &removed,
            )?;
            edit.sync_track_sidecars()?;
            clear_chain_mappings(edit.document.to_mut(), track, host, rack_kind)?;
            if let Some(&rack) = edit.ids.0[track].devices(kind).get(index) {
                rack_edit::children::replace(edit, rack);
            }
            crate::controller_overrides::remap_chains(
                edit.document.to_mut(),
                track,
                host,
                &removed,
            )?;
            position.into()
        }
        _ => return Err(UNSUPPORTED),
    };
    stage_scripts(edit, preset)?;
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

/// Bring the samples of a preset into the project. Returns the rows of the Mosaic and Grain tables.
fn stage_samples(
    edit: &mut Candidate<'_>,
    preset: &RackPreset,
    remaining: &mut usize,
    grain_slots: &BTreeMap<usize, Vec<&RackGrainSample>>,
) -> Result<(Vec<Value>, Vec<Value>), SessionError> {
    let mut samples = Vec::with_capacity(preset.samples.len());
    let mut grains = Vec::with_capacity(preset.grain_samples.len());
    for (index, wav) in preset.samples.iter().enumerate() {
        if wav.len() > *remaining {
            return Err(LIMIT);
        }
        let (audio, channels) = Audio::read_wav_bytes_with_decoded_limit(wav, *remaining as u64)?;
        let size = audio
            .frames
            .len()
            .checked_mul(8)
            .and_then(|bytes| bytes.checked_add(44))
            .ok_or(LIMIT)?;
        *remaining = remaining.checked_sub(size.max(wav.len())).ok_or(LIMIT)?;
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
    Ok((samples, grains))
}

fn stage_scripts(edit: &mut Candidate<'_>, preset: &RackPreset) -> Result<(), SessionError> {
    for (digest, source) in &preset.custom_sources {
        if !source.is_empty() {
            custom::stage(edit, digest, source)?;
        }
    }
    Ok(())
}

/// Fill the new Drum Rack on a chain of an Instrument Rack (PresetService.cs:166-184).
/// A preset without rack contents leaves it empty.
pub(crate) fn fill_nested_drum(
    edit: &mut Candidate<'_>,
    position: DevicePosition,
    root: &mut RackState,
    chain: usize,
    preset: &RackPreset,
) -> Result<(), SessionError> {
    if preset.macro_values().is_some() {
        return Ok(());
    }
    let Contents {
        mut state,
        mut remaining,
        grains: slots,
    } = preset.contents(RackKind::Drum, false)?;
    let (samples, mut grains) = stage_samples(edit, preset, &mut remaining, &slots)?;
    stage_scripts(edit, preset)?;
    let host = DRUM_BASE - i32::try_from(chain).map_err(|_| UNSUPPORTED)?;
    for row in &mut grains {
        row["deviceIndex"] = json!(host);
    }
    // The chains of a rack share the sample tables of their track.
    let node = device::get_mut(edit, position)?;
    let mut append = |field: &'static str, rows: Vec<Value>| {
        if rows.is_empty() {
            return Ok::<_, SessionError>(0);
        }
        if node[field].is_null() {
            node[field] = json!([]);
        }
        let table = node[field]
            .as_array_mut()
            .ok_or(SessionError::MalformedField(field))?;
        let offset = table.len();
        table.extend(rows);
        Ok(offset)
    };
    append("rackGrainSamples", grains)?;
    let count = samples.len();
    let offset = append("mosaicSamples", samples)?;
    if offset + count > MAX_PROGRAM_FILES {
        return Err(SessionError::InvalidEdit("Mosaic sample table is full"));
    }
    visit_mosaic(&mut state, &mut |program| {
        renumber(program, &mut |slot| Ok(offset + slot))
    })?;
    let child = root
        .chains
        .get_mut(chain)
        .map(|chain| &mut chain.instrument)
        .filter(|child| child.kind == 4 && child.plugin_id.is_empty())
        .ok_or(UNSUPPORTED)?;
    child.bypassed = preset.bypassed;
    child.payload = Payload::Rack(Box::new(state));
    Ok(())
}

fn new_track(
    edit: &mut Candidate<'_>,
    kind: DeviceKind,
    builtin: i32,
    label: &str,
) -> Result<Location, SessionError> {
    edit.create_track(TrackKind::Instrument, label)?;
    let track = edit.ids.0.len() - 1;
    device::insert(edit, track, kind, builtin, 0)?;
    let index = 0;
    Ok(DevicePosition { track, kind, index }.into())
}

/// Nota's Master takes audio effect racks like any track (DeviceInsertService.cs:134 and 603-638).
fn append(
    edit: &mut Candidate<'_>,
    track: TrackId,
    kind: DeviceKind,
    builtin: i32,
) -> Result<Location, SessionError> {
    if track == TrackId::MASTER {
        if kind != DeviceKind::Audio {
            return Err(UNSUPPORTED);
        }
        let row = device::effect_row(kind, builtin)?;
        return device::append_master(edit, row);
    }
    let track = edit.track_index(track)?;
    let index = edit.ids.0[track].devices(kind).len();
    device::insert(edit, track, kind, builtin, index)?;
    Ok(DevicePosition { track, kind, index }.into())
}

fn apply_macros(
    edit: &mut Candidate<'_>,
    target: PresetTarget,
    kind: DeviceKind,
    builtin: i32,
    label: &str,
    values: [Option<f32>; 8],
) -> Result<(), SessionError> {
    let position = match target {
        PresetTarget::NewTrack if kind == DeviceKind::Instrument => {
            new_track(edit, kind, builtin, label)?
        }
        PresetTarget::Append(track) if kind != DeviceKind::Instrument => {
            append(edit, track, kind, builtin)?
        }
        PresetTarget::InPlace { track, index } => {
            let track = edit.track_index(track)?;
            let position = DevicePosition { track, kind, index };
            if index >= edit.ids.0[track].devices(kind).len()
                || device::code(device::get(edit, position), kind).ok() != Some(builtin)
            {
                return Err(UNSUPPORTED);
            }
            // Nota changes nothing in an instrument rack here (PresetService.cs:799-808).
            if kind == DeviceKind::Instrument {
                return Ok(());
            }
            position.into()
        }
        _ => return Err(UNSUPPORTED),
    };
    let mut state = rack_edit::read_at(&edit.document, position.node(&edit.manifest), position)?;
    let mut changed = false;
    for (index, value) in values.into_iter().enumerate() {
        if let Some(value) = value {
            changed |= state.apply_macro_with_changes(index, value)?;
        }
    }
    if changed {
        let rack = match position {
            Location::Track(at) => Some(edit.ids.0[at.track].devices(kind)[at.index]),
            Location::Master(index) => edit.ids.master_audio_device_id(index),
        };
        let rack = rack.ok_or(UNSUPPORTED)?;
        rack_edit::stage_with_hosted(edit, position, rack, &state, None)?;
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

/// Visit the plug-ins of a rack, with the role that each one has.
fn visit_hosted(rack: &mut RackState, visit: &mut impl FnMut(&mut Child, DeviceKind)) {
    let instruments = matches!(rack.kind, RackKind::Instrument | RackKind::Drum);
    for chain in &mut rack.chains {
        if let Payload::Rack(nested) = &mut chain.instrument.payload {
            visit_hosted(nested, visit);
        } else if instruments && !chain.instrument.plugin_id.is_empty() {
            visit(&mut chain.instrument, DeviceKind::Instrument);
        }
        for child in &mut chain.effects {
            if child.kind == -1 {
                visit(child, DeviceKind::Audio);
            }
        }
    }
}

fn make_hosted_portable(child: &mut Child, kind: DeviceKind) -> Result<(), SessionError> {
    let id = match child.plugin_id.parse() {
        Ok(id) => Some(id),
        // Without a matching plug-in the child waits under the name that Nota gave it.
        Err(_) => match NotaPlugin::parse(&child.plugin_id).ok_or(NONPORTABLE)? {
            NotaPlugin::Vst2(id) => Some(id),
            NotaPlugin::Vst3(_) | NotaPlugin::AudioUnit { .. } => None,
        },
    };
    if id.is_some_and(|id: PluginId| !id.supports_role(kind == DeviceKind::Instrument)) {
        return Err(NONPORTABLE);
    }
    let state = child.payload.bytes().ok_or(NONPORTABLE)?;
    match id {
        Some(id) => {
            if !state.is_empty() {
                PluginState::from_bytes(id, state.to_vec())?;
            }
            child.plugin_id = id.to_string();
        }
        None if state.len() > STATE_LIMIT => return Err(NONPORTABLE),
        None => {}
    }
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

/// Rewrite the program of every Mosaic, including the pads of a nested Drum Rack.
fn visit_mosaic(
    rack: &mut RackState,
    rewrite: &mut impl FnMut(&str) -> Result<String, SessionError>,
) -> Result<(), SessionError> {
    for chain in &mut rack.chains {
        let child = &mut chain.instrument;
        if let Payload::Rack(nested) = &mut child.payload {
            visit_mosaic(nested, rewrite)?;
        } else if child.kind == 17 {
            let bytes = child.payload.bytes().ok_or(EXTERNAL_MOSAIC)?;
            let program = mosaic_program_text(Some(bytes))?;
            if program.is_empty() {
                continue;
            }
            let rewritten = rewrite(program)?;
            if rewritten != program {
                child.payload = Payload::Bytes(with_mosaic_program(Some(bytes), &rewritten)?);
            }
        }
    }
    Ok(())
}
