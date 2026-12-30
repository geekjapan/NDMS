// SPDX-License-Identifier: AGPL-3.0-only
// Saved CV addresses follow Nota EngineCvTopology.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{borrow::Cow, cell::RefCell, collections::BTreeMap, rc::Rc};

use ndms_project::ProjectDocument;
use ndms_racks::{
    Child, RackKind, RackState,
    grouping::{DRUM_BASE, MIDI_BASE},
};
use serde_json::{Value, json};

use super::{
    CvDevice, CvLinkIdentity, CvOwner, CvParameter, CvParameterInfo, CvSource, Port, channel,
    cv_edit::{ParameterDevice, named_knob},
    integer, number_in_range,
};
use crate::{
    DeviceId, DeviceKind, ProjectSession,
    device::Location,
    identity::{Identities, items},
};

/// Where a cable's saved row finds a device.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Address {
    pub(super) device: i32,
    /// Chain, then the child: a slot, -1 for the instrument or -1000 and below for MIDI.
    pub(super) child: Option<(usize, i32)>,
}

/// What a cable sees of a rack's own controls.
pub(super) struct Macros {
    /// Missing for a rack whose saved state cannot be read.
    pub(super) values: Option<[f32; 8]>,
    names: [Option<String>; 8],
}

impl Macros {
    /// MidiRack.cpp:42-48 shows a renamed macro in 23 bytes. An instrument rack keeps "Macro N"
    /// (RackInstrument.h:107).
    fn new(state: Option<&RackState>) -> Rc<Self> {
        let renamed = state.filter(|state| state.kind == RackKind::Midi);
        Rc::new(Self {
            values: state.map(|state| {
                std::array::from_fn(|index| state.macro_values.get(index).copied().unwrap_or(0.0))
            }),
            names: std::array::from_fn(|index| {
                let name = renamed?.macro_names.get(index)?;
                (!name.is_empty()).then(|| name[..name.floor_char_boundary(23)].to_owned())
            }),
        })
    }

    pub(super) fn info(&self, index: usize) -> Option<CvParameterInfo> {
        // Every rack names its macros alike until the user renames one.
        let name = match self.names.get(index)? {
            Some(name) => Cow::Owned(name.clone()),
            None => Cow::Borrowed(ndms_instruments::control_name(3, index)?),
        };
        Some(CvParameterInfo {
            name,
            minimum: 0.0,
            maximum: 1.0,
            default: 0.0,
        })
    }
}

struct RackChild {
    row: Value,
    macros: Option<Rc<Macros>>,
    /// Retained for a Custom audio effect in a rack so its saved script/state stays readable.
    custom: Option<Rc<Child>>,
}

/// A rack's macros and the devices in its chains, without their audio.
struct Rack {
    macros: Rc<Macros>,
    children: BTreeMap<Address, RackChild>,
}

/// Resolves CV ports against one document, reading each rack at most once.
pub struct CvEndpoints<'a> {
    pub(super) document: &'a ProjectDocument,
    pub(super) manifest: &'a Value,
    pub(super) ids: &'a Identities,
    racks: RefCell<BTreeMap<DeviceId, Option<Rc<Rack>>>>,
}

impl ProjectSession {
    pub fn cv_endpoints(&self) -> CvEndpoints<'_> {
        CvEndpoints::new(
            self.document(),
            self.document().manifest(),
            &self.current.ids,
        )
    }
}

impl<'a> CvEndpoints<'a> {
    pub(crate) fn new(
        document: &'a ProjectDocument,
        manifest: &'a Value,
        ids: &'a Identities,
    ) -> Self {
        Self {
            document,
            manifest,
            ids,
            racks: RefCell::default(),
        }
    }

    pub fn link(&self, owner: CvOwner, index: usize) -> Option<(CvLinkIdentity, CvParameterInfo)> {
        self.read_link(owner.track_index(self.ids).ok()?, index)
    }

    /// The parameter at the start of a saved cable.
    pub fn source_info(&self, link: CvLinkIdentity) -> Option<CvParameterInfo> {
        let CvParameter { device, parameter } = link.source()?;
        self.locate(device)?
            .parameter(parameter, Port::Source, false)
    }

    /// Parameters a new cable can drive.
    pub fn targets(&self, device: CvDevice) -> Vec<(usize, CvParameterInfo)> {
        self.ports(device, Port::Target)
    }

