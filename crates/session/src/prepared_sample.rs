// SPDX-License-Identifier: AGPL-3.0-only
// Sampler program timing follows Nota SamplerState.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{borrow::Cow, fs::File, path::Path};

use ndms_instruments::{
    SamplerLoopMode, SamplerSlicePolicy, sampler_controls, sampler_editor_program,
    sampler_program_state,
};
use ndms_media::{Audio, WavReader};
use ndms_project::{PreparedAudio, PreparedAudioInfo, ProjectDocument};
use ndms_racks::{Chain, Child, EmbeddedSample, Payload, RackKind, RackState};
use ndms_transport::TempoMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::edit::{Candidate, object};
use crate::{
    AudioImportTarget, ClipKind, Command, DeviceId, DeviceKind, SampleInstrumentKind, SessionError,
    SessionNote, TrackId, TrackKind, device, rack_edit,
};

const SAMPLE_METADATA: &str = "ndmsPreparedSample";
const MAX_FRAMES: usize = 16_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct InstrumentSample {
    kind: SampleInstrumentKind,
    sample: PreparedDeviceSample,
}

impl InstrumentSample {
    pub(crate) fn new(
        kind: SampleInstrumentKind,
        asset: PreparedAudio,
        root: u8,
        name: String,
    ) -> Self {
        Self {
            kind,
            sample: PreparedDeviceSample::new(asset, root, name),
        }
    }

    pub(crate) fn kind_code(&self) -> u32 {
        code(self.kind) as u32
    }

    pub(crate) fn install(
        &self,
        candidate: &mut Candidate<'_>,
        track: TrackId,
    ) -> Result<(), SessionError> {
        self.sample.install(
            candidate,
            PreparedSampleTarget::Instrument {
                track,
                kind: self.kind,
            },
        )
    }
}

#[derive(Clone)]
pub struct PreparedDeviceSample {
    asset: PreparedAudio,
    root: u8,
    name: String,
}

impl std::fmt::Debug for PreparedDeviceSample {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedDeviceSample")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl PartialEq for PreparedDeviceSample {
    fn eq(&self, other: &Self) -> bool {
        self.asset.path() == other.asset.path()
            && self.root == other.root
            && self.name == other.name
    }
}

impl PreparedDeviceSample {
    pub(crate) fn new(asset: PreparedAudio, root: u8, name: String) -> Self {
        Self { asset, root, name }
    }

