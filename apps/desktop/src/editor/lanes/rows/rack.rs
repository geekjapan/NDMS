// SPDX-License-Identifier: AGPL-3.0-only
// NestedParam and NestedLaneLabel, Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use ndms_racks::{
    RackKind, RackState,
    grouping::{Family, MIDI_BASE, paths::automation_address},
};
use ndms_session::{DeviceId, RackReadBudget};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct Location {
    device: DeviceId,
    outer: usize,
    chain: usize,
    slot: i32,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Key {
    pub index: usize,
    location: Location,
    stage: DeviceKind,
    kind: i32,
    parameter: usize,
}

pub(super) struct Lane {
    pub key: Key,
    pub name: String,
    pub title: String,
    pub range: [f64; 2],
    pub points: Vec<Point>,
}

impl Owner<'_> {
    /// The lane device index of a rack whose chains hold audio effects.
    pub(super) fn audio_rack_host(&self, rack: DeviceId) -> Option<i64> {
        let track = self.id().unwrap_or(TrackId::MASTER);
        let id = |stage, slot| self.session.device_id(track, stage, slot);
        if self.id().is_some() && id(DeviceKind::Instrument, 0) == Some(rack) {
            return Some(-1);
        }
        (0..array(&self.node["devices"]).len())
            .find(|&slot| id(DeviceKind::Audio, slot) == Some(rack))
            .map(|slot| slot as i64)
    }

    /// Built-in effects of the rack's own chains, as FromMidiTarget reaches them.
    pub(super) fn rack_effect_controls(
        &self,
        stage: DeviceKind,
        slot: usize,
        choices: &mut Vec<(LaneKey, Control)>,
    ) {
        let (node, host) = match stage {
            DeviceKind::Instrument => (&self.node["instrument"], -1),
            DeviceKind::Audio => (&self.node["devices"][slot], slot as i64),
            DeviceKind::Midi => return,
        };
        let track = self.id().unwrap_or(TrackId::MASTER);
        let (Some((kind, state)), Some(rack)) = (
            custom_devices::rack_input(stage, node),
            self.session.device_id(track, stage, slot),
        ) else {
            return;
        };
        let Ok(state) = ndms_racks::read_state(self.session.document(), kind, Some(state)) else {
            return;
        };
        for (chain, branch) in state.chains.iter().enumerate() {
            for (slot, child) in branch.effects.iter().enumerate() {
                let Some(info) = u32::try_from(child.kind)
                    .ok()
                    .filter(|_| child.kind != 28)
                    .and_then(ndms_effects::builtin_parameters)
                else {
                    continue;
                };
                let slug = crate::devices_editor::registered_slug(DeviceKind::Audio, child.kind);
                let title = slug.map_or_else(String::new, crate::devices_editor::device_name);
                for (param, name, current, levels) in
                    crate::devices_editor::rack_effect_parameters(child)
                {
                    let range = [info[param].minimum, info[param].maximum].map(f64::from);
                    choices.push((
                        custom_devices::rack_effect_key(host, chain, slot, param).into(),
                        Control {
                            place: format!("Chain {} · {title} {} · ", chain + 1, slot + 1),
                            name,
                            lane: AutomationLane {
                                target: AutomationTarget::RackAudio {
                                    rack,
                                    chain,
                                    slot,
                                    param,
                                },
                                device_lane: None,
                                range,
                                current: current.clamp(range[0], range[1]),
                                levels,
                            },
                        },
                    ));
                }
            }
        }
    }

    /// A rack's own parameters are its macros, under their numbers (RackCore.h:396).
    pub(super) fn macros(
        &self,
        stage: DeviceKind,
        slot: usize,
        node: &Value,
    ) -> Vec<(LaneKey, Control)> {
        let rack = match stage {
            DeviceKind::Instrument => matches!(node["kind"].as_i64(), Some(3 | 4)),
            DeviceKind::Audio => node["builtinKind"] == 5,
            DeviceKind::Midi => node["kind"] == 6,
        };
        let owner = self.id().unwrap_or(TrackId::MASTER);
        let Some((device, state)) = rack
            .then(|| self.session.device_id(owner, stage, slot))
            .flatten()
            .and_then(|device| Some((device, self.session.rack_state(device).ok()?)))
        else {
            return Vec::new();
        };
        let key = |param| match stage {
            DeviceKind::Instrument => Address(2, -1, param),
            DeviceKind::Audio => Address(2, slot as i64, param),
            DeviceKind::Midi => Address(4, slot as i64, param),
        };
        state
            .macro_values
            .iter()
            .enumerate()
            .map(|(param, &value)| {
                let target = match self.id() {
                    Some(_) => AutomationTarget::Device { device, param },
                    None => AutomationTarget::MasterDevice { index: slot, param },
                };
                let control = Control {
                    place: String::new(),
                    name: format!("Macro {}", param + 1),
                    lane: AutomationLane {
                        target,
                        device_lane: None,
                        range: [0., 1.],
                        current: f64::from(value).clamp(0., 1.),
                        levels: 0,
                    },
                };
                (key(param as i64), control)
            })
            .collect()
    }
}