    /// Parameters a new cable can start from.
    pub fn sources(&self, device: CvDevice) -> Vec<(usize, CvParameterInfo)> {
        self.ports(device, Port::Source)
    }

    fn ports(&self, device: CvDevice, port: Port) -> Vec<(usize, CvParameterInfo)> {
        self.locate(device).map_or_else(Vec::new, |device| {
            let custom = device.custom(self.document, self.manifest);
            (0..device.parameter_count())
                .filter_map(|index| {
                    let info = device.parameter(index, port, true)?;
                    let info = named_knob(info, &device, custom.as_ref(), index)?;
                    Some((index, info))
                })
                .collect()
        })
    }

    pub(super) fn locate(&self, device: CvDevice) -> Option<ParameterDevice<'a>> {
        let (track, kind, slot) = match device {
            CvDevice::Track { id } => {
                let position = self.ids.device_position(id)?;
                (Some(position.track), position.kind, position.index)
            }
            CvDevice::Master { index, .. } => (None, DeviceKind::Audio, index),
            CvDevice::Rack {
                rack,
                outer,
                chain,
                stage,
                slot,
                kind_id,
            } => {
                let (track, host, address) = self.child_address(rack, outer, chain, stage, slot)?;
                self.live(track, host)?;
                let children = self.rack(rack)?;
                let child = children.children.get(&address)?;
                if child.row["kind"].as_i64() != Some(i64::from(kind_id)) {
                    return None;
                }
                return Some(ParameterDevice {
                    track,
                    kind: stage,
                    address,
                    row: Cow::Owned(child.row.clone()),
                    macros: child.macros.clone(),
                    rack_child: child.custom.clone(),
                });
            }
        };
        let strip = self.live(track, kind)?;
        let row = match kind {
            DeviceKind::Audio => strip["devices"].get(slot)?,
            DeviceKind::Instrument => strip.get("instrument")?,
            DeviceKind::Midi => strip["midiEffects"].get(slot)?,
        };
        if let CvDevice::Master { kind_id, .. } = device
            && row["builtinKind"].as_i64() != Some(i64::from(kind_id))
        {
            return None;
        }
        let macros = match (device, crate::device::code(row, kind).ok()) {
            (CvDevice::Track { id }, Some(code)) if has_macros(kind, code) => Some(
                self.rack(id)
                    .map_or_else(|| Macros::new(None), |rack| rack.macros.clone()),
            ),
            _ => None,
        };
        Some(ParameterDevice {
            track,
            kind,
            address: Address {
                device: if kind == DeviceKind::Instrument {
                    -1
                } else {
                    i32::try_from(slot).ok()?
                },
                child: None,
            },
            row: Cow::Borrowed(row),
            macros,
            rack_child: None,
        })
    }

    /// The channel, unless its devices are frozen or do not play notes.
    fn live(&self, track: Option<usize>, kind: DeviceKind) -> Option<&'a Value> {
        let strip = channel(self.manifest, track)?;
        (kind == DeviceKind::Audio
            || strip["type"].as_i64() == Some(1) && strip["frozenState"].is_null())
        .then_some(strip)
    }

    fn child_address(
        &self,
        rack: DeviceId,
        outer: Option<usize>,
        chain: usize,
        stage: DeviceKind,
        slot: usize,
    ) -> Option<(Option<usize>, DeviceKind, Address)> {
        let position = Location::resolve(self.ids, rack).ok()?;
        let track = position.track().ok().map(|position| position.track);
        let index = i32::try_from(position.index()).ok()?;
        let slot = i32::try_from(slot).ok()?;
        let device = match (position.kind(), stage, outer) {
            (DeviceKind::Audio, DeviceKind::Audio, None) => index,
            (DeviceKind::Midi, DeviceKind::Midi, None) => MIDI_BASE.checked_sub(index)?,
            (DeviceKind::Instrument, _, None) => -1,
            // A Drum Rack holds no MIDI effects (EngineRackChains.cpp:73-83).
            (DeviceKind::Instrument, DeviceKind::Instrument | DeviceKind::Audio, Some(pad)) => {
                DRUM_BASE.checked_sub(i32::try_from(pad).ok()?)?
            }
            _ => return None,
        };
        let child = match stage {
            DeviceKind::Audio => slot,
            DeviceKind::Instrument if slot == 0 => -1,
            DeviceKind::Instrument => return None,
            DeviceKind::Midi => MIDI_BASE.checked_sub(slot)?,
        };
        let address = Address {
            device,
            child: Some((chain, child)),
        };
        Some((track, position.kind(), address))
    }

    fn rack(&self, rack: DeviceId) -> Option<Rc<Rack>> {
        self.racks
            .borrow_mut()
            .entry(rack)
            .or_insert_with(|| {
                let position = Location::resolve(self.ids, rack).ok()?;
                let state = self.rack_state(rack)?;
                let host = match position.kind() {
                    DeviceKind::Audio => i32::try_from(position.index()).ok()?,
                    DeviceKind::Midi => {
                        MIDI_BASE.checked_sub(i32::try_from(position.index()).ok()?)?
                    }
                    DeviceKind::Instrument => -1,
                };
                let mut children = BTreeMap::new();
                read_children(&state, host, &mut children);
                Some(Rc::new(Rack {
                    macros: Macros::new(Some(&state)),
                    children,
                }))
            })
            .clone()
    }

    pub(super) fn rack_state(&self, rack: DeviceId) -> Option<RackState> {
        crate::rack_edit::read_at(
            self.document,
            Location::resolve(self.ids, rack).ok()?.node(self.manifest),
            Location::resolve(self.ids, rack).ok()?,
        )
        .ok()
    }

    pub(super) fn read_link(
        &self,
        owner: Option<usize>,
        index: usize,
    ) -> Option<(CvLinkIdentity, CvParameterInfo)> {
        let node = channel(self.manifest, owner)?;
        let row = items(&node["cvLinks"]).get(index)?;
        if !row.is_object() || !number_in_range(row, "depth", -1.0, 1.0) {
            return None;
        }
        let mode = integer(row, "mode", 0)?;
        let source = match integer(row, "sourceKind", 0)? {
            0 => {
                let id = integer(row, "source", 0)?;
                let modulator = items(&node["modulators"])
                    .iter()
                    .find(|modulator| modulator["id"].as_i64() == Some(id))?;
                if id < 0
                    || !(0..=6).contains(&integer(modulator, "kind", 0)?)
                    || ["sourceChain", "sourceSlot"]
                        .into_iter()
                        .any(|key| integer(row, key, -1) != Some(-1))
                {
                    return None;
                }
                CvSource::Modulator { id }
            }
            1 => CvSource::Parameter(self.parameter(owner, row, Port::Source)?.0),
            _ => return None,
        };
        let destination = match integer(row, "targetTrack", -1)? {
            -1 => owner,
            -2 => None,
            index => Some(usize::try_from(index).ok()?),
        };
        if !(0..=2).contains(&mode) {
            return None;
        }
        let (target, info) = self.parameter(destination, row, Port::Target)?;
        if source == CvSource::Parameter(target) {
            return None;
        }
        Some((
            CvLinkIdentity {
                source,
                target,
                mode: mode as u8,
            },
            info,
        ))
    }

    fn parameter(
        &self,
        track: Option<usize>,
        row: &Value,
        port: Port,
    ) -> Option<(CvParameter, CvParameterInfo)> {
        let (kind, keys) = match port {
            Port::Source => (
                0,
                ["sourceDevice", "sourceChain", "sourceSlot", "sourceParam"],
            ),
            Port::Target => (
                integer(row, "targetKind", 0)?,
                ["device", "targetChain", "targetSlot", "param"],
            ),
        };
        let [device, chain, slot, parameter] = keys.map(|key| integer(row, key, -1));
        let (device, chain, slot) = (device?, chain?, slot?);
        let parameter = usize::try_from(parameter?).ok()?;
        let stage = match kind {
            0 => DeviceKind::Audio,
            1 => DeviceKind::Instrument,
            2 => DeviceKind::Midi,
            _ => return None,
        };
        let device = if chain == -1 && slot == -1 {
            self.top_level(track, stage, device)?
        } else {
            self.child(track, stage, device, chain, slot)?
        };
        let located = self.locate(device)?;
        let info = located.parameter(parameter, port, false)?;
        let custom = located.custom(self.document, self.manifest);
        let info = named_knob(info.clone(), &located, custom.as_ref(), parameter).unwrap_or(info);
        Some((CvParameter { device, parameter }, info))
    }

    fn top_level(&self, track: Option<usize>, kind: DeviceKind, slot: i64) -> Option<CvDevice> {
        let index = match kind {
            DeviceKind::Instrument => (slot == -1).then_some(0)?,
            _ => usize::try_from(slot).ok()?,
        };
        if track.is_some() {
            return Some(CvDevice::Track {
                id: self.device_id(track, kind, index)?,
            });
        }
        if kind != DeviceKind::Audio {
            return None;
        }
        let kind_id = channel(self.manifest, None)?["devices"].get(index)?["builtinKind"]
            .as_i64()
            .and_then(|kind| i32::try_from(kind).ok())?;
        Some(CvDevice::Master { index, kind_id })
    }

    fn child(
        &self,
        track: Option<usize>,
        stage: DeviceKind,
        device: i64,
        chain: i64,
        slot: i64,
    ) -> Option<CvDevice> {
        let (drum, midi) = (i64::from(DRUM_BASE), i64::from(MIDI_BASE));
        let (host, index, outer) = if device >= 0 {
            (DeviceKind::Audio, device, None)
        } else if device == -1 {
            (DeviceKind::Instrument, 0, None)
        } else if device <= drum {
            let pad = usize::try_from(drum - device).ok()?;
            (DeviceKind::Instrument, 0, Some(pad))
        } else if device <= midi {
            (DeviceKind::Midi, midi - device, None)
        } else {
            return None;
        };
        let rack = self.device_id(track, host, usize::try_from(index).ok()?)?;
        let chain = usize::try_from(chain).ok()?;
        let slot = match stage {
            DeviceKind::Audio => slot,
            DeviceKind::Instrument => (slot == -1).then_some(0)?,
            DeviceKind::Midi => midi - slot,
        };
        let slot = usize::try_from(slot).ok()?;
        let (_, _, address) = self.child_address(rack, outer, chain, stage, slot)?;
        let kind_id =
            i32::try_from(self.rack(rack)?.children.get(&address)?.row["kind"].as_i64()?).ok()?;
        Some(CvDevice::Rack {
            rack,
            outer,
            chain,
            stage,
            slot,
            kind_id,
        })
    }

    fn device_id(&self, track: Option<usize>, kind: DeviceKind, index: usize) -> Option<DeviceId> {
        match track {
            Some(track) => self.ids.0.get(track)?.devices(kind).get(index).copied(),
            None if kind == DeviceKind::Audio => self.ids.master_audio_device_id(index),
            None => None,
        }
    }
}

