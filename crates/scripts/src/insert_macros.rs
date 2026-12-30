// SPDX-License-Identifier: AGPL-3.0-only
// Insert-rack tool contracts adapted from Nota DAW Team and contributors (2026).

use ndms_session::{
    Command, DeviceId, DeviceKind, RackEdit, RackMacroMapping, RackMappingTarget, RackMixParameter,
    RackState, TrackId, rack_mapping_range,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ScriptError, plugin_edits::MacroChild, project_view::ProjectView, track_order, wire::Edit,
};

pub(crate) const MAX_INSERT_MACRO_ITEMS: usize = 4096;
const MAX_MAPPINGS: usize = 8192;
const MIDI_DEVICE_BASE: i32 = -1000;

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct InsertMacroControls {
    values: [f32; 8],
    names: [String; 8],
    mappings: Vec<Mapping>,
    chains: Vec<MappingChain>,
}

#[derive(Clone, Deserialize, Serialize)]
struct MappingChain {
    source: MacroChild,
    clears_source_mappings: bool,
    children: Vec<MacroChild>,
}

impl Default for MappingChain {
    fn default() -> Self {
        Self {
            source: MacroChild::Unavailable,
            clears_source_mappings: true,
            children: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
struct Address {
    chain: i32,
    device: i32,
    parameter: i32,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Mapping {
    address: Address,
    knob: i32,
    min: f32,
    max: f32,
    curve: i32,
}

impl From<RackMacroMapping> for Mapping {
    fn from(item: RackMacroMapping) -> Self {
        Self {
            address: Address {
                chain: item.chain,
                device: item.device,
                parameter: item.parameter,
            },
            knob: item.macro_index,
            min: item.min,
            max: item.max,
            curve: item.curve,
        }
    }
}

impl Mapping {
    fn value(self, value: f32) -> f32 {
        RackMacroMapping {
            macro_index: self.knob,
            chain: self.address.chain,
            device: self.address.device,
            parameter: self.address.parameter,
            min: self.min,
            max: self.max,
            curve: self.curve,
        }
        .value(value)
    }
}

impl InsertMacroControls {
    pub(crate) fn has_mappings(&self) -> bool {
        !self.mappings.is_empty()
    }

    /// The plug-ins of a transferred rack are ones that nobody has approved there.
    pub(crate) fn forget_plugins(&mut self) {
        for chain in &mut self.chains {
            for child in chain.children.iter_mut().chain([&mut chain.source]) {
                *child = child.copied();
            }
        }
    }

    pub(crate) fn capture(
        rack: &RackState,
        family: DeviceKind,
        budget: &mut usize,
    ) -> Option<Self> {
        let items = 8
            + rack.mappings.len()
            + rack
                .macro_names
                .iter()
                .map(|name| name.len().div_ceil(32))
                .sum::<usize>()
            + rack
                .chains
                .iter()
                .map(|chain| {
                    1 + if family == DeviceKind::Midi {
                        chain.midi.len()
                    } else {
                        chain.effects.len()
                    }
                })
                .sum::<usize>();
        *budget = budget.checked_sub(items)?;
        Some(Self {
            values: rack.macro_values,
            names: rack.macro_names.clone(),
            mappings: rack.mappings.iter().copied().map(Mapping::from).collect(),
            chains: rack
                .chains
                .iter()
                .map(|chain| {
                    let instrument = &chain.instrument;
                    MappingChain {
                        source: MacroChild::capture(DeviceKind::Instrument, instrument),
                        clears_source_mappings: instrument.kind < 0
                            || instrument.payload.rack().is_some(),
                        children: (if family == DeviceKind::Midi {
                            &chain.midi
                        } else {
                            &chain.effects
                        })
                        .iter()
                        .map(|child| MacroChild::capture(family, child))
                        .collect(),
                    }
                })
                .collect(),
        })
    }

    pub(crate) fn read_custom(
        &mut self,
        rack: &RackState,
        knobs: impl Fn(&ndms_session::rack_layout::Child) -> u64,
    ) {
        for (chain, saved) in self.chains.iter_mut().zip(&rack.chains) {
            for (child, saved) in chain.children.iter_mut().zip(&saved.effects) {
                child.read_custom(saved, &knobs);
            }
        }
    }

    /// None is the source instrument of the chain.
    pub(crate) fn child_mut(
        &mut self,
        chain: usize,
        slot: Option<usize>,
    ) -> Option<&mut MacroChild> {
        let chain = self.chains.get_mut(chain)?;
        match slot {
            Some(slot) => chain.children.get_mut(slot),
            None => Some(&mut chain.source),
        }
    }

    pub(crate) fn appended(family: DeviceKind) -> Self {
        Self {
            chains: if family == DeviceKind::Midi {
                vec![MappingChain::default()]
            } else {
                Vec::new()
            },
            ..Self::default()
        }
    }

    pub(crate) fn stage_structure(&mut self, edit: &RackEdit) -> Result<(), &'static str> {
        match *edit {
            RackEdit::AddChain { .. } => self.chains.push(MappingChain::default()),
            RackEdit::DuplicateChain { chain, index } => {
                let copies = self
                    .mappings
                    .iter()
                    .filter(|row| row.address.chain == chain as i32);
                if self.mappings.len() + copies.clone().count() > MAX_MAPPINGS {
                    return Err("rack macro mapping capacity reached");
                }
                let count = self.chains.len() as i32;
                let mut copy = self.chains[chain].clone();
                for child in copy.children.iter_mut().chain([&mut copy.source]) {
                    *child = child.copied();
                }
                self.chains.insert(index, copy);
                let copies = copies
                    .copied()
                    .map(|mut row| {
                        row.address.chain = index as i32;
                        row
                    })
                    .collect::<Vec<_>>();
                for row in &mut self.mappings {
                    if (index as i32..count).contains(&row.address.chain) {
                        row.address.chain += 1;
                    }
                }
                self.mappings.extend(copies);
            }
            RackEdit::RemoveChain { chain } => {
                self.chains.remove(chain);
                self.mappings.retain_mut(|row| {
                    if row.address.chain == chain as i32 {
                        return false;
                    }
                    if row.address.chain > chain as i32 {
                        row.address.chain -= 1;
                    }
                    true
                });
            }
            RackEdit::SetChainInstrument {
                chain,
                instrument_kind,
            } => {
                let source = &mut self.chains[chain];
                if source.clears_source_mappings {
                    self.mappings.retain(|row| {
                        row.address.chain != chain as i32 || row.address.device != -1
                    });
                }
                source.source = MacroChild::Builtin(instrument_kind);
                source.clears_source_mappings = false;
            }
            RackEdit::AddChild {
                chain,
                builtin_kind,
                ..
            } => {
                self.chains[chain]
                    .children
                    .push(MacroChild::Builtin(builtin_kind));
            }
            RackEdit::RemoveChild { chain, slot, .. } => {
                self.chains[chain].children.remove(slot);
                let device = midi_device(slot)?;
                self.mappings.retain_mut(|row| {
                    if row.address.chain != chain as i32 {
                        return true;
                    }
                    if row.address.device == device {
                        return false;
                    }
                    if row.address.device < device {
                        row.address.device += 1;
                    }
                    true
                });
            }
            RackEdit::MoveChild {
                chain, slot, index, ..
            } => {
                let children = &mut self.chains[chain].children;
                let moved = children.remove(slot);
                children.insert(index, moved);
                let source = midi_device(slot)?;
                let destination = midi_device(index)?;
                for row in &mut self.mappings {
                    if row.address.chain == chain as i32 {
                        let device = &mut row.address.device;
                        *device = if *device == source {
                            destination
                        } else if (destination..source).contains(device) {
                            *device + 1
                        } else if (source + 1..=destination).contains(device) {
                            *device - 1
                        } else {
                            *device
                        };
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn target(
        &self,
        family: DeviceKind,
        address: Address,
    ) -> Result<RackMappingTarget, &'static str> {
        const INVALID: &str = "unknown or unsupported insert rack macro target";
        let Address {
            chain,
            device,
            parameter,
        } = address;
        if device == -3 && parameter == 0 {
            return Ok(RackMappingTarget::Selector);
        }
        let chain = usize::try_from(chain).map_err(|_| INVALID)?;
        let parameter = usize::try_from(parameter).map_err(|_| INVALID)?;
        let row = self.chains.get(chain).ok_or(INVALID)?;
        let (kind, child, slot, target) = match (family, device) {
            (DeviceKind::Audio, -2) => {
                let parameter = match parameter {
                    0 => RackMixParameter::Gain,
                    1 => RackMixParameter::Pan,
                    _ => return Err(INVALID),
                };
                return Ok(RackMappingTarget::ChainMix { chain, parameter });
            }
            (DeviceKind::Audio, -1) => (
                DeviceKind::Instrument,
                Some(&row.source),
                None,
                RackMappingTarget::Instrument { chain, parameter },
            ),
            (DeviceKind::Audio, 0..) => {
                let slot = device as usize;
                (
                    family,
                    row.children.get(slot),
                    Some(slot),
                    RackMappingTarget::Audio {
                        chain,
                        slot,
                        parameter,
                    },
                )
            }
            (DeviceKind::Midi, ..=-1000) => {
                let slot = (MIDI_DEVICE_BASE - device) as usize;
                (
                    family,
                    row.children.get(slot),
                    Some(slot),
                    RackMappingTarget::Midi {
                        chain,
                        slot,
                        parameter,
                    },
                )
            }
            _ => return Err(INVALID),
        };
        child
            .and_then(|child| child.target(kind, [chain, parameter], slot, target))
            .ok_or(INVALID)
    }

    /// The session moves the parameters of a plug-in or a Custom effect without a check here.
    fn keeps_own_parameters(&self, address: Address) -> bool {
        let chain = usize::try_from(address.chain)
            .ok()
            .and_then(|chain| self.chains.get(chain));
        chain.is_some_and(|chain| {
            match address.device {
                -1 => Some(&chain.source),
                device => usize::try_from(device)
                    .ok()
                    .and_then(|slot| chain.children.get(slot)),
            }
            .is_some_and(|child| child.keeps_own_parameters())
        })
    }

    fn add(
        &mut self,
        family: DeviceKind,
        knob: usize,
        address: Address,
        min: Option<f64>,
        max: Option<f64>,
    ) -> Result<(RackEdit, Value, Option<usize>), &'static str> {
        if knob >= self.values.len() {
            return Err("rack macro index outside 0..8");
        }
        let target = self.target(family, address)?;
        let (min, max) = checked_range(min.unwrap_or(0.), max.unwrap_or(1.))?;
        let (index, changed) =
            if let Some(index) = self.mappings.iter().position(|row| row.address == address) {
                let row = &mut self.mappings[index];
                let changed = row.knob != knob as i32;
                row.knob = knob as i32;
                (index, changed)
            } else {
                let index = self.mappings.len();
                if index >= MAX_MAPPINGS {
                    return Err("rack macro mapping capacity reached");
                }
                self.mappings.push(Mapping {
                    address,
                    knob: knob as i32,
                    min,
                    max,
                    curve: 0,
                });
                (index, true)
            };
        Ok((
            RackEdit::AddMapping {
                macro_index: knob,
                target,
                min: min.into(),
                max: max.into(),
            },
            json!(index),
            changed.then_some(knob),
        ))
    }

    fn set_macro(
        &mut self,
        index: usize,
        value: Option<f64>,
        name: Option<&str>,
    ) -> Result<(RackEdit, Value, Option<usize>), &'static str> {
        let slot = self
            .values
            .get_mut(index)
            .ok_or("rack macro index outside 0..8")?;
        let value = value
            .map(|value| {
                value
                    .is_finite()
                    .then(|| value.clamp(0., 1.))
                    .ok_or("invalid rack macro value")
            })
            .transpose()?;
        let applied = value.map(|value| {
            *slot = value as f32;
            index
        });
        if let Some(name) = name {
            if name.len() > 64 * 1024 || name.contains('\0') {
                return Err("rack name is too large or contains NUL");
            }
            self.names[index] = name.to_owned();
        }
        Ok((
            RackEdit::SetMacro {
                index,
                value,
                name: name.map(str::to_owned),
            },
            Value::Null,
            applied,
        ))
    }

    fn set_mapping(
        &mut self,
        index: usize,
        min: Option<f64>,
        max: Option<f64>,
        curve: Option<&str>,
    ) -> Result<(RackEdit, Value, Option<usize>), &'static str> {
        let row = self
            .mappings
            .get_mut(index)
            .ok_or("unknown rack macro mapping")?;
        let (lo, hi) = checked_range(min.unwrap_or(row.min.into()), max.unwrap_or(row.max.into()))?;
        let curve = curve
            .map(|curve| {
                crate::rack::mapping_curve(curve).ok_or("curve must be lin, exp, log, or s")
            })
            .transpose()?;
        let next = curve.map_or(row.curve, |curve| curve as i32);
        let changed = (row.min, row.max, row.curve) != (lo, hi, next);
        (row.min, row.max, row.curve) = (lo, hi, next);
        Ok((
            RackEdit::SetMapping {
                index,
                min,
                max,
                curve,
            },
            Value::Null,
            changed.then_some(row.knob as usize),
        ))
    }

    fn remove(&mut self, index: usize) -> Result<(RackEdit, Value, Option<usize>), &'static str> {
        if index >= self.mappings.len() {
            return Err("unknown rack macro mapping");
        }
        self.mappings.remove(index);
        Ok((RackEdit::RemoveMapping { index }, json!(true), None))
    }

    fn apply_macro_targets(
        &self,
        family: DeviceKind,
        index: usize,
        mut target: impl FnMut(i32, i32, i32, f32),
    ) -> Result<(), &'static str> {
        let value = *self
            .values
            .get(index)
            .ok_or("rack macro index outside 0..8")?;
        for row in self.mappings.iter().filter(|row| row.knob == index as i32) {
            if family == DeviceKind::Midi || !self.keeps_own_parameters(row.address) {
                self.target(family, row.address)?;
            }
            let value = row.value(value);
            if !value.is_finite() {
                return Err("rack macro produced a non-finite target");
            }
            let Address {
                chain,
                device,
                parameter,
            } = row.address;
            target(chain, device, parameter, value);
        }
        Ok(())
    }

    #[cfg(feature = "worker")]
    fn macros(&self) -> Value {
        let mut counts = [(0, "none"); 8];
        for row in &self.mappings {
            if let Some((count, curve)) = counts.get_mut(row.knob as usize) {
                let next = curve_name(row.curve);
                if *count == 0 {
                    *curve = next;
                } else if *curve != next {
                    *curve = "mixed";
                }
                *count += 1;
            }
        }
        Value::Array(self.values.iter().enumerate().map(|(index, value)| {
            let (targets, curve) = counts[index];
            json!({"index":index,"name":self.names[index],"value":value,"curve":curve,"targets":targets})
        }).collect())
    }

    #[cfg(feature = "worker")]
    fn mappings(&self, family: DeviceKind) -> Value {
        Value::Array(self.mappings.iter().enumerate().map(|(index, item)| {
            let Address { chain, device, parameter } = item.address;
            let mut dto = json!({"index":index,"macro":item.knob,"chain":chain,"curve":curve_name(item.curve)});
            if family == DeviceKind::Midi {
                dto["device"] = json!(if device <= MIDI_DEVICE_BASE { MIDI_DEVICE_BASE - device } else { device });
                dto["param"] = json!(parameter);
                dto["min"] = json!(item.min);
                dto["max"] = json!(item.max);
            } else {
                dto["deviceIndex"] = json!(device);
                dto["paramIndex"] = json!(parameter);
                dto["rangeMin"] = json!(item.min);
                dto["rangeMax"] = json!(item.max);
            }
            dto
        }).collect())
    }
}

pub(crate) struct StagedInsertMacro {
    track_id: u32,
    kind: DeviceKind,
    index: usize,
    expected: Option<DeviceId>,
    edit: RackEdit,
}

impl StagedInsertMacro {
    pub(crate) fn command(self, ids: &[(u32, TrackId)]) -> Result<Command, ScriptError> {
        Ok(Command::EditInsertRack {
            track: track_order::resolve_track(ids, self.track_id)?,
            kind: self.kind,
            index: self.index,
            expected: self.expected,
            edit: self.edit,
        })
    }
}

impl Edit {
    pub(crate) fn stage_insert_macros(
        &self,
        project: &mut ProjectView,
    ) -> Result<Option<(StagedInsertMacro, Value)>, &'static str> {
        let (track_id, kind, index) = match *self {
            Self::SetMappingRange {
                track_id,
                device_index: Some(index),
                ..
            }
            | Self::SetMacroCurve {
                track_id,
                device_index: Some(index),
                ..
            } if index >= 0 => (track_id, DeviceKind::Audio, index as usize),
            Self::SetEffectRackMacro {
                track_id,
                device_index,
                ..
            }
            | Self::AddEffectRackMapping {
                track_id,
                device_index,
                ..
            }
            | Self::RemoveEffectRackMapping {
                track_id,
                device_index,
                ..
            } => (track_id, DeviceKind::Audio, device_index),
            Self::SetMidiRackMacro {
                track_id,
                midi_index,
                ..
            }
            | Self::AddMidiRackMapping {
                track_id,
                midi_index,
                ..
            }
            | Self::RemoveMidiRackMapping {
                track_id,
                midi_index,
                ..
            }
            | Self::SetMidiRackMapping {
                track_id,
                midi_index,
                ..
            } => (track_id, DeviceKind::Midi, midi_index),
            _ => return Ok(None),
        };
        let rack = project.insert_rack_mut(track_id, kind, index)?;
        let controls = rack
            .controls
            .as_mut()
            .ok_or("insert rack controls exceed the script snapshot limit")?;
        let (edit, reply, applied_macro) = match *self {
            Self::SetMappingRange {
                index,
                range_min,
                range_max,
                ..
            } => {
                let (edit, _, applied) =
                    controls.set_mapping(index, Some(range_min), Some(range_max), None)?;
                (edit, json!(true), applied)
            }
            Self::SetMacroCurve {
                index, ref curve, ..
            } => {
                if index >= controls.values.len() {
                    return Err("invalid macro index");
                }
                let curve =
                    crate::rack::mapping_curve(curve).ok_or("curve must be lin, exp, log, or s")?;
                let mut count = 0;
                let mut changed = false;
                for row in controls
                    .mappings
                    .iter_mut()
                    .filter(|row| row.knob == index as i32)
                {
                    count += 1;
                    changed |= row.curve != curve as i32;
                    row.curve = curve as i32;
                }
                (
                    RackEdit::SetMacroCurve { index, curve },
                    json!(count),
                    changed.then_some(index),
                )
            }
            Self::SetEffectRackMacro { knob, value, .. } => {
                controls.set_macro(knob, Some(value), None)?
            }
            Self::SetMidiRackMacro {
                knob,
                value,
                ref name,
                ..
            } => controls.set_macro(knob, value, name.as_deref())?,
            Self::AddEffectRackMapping {
                knob,
                chain,
                target_device,
                param_index,
                range_min,
                range_max,
                ..
            } => {
                let address = address(chain, target_device, param_index);
                controls.add(kind, knob, address, range_min, range_max)?
            }
            Self::AddMidiRackMapping {
                knob,
                chain,
                device,
                param,
                min,
                max,
                ..
            } => {
                let device = if device >= 0 {
                    midi_device(device as usize)?
                } else if device == -3 {
                    device
                } else {
                    return Err("unknown or unsupported insert rack macro target");
                };
                let address = address(chain, device, param);
                controls.add(kind, knob, address, min, max)?
            }
            Self::RemoveEffectRackMapping { index, .. }
            | Self::RemoveMidiRackMapping { index, .. } => controls.remove(index)?,
            Self::SetMidiRackMapping {
                index,
                min,
                max,
                ref curve,
                ..
            } => controls.set_mapping(index, min, max, curve.as_deref())?,
            _ => unreachable!("operation classified as an insert rack macro edit"),
        };
        if let Some(index) = applied_macro {
            controls.apply_macro_targets(kind, index, |chain, device, parameter, value| {
                crate::rack_grouping::after_macro_target(&mut rack.restoration, device);
                if let Some(layout) = &mut rack.layout {
                    layout.apply_macro_target(chain, device, parameter, value);
                }
            })?;
        }
        Ok(Some((
            StagedInsertMacro {
                track_id,
                kind,
                index,
                expected: rack.id,
                edit,
            },
            reply,
        )))
    }
}

fn address(chain: i32, device: i32, parameter: i32) -> Address {
    Address {
        chain: if device == -3 { -1 } else { chain },
        device,
        parameter,
    }
}

fn checked_range(min: f64, max: f64) -> Result<(f32, f32), &'static str> {
    rack_mapping_range(min, max).map_err(|_| "macro mapping range exceeds finite values")
}

