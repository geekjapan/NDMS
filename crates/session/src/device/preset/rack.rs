// SPDX-License-Identifier: AGPL-3.0-only
// Rack preset semantics adapted from Nota DAW PresetService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{collections::BTreeMap, fs::File, path::Path, sync::Arc};

use ndms_instruments::{
    MOSAIC_SAMPLE_PREFIX, mosaic_program_summary, mosaic_program_text, with_mosaic_program,
};
use ndms_media::Audio;
use ndms_plugins::{PluginId, PluginState};
use ndms_project::{MAX_STATE_BYTES, PreparedAudio, ProjectDocument, RackGrainAddress};
use ndms_racks::{Payload, RackKind, RackState, links};
use serde_json::{Value, json};

use crate::{DeviceKind, ProjectSession, SessionError, TrackId, TrackKind};
use crate::{device, edit::Candidate, identity::DevicePosition, rack_edit};

use super::PresetTarget;

const UNSUPPORTED: SessionError = SessionError::InvalidEdit("expected a built-in rack");
const EXTERNAL_MOSAIC: SessionError =
    SessionError::InvalidEdit("rack preset needs Mosaic samples imported into the project");
const LIMIT: SessionError = SessionError::InvalidEdit("rack preset exceeds its size limit");
const NONPORTABLE: SessionError = SessionError::InvalidEdit("rack contains unsupported devices");

#[derive(Clone, Debug, PartialEq)]
pub struct RackPreset {
    pub state: Vec<u8>,
    pub samples: Vec<Vec<u8>>,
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
    let track = session
        .track_index(track)
        .ok_or(SessionError::UnknownTrack(track))?;
    let document = session.document();
    let position = DevicePosition { track, kind, index };
    let node = device::node(document.manifest(), position);
    let builtin = device::code(node, kind)?;
    rack_kind(kind, builtin).ok_or(UNSUPPORTED)?;
    let mut state = rack_edit::read_at(document, node, position)?;
    make_portable(&mut state)?;
    check_grain_sources(&state, document, track, None)?;

