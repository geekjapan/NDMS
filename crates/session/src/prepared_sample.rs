// SPDX-License-Identifier: AGPL-3.0-only
// Sampler program timing follows Nota SamplerState.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::borrow::Cow;

use ndms_project::{PreparedAudio, PreparedAudioInfo, ProjectDocument};
use ndms_racks::{EmbeddedSample, Payload, RackKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::edit::{Candidate, object};
use crate::{
    ClipKind, Command, DeviceId, DeviceKind, SampleInstrumentKind, SessionError, TrackId,
    TrackKind, device, rack_edit,
};

const SAMPLE_METADATA: &str = "ndmsPreparedSample";
const MAX_FRAMES: usize = 16_000_000;

#[derive(Clone, Debug, PartialEq)]
pub enum PreparedSampleTarget {
    Chamber {
        device: DeviceId,
    },
    SessionAudioSlot {
        track: TrackId,
        scene: usize,
        beat: f64,
    },
    NewTrack {
        kind: SampleInstrumentKind,
        name: String,
    },
    Instrument {
        track: TrackId,
        kind: SampleInstrumentKind,
    },
    MosaicZone {
        track: TrackId,
        changes: crate::MosaicZoneEdit,
    },
    RhythmVoice {
        track: TrackId,
        voice: u8,
    },
    RackChain {
        rack: DeviceId,
        chain: usize,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedSampleInfo {
    pub sample_id: u64,
    pub name: String,
    pub root: u8,
    pub loop_enabled: bool,
    pub channels: u16,
    pub frames: usize,
    pub sample_rate: u32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    sample_id: u64,
    name: String,
    channels: u16,
    frames: usize,
    sample_rate: u32,
    digest: [u8; 32],
    program_loop: Option<bool>,
}

impl Receipt {
    fn new(name: &str, source: PreparedAudioInfo, program_loop: Option<bool>) -> Self {
        let hash = u64::from_be_bytes(source.digest[..8].try_into().expect("fixed digest size"));
        let sample_id = (hash & ((1_u64 << 53) - 1)).max(1);
        Self {
            sample_id,
            name: name.to_owned(),
            channels: source.channels,
            frames: source.frames,
            sample_rate: source.sample_rate,
            digest: source.digest,
            program_loop,
        }
    }

    fn verify(&self, source: PreparedAudioInfo) -> Result<(), SessionError> {
        let expected = Self::new(&self.name, source, self.program_loop);
        if self.digest != expected.digest
            || self.channels != expected.channels
            || self.frames != expected.frames
            || self.sample_rate != expected.sample_rate
            || self.sample_id != expected.sample_id
        {
            return Err(SessionError::InvalidEdit(
                "prepared sample content differs from its approval",
            ));
        }
        validate_name(&self.name)
    }
}

fn validate_name(name: &str) -> Result<(), SessionError> {
    if name
        .strip_prefix("Sample ")
        .filter(|ordinal| ordinal.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|ordinal| ordinal.parse::<u32>().ok())
        .is_none_or(|ordinal| ordinal == 0)
        || name.len() > 17
    {
        return Err(SessionError::InvalidEdit(
            "prepared sample requires an approved display label",
        ));
    }
    Ok(())
}

fn code(kind: SampleInstrumentKind) -> i32 {
    match kind {
        SampleInstrumentKind::Sampler => 1,
        SampleInstrumentKind::Grain => 10,
    }
}

fn matching(instrument: &Value, kind: SampleInstrumentKind) -> Result<(), SessionError> {
    if instrument["kind"].as_i64() != Some(i64::from(code(kind)))
        || instrument["pluginId"]
            .as_str()
            .is_some_and(|plugin| !plugin.is_empty())
    {
        return Err(SessionError::InvalidEdit(
            "prepared sample requires the matching native instrument",
        ));
    }
    Ok(())
}

pub(crate) fn info(
    document: &ProjectDocument,
    track: usize,
    kind: SampleInstrumentKind,
) -> Result<Option<PreparedSampleInfo>, SessionError> {
    let track = &document.manifest()["tracks"][track];
    if track["type"].as_u64() != Some(1) {
        return Err(SessionError::InvalidEdit(
            "prepared sample requires an instrument track",
        ));
    }
    let instrument = &track["instrument"];
    matching(instrument, kind)?;
    let sampler = &instrument["sampler"];
    if !sampler.is_null() && !sampler.is_object() {
        return Err(SessionError::MalformedField("sampler"));
    }
    let reference = match &sampler["sample"] {
        Value::Null => return Ok(None),
        Value::String(reference) if reference.is_empty() => return Ok(None),
        Value::String(reference) => reference,
        _ => return Err(SessionError::MalformedField("sampler.sample")),
    };
    if sampler[SAMPLE_METADATA].is_null() {
        return Err(SessionError::InvalidEdit(
            "existing sample has no prepared asset receipt",
        ));
    }
    let receipt: Receipt = serde_json::from_value(sampler[SAMPLE_METADATA].clone())
        .map_err(|_| SessionError::MalformedField("sampler.ndmsPreparedSample"))?;
    let actual = if let Some(asset) = document.prepared_audio(std::path::Path::new(reference)) {
        asset.info()
    } else {
        let digest_name: String = receipt.digest[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if reference.as_str() != format!("samples/{digest_name}.wav")
            || !(1..=2).contains(&receipt.channels)
            || !(1..=MAX_FRAMES).contains(&receipt.frames)
            || receipt.sample_rate == 0
        {
            return Err(SessionError::InvalidEdit(
                "prepared sample receipt is invalid",
            ));
        }
        PreparedAudioInfo {
            channels: receipt.channels,
            frames: receipt.frames,
            sample_rate: receipt.sample_rate,
            digest: receipt.digest,
        }
    };
    receipt.verify(actual)?;
    let root = match &sampler["rootNote"] {
        Value::Null => 60,
        value => value
            .as_u64()
            .filter(|root| *root <= 127)
            .ok_or(SessionError::MalformedField("sampler.rootNote"))? as u8,
    };
    Ok(Some(PreparedSampleInfo {
        sample_id: receipt.sample_id,
        name: receipt.name,
        root,
        loop_enabled: kind == SampleInstrumentKind::Sampler
            && match receipt.program_loop {
                Some(enabled) => enabled,
                None => ndms_instruments::sampler_parameter_values(sampler)?[7] >= 0.25,
            },
        channels: actual.channels,
        frames: actual.frames,
        sample_rate: actual.sample_rate,
    }))
}

pub(crate) fn assign(
    candidate: &mut Candidate<'_>,
    target: PreparedSampleTarget,
    asset: PreparedAudio,
    root: u8,
    name: &str,
) -> Result<TrackId, SessionError> {
    validate_name(name)?;
    if root > 127 || asset.audio().frames.len() > MAX_FRAMES {
        return Err(SessionError::InvalidEdit(
            "prepared sample exceeds frame or MIDI root bounds",
        ));
    }
    match target {
        PreparedSampleTarget::Chamber { device } => load_chamber(candidate, device, &asset, name),
        PreparedSampleTarget::SessionAudioSlot { track, scene, beat } => {
            crate::session_slots::add_prepared_audio(candidate, track, scene, asset, beat)?;
            Ok(track)
        }
        PreparedSampleTarget::NewTrack {
            kind,
            name: track_name,
        } => {
            candidate.create_track(TrackKind::Instrument, &track_name)?;
            let track = candidate
                .ids
                .0
                .last()
                .expect("new instrument track identity")
                .id;
            device::apply(
                candidate,
                &Command::InsertDevice {
                    track,
                    kind: DeviceKind::Instrument,
                    builtin_kind: code(kind),
                    index: 0,
                },
            )?;
            let index = candidate.track_index(track)?;
            assign_top(candidate, index, kind, asset, root, name)?;
            Ok(track)
        }
        PreparedSampleTarget::Instrument { track, kind } => {
            let index = candidate.track_index(track)?;
            assign_top(candidate, index, kind, asset, root, name)?;
            Ok(track)
        }
        PreparedSampleTarget::MosaicZone { track, changes } => {
            crate::mosaic_authoring::assign_zone(candidate, track, &changes, asset, root)?;
            Ok(track)
        }
        PreparedSampleTarget::RhythmVoice { track, voice } => {
            device::rhythm::assign_sample(candidate, track, voice, asset)?;
            Ok(track)
        }
        PreparedSampleTarget::RackChain { rack, chain } => {
            let pos = device::position(candidate, rack)?;
            if pos.kind != DeviceKind::Instrument {
                return Err(SessionError::InvalidEdit(
                    "prepared chain sample requires an instrument or drum rack",
                ));
            }
            let instrument = device::get(candidate, pos);
            let original = device::read_native_state_from(&candidate.document, instrument)?;
            let mut state = rack_edit::read_at(&candidate.document, instrument, pos)?;
            if !matches!(state.kind, RackKind::Instrument | RackKind::Drum)
                || original
                    .as_ref()
                    .is_some_and(|bytes| state.encode().ok().as_ref() != Some(bytes))
            {
                return Err(SessionError::InvalidEdit(
                    "existing rack state cannot be safely rewritten",
                ));
            }
            let chain = state
                .chains
                .get_mut(chain)
                .filter(|chain| chain.instrument.kind == 1 && chain.instrument.plugin_id.is_empty())
                .ok_or(SessionError::InvalidEdit(
                    "rack chain does not contain a native Sampler",
                ))?;
            let Payload::Bytes(program) = &mut chain.instrument.payload else {
                return Err(SessionError::InvalidEdit(
                    "rack Sampler has unsupported state",
                ));
            };
            asset.verify()?;
            let audio = asset.audio();
            let channels = asset.channels();
            if !program.is_empty() {
                edit_sampler_program(&candidate.document, program, true)?;
            }
            ndms_instruments::Instrument::prepare_embedded_sampler(
                audio.as_ref().clone(),
                root,
                false,
                (!program.is_empty()).then_some(program.as_slice()),
                48_000,
            )?;
            chain.sampler = Some(EmbeddedSample {
                channels: i32::from(channels),
                frames: audio.frames.len() as i64,
                sample_rate: f64::from(audio.sample_rate),
                root: i32::from(root),
                loop_enabled: false,
                samples: audio
                    .frames
                    .iter()
                    .flat_map(|frame| &frame[..usize::from(channels)])
                    .copied()
                    .collect(),
            });
            rack_edit::stage(candidate, pos, &state)?;
            Ok(candidate.ids.0[pos.track].id)
        }
    }
}

fn load_chamber(
    candidate: &mut Candidate<'_>,
    id: DeviceId,
    asset: &PreparedAudio,
    name: &str,
) -> Result<TrackId, SessionError> {
    const CHAMBER: u32 = 20;
    const USER_IR_MODE: usize = 6;
    let position = device::position(candidate, id)?;
    let row = device::get(candidate, position);
    if position.kind != DeviceKind::Audio
        || row["builtinKind"].as_u64() != Some(u64::from(CHAMBER))
        || row["pluginId"].as_str().is_some_and(|id| !id.is_empty())
    {
        return Err(SessionError::InvalidEdit(
            "target is not a built-in Chamber effect",
        ));
    }
    asset.verify()?;
    let audio = asset.audio();
    let state = ndms_effects::encode_chamber_ir(
        name,
        &audio.frames,
        audio.sample_rate,
        asset.channels(),
    )
    .map_err(|_| SessionError::InvalidEdit("sample is not a valid Chamber impulse response"))?;
    let mut staged = row.clone();
    let defaults = ndms_effects::builtin_parameters(CHAMBER).expect("Chamber parameters");
    let authored = crate::identity::items(&row["params"]);
    let mut params: Vec<_> = defaults
        .iter()
        .enumerate()
        .map(|(index, param)| {
            authored
                .get(index)
                .cloned()
                .unwrap_or_else(|| json!(param.default))
        })
        .collect();
    params[USER_IR_MODE] = json!(1.0);
    staged["params"] = json!(params);
    let bypassed = staged["bypassed"].take();
    staged["bypassed"] = json!(false);
    ndms_effects::Effect::prepare_with_state(&staged, Some(&state), 48_000, 128)
        .map_err(|_| SessionError::InvalidEdit("Chamber could not prepare the impulse response"))?;
    if bypassed.is_null() {
        staged
            .as_object_mut()
            .expect("effect row")
            .remove("bypassed");
    } else {
        staged["bypassed"] = bypassed;
    }
    let (document, reference) = candidate.document.with_plugin_state(&state)?;
    candidate.document = Cow::Owned(document);
    staged["state"] = json!(reference);
    *device::get_mut(candidate, position)? = staged;
    Ok(candidate.ids.0[position.track].id)
}

fn assign_top(
    candidate: &mut Candidate<'_>,
    track: usize,
    kind: SampleInstrumentKind,
    asset: PreparedAudio,
    root: u8,
    name: &str,
) -> Result<(), SessionError> {
    candidate.clip_track(track, ClipKind::Midi)?;
    let instrument = &candidate.manifest["tracks"][track]["instrument"];
    matching(instrument, kind)?;
    let reference = asset
        .path()
        .to_str()
        .ok_or(SessionError::InvalidEdit(
            "prepared sample has non-UTF-8 reference",
        ))?
        .to_owned();
    let mut state = device::read_native_state_from(&candidate.document, instrument)?;
    let (program_changed, program_loop) = if kind == SampleInstrumentKind::Sampler
        && let Some(state) = &mut state
        && !state.is_empty()
    {
        edit_sampler_program(&candidate.document, state, false)?
    } else {
        (false, None)
    };
    let receipt = Receipt::new(name, asset.info(), program_loop);
    let mut document = candidate.document.with_prepared_audio_asset(asset)?;
    let instrument = &mut candidate.manifest["tracks"][track]["instrument"];
    if program_changed {
        let (staged, reference) =
            document.with_plugin_state(state.as_deref().expect("changed program has state"))?;
        document = staged;
        instrument["state"] = json!(reference);
    }
    let sampler = object(instrument, "instrument")?
        .entry("sampler")
        .or_insert_with(|| json!({}));
    if sampler.is_null() {
        *sampler = json!({});
    }
    let sampler = object(sampler, "sampler")?;
    sampler.insert("sample".into(), json!(reference));
    sampler.insert("rootNote".into(), json!(root));
    sampler.insert(SAMPLE_METADATA.into(), json!(receipt));
    ndms_instruments::Instrument::prepare_with_state(
        &document,
        instrument,
        state.as_deref(),
        48_000,
    )?;
    candidate.document = Cow::Owned(document);
    Ok(())
}

fn edit_sampler_program(
    document: &ProjectDocument,
    bytes: &mut Vec<u8>,
    reset_loop: bool,
) -> Result<(bool, Option<bool>), SessionError> {
    // Validate the old state through the native decoder before removing sample-relative fields.
    ndms_instruments::Instrument::prepare_with_state(
        document,
        &json!({"kind": 1}),
        Some(bytes),
        48_000,
    )?;
    let header = if &bytes[..4] == b"SLC1" { 24 } else { 48 };
    let read = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let cuts = read(12) as usize;
    let warps = if header == 48 { read(28) as usize } else { 0 };
    let bpm = f64::from_le_bytes(bytes[16..24].try_into().unwrap());
    let end = header + cuts * 8 + warps * 16;
    let mut changed = cuts > 0 || warps > 0 || bpm != 0.;
    if changed {
        bytes[12..24].fill(0);
        if header == 48 {
            bytes[28..32].fill(0);
        }
        bytes.drain(header..end);
    }
    if bytes.len() == header {
        return Ok((changed, None));
    }
    let loop_mode = bytes.get_mut(header + 7 * 4..header + 8 * 4);
    let Some(loop_mode) = loop_mode else {
        return Ok((changed, Some(false)));
    };
    let loop_enabled = f32::from_le_bytes((&*loop_mode).try_into().unwrap()) >= 0.25;
    if reset_loop && loop_enabled {
        loop_mode.fill(0);
        changed = true;
    }
    Ok((changed, Some(loop_enabled && !reset_loop)))
}
