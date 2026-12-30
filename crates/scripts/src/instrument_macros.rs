// SPDX-License-Identifier: AGPL-3.0-only
// Rack macro tool conventions adapted from Nota DAW Team and contributors (2026).

use ndms_session::{
    DeviceKind, RackEdit, RackMappingCurve, RackMappingTarget, RackMixParameter, RackState,
    rack_layout::{RackKind, RackLayout},
    rack_mapping_range,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    plugin_edits::MacroChild, project_view::ProjectView, rack::ChainMidiEffect, wire::Edit,
};

pub(crate) const MAX_MACRO_SNAPSHOT_BYTES: usize = 512 * 1024;
const MAX_MAPPINGS: usize = 8192;
const MIDI_BASE: i32 = -1000;

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct InstrumentMacros {
    names: [String; 8],
    values: [f32; 8],
    mappings: Vec<Mapping>,
    chains: Vec<Targets>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Mapping {
    knob: i32,
    chain: i32,
    device: i32,
    parameter: i32,
    min: f32,
    max: f32,
    curve: i32,
}

#[derive(Clone, Deserialize, Serialize)]
struct Targets {
    instrument: Option<i32>,
    /// The plug-in in the instrument place, when there is one.
    plugin: Option<MacroChild>,
    nested: Option<NestedMacros>,
    audio: Vec<MacroChild>,
}

#[derive(Clone, Deserialize, Serialize)]
struct NestedMacros {
    default_layout: bool,
    values: [f32; 8],
    layout_mappings: Vec<Mapping>,
}

impl NestedMacros {
    fn is_default(&self) -> bool {
        self.default_layout && self.values == [0.; 8]
    }
}

impl Targets {
    fn new(instrument: Option<i32>) -> Self {
        Self {
            instrument,
            plugin: None,
            nested: (instrument == Some(4)).then_some(NestedMacros {
                default_layout: true,
                values: [0.; 8],
                layout_mappings: Vec::new(),
            }),
            audio: Vec::new(),
        }
    }

    fn forget_plugins(&mut self) {
        for child in self.audio.iter_mut().chain(&mut self.plugin) {
            *child = child.copied();
        }
    }
}

impl InstrumentMacros {
    pub(crate) fn has_mappings(&self) -> bool {
        !self.mappings.is_empty()
    }

    pub(crate) fn capture(rack: &RackState, budget: &mut usize) -> Option<Self> {
        let name_bytes: usize = rack.macro_names.iter().map(String::len).sum();
        let insert_count: usize = rack.chains.iter().map(|chain| chain.effects.len()).sum();
        let nested_mappings = rack
            .chains
            .iter()
            .filter_map(|chain| chain.instrument.payload.rack())
            .try_fold(0, |count, nested| {
                if nested.kind != RackKind::Drum
                    || nested
                        .chains
                        .iter()
                        .any(|pad| pad.instrument.payload.rack().is_some())
                {
                    return None;
                }
                Some(
                    count
                        + Mapping::capture(nested)
                            .filter(Mapping::affects_layout)
                            .count(),
                )
            })?;
        let bytes = 256
            + name_bytes * 6
            + (rack.mappings.len() + nested_mappings) * 176
            + rack.chains.len() * 128
            + insert_count * 40;
        *budget = budget.checked_sub(bytes)?;
        Some(Self {
            names: rack.macro_names.clone(),
            values: rack.macro_values,
            mappings: Mapping::capture(rack).collect(),
            chains: rack
                .chains
                .iter()
                .map(|chain| {
                    let instrument = &chain.instrument;
                    Targets {
                        instrument: instrument.plugin_id.is_empty().then_some(instrument.kind),
                        plugin: (!instrument.plugin_id.is_empty())
                            .then(|| MacroChild::capture(DeviceKind::Instrument, instrument)),
                        nested: instrument.payload.rack().map(|rack| {
                            let mut default = RackState::empty(rack.kind);
                            default.macro_values = rack.macro_values;
                            NestedMacros {
                                default_layout: rack == &default
                                    && instrument.plugin_id.is_empty()
                                    && !instrument.bypassed
                                    && instrument.params.is_empty()
                                    && instrument.preview.is_empty()
                                    && chain.sampler.is_none(),
                                values: rack.macro_values,
                                layout_mappings: Mapping::capture(rack)
                                    .filter(Mapping::affects_layout)
                                    .collect(),
                            }
                        }),
                        audio: chain
                            .effects
                            .iter()
                            .map(|child| MacroChild::capture(DeviceKind::Audio, child))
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
            for (child, saved) in chain.audio.iter_mut().zip(&saved.effects) {
                child.read_custom(saved, &knobs);
            }
        }
    }

    /// None is the instrument place of the chain, when a plug-in is in it.
    pub(crate) fn child_mut(
        &mut self,
        chain: usize,
        slot: Option<usize>,
    ) -> Option<&mut MacroChild> {
        let chain = self.chains.get_mut(chain)?;
        match slot {
            Some(slot) => chain.audio.get_mut(slot),
            None => chain.plugin.as_mut(),
        }
    }

    /// The plug-ins of a transferred rack or copied chain are ones that nobody has approved.
    pub(crate) fn forget_plugins(&mut self) {
        self.chains.iter_mut().for_each(Targets::forget_plugins);
    }

    fn target(
        &self,
        midi: &[Vec<ChainMidiEffect>],
        chain: usize,
        device: i32,
        parameter: usize,
    ) -> Result<RackMappingTarget, &'static str> {
        let targets = self.chains.get(chain).ok_or("unknown rack chain")?;
        let unsupported = "unknown or unsupported rack macro target";
        Ok(match device {
            -2 => RackMappingTarget::ChainMix {
                chain,
                parameter: *[
                    RackMixParameter::Gain,
                    RackMixParameter::Pan,
                    RackMixParameter::Tune,
                    RackMixParameter::Decay,
                ]
                .get(parameter)
                .ok_or(unsupported)?,
            },
            -1 => {
                let target = RackMappingTarget::Instrument { chain, parameter };
                if let Some(plugin) = targets.plugin {
                    return plugin
                        .target(DeviceKind::Instrument, [chain, parameter], None, target)
                        .ok_or(unsupported);
                }
                let builtin = targets.instrument.ok_or(unsupported)?;
                if if targets.nested.is_some() {
                    parameter >= self.values.len()
                } else {
                    !DeviceKind::Instrument.supports_rack_mapping_parameter(builtin, parameter)
                } {
                    return Err(unsupported);
                }
                target
            }
            ..=MIDI_BASE => {
                let slot = (i64::from(MIDI_BASE) - i64::from(device)) as usize;
                let builtin = midi[chain]
                    .get(slot)
                    .and_then(|effect| effect.map_kind)
                    .ok_or(unsupported)?;
                if !DeviceKind::Midi.supports_rack_mapping_parameter(builtin, parameter) {
                    return Err(unsupported);
                }
                RackMappingTarget::Midi {
                    chain,
                    slot,
                    parameter,
                }
            }
            0.. => {
                let slot = device as usize;
                let target = RackMappingTarget::Audio {
                    chain,
                    slot,
                    parameter,
                };
                targets
                    .audio
                    .get(slot)
                    .and_then(|child| {
                        child.target(DeviceKind::Audio, [chain, parameter], Some(slot), target)
                    })
                    .ok_or(unsupported)?
            }
            _ => return Err(unsupported),
        })
    }

    pub(crate) fn stage_chain(
        &mut self,
        edit: &RackEdit,
        midi: &[Vec<ChainMidiEffect>],
    ) -> Result<(), &'static str> {
        match *edit {
            RackEdit::AddChain { instrument_kind } => {
                self.chains.push(Targets::new(instrument_kind));
            }
            RackEdit::DuplicateChain { chain, index } => {
                let added = self
                    .mappings
                    .iter()
                    .filter(|entry| entry.chain == chain as i32)
                    .count();
                if self.mappings.len() + added > MAX_MAPPINGS {
                    return Err("rack macro mapping capacity reached");
                }
                let old_count = self.chains.len() as i32;
                let mut copy = self.chains[chain].clone();
                copy.forget_plugins();
                self.chains.insert(index, copy);
                let mut copies = Vec::with_capacity(added);
                for entry in &mut self.mappings {
                    if entry.chain == chain as i32 {
                        copies.push(Mapping {
                            chain: index as i32,
                            ..*entry
                        });
                    } else if (index as i32..old_count).contains(&entry.chain) {
                        entry.chain += 1;
                    }
                }
                self.mappings.extend(copies);
            }
            RackEdit::RemoveChain { chain } => {
                self.chains.remove(chain);
                self.mappings.retain_mut(|entry| {
                    if entry.chain > chain as i32 {
                        entry.chain -= 1;
                    } else if entry.chain == chain as i32 {
                        return false;
                    }
                    true
                });
            }
            RackEdit::SetChainInstrument {
                chain,
                instrument_kind,
            } => {
                let targets = &mut self.chains[chain];
                let invalidates = targets.instrument.is_none_or(|kind| kind < 0)
                    || targets.nested.is_some()
                    || instrument_kind == 4;
                let same_empty_nested = targets.instrument == Some(instrument_kind)
                    && targets
                        .nested
                        .as_ref()
                        .is_some_and(NestedMacros::is_default);
                if invalidates && !same_empty_nested {
                    self.mappings
                        .retain(|entry| entry.chain != chain as i32 || entry.device != -1);
                }
                let audio = std::mem::take(&mut targets.audio);
                *targets = Targets {
                    audio,
                    ..Targets::new(Some(instrument_kind))
                };
            }
            RackEdit::RemoveChild {
                chain,
                kind: DeviceKind::Midi,
                slot,
            } => {
                self.mappings.retain_mut(|entry| {
                    if entry.chain == chain as i32 && entry.device <= MIDI_BASE {
                        let position = (i64::from(MIDI_BASE) - i64::from(entry.device)) as usize;
                        if position == slot {
                            return false;
                        }
                        if position > slot {
                            entry.device += 1;
                        }
                    }
                    true
                });
            }
            RackEdit::MoveChild {
                chain,
                kind: DeviceKind::Midi,
                slot,
                index,
            } => {
                for entry in &mut self.mappings {
                    if entry.chain != chain as i32 || entry.device > MIDI_BASE {
                        continue;
                    }
                    let previous = (i64::from(MIDI_BASE) - i64::from(entry.device)) as usize;
                    if previous < midi[chain].len() {
                        entry.device = if previous == slot {
                            MIDI_BASE - index as i32
                        } else if (slot..=index).contains(&previous) {
                            entry.device + 1
                        } else if (index..=slot).contains(&previous) {
                            entry.device - 1
                        } else {
                            entry.device
                        };
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn summary(&self, index: usize) -> (&'static str, usize) {
        let mut curves = self
            .mappings
            .iter()
            .filter(|entry| entry.knob == index as i32);
        let Some(first) = curves.next() else {
            return ("none", 0);
        };
        let first = curve_name(first.curve);
        let mut matched = first;
        let mut count = 1;
        for entry in curves {
            if curve_name(entry.curve) != first {
                matched = "mixed";
            }
            count += 1;
        }
        (matched, count)
    }

    fn update_nested_targets(
        &mut self,
        index: usize,
        mut layout: Option<&mut RackLayout>,
    ) -> Result<(), &'static str> {
        for entry in self
            .mappings
            .iter()
            .filter(|entry| entry.knob == index as i32 && matches!(entry.device, -999..=-4 | -1))
        {
            let chain = entry.chain as usize;
            let Some(nested) = self
                .chains
                .get_mut(chain)
                .and_then(|chain| chain.nested.as_mut())
            else {
                continue;
            };
            let Some(value) = nested.values.get_mut(entry.parameter as usize) else {
                continue;
            };
            let mapped = entry.value_at(self.values[index]);
            if !mapped.is_finite() {
                return Err("invalid nested drum rack macro value");
            }
            *value = mapped.clamp(0., 1.);
            let Some(layout) = layout.as_deref_mut() else {
                continue;
            };
            let nested_layout = layout
                .chains
                .get_mut(chain)
                .and_then(|chain| chain.nested_drum.as_deref_mut())
                .ok_or("nested drum rack layout is unavailable")?;
            for target in nested
                .layout_mappings
                .iter()
                .filter(|target| target.knob == entry.parameter)
            {
                let mapped = target.value_at(*value);
                if !mapped.is_finite() {
                    return Err("invalid nested drum rack macro result");
                }
                nested_layout.apply_macro_target(
                    target.chain,
                    target.device,
                    target.parameter,
                    mapped,
                );
            }
        }
        Ok(())
    }
}

impl Mapping {
    fn capture(rack: &RackState) -> impl Iterator<Item = Self> + '_ {
        rack.mappings.iter().map(|item| Self {
            knob: item.macro_index,
            chain: item.chain,
            device: item.device,
            parameter: item.parameter,
            min: item.min,
            max: item.max,
            curve: item.curve,
        })
    }

    fn affects_layout(&self) -> bool {
        matches!((self.device, self.parameter), (-3, 0) | (-2, 0 | 1))
    }

    fn value_at(self, value: f32) -> f32 {
        let shaped = match self.curve {
            1 => value * value,
            2 => value.sqrt(),
            3 => value * value * (3. - 2. * value),
            _ => value,
        };
        self.min + shaped * (self.max - self.min)
    }
}

use crate::rack::{curve_name, mapping_curve};

#[cfg(feature = "worker")]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MacroQuery {
    track_id: u32,
}

#[cfg(feature = "worker")]
impl MacroQuery {
    pub(crate) fn read(self, project: &ProjectView, mappings: bool) -> Result<Value, &'static str> {
        let rack = project
            .rack_chains
            .get(&self.track_id)
            .and_then(|chains| chains.macros.as_ref())
            .ok_or("macros are unavailable for this built-in track rack")?;
        if mappings {
            return Ok(json!(rack.mappings.iter().enumerate().map(|(index, entry)| json!({
                "index": index, "macro": entry.knob, "chain": entry.chain, "deviceIndex": entry.device,
                "paramIndex": entry.parameter, "rangeMin": entry.min, "rangeMax": entry.max,
                "curve": curve_name(entry.curve)
            })).collect::<Vec<_>>()));
        }
        Ok(json!(rack.names.iter().enumerate().map(|(index, name)| {
            let (curve, targets) = rack.summary(index);
            json!({"index": index, "name": name, "value": rack.values[index], "curve": curve, "targets": targets})
        }).collect::<Vec<_>>()))
    }
}

pub(crate) struct StagedMacros {
    pub(crate) track_id: u32,
    pub(crate) edits: [Option<RackEdit>; 2],
}

impl Edit {
    pub(crate) fn stage_instrument_macros(
        &self,
        project: &mut ProjectView,
    ) -> Result<Option<(StagedMacros, Value)>, &'static str> {
        let track_id = match *self {
            Self::SetMacro { track_id, .. }
            | Self::SetMacroName { track_id, .. }
            | Self::SetMacroCurve { track_id, .. }
            | Self::AddMacroMapping { track_id, .. }
            | Self::RemoveMacroMapping { track_id, .. }
            | Self::SetMappingRange { track_id, .. } => track_id,
            _ => return Ok(None),
        };
        let chains = project
            .rack_chains
            .get_mut(&track_id)
            .ok_or("expected a built-in track rack")?;
        let rack = chains
            .macros
            .as_mut()
            .ok_or("macros are unavailable for this built-in track rack")?;
        let mut edits = [None, None];
        let mut reply = Value::Null;
        let mut applied = None;
        let check_index = |index| (index < 8).then_some(()).ok_or("invalid macro index");
        let track_rack_only = |device: Option<i32>| {
            (device.unwrap_or(-1) == -1)
                .then_some(())
                .ok_or("expected the track rack device index -1")
        };
        let range =
            |min, max| rack_mapping_range(min, max).map_err(|_| "invalid macro mapping range");
        let mapping_at = |index: usize| {
            rack.mappings
                .get(index)
                .copied()
                .ok_or("unknown rack macro mapping")
        };
        edits[0] = Some(match *self {
            Self::SetMacro { index, value, .. } => {
                check_index(index)?;
                let value = value.clamp(0., 1.);
                rack.values[index] = value as f32;
                applied = Some(index);
                RackEdit::SetMacro {
                    index,
                    value: Some(value),
                    name: None,
                }
            }
            Self::SetMacroName {
                index, ref name, ..
            } => {
                check_index(index)?;
                if name.len() > 64 * 1024 || name.contains('\0') {
                    return Err("rack name is too large or contains NUL");
                }
                rack.names[index].clone_from(name);
                RackEdit::SetMacro {
                    index,
                    value: None,
                    name: Some(name.clone()),
                }
            }
            Self::SetMacroCurve {
                index,
                ref curve,
                device_index,
                ..
            } => {
                track_rack_only(device_index)?;
                check_index(index)?;
                let curve = mapping_curve(curve).ok_or("curve must be lin, exp, log, or s")?;
                let mut count = 0;
                for entry in rack
                    .mappings
                    .iter_mut()
                    .filter(|entry| entry.knob == index as i32)
                {
                    count += 1;
                    if entry.curve != curve as i32 {
                        entry.curve = curve as i32;
                        applied = Some(index);
                    }
                }
                reply = json!(count);
                RackEdit::SetMacroCurve { index, curve }
            }
            Self::AddMacroMapping {
                index,
                chain,
                device_index,
                param_index,
                range_min,
                range_max,
                ..
            } => {
                check_index(index)?;
                let (min, max) = range(range_min.unwrap_or(0.), range_max.unwrap_or(1.))?;
                let target = rack.target(&chains.midi, chain, device_index, param_index)?;
                let parameter =
                    i32::try_from(param_index).map_err(|_| "invalid parameter index")?;
                let destination = |entry: &Mapping| {
                    (entry.chain, entry.device, entry.parameter)
                        == (chain as i32, device_index, parameter)
                };
                let position = if let Some(position) = rack.mappings.iter().position(destination) {
                    let entry = &mut rack.mappings[position];
                    if entry.knob != index as i32 {
                        entry.knob = index as i32;
                        applied = Some(index);
                    }
                    position
                } else {
                    if rack.mappings.len() >= MAX_MAPPINGS {
                        return Err("rack macro mapping capacity reached");
                    }
                    let position = rack.mappings.len();
                    let curve =
                        mapping_curve(rack.summary(index).0).unwrap_or(RackMappingCurve::Linear);
                    if curve != RackMappingCurve::Linear {
                        edits[1] = Some(RackEdit::SetMapping {
                            index: position,
                            min: None,
                            max: None,
                            curve: Some(curve),
                        });
                    }
                    rack.mappings.push(Mapping {
                        knob: index as i32,
                        chain: chain as i32,
                        device: device_index,
                        parameter,
                        min,
                        max,
                        curve: curve as i32,
                    });
                    applied = Some(index);
                    position
                };
                reply = json!(position);
                RackEdit::AddMapping {
                    macro_index: index,
                    target,
                    min: f64::from(min),
                    max: f64::from(max),
                }
            }
            Self::RemoveMacroMapping { index, .. } => {
                mapping_at(index)?;
                rack.mappings.remove(index);
                reply = json!(true);
                RackEdit::RemoveMapping { index }
            }
            Self::SetMappingRange {
                index,
                range_min,
                range_max,
                device_index,
                ..
            } => {
                track_rack_only(device_index)?;
                let entry = mapping_at(index)?;
                let (min, max) = range(range_min, range_max)?;
                if (min, max) != (entry.min, entry.max) {
                    rack.mappings[index] = Mapping { min, max, ..entry };
                    applied = usize::try_from(entry.knob)
                        .ok()
                        .filter(|&knob| knob < rack.values.len());
                }
                reply = json!(true);
                RackEdit::SetMapping {
                    index,
                    min: Some(f64::from(min)),
                    max: Some(f64::from(max)),
                    curve: None,
                }
            }
            _ => unreachable!(),
        });
        if let Some(index) = applied {
            rack.update_nested_targets(index, project.rack_layouts.get_mut(&track_id))?;
            if let Some(layout) = project.rack_layouts.get_mut(&track_id) {
                for entry in rack.mappings.iter().filter(|m| m.knob == index as i32) {
                    if !matches!(entry.device, -3 | -2) {
                        project.instrument_restorations.remove(&track_id);
                    }
                    layout.apply_macro_target(
                        entry.chain,
                        entry.device,
                        entry.parameter,
                        entry.value_at(rack.values[index]),
                    );
                }
            }
        }
        Ok(Some((StagedMacros { track_id, edits }, reply)))
    }
}
