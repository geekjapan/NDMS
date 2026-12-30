// SPDX-License-Identifier: AGPL-3.0-only
// Device address encodings follow Nota ProjectService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_racks::links::LinkOwner;
use serde_json::{Value, json};

use crate::edit::{Candidate, list, object, set_bool, set_number, validate_number};
use crate::identity::DevicePosition;
use crate::{
    BuiltinDeviceEdit, Command, DeviceId, DeviceKind, ProjectSession, SampleInstrumentKind,
    SessionError, Stamp, TrackId,
};

pub(crate) mod auto_shift;
pub(crate) mod clipboard;
pub(crate) mod eq;
mod instrument;
pub use instrument::replace_instrument_row;
pub mod preset;
pub(crate) mod rhythm;
mod transfer;
pub use transfer::{CutLinks, DeviceTransferResult, LinkEnd, ModulationLink};

const MIDI_RACK_BASE: i64 = -1000;
const DRUM_RACK_BASE: i64 = -100_000;
pub(crate) const SIDECHAIN_ROUTE_CAPACITY: usize = 16;

pub(crate) fn apply(edit: &mut Candidate<'_>, command: &Command) -> Result<(), SessionError> {
    use Command::*;
    match command {
        EditBuiltinDevice { track, action } => edit_builtin(edit, *track, *action)?,
        ReplaceBuiltinInstrument { track, kind } => {
            replace_builtin_instrument(edit, *track, *kind)?
        }
        InsertDevice {
            track,
            kind,
            builtin_kind,
            index,
        } => {
            if *track == TrackId::MASTER {
                if *kind != DeviceKind::Audio {
                    return Err(SessionError::InvalidEdit("Master takes audio effects only"));
                }
                insert_master(edit, *index, master_row(*builtin_kind)?)?;
            } else {
                let track = edit.track_index(*track)?;
                insert(edit, track, *kind, *builtin_kind, *index)?;
            }
        }
        AppendMasterBuiltinEffect { kind, preset } => {
            let target = preset::PresetTarget::Append(TrackId::MASTER);
            match preset {
                Some((patch, tag)) if patch.builtin_kind == *kind => {
                    preset::apply(edit, target, patch, Some(tag))?;
                }
                Some(_) => {
                    return Err(SessionError::InvalidEdit("device preset is unavailable"));
                }
                None => {
                    preset::append(edit, TrackId::MASTER, DeviceKind::Audio, *kind)?;
                }
            }
        }
        PlaceMasterEffect { index } => {
            let last = edit.ids.master_audio_devices_mut().last().copied();
            let device = last.ok_or(SessionError::InvalidEdit("the Master has no effect"))?;
            apply(
                edit,
                &MoveMasterDeviceCard {
                    device,
                    index: *index,
                },
            )?;
        }
        MoveDevice { device, index } | MoveMasterDeviceCard { device, index } => {
            let (owner, kind, slot, count) = if matches!(command, MoveMasterDeviceCard { .. }) {
                let slot = edit
                    .ids
                    .master_audio_device_index(*device)
                    .ok_or(SessionError::UnknownDevice(*device))?;
                (
                    LinkOwner::Master,
                    DeviceKind::Audio,
                    slot,
                    edit.ids.master_audio_devices_mut().len(),
                )
            } else {
                let pos = position(edit, *device)?;
                (
                    LinkOwner::Track(pos.track),
                    pos.kind,
                    pos.index,
                    edit.ids.0[pos.track].devices(pos.kind).len(),
                )
            };
            if *index >= count {
                return Err(SessionError::InvalidEdit(
                    "device destination is out of bounds",
                ));
            }
            if *index == slot {
                return Ok(());
            }
            let mut order: Vec<_> = (0..count).collect();
            let from = order.remove(slot);
            order.insert(*index, from);
            let mut mapping = vec![None; count];
            for (new, old) in order.into_iter().enumerate() {
                mapping[old] = Some(new);
            }
            remap_bus(edit, owner, kind, &mapping)?;
            let devices = list(bus_mut(&mut edit.manifest, owner), field(kind))?;
            let moved = devices.remove(slot);
            devices.insert(*index, moved);
            let ids = transfer::effect_ids(edit, owner, kind);
            let moved = ids.remove(slot);
            ids.insert(*index, moved);
        }
        PasteDeviceClipboard {
            destination,
            snapshot,
        } => {
            clipboard::paste(edit, *destination, snapshot)?;
        }
        TransferDeviceCard {
            device,
            track,
            index,
            copy,
        }
        | MoveDeviceToTrack {
            device,
            track,
            index,
            copy,
        } => {
            transfer::transfer(
                edit,
                *device,
                *track,
                *index,
                *copy,
                if matches!(command, TransferDeviceCard { .. }) {
                    transfer::Policy::Card
                } else {
                    transfer::Policy::Strict
                },
            )?;
        }
        TransferApprovedDevice {
            source,
            kind,
            slot,
            track,
            index,
            copy,
            approved,
        } => {
            let device = transfer::device_at(edit, *source, *kind, *slot)?;
            let approved = |plugin, kind| approved.contains(&(plugin, kind));
            transfer::transfer_approved(edit, device, *track, *index, *copy, &approved)?;
        }
        RemoveDevice { device } => {
            let location = Location::resolve(&edit.ids, *device)?;
            let owner = location.owner();
            let kind = location.kind();
            let index = location.index();
            if let Location::Track(pos) = location
                && kind == DeviceKind::Instrument
            {
                instrument::retire_parts(&mut edit.manifest, pos.track);
                remap(edit, pos.track, kind, &[None])?;
                object(bus_mut(&mut edit.manifest, owner), "track")?
                    .insert("instrument".into(), json!({"kind":-2}));
                edit.ids.0[pos.track].instrument = None;
            } else {
                let count = transfer::effect_ids(edit, owner, kind).len();
                let mapping = (0..count)
                    .map(|old| (old != index).then(|| old - usize::from(old > index)))
                    .collect::<Vec<_>>();
                remap_bus(edit, owner, kind, &mapping)?;
                list(bus_mut(&mut edit.manifest, owner), field(kind))?.remove(index);
                transfer::effect_ids(edit, owner, kind).remove(index);
            }
        }
        ApplyDevicePreset { target, patch, tag } => {
            preset::apply(edit, *target, patch, tag.as_ref())?;
        }
        ApplyRackPreset {
            target,
            kind,
            builtin_kind,
            preset,
        } => {
            preset::apply_rack(edit, *target, *kind, *builtin_kind, preset)?;
        }
        ApplyCustomPreset {
            target,
            kind,
            preset,
        } => {
            preset::apply_custom(edit, *target, *kind, preset)?;
        }
        SetBuiltinDeviceParameters {
            track,
            chain,
            device_index,
            values,
        } => {
            let track = edit.track_index(*track)?;
            if *chain != DeviceKind::Audio
                && edit.manifest["tracks"][track]["type"].as_u64() != Some(1)
            {
                return Err(SessionError::InvalidEdit(
                    "MIDI effects and instruments require an instrument track",
                ));
            }
            if edit.ids.0[track]
                .devices(*chain)
                .get(*device_index)
                .is_none()
            {
                return Err(SessionError::InvalidEdit("unknown device index"));
            }
            let pos = DevicePosition {
                track,
                kind: *chain,
                index: *device_index,
            };
            let node = get(edit, pos);
            if !chain.has_builtin_parameters(code(node, *chain)?)
                || (*chain == DeviceKind::Audio
                    && !node["params"].is_null()
                    && !node["params"].is_array())
            {
                return Err(SessionError::InvalidEdit(
                    "device is not a supported built-in",
                ));
            }
            for &(index, value) in values {
                set_parameter(edit, pos, index, value)?;
            }
        }
        SetDeviceParameter {
            device,
            index,
            value,
        } => {
            let location = Location::resolve(&edit.ids, *device)?;
            set_parameter(edit, location, *index, *value)?;
        }
        EditAuroraWavetable {
            device,
            osc,
            edit: change,
        } => {
            use ndms_instruments::aurora_authoring::{KIND, store_track_state};

            let pos = position(edit, *device)?;
            if pos.kind != DeviceKind::Instrument || code(get(edit, pos), pos.kind)? != KIND {
                return Err(SessionError::InvalidEdit("device is not Aurora"));
            }
            let original = read_native_state(edit, pos)?.unwrap_or_default();
            let instrument = &mut edit.manifest["tracks"][pos.track]["instrument"];
            store_track_state(
                edit.document.to_mut(),
                instrument,
                &original,
                Some((*osc, change)),
            )?;
        }
        SetEqBandLabel {
            device,
            band,
            expected,
            label,
        } => {
            let position = Location::resolve(&edit.ids, *device)?;
            eq::set_text(edit, position, *band, Some(expected), Some(label), None)?;
        }
        SetEqBandText {
            device,
            band,
            label,
            note,
        } => {
            let position = Location::resolve(&edit.ids, *device)?;
            eq::set_text(
                edit,
                position,
                *band,
                None,
                label.as_deref(),
                note.as_deref(),
            )?;
        }
        SetDeviceBypass { device, bypassed } => {
            let location = Location::resolve(&edit.ids, *device)?;
            let node = location.get_mut(edit)?;
            let validate = location.kind() == DeviceKind::Instrument
                && node["kind"].as_i64() == Some(11)
                && node["sidechainSource"].as_u64().is_some()
                && node["bypassed"].as_bool().unwrap_or(false) != *bypassed;
            set_bool(node, "bypassed", *bypassed)?;
            edit.validate_audio_routes |= validate;
        }
        SetDeviceFolded { device, folded } => {
            let location = Location::resolve(&edit.ids, *device)?;
            set_bool(location.get_mut(edit)?, "folded", *folded)?;
        }
        SetTrackSidechain {
            track,
            device_index,
            source,
            part,
            tap_pre,
            gain_db,
        } => {
            let source = source.map(|id| edit.track_index(id)).transpose()?;
            if let Some(index) = *device_index {
                let location = if *track == TrackId::MASTER {
                    Location::Master(index)
                } else {
                    Location::Track(DevicePosition {
                        track: edit.track_index(*track)?,
                        index,
                        kind: DeviceKind::Audio,
                    })
                };
                set_device_sidechain(edit, location, source, *part, *tap_pre, *gain_db)?;
            } else {
                if tap_pre.is_some() || gain_db.is_some() {
                    return Err(SessionError::InvalidEdit(
                        "instrument sidechain does not support tap or gain edits",
                    ));
                }
                let position = DevicePosition {
                    track: edit.track_index(*track)?,
                    index: 0,
                    kind: DeviceKind::Instrument,
                };
                set_instrument_sidechain(edit, position, source, *part)?;
            }
        }
        SetInstrumentSidechain {
            device,
            source,
            part,
        } => {
            let position = position(edit, *device)?;
            let source = source.map(|id| edit.track_index(id)).transpose()?;
            set_instrument_sidechain(edit, position, source, *part)?;
        }
        SetHostedSidechainLevels {
            device,
            gain_db,
            mix,
        } => {
            let target = position(edit, *device)?;
            if target.kind != DeviceKind::Audio || !hosted_sidechain(get(edit, target)) {
                return Err(SessionError::InvalidEdit("expected a hosted audio effect"));
            }
            if !gain_db.is_finite() || !mix.is_finite() {
                return Err(SessionError::InvalidEdit("sidechain levels must be finite"));
            }
            let effect = get_mut(edit, target)?;
            set_number(effect, "sidechainGain", gain_db.clamp(-24., 24.), 0.)?;
            set_number(effect, "sidechainMix", mix.clamp(0., 1.), 1.)?;
        }
        SetDeviceSidechain { device, source } => {
            let position = Location::resolve(&edit.ids, *device)?;
            let source = source.map(|id| edit.track_index(id)).transpose()?;
            set_device_sidechain(edit, position, source, None, None, None)?;
        }
        EditRhythm {
            track,
            edit: request,
        } => rhythm::apply(edit, *track, request)?,
        SetSampleRoot { track, kind, root } => {
            let track = edit.track_index(*track)?;
            edit.clip_track(track, crate::ClipKind::Midi)?;
            set_sample_root(
                &mut edit.manifest["tracks"][track]["instrument"],
                *kind,
                *root,
            )?;
        }
        SetSamplerSample { device, sample } => {
            let pos = position(edit, *device)?;
            let instrument = native_sampler(edit, pos)?;
            if instrument["sampler"]["sample"].as_str() != Some(sample) {
                edit.document.resolve_sample(sample)?;
                let mut state = read_sampler_state(edit, instrument)?;
                if let Some(bytes) = state.as_mut().filter(|bytes| !bytes.is_empty())
                    && crate::prepared_sample::edit_sampler_program(bytes, false).0
                {
                    store_sampler_state(edit, pos, bytes)?;
                }
                let sampler = object(get_mut(edit, pos)?, "instrument")?
                    .entry("sampler")
                    .or_insert_with(|| json!({}));
                if sampler.is_null() {
                    *sampler = json!({});
                }
                let sampler = object(sampler, "sampler")?;
                sampler.remove("ndmsPreparedSample");
                sampler.insert("sample".into(), json!(sample));
            }
        }
        SetSamplerProgram { device, program } => {
            let pos = position(edit, *device)?;
            let instrument = native_sampler(edit, pos)?;
            let state = read_sampler_state(edit, instrument)?;
            let sampler = &instrument["sampler"];
            if ndms_instruments::sampler_editor_program(sampler, state.as_deref())? != *program {
                let bytes =
                    ndms_instruments::sampler_program_state(sampler, state.as_deref(), program)?;
                store_sampler_state(edit, pos, &bytes)?;
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn native_sampler<'a>(
    edit: &'a Candidate<'_>,
    pos: DevicePosition,
) -> Result<&'a Value, SessionError> {
    let instrument = get(edit, pos);
    if pos.kind != DeviceKind::Instrument || code(instrument, pos.kind)? != 1 {
        return Err(SessionError::InvalidEdit("edit requires a native Sampler"));
    }
    Ok(instrument)
}

fn read_sampler_state(
    edit: &Candidate<'_>,
    instrument: &Value,
) -> Result<Option<Vec<u8>>, SessionError> {
    read_instrument_state(&edit.document, instrument, 4096)
}

fn store_sampler_state(
    edit: &mut Candidate<'_>,
    pos: DevicePosition,
    bytes: &[u8],
) -> Result<(), SessionError> {
    if let Some(previous) = get(edit, pos)["state"].as_str() {
        edit.state_prune_candidates.insert(previous.to_owned());
    }
    let reference = edit.stage_tracked_state(bytes)?;
    object(get_mut(edit, pos)?, "instrument")?.insert("state".into(), json!(reference));
    Ok(())
}

fn set_sample_root(
    instrument: &mut Value,
    kind: SampleInstrumentKind,
    root: u8,
) -> Result<(), SessionError> {
    let code = match kind {
        SampleInstrumentKind::Sampler => 1,
        SampleInstrumentKind::Grain => 10,
    };
    if root > 127
        || instrument["kind"].as_i64() != Some(code)
        || instrument["pluginId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    {
        return Err(SessionError::InvalidEdit(
            "sample root needs a matching native instrument and a MIDI note",
        ));
    }
    let current = &instrument["sampler"];
    if !current.is_null() && !current.is_object() {
        return Err(SessionError::MalformedField("sampler"));
    }
    if current["rootNote"].as_u64() == Some(u64::from(root))
        || current["rootNote"].is_null() && root == 60
    {
        return Ok(());
    }
    let sampler = object(instrument, "instrument")?
        .entry("sampler")
        .or_insert_with(|| json!({}));
    if sampler.is_null() {
        *sampler = json!({});
    }
    object(sampler, "sampler")?.insert("rootNote".into(), json!(root));
    Ok(())
}

/// Add an audio effect at the end of the Master chain.
pub(crate) fn append_master(
    edit: &mut Candidate<'_>,
    row: Value,
) -> Result<Location, SessionError> {
    let index = edit.ids.master_audio_devices_mut().len();
    insert_master(edit, index, row)?;
    Ok(Location::Master(index))
}
/// Master inserts have stable identities but no row in the track array.
#[derive(Clone, Copy)]
pub(crate) enum Location {
    Track(DevicePosition),
    Master(usize),
}

impl From<DevicePosition> for Location {
    fn from(position: DevicePosition) -> Self {
        Self::Track(position)
    }
}

impl Location {
    pub(crate) fn node(self, manifest: &Value) -> &Value {
        match self {
            Self::Master(index) => &manifest["master"]["devices"][index],
            Self::Track(pos) => node(manifest, pos),
        }
    }

    pub(crate) fn node_mut(self, manifest: &mut Value) -> &mut Value {
        match self {
            Self::Master(index) => &mut manifest["master"]["devices"][index],
            Self::Track(pos) => {
                let track = &mut manifest["tracks"][pos.track];
                if pos.kind == DeviceKind::Instrument {
                    &mut track["instrument"]
                } else {
                    &mut track[field(pos.kind)][pos.index]
                }
            }
        }
    }

    pub(crate) fn resolve(
        ids: &crate::identity::Identities,
        device: DeviceId,
    ) -> Result<Self, SessionError> {
        ids.device_position(device)
            .map(Self::Track)
            .or_else(|| ids.master_audio_device_index(device).map(Self::Master))
            .ok_or(SessionError::UnknownDevice(device))
    }

    pub(crate) fn track(self) -> Result<DevicePosition, SessionError> {
        match self {
            Self::Track(pos) => Ok(pos),
            Self::Master(_) => Err(SessionError::InvalidEdit(
                "operation requires a project track",
            )),
        }
    }

    pub(crate) fn owner(self) -> LinkOwner {
        match self {
            Self::Master(_) => LinkOwner::Master,
            Self::Track(pos) => LinkOwner::Track(pos.track),
        }
    }

    pub(crate) fn kind(self) -> DeviceKind {
        match self {
            Self::Master(_) => DeviceKind::Audio,
            Self::Track(pos) => pos.kind,
        }
    }

    pub(crate) fn index(self) -> usize {
        match self {
            Self::Master(index) => index,
            Self::Track(pos) => pos.index,
        }
    }

    pub(crate) fn get_mut<'a>(
        self,
        edit: &'a mut Candidate<'_>,
    ) -> Result<&'a mut Value, SessionError> {
        match self {
            Self::Master(index) => list(&mut edit.manifest["master"], "devices")?
                .get_mut(index)
                .ok_or(SessionError::MalformedField("devices")),
            Self::Track(pos) => get_mut(edit, pos),
        }
    }
}