impl Row {
    pub(super) fn rack_lanes(&self, owner: &Owner<'_>) -> &HashMap<usize, Lane> {
        self.racks.get_or_init(|| {
            let mut budget = RackReadBudget::default();
            let mut racks = HashMap::new();
            let mut seen = std::collections::HashSet::new();
            array(&owner.node["automation"])
                .iter()
                .enumerate()
                .filter_map(|(index, lane)| {
                    let path = automation_address(lane)?;
                    for field in ["deviceIndex", "chain", "slot"] {
                        if !lane[field].is_null() {
                            i32::try_from(lane[field].as_i64()?).ok()?;
                        }
                    }
                    let chain = usize::try_from(path.chain?).ok()?;
                    if lane["suppressRead"] == true || array(&lane["points"]).is_empty() {
                        return None;
                    }
                    let (stage, slot) = match path.family {
                        Family::Instrument => (DeviceKind::Instrument, 0),
                        Family::Effect => (DeviceKind::Audio, path.index),
                        Family::Midi => (DeviceKind::Midi, path.index),
                    };
                    let device = owner.session.device_id(
                        owner.id().unwrap_or(TrackId::MASTER),
                        stage,
                        slot,
                    )?;
                    let mut rack = racks
                        .entry(device)
                        .or_insert_with(|| {
                            if owner.id().is_some() {
                                return owner
                                    .session
                                    .rack_state_with_budget(device, &mut budget)
                                    .ok();
                            }
                            // Master insert identities live outside the track rack editor.
                            let insert = &owner.node["devices"][slot];
                            if insert["builtinKind"] != 5 {
                                return None;
                            }
                            budget
                                .read(
                                    owner.session.document(),
                                    RackKind::Audio,
                                    Some(insert["state"].as_str()?),
                                )
                                .ok()
                        })
                        .as_ref()?;
                    if path.family == Family::Instrument && path.index > 0 {
                        rack = rack.chains.get(path.index - 1)?.instrument.payload.rack()?;
                    }
                    let leaf = if lane["slot"].is_null() && lane["target"] == 3 {
                        -1
                    } else {
                        path.slot
                    };
                    let location = Location {
                        device,
                        outer: if path.family == Family::Instrument {
                            path.index
                        } else {
                            0
                        },
                        chain,
                        slot: leaf,
                    };
                    let entry = resolve(rack, location, lane, index)?;
                    // Only the first readable lane for this child appears in quick access.
                    seen.insert((location, entry.key.parameter))
                        .then_some((index, entry))
                })
                .collect()
        })
    }

    /// Show a saved rack lane. A child that takes nested edits opens for editing, as
    /// CommitAutoImpl writes nested points back; the others stay read-only.
    pub(super) fn show_rack(&mut self, owner: &Owner<'_>, rack: Key) -> Option<LaneKey> {
        let key = array(&owner.node["automation"])
            .get(rack.index)
            .and_then(|lane| owner.lane_key(lane))
            .filter(|&key| owner.points(key).is_some());
        let control = key.and_then(|key| self.resolve(owner, key));
        self.destination = Some(control.as_ref().map_or(Destination::Rack(rack), |control| {
            Destination::Parameter(control.lane.target)
        }));
        key.filter(|_| control.is_some())
    }

    pub(super) fn rack(&self, owner: &Owner<'_>) -> Option<&Lane> {
        let Destination::Rack(key) = self.destination.as_ref()? else {
            return None;
        };
        self.rack_lanes(owner)
            .get(&key.index)
            .filter(|lane| lane.key == *key)
    }
}

fn resolve(rack: &RackState, location: Location, lane: &Value, index: usize) -> Option<Lane> {
    let branch = rack.chains.get(location.chain)?;
    let slot = location.slot;
    let target = lane["target"].as_i64()?;
    let number = || usize::try_from(lane["paramIndex"].as_u64()?).ok();
    let (stage, child, parameter, name, low, high) = match (target, slot) {
        (2, 0..) => {
            let child = branch.effects.get(slot as usize)?;
            let param = number()?;
            let info =
                ndms_effects::builtin_parameters(u32::try_from(child.kind).ok()?)?.get(param)?;
            if info.flags & ndms_effects::ParameterInfo::CONFIG != 0 {
                return None;
            }
            (
                DeviceKind::Audio,
                child,
                param,
                info.name.to_owned(),
                info.minimum,
                info.maximum,
            )
        }
        (4, slot) if slot <= MIDI_BASE => {
            let child = branch.midi.get((MIDI_BASE - slot) as usize)?;
            let kind =
                ndms_midi_effects::MidiEffectKind::ALL.get(usize::try_from(child.kind).ok()?)?;
            let param = number()?;
            let info = kind.param(param)?;
            (
                DeviceKind::Midi,
                child,
                param,
                info.name.into_owned(),
                info.min,
                info.max,
            )
        }
        (3, -1) => {
            let child = &branch.instrument;
            let id = lane["pluginParamId"].as_str()?;
            let AutomationLaneKey(_, _, param) = AutomationLaneKey::instrument_key(child.kind, id)?;
            (
                DeviceKind::Instrument,
                child,
                param as usize,
                crate::devices_editor::device_name(id),
                0.,
                1.,
            )
        }
        _ => return None,
    };
    if !child.plugin_id.is_empty() || high <= low {
        return None;
    }
    let range = [f64::from(low), f64::from(high)];
    let points = read_points(array(&lane["points"]))?;
    if !points
        .iter()
        .all(|p| (range[0]..=range[1]).contains(&p.value))
    {
        return None;
    }
    let rack_name = match rack.kind {
        RackKind::Audio => "Audio Effect Rack",
        RackKind::Midi => "MIDI Effect Rack",
        RackKind::Instrument => "Instrument Rack",
        RackKind::Drum => "Drum Rack",
    };
    let slug = crate::devices_editor::registered_slug(stage, child.kind)?;
    let child_name = crate::devices_editor::device_name(slug);
    Some(Lane {
        key: Key {
            index,
            location,
            stage,
            kind: child.kind,
            parameter,
        },
        title: format!("{rack_name} / {child_name} · {name}"),
        name,
        range,
        points,
    })
}
