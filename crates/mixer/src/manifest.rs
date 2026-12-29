// SPDX-License-Identifier: AGPL-3.0-only
// Nota manifest field semantics adapted from ProjectModel and ProjectService.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{
    EffectId, MixTarget, MixerError, NodeId, SourceLatency, SourceTiming,
    automation::{Automation, Control, ParameterLane, ParameterTarget},
    pan::PanLaw,
};

pub(crate) const SENDS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Audio,
    Instrument,
    Return,
    Group,
    Master,
}

#[derive(Debug)]
pub(crate) struct Strip {
    pub id: NodeId,
    pub kind: Kind,
    pub parent: Option<usize>,
    pub main: Option<usize>,
    pub source_latency: SourceTiming,
    pub latency: usize,
    pub return_bus: Option<usize>,
    pub mute: bool,
    pub solo: bool,
    pub cue: bool,
    pub volume: Control,
    pub pan: Control,
    pub sends: [f32; SENDS],
    pub send_pre: [bool; SENDS],
    pub effects: Vec<Insert>,
    pub instrument_key: Option<KeySpec>,
    pub instrument_rack_keys: Vec<(crate::RackKeyPath, KeySpec)>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct KeySpec {
    // A missing part is a connected silent key with no source dependency.
    pub source: Option<usize>,
    pub part: Option<usize>,
    pub pre: bool,
    pub gain_db: f32,
    pub mix: f32,
}

#[derive(Debug)]
pub(crate) struct Insert {
    pub id: EffectId,
    pub latency: usize,
    pub key: Option<KeySpec>,
    pub rack_keys: Vec<((usize, usize), KeySpec)>,
    pub lanes: Vec<ParameterLane>,
}

pub(crate) struct Manifest {
    pub strips: Vec<Strip>,
    /// Ordinary routing compensates each live strip to this latency before its fader.
    pub flat_latency: Option<usize>,
    pub law: PanLaw,
    pub cue_gain: f32,
}

impl Manifest {
    pub fn read(
        doc: &Value,
        inserts: bool,
        mut source_latency: impl FnMut(usize) -> SourceTiming,
        mut effect_latency: impl FnMut(EffectId) -> usize,
    ) -> Result<Self, MixerError> {
        let tracks = list(doc, "tracks")?;
        let track_count = tracks.len();
        let mut strips = Vec::with_capacity(track_count + 1);
        let mut main_routing = false;
        let mut max_latency = 0;
        let mut min_print = usize::MAX;
        for (index, node) in tracks.iter().enumerate() {
            let mut strip = Strip::read(NodeId::Track(index), node, track_count, inserts)?;
            main_routing |= !node["mainOutput"].is_null()
                || matches!(strip.kind, Kind::Group | Kind::Return)
                    && strip.sends.iter().any(|&gain| gain != 0.0);
            if matches!(strip.kind, Kind::Audio | Kind::Instrument) {
                strip.source_latency = source_latency(index);
            }
            strip.prepare_latency(&mut effect_latency)?;
            max_latency = max_latency.max(strip.latency);
            if let SourceLatency::Frozen(Some(frames)) = strip.source_latency.source {
                min_print = min_print.min(frames);
                main_routing |= frames > u16::MAX as usize;
            }
            strips.push(strip);
        }
        main_routing |= min_print < max_latency;
        let mut master = Strip::read(NodeId::Master, &doc["master"], track_count, inserts)?;
        master.prepare_latency(&mut effect_latency)?;
        master.volume.base = number(&doc["transport"], "masterVolume", 1.0)?;
        master.volume.curve = read_curve(doc, "masterVolumeAutomation")?;
        strips.push(master);
        let law = match doc["mixer"]["panLaw"].as_str() {
            Some("balance") => PanLaw::Balance,
            Some("stereo") => PanLaw::Stereo,
            None if doc["mixer"]["panLaw"].is_null() => PanLaw::Balance,
            _ => return invalid("panLaw"),
        };
        Ok(Self {
            strips,
            flat_latency: (!main_routing).then_some(max_latency),
            law,
            cue_gain: number(&doc["mixer"], "cueVolume", 1.0)?.clamp(0.0, 2.0),
        })
    }
}

impl Strip {
    fn prepare_latency(
        &mut self,
        effect_latency: &mut impl FnMut(EffectId) -> usize,
    ) -> Result<(), MixerError> {
        self.latency = self.source_latency.frames();
        for insert in &mut self.effects {
            insert.latency = effect_latency(insert.id);
            self.latency = self
                .latency
                .checked_add(insert.latency)
                .ok_or(MixerError::LatencyOverflow)?;
        }
        Ok(())
    }