pub(crate) fn position(
    edit: &Candidate<'_>,
    device: DeviceId,
) -> Result<DevicePosition, SessionError> {
    edit.ids
        .device_position(device)
        .ok_or(SessionError::UnknownDevice(device))
}

pub(crate) fn get<'a>(edit: &'a Candidate<'_>, pos: DevicePosition) -> &'a Value {
    node(&edit.manifest, pos)
}

pub(crate) fn node(manifest: &Value, pos: DevicePosition) -> &Value {
    let track = &manifest["tracks"][pos.track];
    if pos.kind == DeviceKind::Instrument {
        &track["instrument"]
    } else {
        &track[field(pos.kind)][pos.index]
    }
}

pub(crate) fn get_mut<'a>(
    edit: &'a mut Candidate<'_>,
    pos: DevicePosition,
) -> Result<&'a mut Value, SessionError> {
    let track = &mut edit.manifest["tracks"][pos.track];
    if pos.kind == DeviceKind::Instrument {
        let instrument = object(track, "track")?
            .entry("instrument")
            .or_insert_with(|| json!({"kind":0}));
        if instrument.is_null() {
            *instrument = json!({"kind":0});
        }
        Ok(instrument)
    } else {
        list(track, field(pos.kind))?
            .get_mut(pos.index)
            .ok_or(SessionError::MalformedField(field(pos.kind)))
    }
}