fn midi_device(slot: usize) -> Result<i32, &'static str> {
    i32::try_from(slot)
        .ok()
        .and_then(|slot| MIDI_DEVICE_BASE.checked_sub(slot))
        .ok_or("invalid MIDI rack slot")
}

#[cfg(feature = "worker")]
use crate::rack::curve_name;

#[cfg(feature = "worker")]
pub(crate) fn read(
    project: &mut ProjectView,
    operation: &str,
    args: &str,
) -> Result<Value, &'static str> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct EffectAddress {
        track_id: u32,
        device_index: usize,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct MidiAddress {
        track_id: u32,
        midi_index: usize,
    }

    let (track_id, family, index) = match operation {
        "get_effect_rack_macros" | "list_effect_rack_mappings" => {
            let args: EffectAddress =
                serde_json::from_str(args).map_err(|_| "expected trackId and deviceIndex")?;
            (args.track_id, DeviceKind::Audio, args.device_index)
        }
        "get_midi_rack_macros" | "list_midi_rack_mappings" => {
            let args: MidiAddress =
                serde_json::from_str(args).map_err(|_| "expected trackId and midiIndex")?;
            (args.track_id, DeviceKind::Midi, args.midi_index)
        }
        _ => return Err("unknown insert rack macro read"),
    };
    let controls = project
        .insert_rack_mut(track_id, family, index)?
        .controls
        .as_ref()
        .ok_or("insert rack controls exceed the script snapshot limit")?;
    Ok(if operation.starts_with("get_") {
        controls.macros()
    } else {
        controls.mappings(family)
    })
}