    fn read(
        id: NodeId,
        node: &Value,
        track_count: usize,
        inserts: bool,
    ) -> Result<Self, MixerError> {
        let master = id == NodeId::Master;
        if !node.is_object() && (!master || !node.is_null()) {
            return invalid(format!("{id:?}"));
        }
        let kind = if master {
            Kind::Master
        } else {
            match setting(node, "type", 0)? {
                0 => Kind::Audio,
                1 => Kind::Instrument,
                2 => Kind::Return,
                3 => Kind::Group,
                other => return unsupported(format!("{id:?} track type {other}")),
            }
        };
        let parent = track_index(setting(node, "groupId", -1)?, track_count, "groupId")?;
        if parent.is_some() && matches!(kind, Kind::Return | Kind::Master) {
            return invalid(format!("{id:?} cannot belong to a group"));
        }
        let main = match setting::<Option<i64>>(node, "mainOutput", None)? {
            None => parent.or(Some(track_count)),
            Some(-1) => None,
            Some(-2) => Some(track_count),
            Some(index) => Some(index_field(index, track_count, "mainOutput")?),
        };
        let return_bus = match kind {
            Kind::Return => Some(index_field(
                setting(node, "returnIndex", -1)?,
                SENDS,
                "returnIndex",
            )?),
            _ => None,
        };
        let send_gains: Vec<f32> = setting(node, "sends", Vec::new())?;
        let pre: Vec<bool> = setting(node, "sendPre", Vec::new())?;
        if send_gains.len() > SENDS
            || pre.len() > SENDS
            || send_gains.iter().any(|gain| !gain.is_finite())
        {
            return invalid("sends/sendPre");
        }
        let mut strip = Self {
            id,
            kind,
            parent,
            main,
            source_latency: SourceLatency::Live(0).into(),
            latency: 0,
            return_bus,
            mute: setting(node, "mute", false)?,
            solo: setting(node, "solo", false)?,
            cue: setting(node, "cue", false)?,
            volume: Control::new(number(node, "volume", 1.0)?),
            pan: Control::new(number(node, "pan", 0.0)?),
            sends: std::array::from_fn(|i| send_gains.get(i).copied().unwrap_or(0.0)),
            send_pre: std::array::from_fn(|i| pre.get(i).copied().unwrap_or(false)),
            effects: Vec::new(),
            instrument_key: None,
            instrument_rack_keys: Vec::new(),
        };
        if !list(node, "cvLinks")?.is_empty() {
            return unsupported(format!("{id:?} CV links"));
        }
        let instrument = &node["instrument"];
        if kind == Kind::Instrument
            && instrument["kind"].as_i64() == Some(11)
            && !setting(instrument, "bypassed", false)?
            && let Some(source) = track_index(
                setting(instrument, "sidechainSource", -1)?,
                track_count,
                "sidechainSource",
            )?
        {
            let part = setting::<i64>(instrument, "sidechainPart", -1)?;
            if part < -2 {
                return invalid("sidechainPart");
            }
            strip.instrument_key = Some(KeySpec {
                source: (part != -2).then_some(source),
                part: usize::try_from(part).ok(),
                pre: false,
                gain_db: 0.0,
                mix: 1.0,
            });
        }

        let devices = list(node, "devices")?;
        for (index, device) in devices.iter().enumerate() {
            if !device.is_object() {
                return invalid(format!("{id:?} device {index}"));
            }
            if !setting(device, "bypassed", false)? {
                strip.effects.push(Insert {
                    id: EffectId {
                        node: id,
                        slot: Some(index),
                    },
                    latency: 0,
                    key: read_key(device, track_count)?,
                    rack_keys: Vec::new(),
                    lanes: Vec::new(),
                });
            }
        }
        for route in list(node, "nestedSidechains")? {
            let Some(source) = track_index(
                setting(route, "source", -1)?,
                track_count,
                "nested sidechain source",
            )?
            else {
                continue;
            };
            let host = setting(route, "host", -1)?;
            if !inserts {
                return unsupported(format!("{id:?} nested sidechain"));
            }
            let part: i64 = setting(route, "part", -1)?;
            let Some((chain, slot)) = rack_path(route)? else {
                return invalid("nested sidechain path");
            };
            let mix = number(route, "mix", 1.0)?;
            if !(0.0..=1.0).contains(&mix) {
                return invalid("nested sidechain mix");
            }
            let key = KeySpec {
                source: (part != -2).then_some(source),
                part: usize::try_from(part).ok(),
                pre: setting(route, "tapPre", false)?,
                gain_db: number(route, "gainDb", 0.0)?,
                mix,
            };
            if host == -1 || host <= -100_000 {
                if kind != Kind::Instrument || !matches!(instrument["kind"].as_i64(), Some(3 | 4)) {
                    return invalid("instrument rack sidechain host");
                }
                if setting(instrument, "bypassed", false)? {
                    continue;
                }
                if part < -2 {
                    return invalid("instrument rack sidechain part");
                }
                let drum = if host == -1 {
                    None
                } else {
                    Some(usize::try_from(-100_000_i64 - host).map_err(|_| {
                        MixerError::InvalidSetting("instrument rack sidechain host".into())
                    })?)
                };
                let path = (drum, chain, slot);
                if strip
                    .instrument_rack_keys
                    .iter()
                    .any(|(other, _)| *other == path)
                {
                    return invalid("duplicate nested sidechain path");
                }
                strip.instrument_rack_keys.push((path, key));
                continue;
            }
            if host < 0 || part < -2 {
                return unsupported(format!("{id:?} nested sidechain"));
            }
            let host = index_field(host, devices.len(), "nested sidechain host")?;
            if devices[host]["builtinKind"].as_i64() != Some(5) {
                return unsupported(format!("{id:?} nested sidechain"));
            }
            let Some(insert) = strip
                .effects
                .iter_mut()
                .find(|insert| insert.id.slot == Some(host))
            else {
                continue;
            };
            let path = (chain, slot);
            if insert.rack_keys.iter().any(|(other, _)| *other == path) {
                return invalid("duplicate nested sidechain path");
            }
            insert.rack_keys.push((path, key));
        }
        strip.read_automation(node, devices)?;
        if !inserts {
            if strip.effects.iter().any(|effect| !effect.lanes.is_empty()) {
                return unsupported(format!(
                    "{id:?} insert automation needs an insert processor"
                ));
            }
            let key = strip.effects.first().and_then(|effect| effect.key);
            if strip
                .effects
                .iter()
                .skip(1)
                .any(|effect| effect.key.is_some())
                || key.is_some_and(|key| key.gain_db != 0.0 || key.mix != 1.0)
            {
                return unsupported(format!("{id:?} sidechain needs an insert processor"));
            }
            strip.effects = vec![Insert {
                id: EffectId {
                    node: id,
                    slot: None,
                },
                latency: 0,
                key,
                rack_keys: Vec::new(),
                lanes: Vec::new(),
            }];
        }
        Ok(strip)
    }

