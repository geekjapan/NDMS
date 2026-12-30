// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Rack grouping follows EngineRackGrouping.cpp.

use std::fs::File;

use ndms_instruments::aurora_authoring::{self, KIND as AURORA};
use ndms_media::{Audio, WavReader};
use ndms_project::{PreparedAudio, ProjectDocument};
use serde_json::{Value, json};

use crate::{
    Chain, Child, EmbeddedSample, Payload, RackError, RackKind, RackReadBudget, RackState,
    links::LinkOwner,
    state::{MAX_DEVICES, MAX_PARAMS},
};

pub mod paths;
use paths::Address;

const INVALID: RackError = RackError::Invalid("invalid devices or rack links");
pub const MIDI_BASE: i32 = -1000;
pub const DRUM_BASE: i32 = -100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Effect,
    Midi,
    Instrument,
}

impl Family {
    pub fn from_code(code: i32) -> Option<Self> {
        match code {
            0 => Some(Self::Effect),
            1 => Some(Self::Midi),
            2 => Some(Self::Instrument),
            _ => None,
        }
    }

    pub fn field(self) -> &'static str {
        match self {
            Self::Effect => "devices",
            Self::Midi => "midiEffects",
            Self::Instrument => "instrument",
        }
    }

    pub fn host(self, index: usize) -> i32 {
        match self {
            Self::Effect => index as i32,
            Self::Midi => MIDI_BASE - index as i32,
            Self::Instrument => -1,
        }
    }

    pub fn pick(self, bus: &Value, index: i32) -> Option<&Value> {
        if self == Self::Instrument {
            bus.get("instrument")
                .filter(|inst| inst.is_object() && read_i32(inst, "kind", 0) != -2)
        } else {
            bus.get(self.field())?
                .as_array()?
                .get(usize::try_from(index).ok()?)
                .filter(|value| value.is_object())
        }
    }
}

fn bus(manifest: &Value, owner: LinkOwner) -> &Value {
    match owner {
        LinkOwner::Master => &manifest["master"],
        LinkOwner::Track(index) => &manifest["tracks"][index],
    }
}

fn bus_mut(manifest: &mut Value, owner: LinkOwner) -> Result<&mut Value, RackError> {
    let value = match owner {
        LinkOwner::Master => &mut manifest["master"],
        LinkOwner::Track(index) => manifest
            .get_mut("tracks")
            .and_then(Value::as_array_mut)
            .and_then(|tracks| tracks.get_mut(index))
            .ok_or(INVALID)?,
    };
    if *value == Value::Null {
        *value = json!({});
    }
    value.is_object().then_some(value).ok_or(INVALID)
}

fn list<'a>(value: &'a Value, field: &str) -> &'a [Value] {
    value[field]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn list_mut<'a>(value: &'a mut Value, field: &str) -> Result<&'a mut Vec<Value>, RackError> {
    if value[field].is_null() {
        value[field] = json!([]);
    }
    value[field].as_array_mut().ok_or(INVALID)
}

fn read_i32(value: &Value, field: &str, default: i32) -> i32 {
    value[field]
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .unwrap_or(default)
}

fn read_f32(value: &Value, field: &str, default: f32) -> f32 {
    value[field].as_f64().map_or(default, |value| value as f32)
}

fn instrument_track(manifest: &Value, owner: LinkOwner) -> bool {
    matches!(owner, LinkOwner::Track(_)) && read_i32(bus(manifest, owner), "type", 0) == 1
}

fn raw_state(
    document: &ProjectDocument,
    reference: &Value,
    budget: Option<&mut RackReadBudget>,
) -> Result<Vec<u8>, RackError> {
    let Some(reference) = reference.as_str().filter(|value| !value.is_empty()) else {
        return Ok(Vec::new());
    };
    match budget {
        Some(budget) => budget
            .read_payload(document, reference)
            .map(std::borrow::Cow::into_owned),
        None => RackReadBudget::default()
            .read_payload(document, reference)
            .map(std::borrow::Cow::into_owned)
            .map_err(|_| INVALID),
    }
}