    pub(crate) fn install(
        &self,
        candidate: &mut Candidate<'_>,
        target: PreparedSampleTarget,
    ) -> Result<(), SessionError> {
        assign(candidate, target, self.asset.clone(), self.root, &self.name)?;
        candidate.prepared_samples.push(self.asset.clone());
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PreparedSampleTarget {
    ImportedAudio {
        target: AudioImportTarget,
        name: String,
    },
    Chamber {
        device: DeviceId,
    },
    RackChamber {
        rack: DeviceId,
        outer_chain: Option<usize>,
        chain: usize,
        slot: usize,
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
    RackInsert {
        rack: DeviceId,
        drum_pad: Option<u8>,
    },
    NestedDrumPad {
        rack: DeviceId,
        outer_chain: usize,
        note: u8,
    },
    RackSamplerPopup {
        rack: DeviceId,
        outer_chain: Option<usize>,
        chain: usize,
    },
}

/// What a Drum Rack pad is called after a sample lands on it (RackCardView.Drum.cs:794-797).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PadName {
    /// Already part of the song or the factory library.
    Known(String),
    /// The stem of a file on this device. The song keeps it, and MCP and scripts read
    /// the numbered label instead.
    LocalFile(String),
}

impl PadName {
    fn store(&self, manifest: &mut Value) -> Option<String> {
        let (name, local) = match self {
            Self::Known(name) => (name, false),
            Self::LocalFile(name) => (name, true),
        };
        let valid = !name.is_empty() && name.len() <= 1024 && !name.contains('\0');
        (valid && (!local || ndms_project::mark_local_name(manifest, name))).then(|| name.clone())
    }
}

impl PreparedSampleTarget {
    /// The label of the pad a drop on a Drum Rack goes to.
    pub fn sample_label(&self) -> String {
        let trigger = match *self {
            Self::RackInsert {
                drum_pad: Some(note),
                ..
            }
            | Self::NestedDrumPad { note, .. } => i32::from(note),
            _ => -1,
        };
        crate::rack_layout::sample_label(trigger)
    }

    /// The same drop on another pad of the same rack.
    fn on_pad(&self, note: u8) -> Option<Self> {
        match *self {
            Self::RackInsert {
                rack,
                drum_pad: Some(_),
            } => Some(Self::RackInsert {
                rack,
                drum_pad: Some(note),
            }),
            Self::NestedDrumPad {
                rack, outer_chain, ..
            } => Some(Self::NestedDrumPad {
                rack,
                outer_chain,
                note,
            }),
            _ => None,
        }
    }
}

/// One sample of a drop that fills several pads.
#[derive(Clone, Debug)]
pub struct PadSample {
    pub note: u8,
    pub name: PadName,
    pub audio: PreparedAudio,
}

pub(crate) fn assign_pads(
    candidate: &mut Candidate<'_>,
    target: &PreparedSampleTarget,
    samples: &[PadSample],
) -> Result<TrackId, SessionError> {
    let mut track = None;
    for sample in samples {
        let target = target.on_pad(sample.note).ok_or(SessionError::InvalidEdit(
            "several samples need a drum rack pad",
        ))?;
        let label = target.sample_label();
        track = Some(assign_named(
            candidate,
            target,
            sample.audio.clone(),
            sample.note,
            &label,
            Some(&sample.name),
        )?);
    }
    track.ok_or(SessionError::InvalidEdit("no samples to load"))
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

impl PreparedSampleInfo {
    pub fn id_for(source: PreparedAudioInfo) -> u64 {
        let hash = u64::from_be_bytes(source.digest[..8].try_into().expect("fixed digest size"));
        (hash & ((1_u64 << 53) - 1)).max(1)
    }
}

impl Receipt {
    fn new(name: &str, source: PreparedAudioInfo, program_loop: Option<bool>) -> Self {
        let sample_id = PreparedSampleInfo::id_for(source);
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
    let actual = if let Some(asset) = document.prepared_audio(Path::new(reference)) {
        asset.info()
    } else {
        if reference.as_str() != ndms_project::sample_reference(&receipt.digest)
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
            && ndms_instruments::sampler_controls(
                sampler,
                device::read_native_state_with_limit(document, instrument, 4096)?.as_deref(),
            )?[7]
                >= 0.25,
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
    assign_named(candidate, target, asset, root, name, None)
}

pub(crate) fn assign_named(
    candidate: &mut Candidate<'_>,
    target: PreparedSampleTarget,
    asset: PreparedAudio,
    root: u8,
    name: &str,
    pad_name: Option<&PadName>,
) -> Result<TrackId, SessionError> {
    validate_name(name)?;
    if root > 127 || asset.audio().frames.len() > MAX_FRAMES {
        return Err(SessionError::InvalidEdit(
            "prepared sample exceeds frame or MIDI root bounds",
        ));
    }
    if asset.source_channels() > 2
        && !matches!(
            target,
            PreparedSampleTarget::Chamber { .. } | PreparedSampleTarget::RackChamber { .. }
        )
    {
        return Err(SessionError::InvalidEdit(
            "audio with more than two channels requires a Chamber device",
        ));
    }
    match target {
        PreparedSampleTarget::ImportedAudio { target, name } => {
            import_audio(candidate, target, asset, &name)
        }
        PreparedSampleTarget::Chamber { device } => load_chamber(candidate, device, &asset, name),
        PreparedSampleTarget::RackChamber {
            rack,
            outer_chain,
            chain,
            slot,
        } => {
            let pos = device::position(candidate, rack)?;
            let row = device::get(candidate, pos);
            let mut state = rack_edit::read_at(&candidate.document, row, pos)?;
            if state.kind == RackKind::Midi
                || row["pluginId"].as_str().is_some_and(|id| !id.is_empty())
                || device::read_native_state_from(&candidate.document, row)?
                    .is_some_and(|bytes| state.encode().ok().as_ref() != Some(&bytes))
            {
                return Err(SessionError::InvalidEdit(
                    "existing rack state cannot be safely rewritten",
                ));
            }
            let destination = match outer_chain {
                Some(outer) => crate::rack_transactions::nested_drum(&mut state, outer)?,
                None => &mut state,
            };
            let child = destination
                .chains
                .get_mut(chain)
                .and_then(|chain| chain.effects.get_mut(slot))
                .filter(|fx| {
                    fx.kind == 20 && fx.plugin_id.is_empty() && fx.payload.bytes().is_some()
                })
                .ok_or(SessionError::InvalidEdit(
                    "target is not a built-in Chamber effect",
                ))?;
            let defaults = ndms_effects::builtin_parameters(20).expect("Chamber parameters");
            child
                .params
                .extend(defaults.iter().skip(child.params.len()).map(|p| p.default));
            child.params[USER_IR_MODE] = 1.0;
            let effect = json!({"builtinKind": child.kind, "params": child.params});
            child.payload = Payload::Bytes(chamber_state(&asset, name, &effect)?);
            if let Some(previous) = row["state"].as_str() {
                candidate.state_prune_candidates.insert(previous.to_owned());
            }
            rack_edit::stage_with_hosted(candidate, pos, rack, &state, None)?;
            Ok(candidate.ids.0[pos.track].id)
        }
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
            device::rhythm::assign_sample(candidate, track, voice, asset, name)?;
            Ok(track)
        }
        PreparedSampleTarget::RackChain { rack, .. }
        | PreparedSampleTarget::RackInsert { rack, .. }
        | PreparedSampleTarget::NestedDrumPad { rack, .. }
        | PreparedSampleTarget::RackSamplerPopup { rack, .. } => {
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
                || instrument["pluginId"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty())
                || original
                    .as_ref()
                    .is_some_and(|bytes| state.encode().ok().as_ref() != Some(bytes))
            {
                return Err(SessionError::InvalidEdit(
                    "existing rack state cannot be safely rewritten",
                ));
            }
            let (outer, target) = match target {
                PreparedSampleTarget::NestedDrumPad {
                    outer_chain, note, ..
                } => (
                    Some(outer_chain),
                    PreparedSampleTarget::RackInsert {
                        rack,
                        drum_pad: Some(note),
                    },
                ),
                PreparedSampleTarget::RackSamplerPopup { outer_chain, .. } => (outer_chain, target),
                _ => (None, target),
            };
            let destination = match outer {
                Some(index) => crate::rack_transactions::nested_drum(&mut state, index)?,
                None => &mut state,
            };
            let pad_drop = destination.kind == RackKind::Drum
                && matches!(target, PreparedSampleTarget::RackInsert { .. });
            let (chain, root) = match target {
                PreparedSampleTarget::RackChain { chain, .. }
                | PreparedSampleTarget::RackSamplerPopup { chain, .. } => (chain, root),
                PreparedSampleTarget::RackInsert { drum_pad, .. } => {
                    let (trigger, root) = match (destination.kind, drum_pad) {
                        (RackKind::Drum, Some(pad)) if (36..100).contains(&pad) => {
                            (i32::from(pad), pad)
                        }
                        (RackKind::Drum, None) => {
                            let pad = (36..52)
                                .find(|&note| {
                                    !destination
                                        .chains
                                        .iter()
                                        .any(|chain| chain.trigger == i32::from(note))
                                })
                                .ok_or(SessionError::InvalidEdit("no available drum rack pad"))?;
                            (i32::from(pad), pad)
                        }
                        (RackKind::Instrument, None) => (-1, root),
                        _ => return Err(SessionError::InvalidEdit("invalid rack sample target")),
                    };
                    let name = pad_name
                        .filter(|_| destination.kind == RackKind::Drum)
                        .and_then(|name| name.store(&mut candidate.manifest))
                        .unwrap_or_else(|| name.to_owned());
                    let chain = if let Some(index) = destination
                        .chains
                        .iter()
                        .position(|chain| trigger >= 0 && chain.trigger == trigger)
                    {
                        crate::rack_transactions::install_pad_sampler(
                            candidate,
                            pos,
                            destination,
                            outer,
                            index,
                        )?;
                        destination.chains[index].name = name;
                        index
                    } else {
                        let index = destination.chains.len();
                        if destination.kind == RackKind::Drum && index >= 64 {
                            return Err(SessionError::InvalidEdit("drum rack is full"));
                        }
                        destination.chains.push(Chain {
                            name,
                            trigger,
                            instrument: Child {
                                kind: 1,
                                ..Default::default()
                            },
                            ..Default::default()
                        });
                        index
                    };
                    (chain, root)
                }
                _ => unreachable!(),
            };
            let chain = destination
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
                edit_sampler_program(program, true);
                if pad_drop {
                    // A pad keeps its envelope, filter and tuning. The sample owns its window.
                    let defaults = sampler_controls(&Value::Null, None)?;
                    for index in [4, 5, 6, 8, 9, 18] {
                        *program = ndms_instruments::sampler_control_state(
                            &Value::Null,
                            program,
                            index,
                            defaults[index],
                        )?;
                    }
                }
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
            rack_edit::stage_with_hosted(candidate, pos, rack, &state, None)?;
            Ok(candidate.ids.0[pos.track].id)
        }
    }
}

const USER_IR_MODE: usize = 6;

fn chamber_state(
    asset: &PreparedAudio,
    name: &str,
    effect: &Value,
) -> Result<Vec<u8>, SessionError> {
    asset.verify()?;
    let audio = asset.audio();
    let state = if let Some(right) = asset.chamber_right_input() {
        let quad = audio
            .frames
            .iter()
            .zip(&right.frames)
            .map(|(&[ll, lr], &[rl, rr])| [ll, lr, rl, rr])
            .collect::<Vec<_>>();
        encode_ir(asset, name, &quad, 4)
    } else {
        encode_ir(asset, name, &audio.frames, asset.channels())
    }
    .map_err(|_| SessionError::InvalidEdit("sample is not a valid Chamber impulse response"))?;
    ndms_effects::Effect::prepare_with_state(effect, Some(&state), 48_000, 128)
        .map_err(|_| SessionError::InvalidEdit("Chamber could not prepare the impulse response"))?;
    Ok(state)
}

fn encode_ir<const N: usize>(
    asset: &PreparedAudio,
    name: &str,
    frames: &[[f32; N]],
    channels: u16,
) -> Result<Vec<u8>, ndms_effects::EffectError> {
    // The decoder cut a source with other channels, whose sound also decides the start.
    let encode = if asset.source_channels() == channels {
        ndms_effects::encode_chamber_ir
    } else {
        ndms_effects::encode_cut_chamber_ir
    };
    encode(name, frames, asset.audio().sample_rate, channels)
}

fn load_chamber(
    candidate: &mut Candidate<'_>,
    id: DeviceId,
    asset: &PreparedAudio,
    name: &str,
) -> Result<TrackId, SessionError> {
    const CHAMBER: u32 = 20;
    let (track, index) = if let Some(index) = candidate.ids.master_audio_device_index(id) {
        (None, index)
    } else {
        let position = device::position(candidate, id)?;
        if position.kind != DeviceKind::Audio {
            return Err(SessionError::InvalidEdit(
                "target is not a built-in Chamber effect",
            ));
        }
        (Some(position.track), position.index)
    };
    let chain = match track {
        Some(track) => &candidate.manifest["tracks"][track],
        None => &candidate.manifest["master"],
    };
    let row = &chain["devices"][index];
    if row["builtinKind"].as_u64() != Some(u64::from(CHAMBER))
        || row["pluginId"].as_str().is_some_and(|id| !id.is_empty())
    {
        return Err(SessionError::InvalidEdit(
            "target is not a built-in Chamber effect",
        ));
    }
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
    let state = chamber_state(asset, name, &staged)?;
    if bypassed.is_null() {
        staged
            .as_object_mut()
            .expect("effect row")
            .remove("bypassed");
    } else {
        staged["bypassed"] = bypassed;
    }
    if let Some(previous) = row["state"].as_str() {
        candidate.state_prune_candidates.insert(previous.to_owned());
    }
    staged["state"] = json!(candidate.stage_tracked_state(&state)?);
    let chain = match track {
        Some(track) => &mut candidate.manifest["tracks"][track],
        None => &mut candidate.manifest["master"],
    };
    *crate::edit::list(chain, "devices")?
        .get_mut(index)
        .ok_or(SessionError::InvalidEdit("unknown Chamber device"))? = staged;
    Ok(track.map_or(TrackId::MASTER, |track| candidate.ids.0[track].id))
}

fn import_audio(
    candidate: &mut Candidate<'_>,
    target: AudioImportTarget,
    asset: PreparedAudio,
    name: &str,
) -> Result<TrackId, SessionError> {
    crate::edit::validate_name(name)?;
    let info = asset.info();
    let mut clip = json!({
        "sample": asset.path(),
        "sourceOffsetFrames": 0,
        "lengthFrames": info.frames,
        "gain": 1
    });
    candidate.document = Cow::Owned(candidate.document.with_prepared_audio_asset(asset)?);
    match target {
        AudioImportTarget::Arrangement { beat, .. }
        | AudioImportTarget::NewArrangementTrack { beat } => {
            crate::edit::validate_position(beat)?;
            let index = target.arrangement_index(candidate)?;
            clip["startBeat"] = json!(beat);
            clip["active"] = json!(true);
            clip["name"] = json!(name);
            candidate.insert_clip(index, ClipKind::Audio, clip)?;
            Ok(candidate.ids.0[index].id)
        }
        AudioImportTarget::Session { track, scene, beat } => {
            crate::edit::validate_position(beat)?;
            crate::session_slots::insert_imported_audio(
                candidate,
                track,
                scene,
                beat,
                clip,
                Some(name),
                (info.frames as u64, info.sample_rate),
            )?;
            Ok(track)
        }
    }
}

pub(crate) fn grain_sample(
    asset: &PreparedAudio,
    root: u8,
    source: Option<crate::preset::GrainSource>,
) -> Result<Value, SessionError> {
    let path = asset.path().to_str().ok_or(SessionError::InvalidEdit(
        "prepared sample has non-UTF-8 reference",
    ))?;
    let receipt = Receipt::new("Sample 1", asset.info(), None);
    let mut row = json!({"sample":path, "rootNote":root, (SAMPLE_METADATA):receipt});
    if let Some(id) = source {
        row["ndmsGrainSource"] = json!({"id":id, "sampleId":receipt.sample_id});
    }
    Ok(row)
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
    if let Some(previous) = instrument["sampler"]["sample"].as_str()
        && candidate
            .document
            .prepared_audio(Path::new(previous))
            .is_some()
    {
        candidate
            .sample_prune_candidates
            .insert(previous.to_owned());
    }
    if let Some(previous) = instrument["state"].as_str() {
        candidate.state_prune_candidates.insert(previous.to_owned());
    }
    candidate.sample_prune_candidates.insert(reference.clone());
    let mut state = device::read_native_state_from(&candidate.document, instrument)?;
    let (program_changed, program_loop) = if kind == SampleInstrumentKind::Sampler
        && let Some(state) = &mut state
        && !state.is_empty()
    {
        edit_sampler_program(state, false)
    } else {
        (false, None)
    };
    let receipt = Receipt::new(name, asset.info(), program_loop);
    candidate.document = Cow::Owned(candidate.document.with_prepared_audio_asset(asset)?);
    let state_reference = if program_changed {
        Some(candidate.stage_tracked_state(state.as_deref().expect("changed program has state"))?)
    } else {
        None
    };
    let instrument = &mut candidate.manifest["tracks"][track]["instrument"];
    if let Some(state_reference) = state_reference {
        instrument["state"] = json!(state_reference);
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
        &candidate.document,
        instrument,
        state.as_deref(),
        48_000,
    )?;
    Ok(())
}

pub(crate) fn slice_to_drum_rack(
    edit: &mut Candidate<'_>,
    track: TrackId,
    reference: &str,
    start_beat: f64,
) -> Result<(), SessionError> {
    crate::edit::validate_position(start_beat)?;
    let track = edit.track_index(track)?;
    let instrument = &edit.manifest["tracks"][track]["instrument"];
    matching(instrument, SampleInstrumentKind::Sampler)?;
    let sampler = &instrument["sampler"];
    if reference.is_empty() || sampler["sample"].as_str() != Some(reference) {
        return Err(SessionError::InvalidEdit(
            "Sampler source changed before slice export",
        ));
    }
    let state = device::read_native_state_with_limit(&edit.document, instrument, 4096)?;
    let program = sampler_editor_program(sampler, state.as_deref())?;
    if !program.sliced {
        return Err(SessionError::InvalidEdit(
            "Sampler is no longer in Slice mode",
        ));
    }
    let mut controls = sampler_controls(sampler, state.as_deref())?;
    let (audio, channels) =
        if let Some((audio, channels)) = edit.document.resident_sample(Path::new(reference)) {
            (Cow::Borrowed(audio.as_ref()), channels)
        } else {
            let file = File::open(edit.document.resolve_sample(reference)?)?;
            let mut reader = WavReader::open_bounded(file, (MAX_FRAMES * 16) as u64)?;
            if !(1..=MAX_FRAMES).contains(&reader.len()) {
                return Err(SessionError::InvalidEdit("invalid Sampler source length"));
            }
            let mut frames = vec![[0.0; 2]; reader.len()];
            reader.read_frames(0, &mut frames)?;
            (
                Cow::Owned(Audio {
                    sample_rate: reader.sample_rate(),
                    frames,
                }),
                reader.channels(),
            )
        };
    let count = audio.frames.len();
    if !(1..=MAX_FRAMES).contains(&count) || audio.sample_rate == 0 || !matches!(channels, 1 | 2) {
        return Err(SessionError::InvalidEdit("invalid Sampler source format"));
    }
    let frame = |value| (f64::from(value) * count as f64).round() as usize;
    let start = frame(controls[4]).min(count - 1);
    let end = frame(controls[5]).clamp(start + 1, count);
    for (index, value) in [(4, 0.0), (5, 1.0), (8, 0.0), (9, 1.0)] {
        controls[index] = value;
    }
    controls[7] = if program.policy == SamplerSlicePolicy::Gate {
        match program.loop_mode {
            SamplerLoopMode::Off => 0.0,
            SamplerLoopMode::Forward => 0.5,
            SamplerLoopMode::PingPong => 1.0,
        }
    } else {
        0.0
    };
    let params = json!({ "params": controls });
    let name = sampler[SAMPLE_METADATA]["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            Path::new(reference)
                .file_stem()
                .and_then(|stem| stem.to_str())
        })
        .unwrap_or("Slice");

    let tempo = TempoMap::from_manifest(&edit.manifest)?;
    let seconds = tempo.seconds_at(start_beat);
    let offset = |frame: usize| {
        let elapsed = (frame - start) as f64 / f64::from(audio.sample_rate);
        if program.source_bpm > 0.0 {
            elapsed * program.source_bpm / 60.0
        } else {
            tempo.beat_at_seconds(seconds + elapsed) - start_beat
        }
    };
    let mut rack = RackState::empty(RackKind::Drum);
    let mut notes = Vec::new();
    for (i, (pitch, range)) in program.slice_regions(start..end).enumerate() {
        let note_start = offset(range.start);
        let length = offset(range.end) - note_start;
        crate::edit::validate_span(note_start, length)?;
        notes.push(SessionNote {
            pitch,
            start: note_start,
            length,
            velocity: 1.0,
            articulation: 0,
        });
        let pad = program.rack_pad(range.clone());
        let state = sampler_program_state(&params, None, &pad)?;
        rack.chains.push(Chain {
            trigger: i32::from(pitch),
            name: format!("{name} {}", i + 1),
            instrument: Child {
                kind: 1,
                payload: Payload::Bytes(state),
                ..Child::default()
            },
            sampler: Some(EmbeddedSample {
                root: i32::from(pitch),
                loop_enabled: false,
                channels: i32::from(channels),
                frames: range.len() as i64,
                sample_rate: f64::from(audio.sample_rate),
                samples: audio.frames[range]
                    .iter()
                    .flat_map(|frame| frame[..usize::from(channels)].iter().copied())
                    .collect(),
            }),
            ..Chain::default()
        });
    }
    let length = offset(end).max(0.25);
    crate::edit::validate_span(start_beat, length)?;
    let name = name.to_owned();
    let rack_state = edit.stage_tracked_state(&rack.encode()?)?;
    crate::track_authoring::instrument(edit, 4, None)?;
    let index = edit.ids.0.len() - 1;
    let track = edit.track_mut(edit.ids.0[index].id)?;
    track["name"] = json!(format!("{name} Rack"));
    track["instrument"]["state"] = json!(rack_state);
    edit.insert_clip(
        index,
        ClipKind::Midi,
        json!({ "name": name, "startBeat": start_beat, "lengthBeats": length, "active": true, "notes": notes }),
    )
}

impl crate::ProjectSession {
    /// The dedicated Sampler editor reads the small native state once per device revision.
    pub fn sampler_editor_program(
        &self,
        track: TrackId,
    ) -> Result<(ndms_instruments::SamplerProgram, Vec<f32>), SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        let document = self.document();
        let instrument = &document.manifest()["tracks"][index]["instrument"];
        matching(instrument, SampleInstrumentKind::Sampler)?;
        let state = device::read_native_state_with_limit(document, instrument, 4096)?;
        let sampler = &instrument["sampler"];
        Ok((
            ndms_instruments::sampler_editor_program(sampler, state.as_deref())?,
            ndms_instruments::sampler_controls(sampler, state.as_deref())?,
        ))
    }
}

impl crate::CommandSnapshot {
    /// Loop state inherited by a replacement, and whether it follows parameter edits.
    pub fn sampler_replacement_loop(&self, track: TrackId) -> Result<(bool, bool), SessionError> {
        let index = self
            .current
            .ids
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        let document = &self.current.document;
        let instrument = &document.manifest()["tracks"][index]["instrument"];
        matching(instrument, SampleInstrumentKind::Sampler)?;
        if instrument["state"]
            .as_str()
            .is_some_and(|p| !p.is_empty() && !p.replace('\\', "/").starts_with("plugin-states/"))
        {
            return Err(SessionError::InvalidEdit("invalid Sampler state reference"));
        }
        // SLC2 has a fixed header, at most 63 cuts and 64 warp markers, then normalized controls.
        if let Some(mut state) = device::read_native_state_with_limit(document, instrument, 4096)?
            && !state.is_empty()
            && let (_, Some(enabled)) = edit_sampler_program(&mut state, false)
        {
            return Ok((enabled, false));
        }
        Ok((
            ndms_instruments::sampler_parameter_values(&instrument["sampler"])?[7] >= 0.25,
            true,
        ))
    }
}

pub(crate) fn edit_sampler_program(bytes: &mut Vec<u8>, reset_loop: bool) -> (bool, Option<bool>) {
    // An unreadable program contributes no timing or loop state. Keep its bytes untouched.
    if ndms_instruments::SamplerProgram::validate_state(bytes).is_err() {
        return (false, None);
    }
    let header = if &bytes[..4] == b"SLC1" { 24 } else { 48 };
    let read = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let cuts = read(12) as usize;
    let warps = if header == 48 { read(28) as usize } else { 0 };
    let bpm = f64::from_le_bytes(bytes[16..24].try_into().unwrap());
    let end = header + cuts * 8 + warps * 16;
    let mut changed = cuts > 0 || warps > 0 || bpm != 0.;
    if changed {
        // SamplerState.cpp drops Sync when the source timing it depends on is removed.
        let shift = if header == 24 { 2 } else { 3 };
        if (bytes[4] >> shift) & 3 == 2 {
            bytes[4] = (bytes[4] & !(3 << shift)) | (1 << shift);
        }
        bytes[12..24].fill(0);
        if header == 48 {
            bytes[28..32].fill(0);
        }
        bytes.drain(header..end);
    }
    if bytes.len() == header {
        return (changed, None);
    }
    let loop_mode = bytes.get_mut(header + 7 * 4..header + 8 * 4);
    let Some(loop_mode) = loop_mode else {
        return (changed, Some(false));
    };
    let loop_enabled = f32::from_le_bytes((&*loop_mode).try_into().unwrap()) >= 0.25;
    if reset_loop && loop_enabled {
        loop_mode.fill(0);
        changed = true;
    }
    (changed, Some(loop_enabled && !reset_loop))
}