    fn read_automation(&mut self, node: &Value, devices: &[Value]) -> Result<(), MixerError> {
        for lane in list(node, "automation")? {
            if !lane.is_object() {
                return invalid("automation lane");
            }
            let curve = read_curve(lane, "points")?;
            if !curve.is_active() {
                continue;
            }
            let target = setting(lane, "target", 0)?;
            if target == 4 && self.kind == Kind::Instrument {
                continue;
            }
            let child = rack_path(lane)?;
            if child.is_some() && target != 2 {
                return unsupported(format!("{:?} nested automation", self.id));
            }
            match target {
                0 if self.kind != Kind::Master => self.volume.curve = curve,
                1 => self.pan.curve = curve,
                5 => {}
                6 if self.kind == Kind::Master => {}
                7 if self.kind == Kind::Instrument => {}
                target @ (2 | 3) => {
                    let slot = setting(lane, "deviceIndex", -1)?;
                    if target == 3
                        && slot == -1
                        && lane["paramIndex"].as_i64() == Some(-1)
                        && (lane["pluginParamId"].is_null()
                            || lane["pluginParamId"].as_str() == Some(""))
                    {
                        // The legacy indexed API retains an unbound lane for authoring.
                        continue;
                    }
                    if target == 3
                        && slot == -1
                        && self.kind == Kind::Instrument
                        && node["instrument"]["kind"]
                            .as_i64()
                            .is_some_and(|kind| kind >= 0)
                    {
                        // Hosted parameter data remains authored when its instrument is replaced.
                        continue;
                    }
                    if slot < 0 {
                        return unsupported(format!("{:?} instrument automation", self.id));
                    }
                    let slot = index_field(slot, devices.len(), "automation deviceIndex")?;
                    if child.is_some() && devices[slot]["builtinKind"].as_i64() != Some(5) {
                        return unsupported(format!("{:?} nested automation", self.id));
                    }
                    if let Some(effect) = self
                        .effects
                        .iter_mut()
                        .find(|effect| effect.id.slot == Some(slot))
                    {
                        let parameter = if target == 2 {
                            let index = setting(lane, "paramIndex", -1)?;
                            ParameterTarget::Builtin(usize::try_from(index).map_err(|_| {
                                MixerError::InvalidSetting("automation paramIndex".into())
                            })?)
                        } else {
                            let id = lane["pluginParamId"]
                                .as_str()
                                .filter(|id| !id.is_empty())
                                .ok_or_else(|| {
                                    MixerError::InvalidSetting("automation pluginParamId".into())
                                })?;
                            ParameterTarget::Plugin(id.into())
                        };
                        effect.lanes.push(ParameterLane {
                            child,
                            target: parameter,
                            curve,
                        });
                    }
                }
                target => return unsupported(format!("{:?} automation target {target}", self.id)),
            }
        }
        Ok(())
    }
}

fn read_key(device: &Value, tracks: usize) -> Result<Option<KeySpec>, MixerError> {
    let Some(source) = track_index(
        setting(device, "sidechainSource", -1)?,
        tracks,
        "sidechainSource",
    )?
    else {
        return Ok(None);
    };
    let part = setting::<i64>(device, "sidechainPart", -1)?;
    if part < -2 {
        return invalid("sidechainPart");
    }
    let mix = number(device, "sidechainMix", 1.0)?;
    if !(0.0..=1.0).contains(&mix) {
        return invalid("sidechainMix");
    }
    Ok(Some(KeySpec {
        source: (part != -2).then_some(source),
        part: usize::try_from(part).ok(),
        pre: setting(device, "sidechainTapPre", false)?,
        gain_db: number(device, "sidechainGain", 0.0)?,
        mix,
    }))
}

/// Reads the optional chain and device indices of an authored rack address.
pub fn rack_path(row: &Value) -> Result<Option<(usize, usize)>, MixerError> {
    match (
        setting::<i64>(row, "chain", -1)?,
        setting::<i64>(row, "slot", -1)?,
    ) {
        (-1, -1) => Ok(None),
        (chain, slot) if chain >= 0 && slot >= 0 => Ok(Some((
            usize::try_from(chain).map_err(|_| MixerError::InvalidSetting("rack chain".into()))?,
            usize::try_from(slot).map_err(|_| MixerError::InvalidSetting("rack slot".into()))?,
        ))),
        _ => invalid("rack child path"),
    }
}

pub(crate) fn track_automation(doc: &Value, target: MixTarget) -> Result<Automation, MixerError> {
    let (id, target) = match target {
        MixTarget::Volume(id) => (id, 0),
        MixTarget::Pan(id) => (id, 1),
    };
    let track = match id {
        NodeId::Master if target == 0 => return read_curve(doc, "masterVolumeAutomation"),
        NodeId::Master => &doc["master"],
        NodeId::Track(index) => list(doc, "tracks")?
            .get(index)
            .ok_or_else(|| MixerError::InvalidSetting("track automation target".into()))?,
    };
    let mut curve = Automation::default();
    for lane in list(track, "automation")? {
        if setting::<i64>(lane, "target", 0)? == target {
            let candidate = read_curve(lane, "points")?;
            if candidate.is_active() {
                curve = candidate;
            }
        }
    }
    Ok(curve)
}

fn read_curve(node: &Value, key: &str) -> Result<Automation, MixerError> {
    Automation::new(setting(node, key, Vec::new())?)
        .map_err(|error| MixerError::InvalidSetting(format!("{key}: {error}")))
}

fn list<'a>(node: &'a Value, key: &str) -> Result<&'a [Value], MixerError> {
    match &node[key] {
        Value::Null => Ok(&[]),
        Value::Array(values) => Ok(values),
        _ => invalid(key),
    }
}