    let mut samples = Vec::new();
    let mut slots = BTreeMap::new();
    let mut remaining = MAX_STATE_BYTES;
    visit_mosaic(&mut state, &mut |slot| {
        if let Some(&index) = slots.get(&slot) {
            return Ok(index);
        }
        let reference = node["mosaicSamples"][slot]["sample"]
            .as_str()
            .ok_or(EXTERNAL_MOSAIC)?;
        let (audio, channels) =
            if let Some((audio, channels)) = document.resident_sample(Path::new(reference)) {
                (Arc::clone(audio), channels)
            } else {
                let path = document.resolve_sample(reference)?;
                let file = File::open(path)?;
                let (audio, channels) =
                    Audio::read_wav_file_with_decoded_limit(&file, Some(remaining as u64))?;
                (Arc::new(audio), channels)
            };
        let size = audio
            .frames
            .len()
            .checked_mul(8)
            .and_then(|bytes| bytes.checked_add(44))
            .ok_or(LIMIT)?;
        remaining = remaining.checked_sub(size).ok_or(LIMIT)?;
        let mut wav = Vec::new();
        audio.write_wav_to(&mut wav, channels)?;
        let index = samples.len();
        slots.insert(slot, index);
        samples.push(wav);
        Ok(index)
    })?;
    let state = state.encode()?;
    remaining.checked_sub(state.len()).ok_or(LIMIT)?;
    Ok(RackPreset {
        state,
        samples,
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
    let (rack_kind, label) = rack_kind(kind, builtin).ok_or(UNSUPPORTED)?;
    let mut remaining = MAX_STATE_BYTES
        .checked_sub(preset.state.len())
        .ok_or(LIMIT)?;
    let mut state = RackState::decode(rack_kind, &preset.state)?;
    make_portable(&mut state)?;

    // The saved slot namespace is independent of both projects' sample paths.
    let mut used = vec![false; preset.samples.len()];
    visit_mosaic(&mut state, &mut |index| {
        *used.get_mut(index).ok_or(EXTERNAL_MOSAIC)? = true;
        Ok(index)
    })?;
    if !used.into_iter().all(|used| used) {
        return Err(EXTERNAL_MOSAIC);
    }
    let mut samples = Vec::with_capacity(preset.samples.len());
    for wav in &preset.samples {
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
        edit.document =
            std::borrow::Cow::Owned(edit.document.with_prepared_audio_asset(asset.clone())?);
        edit.sample_prune_candidates.insert(path.clone());
        edit.prepared_samples.push(asset);
        samples.push(json!({"sample": path}));
    }

    let (track, index) = match target {
        PresetTarget::NewTrack if kind == DeviceKind::Instrument => {
            edit.create_track(TrackKind::Instrument, label)?;
            let track = edit.ids.0.len() - 1;
            device::insert(edit, track, kind, builtin, 0)?;
            (track, 0)
        }
        PresetTarget::Append(track) if kind != DeviceKind::Instrument => {
            let track = edit.track_index(track)?;
            let index = edit.ids.0[track].devices(kind).len();
            device::insert(edit, track, kind, builtin, index)?;
            (track, index)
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
            let before = rack_edit::read_at(&edit.document, node, position)?;
            if !device::replaceable_rack(&before) {
                return Err(SessionError::InvalidEdit(
                    "rack contains hosted or Custom devices",
                ));
            }
            check_grain_sources(&before, &edit.document, track, None)?;
            if before == state
                && samples.is_empty()
                && node["mosaicSamples"].is_null()
                && preset.bypassed == node["bypassed"].as_bool().unwrap_or(false)
            {
                return Ok(());
            }
            let old_samples: Vec<_> = node["mosaicSamples"]
                .as_array()
                .into_iter()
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
            crate::rack_transactions::midi_learn::remap_chains(
                edit.document.to_mut(),
                track,
                host,
                &removed,
            )?;
            (track, index)
        }
        _ => return Err(UNSUPPORTED),
    };
    let position = DevicePosition { track, kind, index };
    rack_edit::stage(edit, position, &state)?;
    let row = crate::edit::object(device::get_mut(edit, position)?, "rack")?;
    row.insert("bypassed".into(), json!(preset.bypassed));
    if samples.is_empty() {
        row.remove("mosaicSamples");
    } else {
        row.insert("mosaicSamples".into(), Value::Array(samples));
    }
    Ok(())
}

fn make_portable(rack: &mut RackState) -> Result<(), SessionError> {
    if rack.kind != RackKind::Audio {
        return device::replaceable_rack(rack)
            .then_some(())
            .ok_or(NONPORTABLE);
    }
    for child in rack.chains.iter_mut().flat_map(|chain| &mut chain.effects) {
        if child.kind >= 0 {
            if child.kind == 28 || !ndms_effects::builtin_is_supported(child.kind as u32) {
                return Err(NONPORTABLE);
            }
            continue;
        }
        let id: PluginId = child.plugin_id.parse().map_err(|_| NONPORTABLE)?;
        if matches!(id, PluginId::AuInstrument { .. }) {
            return Err(NONPORTABLE);
        }
        let state = child.payload.bytes().ok_or(NONPORTABLE)?;
        if !state.is_empty() {
            PluginState::from_bytes(id, state.to_vec())?;
        }
        child.plugin_id = id.to_string();
        // The saved device needs its own processing approval after restore.
        child.bypassed = true;
        child.preview.clear();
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
            mosaic_program_summary(program)?;
            let mut rewritten = String::with_capacity(program.len());
            for line in program.lines() {
                let mut fields = line.split_ascii_whitespace();
                if fields.next() == Some("file") {
                    let index = fields
                        .next()
                        .and_then(|reference| reference.strip_prefix(MOSAIC_SAMPLE_PREFIX))
                        .and_then(|index| index.parse().ok())
                        .ok_or(EXTERNAL_MOSAIC)?;
                    if fields.clone().any(|field| field.starts_with("sf2=")) {
                        return Err(EXTERNAL_MOSAIC);
                    }
                    use std::fmt::Write;
                    write!(rewritten, "file {MOSAIC_SAMPLE_PREFIX}{}", slot(index)?).unwrap();
                    for field in fields {
                        write!(rewritten, " {field}").unwrap();
                    }
                    rewritten.push('\n');
                } else {
                    rewritten.push_str(line);
                    rewritten.push('\n');
                }
            }
            if rewritten != program {
                child.payload = Payload::Bytes(with_mosaic_program(Some(bytes), &rewritten)?);
            }
        }
    }
    Ok(())
}