pub(crate) fn field(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Audio => "devices",
        DeviceKind::Midi => "midiEffects",
        DeviceKind::Instrument => "instrument",
    }
}

/// A fold is presentation state. Any authored sound or plugin state still requires replacement.
pub fn pristine_instrument(instrument: &Value) -> bool {
    instrument["kind"].as_i64() == Some(0)
        && instrument.as_object().is_some_and(|fields| {
            fields
                .iter()
                .all(|(key, value)| key == "kind" || key == "folded" && value.is_boolean())
        })
}

pub(crate) fn insert_instrument(
    edit: &mut Candidate<'_>,
    track: usize,
    instrument: Value,
) -> Result<(), SessionError> {
    let node = &edit.manifest["tracks"][track];
    if node["type"].as_u64() != Some(1) {
        return Err(SessionError::InvalidEdit(
            "instruments require an instrument track",
        ));
    }
    let pristine = node["instrument"].is_null() || pristine_instrument(&node["instrument"]);
    if !node["instrument"].is_null() && node["instrument"] != json!({"kind":-2}) && !pristine {
        return Err(SessionError::InvalidEdit(
            "remove current instrument before inserting a new one",
        ));
    }
    if pristine && instrument == json!({"kind":0}) {
        return Ok(());
    }
    if pristine {
        remap(edit, track, DeviceKind::Instrument, &[None])?;
    } else if edit.has_controller_rows() {
        edit.sync_track_sidecars()?;
        crate::rack_transactions::midi_learn::remap_devices(
            edit.document.to_mut(),
            track,
            DeviceKind::Instrument,
            &[None],
        )?;
    }
    let node = &mut edit.manifest["tracks"][track];
    object(node, "track")?.insert("instrument".into(), instrument);
    edit.ids.0[track].instrument = Some(DeviceId::new());
    Ok(())
}

fn fresh_builtin_instrument(kind: i32) -> Value {
    let mut instrument = json!({"kind":kind});
    if kind == 1 {
        instrument["sampler"] = json!({"sample":"","rootNote":60,"loop":false,"params":[]});
    }
    instrument
}

fn replace_builtin_instrument(
    edit: &mut Candidate<'_>,
    track: TrackId,
    kind: u32,
) -> Result<(), SessionError> {
    if !DeviceKind::supports_builtin_instrument(kind) {
        return Err(SessionError::InvalidEdit("instrument kind is unavailable"));
    }
    let track = edit.track_index(track)?;
    let node = &edit.manifest["tracks"][track];
    if let Some(plugin) = crate::hosted::id(&node["instrument"])? {
        if node["type"] != 1
            || !crate::hosted::supports(&node["instrument"], DeviceKind::Instrument, plugin)
        {
            return Err(SessionError::InvalidEdit(
                "cannot replace hosted instrument",
            ));
        }
    } else if !has_known_instrument(node, true) {
        return Err(NOT_REPLACEABLE);
    }
    if edit.has_controller_rows() {
        edit.sync_track_sidecars()?;
        crate::rack_transactions::midi_learn::remap_devices(
            edit.document.to_mut(),
            track,
            DeviceKind::Instrument,
            &[None],
        )?;
    }
    replace_instrument_row(
        &mut edit.manifest,
        track,
        fresh_builtin_instrument(kind as i32),
    )?;
    edit.ids.0[track].instrument = Some(DeviceId::new());
    Ok(())
}

const NOT_REPLACEABLE: SessionError =
    SessionError::InvalidEdit("track has no replaceable built-in instrument");

/// Whether an instrument track holds a device of this app, or none.
fn has_known_instrument(track: &Value, custom: bool) -> bool {
    let current = &track["instrument"];
    track["type"].as_u64() == Some(1)
        && (current.is_object() || current.is_null())
        && current["pluginId"].is_null()
        && current["kind"]
            .as_i64()
            .map_or(current["kind"].is_null(), |code| {
                code == -2
                    || custom && code == 20
                    || u32::try_from(code).is_ok_and(DeviceKind::supports_builtin_instrument)
            })
}

fn validate_builtin_instrument_replacement(
    edit: &Candidate<'_>,
    track: usize,
) -> Result<(), SessionError> {
    let node = &edit.manifest["tracks"][track];
    let current = &node["instrument"];
    if !node["frozenState"].is_null() && node["frozenState"] != ""
        || !has_known_instrument(node, false)
    {
        return Err(NOT_REPLACEABLE);
    }
    if matches!(current["kind"].as_i64(), Some(3 | 4)) {
        let position = DevicePosition {
            track,
            kind: DeviceKind::Instrument,
            index: 0,
        };
        let rack = crate::rack_edit::read_at(&edit.document, current, position)?;
        if !replaceable_rack(&rack) {
            return Err(SessionError::InvalidEdit(
                "rack contains hosted or Custom devices",
            ));
        }
    }
    Ok(())
}

fn replaceable_rack(rack: &ndms_racks::RackState) -> bool {
    let native = |child: &ndms_racks::Child| {
        child.plugin_id.is_empty() && child.payload.rack().is_none_or(replaceable_rack)
    };
    rack.chains.iter().all(|chain| {
        chain.instrument.kind != 20
            && native(&chain.instrument)
            && chain
                .effects
                .iter()
                .all(|child| child.kind != 28 && native(child))
            && chain.midi.iter().all(native)
    })
}