#[derive(Clone, Copy)]
pub struct Run {
    pub first: usize,
    pub count: usize,
}

impl Run {
    fn checked(first: i32, count: i32, total: usize) -> Option<Self> {
        if count <= 0 {
            return Some(Self { first: 0, count: 0 });
        }
        let first = usize::try_from(first).ok()?;
        let count = count as usize;
        (first.checked_add(count)? <= total).then_some(Self { first, count })
    }

    pub fn end(self) -> usize {
        self.first + self.count
    }
    fn contains(self, index: usize) -> bool {
        (self.first..self.end()).contains(&index)
    }
}

fn child(
    document: &ProjectDocument,
    row: &Value,
    family: Family,
    mut budget: Option<&mut RackReadBudget>,
) -> Result<Child, RackError> {
    let kind = read_i32(
        row,
        if family == Family::Effect {
            "builtinKind"
        } else {
            "kind"
        },
        0,
    );
    let parameters = list(row, "params");
    if let Some(budget) = budget.as_deref_mut() {
        if parameters.len() > MAX_PARAMS {
            return Err(RackError::Invalid("rack item count"));
        }
        budget.charge((parameters.len() * size_of::<f32>()) as u64)?;
    }
    let mut blob = raw_state(document, &row["state"], budget.as_deref_mut())?;
    if family == Family::Instrument && kind == AURORA && has_saved_table(&row["wavetables"]) {
        let state = aurora_authoring::portable_state(document, row, &blob)?;
        if let Some(budget) = budget.as_deref_mut() {
            budget.charge(state.len().saturating_sub(blob.len()) as u64)?;
        }
        blob = state;
    }
    if family == Family::Instrument && kind == 10 && has_saved_table(&row["sampler"]["params"]) {
        let state = ndms_instruments::grain_parameter_state(&row["sampler"], &blob)?;
        if let Some(budget) = budget.as_deref_mut() {
            budget.charge(state.len().saturating_sub(blob.len()) as u64)?;
        }
        blob = state;
    }
    if family == Family::Instrument && kind == 1 && !row["sampler"]["params"].is_null() {
        let settings = ndms_instruments::sampler_parameter_values(&row["sampler"])?;
        if !list(&row["sampler"], "params").is_empty() {
            if blob.is_empty() {
                let header = crate::state::default_sampler_program();
                if let Some(budget) = budget.as_deref_mut() {
                    budget.charge(header.len() as u64)?;
                }
                blob.extend_from_slice(&header);
            }
            let start = crate::sampler_parameter_start(&blob).ok_or(INVALID)?;
            if start == blob.len() {
                if let Some(budget) = budget.as_deref_mut() {
                    budget.charge(std::mem::size_of_val(settings.as_slice()) as u64)?;
                }
                blob.extend(settings.into_iter().flat_map(f32::to_le_bytes));
            }
        }
    }
    let payload = if family == Family::Instrument && kind == 4 {
        Payload::Rack(Box::new(if blob.is_empty() {
            RackState::empty(RackKind::Drum)
        } else {
            RackState::decode_saved(RackKind::Drum, &blob).map_err(|_| INVALID)?
        }))
    } else {
        Payload::Bytes(blob)
    };
    let params = parameters
        .iter()
        .map(|value| {
            value
                .as_f64()
                .map(|value| value as f32)
                .filter(|value| value.is_finite())
                .ok_or(INVALID)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let preview = raw_state(document, &row["preview"], budget)?;
    Ok(Child {
        kind,
        plugin_id: row["pluginId"].as_str().unwrap_or_default().to_owned(),
        bypassed: row["bypassed"].as_bool().unwrap_or(false),
        params,
        payload,
        preview,
        damaged: None,
    })
}

/// Whether a rack chain holds exactly these top-level devices, as `group` would store them.
/// A plug-in gets a new worker in its new place, so it never matches.
pub fn same_devices<'a>(
    document: &ProjectDocument,
    rows: impl ExactSizeIterator<Item = &'a Value>,
    family: Family,
    children: &[Child],
) -> bool {
    rows.len() == children.len()
        && rows.zip(children).all(|(row, held)| {
            held.plugin_id.is_empty()
                && child(document, row, family, None).is_ok_and(|child| child.same_device(held))
        })
}

fn sampler(
    document: &ProjectDocument,
    row: &Value,
    budget: Option<&mut RackReadBudget>,
) -> Result<EmbeddedSample, RackError> {
    let mut sample = EmbeddedSample {
        root: read_i32(row, "rootNote", 60),
        loop_enabled: row["loop"].as_bool().unwrap_or(false),
        channels: 0,
        frames: 0,
        sample_rate: 0.0,
        samples: Vec::new(),
    };
    if let Some(reference) = row["sample"].as_str().filter(|sample| !sample.is_empty()) {
        let path = document.resolve_sample(reference).map_err(|_| INVALID)?;
        if let Some(budget) = budget {
            let file = File::open(path)?;
            let size = file.metadata()?.len();
            budget.charge(size)?;
            let mut wav = WavReader::open_bounded(file, size).map_err(|_| INVALID)?;
            let channels = usize::from(wav.channels());
            let count = wav.len().checked_mul(channels).ok_or(INVALID)?;
            budget.charge((count as u64) * size_of::<f32>() as u64)?;
            sample.channels = channels as i32;
            sample.frames = wav.len() as i64;
            sample.sample_rate = f64::from(wav.sample_rate());
            sample
                .samples
                .try_reserve_exact(count)
                .map_err(|_| INVALID)?;
            let mut block = [[0.; 2]; 1024];
            for position in (0..wav.len()).step_by(block.len()) {
                let frames = wav.read_frames(position, &mut block).map_err(|_| INVALID)?;
                sample
                    .samples
                    .extend(block[..frames].iter().flat_map(|frame| &frame[..channels]));
            }
            return Ok(sample);
        }
        let (audio, channels) = Audio::read_with_channels(&path).map_err(|_| INVALID)?;
        if channels > 2 {
            return Err(INVALID);
        }
        sample.channels = i32::from(channels);
        sample.frames = audio.frames.len() as i64;
        sample.sample_rate = f64::from(audio.sample_rate);
        sample.samples = audio
            .frames
            .iter()
            .flat_map(|frame| &frame[..usize::from(channels)])
            .copied()
            .collect();
    }
    Ok(sample)
}

pub fn remap_group(
    address: Address,
    grouped: Address,
    instrument: bool,
    midi: Run,
    fx: Run,
) -> Option<Address> {
    let mut addr = address;
    if instrument && addr.family == Family::Instrument {
        if addr.chain.is_some() {
            return Some(Address { index: 1, ..addr });
        }
        return Some(Address {
            chain: Some(0),
            slot: -1,
            ..grouped
        });
    }
    let run = match addr.family {
        Family::Effect => fx,
        Family::Midi => midi,
        Family::Instrument => return Some(addr),
    };
    if run.count == 0 {
        return Some(addr);
    }
    if run.contains(addr.index) && addr.chain.is_none() {
        let index = (addr.index - run.first) as i32;
        return Some(Address {
            chain: Some(0),
            slot: if addr.family == Family::Midi {
                MIDI_BASE - index
            } else {
                index
            },
            ..grouped
        });
    }
    if addr.index >= run.end() {
        addr.index -= if instrument { run.count } else { run.count - 1 };
    }
    Some(addr)
}

#[derive(Clone, Copy)]
pub struct GroupPlan {
    pub kind: RackKind,
    pub family: Family,
    pub index: usize,
    pub midi: Run,
    pub effects: Run,
}

fn has_saved_table(table: &Value) -> bool {
    !table.is_null() && !table.as_array().is_some_and(Vec::is_empty)
}

pub fn plan_group(
    manifest: &Value,
    owner: LinkOwner,
    midi: (i32, i32),
    with_instrument: bool,
    effects: (i32, i32),
) -> Result<GroupPlan, RackError> {
    let node = bus(manifest, owner);
    let fx = list(node, "devices");
    let midi_devices = list(node, "midiEffects");
    let plan = plan_runs(
        midi,
        effects,
        with_instrument,
        instrument_track(manifest, owner),
        midi_devices.len(),
        fx.len(),
    )?;
    let instrument = with_instrument
        .then(|| Family::Instrument.pick(node, 0))
        .flatten();
    if with_instrument && instrument.is_none() {
        return Err(RackError::Invalid("no such track or device run"));
    }
    let midi_run = plan.midi;
    let fx_run = plan.effects;
    let midi = midi_devices;
    let fx = &fx[fx_run.first..fx_run.end()];
    let midi = &midi[midi_run.first..midi_run.end()];
    if fx.iter().any(|child| !child.is_object()) || midi.iter().any(|child| !child.is_object()) {
        return Err(RackError::Invalid("no such track or device run"));
    }
    if fx
        .iter()
        .any(|child| read_i32(child, "builtinKind", 0) == 5)
        || midi.iter().any(|child| read_i32(child, "kind", 0) == 6)
    {
        return Err(RackError::Invalid("a rack cannot go inside another rack"));
    }
    if midi
        .iter()
        .any(|child| !(0..=5).contains(&read_i32(child, "kind", 0)))
    {
        return Err(RackError::Invalid(
            "MIDI racks hold built-in MIDI effects only",
        ));
    }
    if instrument.is_some_and(|instrument| !can_group_instrument(instrument)) {
        return Err(RackError::Invalid(
            "this instrument cannot go in a rack chain",
        ));
    }
    Ok(plan)
}

pub fn can_group_instrument(inst: &Value) -> bool {
    let kind = read_i32(inst, "kind", 0);
    !(matches!(kind, 3 | 19 | 20)
        || kind == 10 && !crate::grain::can_group(&inst["sampler"])
        || has_saved_table(&inst["voiceSamples"])
        || has_saved_table(&inst["wavetables"])
            && (kind != AURORA || !inst["pluginId"].as_str().unwrap_or_default().is_empty()))
}

pub fn plan_runs(
    midi: (i32, i32),
    effects: (i32, i32),
    with_instrument: bool,
    instrument_track: bool,
    midi_len: usize,
    fx_len: usize,
) -> Result<GroupPlan, RackError> {
    let Some(fx_run) = Run::checked(effects.0, effects.1, fx_len) else {
        return Err(RackError::Invalid("no such track or device run"));
    };
    let Some(midi_run) = Run::checked(midi.0, midi.1, midi_len) else {
        return Err(RackError::Invalid("no such track or device run"));
    };
    let has_fx = fx_run.count != 0;
    let has_midi = midi_run.count != 0;
    if !has_fx && !has_midi && !with_instrument {
        return Err(RackError::Invalid("no such track or device run"));
    }
    if (has_midi || with_instrument) && !instrument_track {
        return Err(RackError::Invalid(
            "only instrument tracks have MIDI effects and an instrument",
        ));
    }
    if with_instrument
        && ((has_midi && midi_run.end() != midi_len) || (has_fx && fx_run.first != 0))
        || (!with_instrument && has_fx && has_midi)
    {
        return Err(RackError::Invalid(
            "device runs are not contiguous across the instrument",
        ));
    }
    let (kind, family, at) = if with_instrument {
        (RackKind::Instrument, Family::Instrument, 0)
    } else if has_midi {
        (RackKind::Midi, Family::Midi, midi_run.first)
    } else {
        (RackKind::Audio, Family::Effect, fx_run.first)
    };
    Ok(GroupPlan {
        kind,
        family,
        index: at,
        midi: midi_run,
        effects: fx_run,
    })
}

pub fn group(
    document: &ProjectDocument,
    manifest: &mut Value,
    owner: LinkOwner,
    plan: GroupPlan,
) -> Result<ProjectDocument, RackError> {
    group_with_budget(document, manifest, owner, plan, None)
}

pub fn group_with_budget(
    document: &ProjectDocument,
    manifest: &mut Value,
    owner: LinkOwner,
    plan: GroupPlan,
    mut budget: Option<&mut RackReadBudget>,
) -> Result<ProjectDocument, RackError> {
    let GroupPlan {
        kind,
        family,
        index: at,
        midi: midi_run,
        effects: fx_run,
    } = plan;
    let grouped = Address::flat(family, at);
    let host = family.host(at);
    let with_instrument = family == Family::Instrument;
    let has_midi = midi_run.count != 0;
    let has_fx = fx_run.count != 0;
    let node = bus(manifest, owner);
    let fx = &list(node, "devices")[fx_run.first..fx_run.end()];
    let midi = &list(node, "midiEffects")[midi_run.first..midi_run.end()];
    let instrument = with_instrument.then(|| &node["instrument"]);
    if budget.is_some() && (fx.len() > MAX_DEVICES || midi.len() > MAX_DEVICES) {
        return Err(RackError::Invalid("rack item count"));
    }
    let mut chain = Chain {
        effects: fx
            .iter()
            .map(|row| child(document, row, Family::Effect, budget.as_deref_mut()))
            .collect::<Result<_, _>>()?,
        midi: midi
            .iter()
            .map(|row| child(document, row, Family::Midi, budget.as_deref_mut()))
            .collect::<Result<_, _>>()?,
        ..Chain::default()
    };
    if let Some(row) = instrument {
        chain.instrument = child(document, row, Family::Instrument, budget.as_deref_mut())?;
        if chain.instrument.kind == 1 {
            chain.sampler = Some(sampler(document, &row["sampler"], budget)?);
        }
    }
    if !with_instrument {
        chain.name = if has_fx {
            group_effect_name(
                read_i32(&fx[0], "builtinKind", 0),
                fx[0]["pluginName"].as_str(),
            )
        } else {
            group_chain_name(family, read_i32(&midi[0], "kind", 0))
        }
        .to_owned();
    }
    let mut rack = RackState::empty(kind);
    rack.chains.push(chain);
    let (document, reference) = document
        .with_plugin_state_within(&rack.encode().map_err(|_| INVALID)?, crate::MAX_RACK_BYTES)
        .map_err(|_| INVALID)?;
    let route_for = |row: &Value, slot: i32| {
        let source = read_i32(row, "sidechainSource", -1);
        (source >= 0).then(|| {
            json!({
                "host":host,"chain":0,"slot":slot,"source":source,
                "part":read_i32(row,"sidechainPart",-1),
                "tapPre":row["sidechainTapPre"].as_bool().unwrap_or(false),
                "gainDb":read_f32(row,"sidechainGain",0.0),
                "mix":read_f32(row,"sidechainMix",1.0)
            })
        })
    };
    let keys: Vec<_> = fx
        .iter()
        .enumerate()
        .filter_map(|(slot, row)| route_for(row, slot as i32))
        .chain(instrument.and_then(|row| route_for(row, -1)))
        .collect();
    let map = |address| remap_group(address, grouped, with_instrument, midi_run, fx_run);
    paths::remap(manifest, owner, map)?;
    let node = bus_mut(manifest, owner)?;
    if !keys.is_empty() {
        list_mut(node, "nestedSidechains")?.extend(keys);
    }
    let mut routes = Vec::new();
    for (index, row) in list(node, "midiEffects")[midi_run.first..midi_run.end()]
        .iter()
        .enumerate()
    {
        if let Some(address) = paths::cc_address(row, false) {
            let mut route = json!({"host":host,"chain":0,"index":index,"param":read_i32(row,"ccDestParam",-1),"depth":read_f32(row,"ccDepth",1.0)});
            if read_i32(&route, "param", -1) >= 0 {
                paths::set_cc_address(&mut route, true, Some(address));
                routes.push(route);
            }
        }
    }
    if !routes.is_empty() {
        list_mut(node, "nestedCcRoutes")?.extend(routes);
    }
    if with_instrument {
        if has_fx {
            list_mut(node, "devices")?.drain(..fx_run.end());
        }
        if has_midi {
            list_mut(node, "midiEffects")?.drain(midi_run.first..midi_run.end());
        }
        let mut rack_row = json!({"kind":3,"state":reference});
        crate::grain::group(&node["instrument"], &mut rack_row)?;
        if let Some(samples) = node["instrument"].get("mosaicSamples") {
            // The rack's Mosaic leaves resolve their bundleSample slots against this shared table.
            rack_row["mosaicSamples"] = samples.clone();
        }
        node["instrument"] = rack_row;
    } else {
        let (field, run, row) = if has_midi {
            ("midiEffects", midi_run, json!({"kind":6,"state":reference}))
        } else {
            (
                "devices",
                fx_run,
                json!({"builtinKind":5,"state":reference}),
            )
        };
        list_mut(node, field)?.splice(run.first..run.end(), [row]);
    }
    Ok(document)
}
fn flat_row(
    document: &mut ProjectDocument,
    child: &Child,
    family: Family,
) -> Result<Value, RackError> {
    let mut row = json!({"bypassed":child.bypassed});
    row[if family == Family::Effect {
        "builtinKind"
    } else {
        "kind"
    }] = json!(child.kind);
    if !child.params.is_empty() {
        row["params"] = json!(child.params);
    }
    if !child.plugin_id.is_empty() {
        row["pluginId"] = json!(child.plugin_id);
    }
    let bytes = match &child.payload {
        Payload::Bytes(bytes) => std::borrow::Cow::Borrowed(bytes.as_slice()),
        Payload::Rack(rack) => std::borrow::Cow::Owned(rack.encode().map_err(|_| INVALID)?),
    };
    let limit = match &child.payload {
        Payload::Rack(_) => crate::MAX_RACK_BYTES,
        Payload::Bytes(_) if family == Family::Effect && child.kind == 15 => {
            ndms_project::MAX_STRATA_STATE_BYTES
        }
        Payload::Bytes(_) => ndms_project::MAX_STATE_BYTES,
    };
    for (field, bytes) in [
        ("state", bytes.as_ref()),
        ("preview", child.preview.as_slice()),
    ] {
        if bytes.is_empty() {
            continue;
        }
        if field == "state"
            && family == Family::Instrument
            && child.kind == AURORA
            && child.plugin_id.is_empty()
        {
            aurora_authoring::store_track_state(document, &mut row, bytes, None)?;
        } else {
            let (staged, reference) = document
                .with_plugin_state_within(bytes, limit)
                .map_err(|_| INVALID)?;
            *document = staged;
            row[field] = json!(reference);
        }
    }
    Ok(row)
}

fn restore_sampler(
    document: &mut ProjectDocument,
    sample: &EmbeddedSample,
) -> Result<Value, RackError> {
    let mut row = json!({"rootNote":sample.root,"loop":sample.loop_enabled});
    if sample.frames == 0 {
        return Ok(row);
    }
    let channels = u16::try_from(sample.channels).map_err(|_| INVALID)?;
    let rate = sample.sample_rate.round() as u32;
    if !(1..=2).contains(&channels) || rate == 0 || f64::from(rate) != sample.sample_rate {
        return Err(INVALID);
    }
    let audio = Audio {
        sample_rate: rate,
        frames: sample
            .samples
            .chunks_exact(usize::from(channels))
            .map(|frame| [frame[0], *frame.last().unwrap()])
            .collect(),
    };
    let asset = PreparedAudio::stage(std::sync::Arc::new(audio), channels)?;
    row["sample"] = json!(asset.path().to_str().ok_or(INVALID)?);
    *document = document.with_prepared_audio_asset(asset)?;
    Ok(row)
}

pub fn remap_ungroup(
    address: Address,
    grouped: Address,
    midi_start: usize,
    fx: usize,
    midi: usize,
) -> Option<Address> {
    let mut addr = address;
    if grouped.family == Family::Instrument
        && addr.family == Family::Instrument
        && addr.index == 1
        && addr.chain.is_some()
    {
        return Some(Address { index: 0, ..addr });
    }
    if addr.family == grouped.family && addr.index == grouped.index {
        if addr.chain != Some(0) {
            return None;
        }
        return match addr.slot {
            -1 if grouped.family == Family::Instrument => {
                Some(Address::flat(Family::Instrument, 0))
            }
            slot if slot >= 0 && grouped.family != Family::Midi && (slot as usize) < fx => {
                Some(Address::flat(
                    Family::Effect,
                    if grouped.family == Family::Instrument {
                        slot as usize
                    } else {
                        grouped.index + slot as usize
                    },
                ))
            }
            slot if slot <= MIDI_BASE && grouped.family != Family::Effect => {
                let index = (i64::from(MIDI_BASE) - i64::from(slot)) as usize;
                (index < midi).then(|| Address::flat(Family::Midi, midi_start + index))
            }
            _ => None,
        };
    }
    if grouped.family == Family::Instrument && addr.family == Family::Effect {
        addr.index += fx;
    } else if addr.family == grouped.family && addr.index > grouped.index {
        addr.index = addr.index - 1
            + if addr.family == Family::Effect {
                fx
            } else {
                midi
            };
    }
    Some(addr)
}

pub struct Ungrouped {
    pub restored: usize,
    pub audio_count: usize,
    pub midi_count: usize,
    pub macros_dropped: bool,
    pub chain_mix_dropped: bool,
}

pub fn ungroup(
    original: &ProjectDocument,
    manifest: &mut Value,
    owner: LinkOwner,
    family: Family,
    at: usize,
    rack: &RackState,
) -> Result<(ProjectDocument, Ungrouped), RackError> {
    let grouped = Address::flat(family, at);
    let host = family.host(at);
    if rack.kind == RackKind::Drum {
        return Err(RackError::Invalid("a Drum Rack cannot be ungrouped"));
    }
    let [chain] = rack.chains.as_slice() else {
        return Err(RackError::Invalid(
            "only a rack with one chain can be ungrouped",
        ));
    };
    if family == Family::Instrument
        && chain.instrument.kind < 0
        && chain.instrument.plugin_id.is_empty()
    {
        return Err(RackError::Invalid(
            "the Instrument Rack chain has no instrument",
        ));
    }
    let mix_default = (chain.gain - 1.0).abs() < 1e-6
        && chain.pan.abs() < 1e-6
        && !chain.mute
        && !chain.solo
        && chain.key == [0, 127]
        && chain.velocity == [0, 127]
        && chain.transpose == 0
        && (chain.velocity_scale - 1.0).abs() < 1e-6
        && chain.select == [0, 127];

    let mut document = original.clone();
    let node = bus_mut(manifest, owner)?;
    let mut effect_rows = chain
        .effects
        .iter()
        .map(|child| flat_row(&mut document, child, Family::Effect))
        .collect::<Result<Vec<_>, _>>()?;
    let mut midi_rows = chain
        .midi
        .iter()
        .map(|child| flat_row(&mut document, child, Family::Midi))
        .collect::<Result<Vec<_>, _>>()?;
    let mut instrument = if family == Family::Instrument {
        let mut row = flat_row(&mut document, &chain.instrument, Family::Instrument)?;
        crate::grain::ungroup(&node["instrument"], &mut row)?;
        if let Some(samples) = node["instrument"].get("mosaicSamples") {
            row["mosaicSamples"] = samples.clone();
        }
        row
    } else {
        Value::Null
    };
    if let Some(sample) = &chain.sampler {
        instrument["sampler"] = restore_sampler(&mut document, sample)?;
    }
    let midi_start = if family == Family::Instrument {
        list(node, "midiEffects").len()
    } else {
        at
    };
    let map = |address| {
        remap_ungroup(
            address,
            grouped,
            midi_start,
            effect_rows.len(),
            midi_rows.len(),
        )
    };
    let keys: Vec<_> = list(node, "nestedSidechains")
        .iter()
        .filter(|row| read_i32(row, "host", 0) == host)
        .cloned()
        .collect();
    let routes: Vec<_> = list(node, "nestedCcRoutes")
        .iter()
        .filter(|row| read_i32(row, "host", 0) == host)
        .cloned()
        .collect();
    for field in ["nestedSidechains", "nestedCcRoutes"] {
        paths::retain(node, field, |row| read_i32(row, "host", 0) != host)?;
    }
    let placements = routes
        .into_iter()
        .filter_map(|row| {
            let index = usize::try_from(read_i32(&row, "index", 0)).ok()?;
            let address = paths::cc_address(&row, true).and_then(map);
            Some((index, row, address))
        })
        .collect::<Vec<_>>();
    paths::remap(manifest, owner, map)?;
    for (index, row, target) in placements {
        if let Some(child) = midi_rows.get_mut(index) {
            child["ccDestParam"] = json!(read_i32(&row, "param", -1));
            child["ccDepth"] = json!(read_f32(&row, "depth", 1.0));
            paths::set_cc_address(child, false, target);
        }
    }
    for key in keys {
        let slot = read_i32(&key, "slot", 0);
        let row = if slot == -1 {
            Some(&mut instrument)
        } else {
            usize::try_from(slot)
                .ok()
                .and_then(|slot| effect_rows.get_mut(slot))
        };
        if let Some(row) = row {
            for (dst, src) in [
                ("sidechainSource", "source"),
                ("sidechainPart", "part"),
                ("sidechainTapPre", "tapPre"),
                ("sidechainGain", "gainDb"),
                ("sidechainMix", "mix"),
            ] {
                if let Some(value) = key.get(src) {
                    row[dst] = value.clone();
                }
            }
        }
    }
    let node = bus_mut(manifest, owner)?;
    let restored = effect_rows.len() + midi_rows.len() + usize::from(family == Family::Instrument);
    match family {
        Family::Effect => {
            list_mut(node, "devices")?.splice(at..=at, effect_rows);
        }
        Family::Midi => {
            list_mut(node, "midiEffects")?.splice(at..=at, midi_rows);
        }
        Family::Instrument => {
            list_mut(node, "midiEffects")?.extend(midi_rows);
            list_mut(node, "devices")?.splice(..0, effect_rows);
            node["instrument"] = instrument;
        }
    }

    Ok((
        document,
        Ungrouped {
            restored,
            audio_count: chain.effects.len(),
            midi_count: chain.midi.len(),
            macros_dropped: !rack.mappings.is_empty(),
            chain_mix_dropped: !mix_default,
        },
    ))
}

/// A plug-in shows its own name, or "Plugin" without one (PluginEffect.h:35).
pub fn group_effect_name(kind: i32, plugin: Option<&str>) -> &str {
    if kind < 0 {
        plugin.filter(|name| !name.is_empty()).unwrap_or("Plugin")
    } else {
        group_chain_name(Family::Effect, kind)
    }
}

pub fn group_chain_name(family: Family, kind: i32) -> &'static str {
    let names: &[&str] = match family {
        Family::Effect => &AUDIO_NAMES,
        Family::Midi => &[
            "Nota Arpeggiator",
            "Nota Chord",
            "Nota Scale",
            "Nota Length",
            "Nota Velocity",
            "Nota Random",
        ],
        Family::Instrument => &[],
    };
    names.get(kind as usize).copied().unwrap_or_default()
}

const AUDIO_NAMES: [&str; 31] = [
    "Nota EQ-8",
    "Nota Compressor",
    "Nota Reverb",
    "Nota Delay",
    "Nota Utility",
    "Nota Audio Effect Rack",
    "Nota Valve",
    "Nota Auto Filter",
    "Nota Vintage",
    "Nota Orbit",
    "Nota Auto Shift",
    "Nota Beat Repeat",
    "Nota Crush",
    "Nota Dynamic EQ-8",
    "Nota Ceiling",
    "Nota Strata",
    "Nota EQ-3",
    "Nota Forge",
    "Nota Level",
    "Nota Shutter",
    "Nota Chamber",
    "Nota Prism",
    "Nota Lens",
    "Nota Flanger",
    "Nota Phaser",
    "Nota Chorus",
    "Nota Vocoder",
    "Nota Color",
    "Custom",
    "Nota Fusion",
    "Nota Shifter",
];