fn setting<T: DeserializeOwned>(node: &Value, key: &str, default: T) -> Result<T, MixerError> {
    if node[key].is_null() {
        return Ok(default);
    }
    serde_json::from_value(node[key].clone())
        .map_err(|err| MixerError::InvalidSetting(format!("{key}: {err}")))
}

fn number(node: &Value, key: &str, default: f32) -> Result<f32, MixerError> {
    let value = setting(node, key, default)?;
    if value.is_finite() {
        Ok(value)
    } else {
        invalid(key)
    }
}

fn index_field(index: i64, len: usize, field: &str) -> Result<usize, MixerError> {
    usize::try_from(index)
        .ok()
        .filter(|&i| i < len)
        .ok_or_else(|| MixerError::InvalidSetting(format!("{field} index {index}")))
}

fn track_index(index: i64, len: usize, field: &str) -> Result<Option<usize>, MixerError> {
    if index == -1 {
        Ok(None)
    } else {
        index_field(index, len, field).map(Some)
    }
}

fn invalid<T>(field: impl Into<String>) -> Result<T, MixerError> {
    Err(MixerError::InvalidSetting(field.into()))
}

fn unsupported<T>(feature: impl Into<String>) -> Result<T, MixerError> {
    Err(MixerError::Unsupported(feature.into()))
}