pub(crate) fn insert(
    edit: &mut Candidate<'_>,
    track: usize,
    kind: DeviceKind,
    builtin_kind: i32,
    index: usize,
) -> Result<(), SessionError> {
    let node = &edit.manifest["tracks"][track];
    if kind != DeviceKind::Audio && node["type"].as_u64() != Some(1) {
        return Err(SessionError::InvalidEdit(
            "MIDI effects and instruments require an instrument track",
        ));
    }
    if kind == DeviceKind::Instrument {
        if index != 0 {
            return Err(SessionError::InvalidEdit(
                "instrument position must be zero",
            ));
        }
        if builtin_kind != 20
            && !u32::try_from(builtin_kind).is_ok_and(DeviceKind::supports_builtin_instrument)
        {
            return Err(SessionError::InvalidEdit("instrument kind is unavailable"));
        }
        return insert_instrument(edit, track, fresh_builtin_instrument(builtin_kind));
    }
    let effect = effect_row(kind, builtin_kind)?;
    let count = edit.ids.0[track].devices(kind).len();
    if index > count {
        return Err(SessionError::InvalidEdit(
            "device destination is out of bounds",
        ));
    }
    let mapping: Vec<_> = (0..count)
        .map(|old| Some(old + usize::from(old >= index)))
        .collect();
    if index != count {
        remap(edit, track, kind, &mapping)?;
    } else if edit.has_controller_rows() {
        edit.sync_track_sidecars()?;
        crate::rack_transactions::midi_learn::remap_devices(
            edit.document.to_mut(),
            track,
            kind,
            &mapping,
        )?;
    }
    list(&mut edit.manifest["tracks"][track], field(kind))?.insert(index, effect);
    edit.ids.0[track]
        .device_chain_mut(kind)
        .insert(index, DeviceId::new());
    if kind == DeviceKind::Midi && builtin_kind == 6 {
        let mut rack = ndms_racks::RackState::empty(ndms_racks::RackKind::Midi);
        rack.chains.push(ndms_racks::Chain::default());
        crate::rack_edit::stage(edit, DevicePosition { track, kind, index }, &rack)?;
    }
    Ok(())
}

const CUSTOM_MASTER: SessionError =
    SessionError::InvalidEdit("Custom Master devices require source review");

fn master_row(builtin_kind: i32) -> Result<Value, SessionError> {
    if builtin_kind == 28 {
        return Err(CUSTOM_MASTER);
    }
    effect_row(DeviceKind::Audio, builtin_kind)
}

pub(crate) fn insert_master(
    edit: &mut Candidate<'_>,
    index: usize,
    row: Value,
) -> Result<(), SessionError> {
    let count = edit.ids.master_audio_devices_mut().len();
    if index > count {
        return Err(SessionError::InvalidEdit(
            "device destination is out of bounds",
        ));
    }
    let master = object(&mut edit.manifest, "project")?
        .entry("master")
        .or_insert_with(|| json!({}));
    if master.is_null() {
        *master = json!({});
    }
    if index != count {
        let mapping: Vec<_> = (0..count)
            .map(|old| Some(old + usize::from(old >= index)))
            .collect();
        remap_bus(edit, LinkOwner::Master, DeviceKind::Audio, &mapping)?;
    }
    list(&mut edit.manifest["master"], "devices")?.insert(index, row);
    edit.ids
        .master_audio_devices_mut()
        .insert(index, DeviceId::new());
    Ok(())
}

pub(crate) fn effect_row(kind: DeviceKind, builtin_kind: i32) -> Result<Value, SessionError> {
    let params = defaults(kind, builtin_kind)
        .ok_or(SessionError::InvalidEdit("effect kind is unavailable"))?;
    let key = if kind == DeviceKind::Audio {
        "builtinKind"
    } else {
        "kind"
    };
    let mut effect = json!({key:builtin_kind,"params":params,"bypassed":false});
    if kind == DeviceKind::Audio && ndms_effects::builtin_default_sidechain_tap_pre(builtin_kind) {
        effect["sidechainTapPre"] = json!(true);
    }
    Ok(effect)
}

fn edit_builtin(
    edit: &mut Candidate<'_>,
    track: TrackId,
    action: BuiltinDeviceEdit,
) -> Result<(), SessionError> {
    let track = edit.track_index(track)?;
    let chain = action.chain();
    let devices = edit.ids.0[track].devices(chain);
    if chain != DeviceKind::Audio && edit.manifest["tracks"][track]["type"].as_u64() != Some(1) {
        return Err(SessionError::InvalidEdit(
            "MIDI effects and instruments require an instrument track",
        ));
    }
    if let BuiltinDeviceEdit::Append { kind, .. } = action {
        if !chain.supports_builtin_effect(kind) {
            return Err(SessionError::InvalidEdit("effect kind is unavailable"));
        }
        return insert(edit, track, chain, kind, devices.len());
    }
    let index = action.index().expect("non-append edit has a target");
    let device = *devices
        .get(index)
        .ok_or(SessionError::InvalidEdit("unknown device index"))?;
    let node = get(
        edit,
        DevicePosition {
            track,
            kind: chain,
            index,
        },
    );
    let kind = code(node, chain)?;
    let supported = if chain == DeviceKind::Instrument {
        matches!(action, BuiltinDeviceEdit::SetBypass { .. })
            && u32::try_from(kind).is_ok_and(DeviceKind::supports_builtin_instrument)
    } else {
        chain.supports_builtin_effect(kind)
    };
    if !supported {
        return Err(SessionError::InvalidEdit(
            "device is not a supported built-in",
        ));
    }
    let command = match action {
        BuiltinDeviceEdit::Append { .. } => unreachable!(),
        BuiltinDeviceEdit::Remove { .. } => Command::RemoveDevice { device },
        BuiltinDeviceEdit::MoveAudio { to, .. } => Command::MoveDevice { device, index: to },
        BuiltinDeviceEdit::SetBypass { bypassed, .. } => {
            Command::SetDeviceBypass { device, bypassed }
        }
    };
    apply(edit, &command)
}

impl DeviceKind {
    fn has_builtin_parameters(self, code: i32) -> bool {
        match self {
            Self::Audio => u32::try_from(code).is_ok_and(ndms_effects::builtin_is_supported),
            Self::Midi => usize::try_from(code)
                .is_ok_and(|code| code < ndms_midi_effects::MidiEffectKind::ALL.len()),
            Self::Instrument => ndms_instruments::REGISTRATIONS
                .iter()
                .any(|entry| entry.kind == code),
        }
    }

    /// Authored raw controls only. The caller receives no state references or project resources.
    pub fn builtin_parameter_values(
        self,
        document: &ndms_project::ProjectDocument,
        node: &Value,
    ) -> Option<Vec<f64>> {
        let kind = code(node, self).ok()?;
        if !self.has_builtin_parameters(kind) {
            return None;
        }
        let values = match self {
            Self::Audio => {
                let stored = &node["params"];
                if !stored.is_null() && !stored.is_array() {
                    return None;
                }
                let mut values = self.builtin_parameter_defaults(kind)?;
                if kind == 16 && stored.get(10).is_none() {
                    values[10] = 0.;
                }
                for (index, value) in values.iter_mut().enumerate() {
                    if let Some(stored) = stored.get(index).and_then(Value::as_f64) {
                        *value = stored;
                    }
                }
                return Some(values);
            }
            Self::Midi => ndms_midi_effects::parameter_values(node).ok()?,
            Self::Instrument if kind == 1 => {
                if !node["state"].is_null() {
                    return None;
                }
                ndms_instruments::sampler_parameter_values(&node["sampler"]).ok()?
            }
            Self::Instrument => {
                if let Some(reference) = node["state"].as_str()
                    && !reference.is_empty()
                    && !reference.replace('\\', "/").starts_with("plugin-states/")
                {
                    return None;
                }
                // shortcut: larger native states have no script snapshot until parameter-only decoding is available.
                let state = read_instrument_state(document, node, 256 * 1024).ok()?;
                if kind == 10 {
                    ndms_instruments::grain_controls(&node["sampler"], state.as_deref()).ok()?
                } else {
                    ndms_instruments::parameter_values(kind, state.as_deref()).ok()?
                }
            }
        };
        Some(values.into_iter().map(f64::from).collect())
    }