fn has_macros(kind: DeviceKind, code: i32) -> bool {
    matches!(
        (kind, code),
        (DeviceKind::Midi, 6) | (DeviceKind::Instrument, 3 | 4)
    )
}

fn read_children(state: &RackState, device: i32, children: &mut BTreeMap<Address, RackChild>) {
    for (index, chain) in state.chains.iter().enumerate() {
        let mut add = |slot: i32, child: &Child, macros| {
            let address = Address {
                device,
                child: Some((index, slot)),
            };
            // Hosted devices have no built-in number, so no built-in port matches them.
            let kind = if child.plugin_id.is_empty() {
                child.kind
            } else {
                -1
            };
            let mut row = json!({
                "kind": kind, "builtinKind": kind,
                "params": child.params, "bypassed": child.bypassed,
            });
            if !child.plugin_id.is_empty() {
                row["pluginId"] = json!(child.plugin_id);
            }
            let custom = (slot >= 0 && child.kind == 28 && child.plugin_id.is_empty())
                .then(|| Rc::new(child.clone()));
            children.insert(
                address,
                RackChild {
                    row,
                    macros,
                    custom,
                },
            );
        };
        for (slot, child) in chain.midi.iter().enumerate() {
            add(MIDI_BASE - slot as i32, child, None);
        }
        for (slot, child) in chain.effects.iter().enumerate() {
            add(slot as i32, child, None);
        }
        if matches!(state.kind, RackKind::Instrument | RackKind::Drum) {
            let drum = chain.instrument.payload.rack();
            add(
                -1,
                &chain.instrument,
                drum.map(|drum| Macros::new(Some(drum))),
            );
            if let Some(drum) = drum {
                read_children(drum, DRUM_BASE - index as i32, children);
            }
        }
    }
}