    /// Raw controls at the defaults of a newly inserted built-in.
    pub fn builtin_parameter_defaults(self, kind: i32) -> Option<Vec<f64>> {
        if !self.has_builtin_parameters(kind) {
            return None;
        }
        let values = if self == Self::Instrument {
            ndms_instruments::parameter_values(kind, None).ok()?
        } else {
            defaults(self, kind)?
        };
        Some(values.into_iter().map(f64::from).collect())
    }
}

fn defaults(kind: DeviceKind, code: i32) -> Option<Vec<f32>> {
    if matches!((kind, code), (DeviceKind::Audio, 5) | (DeviceKind::Midi, 6)) {
        return Some(vec![0.; 8]);
    }
    if matches!(
        (kind, code),
        (DeviceKind::Audio, 28) | (DeviceKind::Midi, 7)
    ) {
        return Some(Vec::new());
    }
    match kind {
        DeviceKind::Audio => Some(
            ndms_effects::builtin_parameters(u32::try_from(code).ok()?)?
                .iter()
                .map(|p| p.default)
                .collect(),
        ),
        DeviceKind::Midi => {
            let effect = ndms_midi_effects::MidiEffectKind::ALL.get(usize::try_from(code).ok()?)?;
            Some(
                (0..effect.param_count())
                    .filter_map(|index| effect.param(index).map(|p| p.default))
                    .collect(),
            )
        }
        DeviceKind::Instrument => Some(
            ndms_instruments::REGISTRATIONS
                .iter()
                .find(|entry| entry.kind == code)?
                .parameters
                .iter()
                .map(|p| p.default)
                .collect(),
        ),
    }
}

pub(crate) fn code(node: &Value, kind: DeviceKind) -> Result<i32, SessionError> {
    let key = if kind == DeviceKind::Audio {
        "builtinKind"
    } else {
        "kind"
    };
    if !node["pluginId"].is_null() {
        return Err(SessionError::InvalidEdit(
            "hosted plugin needs its stable parameter API",
        ));
    }
    if kind == DeviceKind::Instrument && node[key].is_null() {
        return Ok(0);
    }
    node[key]
        .as_i64()
        .and_then(|kind| i32::try_from(kind).ok())
        .ok_or(SessionError::MalformedField(key))
}

pub(crate) fn parameter_range(
    node: &Value,
    kind: DeviceKind,
    index: usize,
) -> Result<(f64, f64), SessionError> {
    parameter_range_for_code(kind, code(node, kind)?, index)
}

pub(crate) fn parameter_range_for_code(
    kind: DeviceKind,
    code: i32,
    index: usize,
) -> Result<(f64, f64), SessionError> {
    let missing = || SessionError::InvalidEdit("unknown editable device parameter");
    let (min, max) = match kind {
        DeviceKind::Audio => {
            let kind = u32::try_from(code).map_err(|_| missing())?;
            if ndms_effects::CvOutput::from_parameter(kind, index).is_some() {
                return Err(SessionError::InvalidEdit("CV output is read-only"));
            }
            let parameter = ndms_effects::builtin_parameters(kind)
                .and_then(|params| params.get(index))
                .ok_or_else(missing)?;
            (parameter.minimum, parameter.maximum)
        }
        DeviceKind::Midi => {
            let kind = usize::try_from(code).map_err(|_| missing())?;
            let parameter = ndms_midi_effects::MidiEffectKind::ALL
                .get(kind)
                .and_then(|effect| effect.param(index))
                .ok_or_else(missing)?;
            (parameter.min, parameter.max)
        }
        DeviceKind::Instrument => {
            ndms_instruments::REGISTRATIONS
                .iter()
                .find(|entry| entry.kind == code)
                .and_then(|entry| entry.parameters.get(index))
                .ok_or_else(missing)?;
            (0., 1.)
        }
    };
    Ok((f64::from(min), f64::from(max)))
}

pub(crate) fn is_rack(kind: DeviceKind, code: i32) -> bool {
    matches!(
        (kind, code),
        (DeviceKind::Instrument, 3 | 4) | (DeviceKind::Audio, 5) | (DeviceKind::Midi, 6)
    )
}

/// The ID that a lane stores for a macro. A MIDI rack's lane counts it (IRackAccess.cs:142,391).
pub(crate) fn rack_macro_id(kind: DeviceKind, code: i32, index: usize) -> Option<&'static str> {
    (kind != DeviceKind::Midi && is_rack(kind, code))
        .then(|| ndms_racks::MACRO_IDS.get(index).copied())?
}

/// The stable ID that names a lane of an instrument or of an effect rack.
pub(crate) fn automation_id(kind: DeviceKind, code: i32, index: usize) -> Option<&'static str> {
    rack_macro_id(kind, code, index).or_else(|| {
        (kind == DeviceKind::Instrument)
            .then(|| ndms_instruments::named_automation_parameter(code, index))?
    })
}

/// A rack takes lanes for its macros, which are state and not parameters of the device row.
pub(crate) fn automation_range(
    kind: DeviceKind,
    code: i32,
    index: usize,
) -> Result<(f64, f64), SessionError> {
    if is_rack(kind, code) && index < ndms_racks::MACRO_IDS.len() {
        return Ok((0., 1.));
    }
    parameter_range_for_code(kind, code, index)
}

pub(crate) fn parameter_before_recording(
    edit: &Candidate<'_>,
    location: Location,
    index: usize,
) -> Result<f64, SessionError> {
    let node = location.node(&edit.manifest);
    let kind = location.kind();
    if is_rack(kind, code(node, kind)?) {
        let rack = crate::rack_edit::read_at(&edit.document, node, location)?;
        return rack
            .macro_values
            .get(index)
            .copied()
            .map(f64::from)
            .ok_or(SessionError::InvalidEdit("unknown rack macro"));
    }
    let value = if kind == DeviceKind::Instrument && code(node, kind)? == 1 {
        let state = read_sampler_state(edit, node)?;
        if let Some(bytes) = state.as_deref().filter(|s| !s.is_empty()) {
            // A playback fallback is not an authored starting point for a recorded gesture.
            ndms_instruments::SamplerProgram::validate_state(bytes)?;
        }
        ndms_instruments::sampler_controls(&node["sampler"], state.as_deref())?
            .get(index)
            .copied()
            .map(f64::from)
    } else {
        kind.builtin_parameter_values(&edit.document, node)
            .and_then(|values| values.get(index).copied())
    };
    value.ok_or(SessionError::InvalidEdit(
        "original device parameter value is unavailable",
    ))
}

impl ProjectSession {
    /// Commit a measured gain to the same enabled Master Utility, including any CV bases.
    pub fn set_master_utility_gain(
        &mut self,
        expected: Stamp,
        device: DeviceId,
        gain: ndms_effects::UtilityGain,
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let slot = self
            .current
            .ids
            .master_audio_device_index(device)
            .ok_or(SessionError::UnknownDevice(device))?;
        let edit = self.build_preview(
            expected,
            |edit| {
                let node = &mut edit.manifest["master"]["devices"][slot];
                if code(node, DeviceKind::Audio)? != 4 || node["bypassed"] == true {
                    return Err(SessionError::InvalidEdit(
                        "expected an enabled Master Utility",
                    ));
                }
                if node["params"][0].as_f64().unwrap_or_default() as f32 == gain.db() {
                    return Ok(());
                }
                let params = list(node, "params")?;
                if let Some(first) = params.first_mut() {
                    *first = json!(gain.db());
                } else {
                    params.push(json!(gain.db()));
                }
                ndms_racks::links::CvTarget::Audio(slot).set_base(
                    &mut edit.manifest,
                    LinkOwner::Master,
                    0,
                    gain.db(),
                );
                Ok(())
            },
            false,
        )?;
        self.commit_preview(edit)
    }
}

fn set_parameter(
    edit: &mut Candidate<'_>,
    location: impl Into<Location>,
    index: usize,
    value: f64,
) -> Result<(), SessionError> {
    use ndms_racks::links::CvTarget;

    let location = location.into();
    let kind = location.kind();
    if !write_parameter(edit, location, index, value)? {
        return Ok(());
    }
    let target = match kind {
        DeviceKind::Instrument => CvTarget::Instrument,
        DeviceKind::Audio => CvTarget::Audio(location.index()),
        DeviceKind::Midi => CvTarget::Midi(location.index()),
    };
    target.set_base(&mut edit.manifest, location.owner(), index, value as f32);
    Ok(())
}

pub(crate) fn write_parameter(
    edit: &mut Candidate<'_>,
    location: Location,
    index: usize,
    value: f64,
) -> Result<bool, SessionError> {
    let node = location.node(&edit.manifest);
    let kind = location.kind();
    let code = code(node, kind)?;
    let (min, max) = parameter_range(node, kind, index)?;
    validate_number(value, min, max, "device parameter is outside its range")?;
    if kind == DeviceKind::Audio {
        return write_audio_parameter(location.get_mut(edit)?, code, index, value);
    }
    let pos = location.track()?;
    if pos.kind == DeviceKind::Instrument && code != 1 {
        // A direct edit can move a macro target without moving the knob.
        if code == 12
            && let Some(request) = rhythm::macro_edit(index, value as f32)
        {
            let before = node["state"].clone();
            rhythm::apply(edit, edit.ids.0[pos.track].id, &request)?;
            return Ok(get(edit, pos)["state"] != before);
        }
        let old_state = read_native_state(edit, pos)?;
        let values = if code == 10 {
            ndms_instruments::grain_controls(&node["sampler"], old_state.as_deref())?
        } else {
            ndms_instruments::parameter_values(code, old_state.as_deref())?
        };
        if values[index] == value as f32 {
            return Ok(false);
        }
        if code == 10 && node["sampler"]["params"].get(index).is_some() {
            get_mut(edit, pos)?["sampler"]["params"][index] = json!(value);
            return Ok(true);
        }
        let bytes = ndms_instruments::with_parameter_value(
            code,
            old_state.as_deref(),
            index,
            value as f32,
        )?;
        set_native_state(edit, pos, &bytes)?;
        return Ok(true);
    }
    if pos.kind == DeviceKind::Midi {
        let mut params = ndms_midi_effects::parameter_values(node)?;
        if params[index] == value as f32 {
            return Ok(false);
        }
        params[index] = value as f32;
        object(get_mut(edit, pos)?, "MIDI effect")?.insert("params".into(), json!(params));
        return Ok(true);
    }
    if let Some(state) = read_sampler_state(edit, node)?
        && !state.is_empty()
    {
        let sampler = &node["sampler"];
        let controls = ndms_instruments::sampler_controls(sampler, Some(&state))?;
        if controls[index] == value as f32 {
            return Ok(false);
        }
        let bytes = ndms_instruments::sampler_control_state(sampler, &state, index, value as f32)?;
        store_sampler_state(edit, pos, &bytes)?;
        return Ok(true);
    }
    set_sampler_parameter(edit, pos, index, value)
}

fn write_audio_parameter(
    node: &mut Value,
    code: i32,
    index: usize,
    value: f64,
) -> Result<bool, SessionError> {
    let params = &node["params"];
    let current = params.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut defaults = defaults(DeviceKind::Audio, code).ok_or(SessionError::InvalidEdit(
        "device parameters are unavailable",
    ))?;
    if code == 16 && current.len() <= 10 && defaults.len() > 10 {
        defaults[10] = 0.;
    }
    let current_value = current
        .get(index)
        .and_then(Value::as_f64)
        .unwrap_or(f64::from(defaults[index]));
    if current_value == value {
        return Ok(false);
    }
    let params = list(node, "params")?;
    for &default in &defaults[params.len().min(index + 1)..index + 1] {
        params.push(json!(default));
    }
    params[index] = json!(value);
    Ok(true)
}

fn set_sampler_parameter(
    edit: &mut Candidate<'_>,
    pos: DevicePosition,
    index: usize,
    value: f64,
) -> Result<bool, SessionError> {
    let mut params = defaults(DeviceKind::Instrument, 1).expect("Sampler registration");
    let sampler = &get(edit, pos)["sampler"];
    if sampler["loop"].as_bool() == Some(true)
        && sampler["sample"]
            .as_str()
            .is_some_and(|sample| !sample.is_empty())
    {
        params[7] = 0.5;
    }
    let stored = sampler["params"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if stored.len() > params.len() || !sampler["params"].is_null() && !sampler["params"].is_array()
    {
        return Err(SessionError::MalformedField("sampler.params"));
    }
    for (param, stored) in params.iter_mut().zip(stored) {
        *param = stored
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or(SessionError::MalformedField("sampler.params"))?
            .clamp(0., 1.) as f32;
    }
    if stored.len() <= 53 {
        for offset in 0..4 {
            if 10 + offset < stored.len() {
                params[53 + offset] = params[10 + offset];
            }
        }
    }
    if params[index] == value as f32 {
        return Ok(false);
    }
    params[index] = value as f32;
    let sampler = object(get_mut(edit, pos)?, "instrument")?
        .entry("sampler")
        .or_insert_with(|| json!({}));
    if sampler.is_null() {
        *sampler = json!({});
    }
    object(sampler, "sampler")?.insert("params".into(), json!(params));
    Ok(true)
}

pub(crate) fn remap(
    edit: &mut Candidate<'_>,
    track: usize,
    kind: DeviceKind,
    mapping: &[Option<usize>],
) -> Result<(), SessionError> {
    remap_bus(edit, LinkOwner::Track(track), kind, mapping)
}

pub(crate) fn bus_mut(manifest: &mut Value, owner: LinkOwner) -> &mut Value {
    match owner {
        LinkOwner::Master => &mut manifest["master"],
        LinkOwner::Track(index) => &mut manifest["tracks"][index],
    }
}

fn remap_bus(
    edit: &mut Candidate<'_>,
    bus: LinkOwner,
    kind: DeviceKind,
    mapping: &[Option<usize>],
) -> Result<(), SessionError> {
    if let LinkOwner::Track(track) = bus {
        edit.sync_track_sidecars()?;
        crate::rack_transactions::midi_learn::remap_devices(
            edit.document.to_mut(),
            track,
            kind,
            mapping,
        )?;
    }
    let owner = bus_mut(&mut edit.manifest, bus);
    rewrite_rows(owner, "automation", |lane| {
        let Some(address) = automation_address(lane) else {
            return Ok(false);
        };
        rewrite_index(lane, "deviceIndex", kind, address, mapping)
    })?;
    rewrite_rows(owner, "nestedSidechains", |route| {
        rewrite_index(route, "host", kind, Address::Host, mapping)
    })?;
    rewrite_rows(owner, "nestedCcRoutes", |route| {
        Ok(rewrite_index(route, "host", kind, Address::Host, mapping)?
            || rewrite_index(route, "destDevice", kind, Address::Host, mapping)?)
    })?;
    if let Some(effects) = owner.get_mut("midiEffects").and_then(Value::as_array_mut) {
        for effect in effects {
            if rewrite_index(effect, "ccDestDevice", kind, Address::Host, mapping)? {
                let fields = object(effect, "MIDI effect")?;
                fields.insert("ccDestDevice".into(), json!(-2));
                fields.insert("ccDestParam".into(), json!(-1));
                fields.remove("ccDestChain");
                fields.remove("ccDestSlot");
            }
        }
    }
    if let Some(tracks) = edit.manifest["tracks"].as_array_mut() {
        for (index, owner) in tracks.iter_mut().enumerate() {
            remap_cv(owner, LinkOwner::Track(index), bus, kind, mapping)?;
        }
    }
    if let Some(master) = edit
        .manifest
        .get_mut("master")
        .filter(|node| !node.is_null())
    {
        remap_cv(master, LinkOwner::Master, bus, kind, mapping)?;
    }
    Ok(())
}

pub(super) fn hosted_sidechain(effect: &Value) -> bool {
    use ndms_plugins::PluginId;
    effect["builtinKind"] == -1
        && matches!(
            crate::hosted::id(effect),
            Ok(Some(PluginId::Vst2(_) | PluginId::Vst3(_)))
        )
}

fn set_device_sidechain(
    edit: &mut Candidate<'_>,
    location: Location,
    source: Option<usize>,
    part: Option<u8>,
    tap_pre: Option<bool>,
    gain_db: Option<f64>,
) -> Result<(), SessionError> {
    if source.map(LinkOwner::Track) == Some(location.owner())
        || location.kind() != DeviceKind::Audio
    {
        return Err(SessionError::InvalidEdit(
            "sidechain needs a different track and an audio effect",
        ));
    }
    let effect = location.node(&edit.manifest);
    if !effect.is_object() {
        return Err(SessionError::InvalidEdit("unknown sidechain device"));
    }
    let kind = code(effect, DeviceKind::Audio).ok();
    let hosted = hosted_sidechain(effect);
    if !hosted
        && (!effect["pluginId"].is_null()
            || ((source.is_some() || tap_pre.is_some() || gain_db.is_some())
                && !kind.is_some_and(DeviceKind::builtin_sidechain)))
    {
        return Err(SessionError::InvalidEdit(
            "effect does not support an editable sidechain",
        ));
    }
    if let Some(part) = part {
        if !hosted
            && !kind.is_some_and(|kind| {
                DeviceKind::builtin_sidechain_part(kind, |index| {
                    effect["params"][index].as_f64().map(|value| value as f32)
                })
            })
        {
            return Err(SessionError::InvalidEdit(
                "MIDI sidechain keys require a whole track",
            ));
        }
        validate_sidechain_part(edit, source, part)?;
    }
    if gain_db.is_some_and(|gain| !gain.is_finite()) {
        return Err(SessionError::InvalidEdit("sidechain gain must be finite"));
    }

    let next_source = source.map_or(-1, |index| index as i64);
    let next_part = part.map_or(-1, i64::from);
    let route_changed = effect["sidechainSource"].as_i64().unwrap_or(-1) != next_source
        || effect["sidechainPart"].as_i64().unwrap_or(-1) != next_part;
    let effect = location.get_mut(edit)?;
    if route_changed {
        let effect = object(effect, "device")?;
        effect.insert("sidechainSource".into(), json!(next_source));
        if part.is_some() {
            effect.insert("sidechainPart".into(), json!(next_part));
        } else {
            effect.remove("sidechainPart");
        }
    }
    if let Some(pre) = tap_pre {
        set_bool(effect, "sidechainTapPre", pre)?;
    }
    if let Some(gain) = gain_db {
        // The widest field of Nota (ModularView.GlobalSidechain.cs 117). Cards and tools stop at 24.
        set_number(effect, "sidechainGain", gain.clamp(-120., 120.), 0.)?;
    }
    validate_sidechain_capacity(edit, source)?;
    edit.validate_audio_routes |= route_changed;
    Ok(())
}

fn set_instrument_sidechain(
    edit: &mut Candidate<'_>,
    position: DevicePosition,
    source: Option<usize>,
    part: Option<u8>,
) -> Result<(), SessionError> {
    if position.kind != DeviceKind::Instrument
        || get(edit, position)["kind"].as_i64() != Some(11)
        || get(edit, position)["pluginId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
        || edit.manifest["tracks"][position.track]["type"].as_u64() != Some(1)
    {
        return Err(SessionError::InvalidEdit(
            "instrument sidechain requires Flux",
        ));
    }
    if source == Some(position.track) {
        return Err(SessionError::InvalidEdit(
            "Flux cannot listen to its own track",
        ));
    }
    if let Some(part) = part {
        validate_sidechain_part(edit, source, part)?;
    }
    let instrument = get_mut(edit, position)?;
    let next_source = source.map_or(-1, |source| source as i64);
    let next_part = part.map_or(-1, i64::from);
    if instrument["sidechainSource"].as_i64().unwrap_or(-1) == next_source
        && instrument["sidechainPart"].as_i64().unwrap_or(-1) == next_part
    {
        return Ok(());
    }
    instrument["sidechainSource"] = json!(next_source);
    instrument["sidechainPart"] = json!(next_part);
    validate_sidechain_capacity(edit, source)?;
    edit.validate_audio_routes = true;
    Ok(())
}

pub(super) fn validate_sidechain_capacity(
    edit: &Candidate<'_>,
    source: Option<usize>,
) -> Result<(), SessionError> {
    if source.is_some() && sidechain_keys(&edit.manifest).len() > SIDECHAIN_ROUTE_CAPACITY {
        return Err(SessionError::InvalidEdit(
            "all sixteen sidechain routes are in use",
        ));
    }
    Ok(())
}

/// A key needs only a part that exists. A frozen track and a bypassed instrument keep theirs,
/// which are silent until they play again (Nota EngineDeviceSidechain.cpp:51-61).
pub(super) fn validate_sidechain_part(
    edit: &Candidate<'_>,
    source: Option<usize>,
    part: u8,
) -> Result<(), SessionError> {
    let source = source.ok_or(SessionError::InvalidEdit("a part needs a source track"))?;
    let track = &edit.manifest["tracks"][source];
    let instrument = &track["instrument"];
    if track["type"].as_u64() != Some(1)
        || (!instrument["pluginId"].is_null() && instrument["pluginId"] != "")
    {
        return Err(SessionError::InvalidEdit("source has no instrument parts"));
    }
    let part = usize::from(part);
    let present = match instrument["kind"].as_i64() {
        Some(12) => part < 8,
        Some(3 | 4) => {
            let address = DevicePosition {
                track: source,
                kind: DeviceKind::Instrument,
                index: 0,
            };
            let state = crate::rack_edit::read_at(&edit.document, instrument, address)?;
            part < state.chains.len()
        }
        _ => false,
    };
    if !present {
        return Err(SessionError::InvalidEdit(
            "unknown instrument sidechain part",
        ));
    }
    Ok(())
}

pub(crate) fn sidechain_keys(manifest: &Value) -> std::collections::BTreeSet<(usize, i64)> {
    let mut keys = std::collections::BTreeSet::new();
    let tracks = crate::identity::items(&manifest["tracks"]);
    let present = |source: &Value| {
        let source = usize::try_from(source.as_u64()?).ok()?;
        (source < tracks.len()).then_some(source)
    };
    for track in tracks {
        if track["type"] == 0
            && (track["monitor"] == true || track["armed"] == true)
            && let Some(source) = track["recordInput"]
                .as_u64()
                .and_then(|input| input.checked_sub(2))
                .and_then(|index| usize::try_from(index).ok())
                .filter(|index| *index < tracks.len())
        {
            keys.insert((source, -1));
        }
    }
    for track in tracks.iter().chain(std::iter::once(&manifest["master"])) {
        for listener in crate::identity::items(&track["devices"])
            .iter()
            .chain(std::iter::once(&track["instrument"]))
        {
            if let Some(source) = present(&listener["sidechainSource"]) {
                let part = listener["sidechainPart"].as_i64().unwrap_or(-1);
                if part >= -1 {
                    keys.insert((source, part));
                }
            }
        }
        for listener in crate::identity::items(&track["nestedSidechains"]) {
            if let Some(source) = present(&listener["source"]) {
                let part = listener["part"].as_i64().unwrap_or(-1);
                if part >= -1 {
                    keys.insert((source, part));
                }
            }
        }
    }
    keys
}

fn remap_cv(
    owner: &mut Value,
    owner_index: LinkOwner,
    track: LinkOwner,
    kind: DeviceKind,
    mapping: &[Option<usize>],
) -> Result<(), SessionError> {
    rewrite_rows(owner, "cvLinks", |link| {
        if owner_index == track
            && link["sourceKind"].as_u64() == Some(1)
            && rewrite_index(link, "sourceDevice", kind, Address::Host, mapping)?
        {
            return Ok(true);
        }
        let target = match link["targetTrack"].as_i64().unwrap_or(-1) {
            -2 => LinkOwner::Master,
            -1 => owner_index,
            index if index >= 0 => LinkOwner::Track(index as usize),
            _ => return Ok(false),
        };
        if target != track {
            return Ok(false);
        }
        let target_kind = match link["targetKind"].as_u64().unwrap_or(0) {
            0 => DeviceKind::Audio,
            1 => DeviceKind::Instrument,
            2 => DeviceKind::Midi,
            _ => return Ok(false),
        };
        let top_level = link["targetChain"].is_null()
            || (target_kind != DeviceKind::Audio && link["targetChain"].as_i64() == Some(-1));
        if top_level && target_kind == DeviceKind::Instrument && kind == DeviceKind::Instrument {
            return Ok(mapping.first() == Some(&None));
        }
        let address = if top_level {
            Address::Plain(target_kind)
        } else {
            Address::Host
        };
        rewrite_index(link, "device", kind, address, mapping)
    })
}

#[derive(Clone, Copy)]
enum Address {
    Plain(DeviceKind),
    Host,
}

fn automation_address(lane: &Value) -> Option<Address> {
    let target = lane["target"].as_u64()?;
    if !matches!(target, 2..=4) {
        return None;
    }
    if lane["chain"].as_i64().is_some_and(|chain| chain >= 0) {
        return Some(Address::Host);
    }
    match target {
        3 if lane["deviceIndex"].as_i64() == Some(-1) => Some(Address::Host),
        2 | 3 => Some(Address::Plain(DeviceKind::Audio)),
        4 => Some(Address::Plain(DeviceKind::Midi)),
        _ => None,
    }
}

/// Whether removing the root instrument deletes this automation lane.
pub fn automation_targets_instrument_slot(lane: &Value) -> bool {
    if lane["target"] == 3 && lane["deviceIndex"].is_null() && lane["chain"].as_u64().is_none() {
        return true;
    }
    automation_address(lane)
        .zip(lane["deviceIndex"].as_i64())
        .and_then(|(address, index)| decode_index(address, index))
        == Some((DeviceKind::Instrument, 0))
}

fn decode_index(address: Address, raw: i64) -> Option<(DeviceKind, usize)> {
    let (kind, index) = match (address, raw) {
        (Address::Host, -1) => (DeviceKind::Instrument, 0),
        (Address::Host, n) if n <= DRUM_RACK_BASE => (DeviceKind::Instrument, 0),
        (Address::Host, n) if n <= MIDI_RACK_BASE => (DeviceKind::Midi, MIDI_RACK_BASE - n),
        (Address::Host, n) if n >= 0 => (DeviceKind::Audio, n),
        (Address::Plain(kind), n) if n >= 0 => (kind, n),
        _ => return None,
    };
    Some((kind, usize::try_from(index).ok()?))
}

fn encode_index(address: Address, kind: DeviceKind, index: usize) -> i64 {
    if matches!(address, Address::Host) && kind == DeviceKind::Midi {
        MIDI_RACK_BASE - index as i64
    } else {
        index as i64
    }
}

fn rewrite_index(
    node: &mut Value,
    key: &'static str,
    kind: DeviceKind,
    address: Address,
    mapping: &[Option<usize>],
) -> Result<bool, SessionError> {
    let Some((target, index)) = node[key]
        .as_i64()
        .and_then(|raw| decode_index(address, raw))
    else {
        return Ok(false);
    };
    if target != kind {
        return Ok(false);
    }
    match mapping.get(index) {
        Some(Some(new)) => {
            if *new != index {
                let encoded = encode_index(address, kind, *new);
                object(node, "device reference")?.insert(key.into(), json!(encoded));
            }
            Ok(false)
        }
        Some(None) => Ok(true),
        None => Err(SessionError::MalformedField(key)),
    }
}

fn rewrite_rows(
    owner: &mut Value,
    key: &'static str,
    mut remove: impl FnMut(&mut Value) -> Result<bool, SessionError>,
) -> Result<(), SessionError> {
    let Some(rows) = owner.get_mut(key).filter(|rows| !rows.is_null()) else {
        return Ok(());
    };
    let rows = rows
        .as_array_mut()
        .ok_or(SessionError::MalformedField(key))?;
    let mut keep = Vec::with_capacity(rows.len());
    for mut row in std::mem::take(rows) {
        if !remove(&mut row)? {
            keep.push(row);
        }
    }
    *rows = keep;
    Ok(())
}

fn read_native_state(
    edit: &Candidate<'_>,
    pos: DevicePosition,
) -> Result<Option<Vec<u8>>, SessionError> {
    read_native_state_from(&edit.document, get(edit, pos))
}

pub(crate) fn read_native_state_from(
    document: &ndms_project::ProjectDocument,
    instrument: &Value,
) -> Result<Option<Vec<u8>>, SessionError> {
    let rack = matches!(instrument["kind"].as_i64(), Some(3 | 4))
        || instrument["builtinKind"].as_i64() == Some(5);
    if rack {
        read_native_state_with_limit(
            document,
            instrument,
            ndms_project::MAX_RACK_STATE_BYTES as u64,
        )
    } else {
        read_instrument_state(document, instrument, ndms_project::MAX_STATE_BYTES as u64)
    }
}

/// The state that a built-in instrument plays from. Of a damaged state this is the readable part,
/// so an edit builds on what the owner hears. The song keeps the damaged bytes until then.
pub(crate) fn read_instrument_state(
    document: &ndms_project::ProjectDocument,
    instrument: &Value,
    max_state_bytes: u64,
) -> Result<Option<Vec<u8>>, SessionError> {
    let kind = instrument["kind"].as_i64().unwrap_or_default();
    let kind = i32::try_from(kind).ok().filter(|_| !is_hosted(instrument));
    read_built_in_state(document, instrument, max_state_bytes, |bytes| {
        ndms_instruments::recover_state(kind?, bytes)
    })
}

/// The same for a built-in effect. Only Chamber and Strata hold state that can be damaged.
pub(crate) fn read_effect_state(
    document: &ndms_project::ProjectDocument,
    effect: &Value,
    max_state_bytes: u64,
) -> Result<Option<Vec<u8>>, SessionError> {
    let kind = effect["builtinKind"].as_u64();
    let kind = kind.filter(|_| !is_hosted(effect));
    read_built_in_state(document, effect, max_state_bytes, |bytes| {
        ndms_effects::recover_state(u32::try_from(kind?).ok()?, bytes)
    })
}

fn is_hosted(node: &Value) -> bool {
    node["pluginId"].as_str().is_some_and(|id| !id.is_empty())
}

fn read_built_in_state(
    document: &ndms_project::ProjectDocument,
    node: &Value,
    max_state_bytes: u64,
    recover: impl Fn(&[u8]) -> Option<Vec<u8>>,
) -> Result<Option<Vec<u8>>, SessionError> {
    if node["state"]
        .as_str()
        .is_some_and(|reference| document.lacks_state_file(reference))
        && !is_hosted(node)
    {
        // Nota reads a missing file as no state (ProjectService.cs 1642-1646).
        return Ok(None);
    }
    let state = read_native_state_with_limit(document, node, max_state_bytes)?;
    Ok(state
        .map(|bytes| recover(&bytes).unwrap_or(bytes))
        .filter(|bytes| !bytes.is_empty()))
}

pub(crate) fn read_native_state_with_limit(
    document: &ndms_project::ProjectDocument,
    instrument: &Value,
    max_state_bytes: u64,
) -> Result<Option<Vec<u8>>, SessionError> {
    use std::io::Read;

    let Some(reference) = instrument["state"]
        .as_str()
        .filter(|value| !value.is_empty())
    else {
        return if instrument["state"].is_null() || instrument["state"].as_str() == Some("") {
            Ok(None)
        } else {
            Err(SessionError::MalformedField("instrument.state"))
        };
    };
    let bytes = if let Some(bytes) = document.staged_plugin_bytes(reference) {
        if bytes.len() as u64 > max_state_bytes {
            return Err(SessionError::InvalidEdit(
                "instrument state exceeds maximum size",
            ));
        }
        bytes.to_vec()
    } else {
        let path = document.resolve_bundle_file(reference)?;
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(max_state_bytes + 1)
            .read_to_end(&mut bytes)?;
        bytes
    };
    if bytes.len() as u64 > max_state_bytes {
        return Err(SessionError::InvalidEdit(
            "instrument state exceeds maximum size",
        ));
    }
    Ok(Some(bytes))
}

pub(crate) fn set_native_state(
    edit: &mut Candidate<'_>,
    pos: DevicePosition,
    bytes: &[u8],
) -> Result<(), SessionError> {
    let kind = code(get(edit, pos), pos.kind)?;
    if kind == 1 && !bytes.is_empty() {
        ndms_instruments::SamplerProgram::validate_state(bytes)?;
    } else {
        ndms_instruments::parameter_values(kind, Some(bytes))?;
    }
    let original = read_native_state(edit, pos)?;
    if original.as_deref() == Some(bytes) {
        return Ok(());
    }
    if original.as_ref().is_some_and(|old| old.len() > bytes.len()) {
        return Err(SessionError::InvalidEdit(
            "instrument state edit would truncate stored parameters",
        ));
    }
    let reference = if kind == crate::mosaic_authoring::MOSAIC {
        edit.stage_tracked_state(bytes)?
    } else {
        let (document, reference) = edit.document.with_plugin_state(bytes)?;
        edit.document = std::borrow::Cow::Owned(document);
        reference
    };
    object(get_mut(edit, pos)?, "instrument")?.insert("state".into(), json!(reference));
    Ok(())
}
