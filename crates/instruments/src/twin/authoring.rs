// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Twin state and edit semantics follow Nota ea4778c2, Twin.cpp and TwinPatterns.cs.

use std::ops::Range;

use super::parameters::{
    COUNT, Global, LEGACY_COUNT, REGISTRATION, ROUTE_START, ROUTES, SIDE, SIDE_HEAD,
    apply_parameters, default_values, from_legacy, layout, part_index, read_state, side_index,
    side_levels,
};
use super::sequence::{
    LANES, Lane, MOTION_BYTES, NOTES, PATTERN_BYTES, Pattern, Patterns, STEP_BYTES, STEPS, TIE,
    UNSET,
};
use crate::InstrumentError;
use crate::dsp::steps;
use crate::recovery::{Reader, checked};

pub const KIND: i32 = REGISTRATION.kind;

pub use super::automation::{twin_automation_parameter_supported, twin_parameter_steps};

pub use super::route_names::{TWIN_ROUTE_DESTINATIONS, TWIN_ROUTE_SOURCES};

// Pattern notes and motion lanes live outside the parameter array. Decode legacy
// motion addresses before deciding whether an edit can keep the playing device.
pub(crate) fn same_patterns(
    old: Option<&[u8]>,
    next: Option<&[u8]>,
) -> Result<bool, InstrumentError> {
    Ok(read_state(old)?.1 == read_state(next)?.1)
}

pub(crate) fn parameter_values(state: Option<&[u8]>) -> Result<Vec<f32>, InstrumentError> {
    Ok(read_state(state)?.0.to_vec())
}

const PARAMETERS: &[crate::Parameter] = REGISTRATION.parameters;
const PATTERNS: usize = 8;
const PATTERN_HEADER: usize = 4;
const MOTION_EDGE: f64 = 1e-4;
const MOTION_OFFSET: usize = 1 + STEPS * STEP_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TwinPart {
    Lower,
    Upper,
}

impl TwinPart {
    fn index(self) -> usize {
        usize::from(self == Self::Upper)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TwinSide {
    A,
    B,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TwinCopy {
    FirstToSecond,
    SecondToFirst,
    Swap,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TwinStep {
    pub notes: Vec<u8>,
    pub velocity: u8,
    pub gate: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TwinMotion {
    pub target: usize,
    pub id: &'static str,
    pub occupied_steps: usize,
    pub smooth: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TwinPattern {
    pub steps: Vec<TwinStep>,
    pub motion: Vec<TwinMotion>,
    pub sequencer_on: bool,
    pub arpeggiator: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwinRoute {
    pub slot: u8,
    pub source: u8,
    pub destination: u8,
    pub depth_a: f32,
    pub depth_b: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwinClipNote {
    pub pitch: u8,
    pub start: f64,
    pub length: f64,
    pub velocity: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TwinClipMotion {
    pub id: &'static str,
    pub points: Vec<(f64, f32)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TwinClip {
    pub length: f64,
    pub notes: Vec<TwinClipNote>,
    pub motion: Vec<TwinClipMotion>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MotionLane {
    pub target: Option<usize>,
    pub smooth: bool,
    pub values: [Option<f32>; STEPS],
}

pub fn motion_target(index: usize) -> bool {
    super::automation::motion_target(index)
}

/// Where a control numbered by Twin's first layout is now.
pub fn twin_parameter_from_v1(index: usize) -> usize {
    if index < LEGACY_COUNT {
        from_legacy(index)
    } else {
        index
    }
}

pub fn twin_parameter_index(id: &str) -> Option<usize> {
    PARAMETERS.iter().position(|parameter| parameter.id == id)
}

pub fn part_parameter_range(part: TwinPart) -> Range<usize> {
    part_index(part.index())..part_index(part.index() + 1)
}

fn side_parameter(part: TwinPart, side: TwinSide, id: &str) -> Option<(usize, usize)> {
    let side = usize::from(matches!(side, TwinSide::B));
    let start = side_index(part.index(), side);
    let relative = PARAMETERS[start..start + SIDE]
        .iter()
        .position(|param| param.id.get(5..) == Some(id))?;
    Some((start + relative, relative))
}

/// Format a side control using Nota Twin's pinned percentage and stepped readouts.
pub fn side_value_text(part: TwinPart, side: TwinSide, id: &str, value: f32) -> Option<String> {
    let (_, relative) = side_parameter(part, side, id)?;
    let levels = side_levels(relative);
    if levels == 0 {
        return Some(format!("{:.0}%", value * 100.0));
    }
    Some((steps(value, f32::from(levels - 1)) + 1).to_string())
}

/// Params-free TWN1 payload carried by Twin presets, separate from the sound controls.
#[derive(Clone, Debug, PartialEq)]
pub struct PresetPatterns(std::sync::Arc<[u8]>);

impl PresetPatterns {
    pub const SIZE: usize = 12 + PATTERN_HEADER + PATTERNS * PATTERN_BYTES;

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, InstrumentError> {
        if bytes.len() != Self::SIZE || layout(&bytes)?.patterns != Some(12..Self::SIZE) {
            return Err(InstrumentError::Invalid("Twin pattern preset"));
        }
        Patterns::validate(&bytes[12..])?;
        Ok(Self(bytes.into()))
    }

    /// Read a saved state as a preset: its controls go to `values`. A state without patterns
    /// returns `None`, so that the instrument keeps its own.
    pub fn read(state: &[u8], values: &mut [f32]) -> Result<Option<Self>, InstrumentError> {
        let incoming = layout(state)?;
        let legacy = incoming.count() == LEGACY_COUNT;
        let mut next = default_values();
        if values.len() != COUNT {
            return Err(InstrumentError::Invalid("Twin preset parameters"));
        }
        if !legacy {
            next.copy_from_slice(values);
        }
        apply_parameters(&mut next, &state[incoming.params], legacy);
        let patterns = incoming
            .patterns
            .map(|range| Patterns::read(Some(&state[range]), legacy))
            .transpose()?
            .map(|patterns| Self::from_bytes(TwinProgram::encode_state(&[], &patterns)))
            .transpose()?;
        values.copy_from_slice(&next);
        Ok(patterns)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

/// A native TWN1 program with byte-preserving edits to its known fields.
pub struct TwinProgram {
    bytes: Vec<u8>,
    edited: bool,
}

/// Reads what Twin::setState reads (Twin.cpp 757-804 and TwinSeq.cpp 86-107).
pub(crate) fn recover_state(bytes: &[u8]) -> Option<Vec<u8>> {
    if read_state(Some(bytes)).is_ok() {
        return None;
    }
    let mut reader = Reader(bytes);
    if reader.take(4) != Some(b"TWN1") {
        return Some(Vec::new());
    }
    let Some(count) = reader.u32().map(|count| count as usize) else {
        return Some(Vec::new());
    };
    // Patterns follow the declared controls. Damaged ones leave the empty pattern set, so the
    // state needs only the controls that are left (a valid pattern block is never damaged here).
    let stored = count.min(reader.0.len() / 4);
    let controls = reader.take(stored * 4)?;
    let mut values = default_values();
    apply_parameters(&mut values, controls, count == LEGACY_COUNT);
    let mut state = b"TWN1".to_vec();
    state.extend((COUNT as u32).to_le_bytes());
    state.extend(values.into_iter().flat_map(f32::to_le_bytes));
    Some(checked([state], |bytes| read_state(Some(bytes)).is_ok()))
}

impl TwinProgram {
    pub fn from_instrument(
        document: &ndms_project::ProjectDocument,
        instrument: &serde_json::Value,
    ) -> Result<Self, InstrumentError> {
        if instrument["kind"].as_i64() != Some(i64::from(REGISTRATION.kind)) {
            return Err(InstrumentError::Invalid(
                "track has no top-level Twin instrument",
            ));
        }
        let state = crate::load_state(document, instrument)?;
        Self::read(state.as_deref())
    }

    pub fn read(state: Option<&[u8]>) -> Result<Self, InstrumentError> {
        if let Some(bytes) = state
            && let Some(range) = layout(bytes)?.patterns
        {
            Patterns::validate(&bytes[range])?;
        }
        Ok(Self {
            bytes: state.unwrap_or(b"TWN1\0\0\0\0").to_vec(),
            edited: false,
        })
    }

    /// The state as it stands, for the previews that decode it themselves.
    pub fn state(&self) -> &[u8] {
        &self.bytes
    }

    pub fn edited_state(&self) -> Option<&[u8]> {
        self.edited.then_some(self.bytes.as_slice())
    }

    pub fn capture_state(&self) -> Result<Vec<u8>, InstrumentError> {
        let (values, patterns) = read_state(Some(&self.bytes))?;
        Ok(Self::encode_state(&values, &patterns))
    }

    pub fn preset_patterns(&self) -> Result<PresetPatterns, InstrumentError> {
        let (_, patterns) = read_state(Some(&self.bytes))?;
        PresetPatterns::from_bytes(Self::encode_state(&[], &patterns))
    }

    /// Apply sound controls and, only for a full user preset, the pattern bank.
    /// Leave extensions beyond the known pattern bank untouched.
    pub fn apply_preset(
        &mut self,
        values: &[Option<f32>],
        patterns: Option<&PresetPatterns>,
    ) -> Result<(), InstrumentError> {
        if values.len() != COUNT || values.iter().flatten().any(|v| !(0.0..=1.0).contains(v)) {
            return Err(InstrumentError::Invalid("Twin preset parameters"));
        }
        let writes = values
            .iter()
            .enumerate()
            .filter_map(|(i, value)| value.map(|v| (i, v)))
            .collect::<Vec<_>>();
        self.write_parameters(&writes)?;
        patterns.map_or(Ok(()), |patterns| self.load_patterns(patterns))
    }

    /// Replace the pattern bank and leave the controls alone.
    pub fn load_patterns(&mut self, patterns: &PresetPatterns) -> Result<(), InstrumentError> {
        self.expand_parameters()?;
        let start = self.pattern_block()?.start;
        let block = &patterns.bytes()[12..];
        self.replace_bytes(start..start + block.len(), block);
        Ok(())
    }

    pub fn restored_state(&self, state: &[u8]) -> Result<Option<Vec<u8>>, InstrumentError> {
        if !state.starts_with(b"TWN1") {
            return Ok(None);
        }
        let incoming = layout(state)?;
        let (mut values, current_patterns) = read_state(Some(&self.bytes))?;
        let legacy = incoming.count() == LEGACY_COUNT;
        if legacy {
            values = default_values();
        }
        apply_parameters(&mut values, &state[incoming.params], legacy);
        let patterns = incoming
            .patterns
            .map(|range| Patterns::read(Some(&state[range]), legacy))
            .transpose()?;
        let state = Self::encode_state(&values, patterns.as_ref().unwrap_or(&current_patterns));
        Ok(Some(state))
    }

    fn encode_state(values: &[f32], patterns: &Patterns) -> Vec<u8> {
        let mut bytes = b"TWN1".to_vec();
        bytes.extend((values.len() as u32).to_le_bytes());
        bytes.extend(values.iter().copied().flat_map(f32::to_le_bytes));
        let patterns = patterns.encode();
        bytes.extend((patterns.len() as u32).to_le_bytes());
        bytes.extend(patterns);
        bytes
    }

    pub fn edit_pattern_action(
        &mut self,
        pattern: usize,
        action: i32,
        arg: i32,
        value: f32,
    ) -> Result<(), InstrumentError> {
        if !value.is_finite() {
            return Err(InstrumentError::Invalid("Twin pattern action value"));
        }
        let (_, mut patterns) = read_state(Some(&self.bytes))?;
        let before = patterns.encode();
        let selected = patterns
            .0
            .get_mut(pattern)
            .ok_or(InstrumentError::Invalid("Twin pattern index"))?;
        let bounded =
            |index: i32, end: usize| usize::try_from(index).ok().filter(|&index| index < end);
        let step = |index| bounded(index, STEPS);
        let lane = |index| bounded(index, LANES);
        let velocity = || (value * 127.0).round().clamp(1.0, 127.0) as u8;
        match action {
            1 => selected.length = arg.clamp(1, STEPS as i32) as usize,
            2 | 8 => {
                if let Some(index) = step(arg) {
                    selected.steps[index].count = 0;
                }
            }
            3 | 4 => {
                let pitch = (arg & 0xff) as u8;
                if let Some(index) = step(arg >> 8).filter(|_| pitch <= 127) {
                    let row = &mut selected.steps[index];
                    if action == 3 {
                        if row.count < NOTES && !row.notes[..row.count].contains(&pitch) {
                            row.notes[row.count] = pitch;
                            row.count += 1;
                        }
                        if value > 0.0 {
                            row.velocity = f32::from(velocity()) / 127.0;
                        }
                    } else {
                        let mut kept = 0;
                        for i in 0..row.count {
                            if row.notes[i] != pitch {
                                row.notes[kept] = row.notes[i];
                                kept += 1;
                            }
                        }
                        row.count = kept;
                    }
                }
            }
            5 => {
                if let Some(index) = step(arg) {
                    selected.steps[index].velocity = f32::from(velocity()) / 127.0;
                }
            }
            6 => {
                if let Some(index) = step(arg) {
                    selected.steps[index].gate = if value > 1.0 {
                        TIE
                    } else {
                        (value * 100.0).round().clamp(1.0, 100.0) as u8
                    };
                }
            }
            9 => {
                if let Some(index) = bounded(arg, PATTERNS) {
                    patterns.0[index] = Pattern::default();
                }
            }
            10 => {
                if let (Some(source), Some(dest)) =
                    (bounded(arg >> 8, PATTERNS), bounded(arg & 0xff, PATTERNS))
                {
                    patterns.0[dest] = patterns.0[source].clone();
                }
            }
            11 => {
                if let Some(index) = lane(arg >> 16) {
                    selected.lanes[index].target = bounded(arg & 0xffff, COUNT);
                }
            }
            12 => {
                if let Some(index) = lane(arg) {
                    selected.lanes[index].smooth = value >= 0.5;
                }
            }
            13 => {
                if let (Some(index), Some(step)) = (lane(arg >> 8), step(arg & 0xff)) {
                    selected.lanes[index].values[step] = if value < 0.0 {
                        UNSET
                    } else {
                        (value.clamp(0.0, 1.0) * 65534.0).round() as u16
                    };
                }
            }
            15 => {
                if let Some(index) = lane(arg) {
                    selected.lanes[index] = Lane::default();
                }
            }
            _ => return Ok(()),
        }
        self.write_pattern_changes(&before, &patterns)
    }

    pub fn record_pattern_steps(
        &mut self,
        pattern: usize,
        steps: Vec<(usize, Vec<u8>, u8)>,
    ) -> Result<(), InstrumentError> {
        if steps.is_empty() {
            return Ok(());
        }
        let (_, mut patterns) = read_state(Some(&self.bytes))?;
        let before = patterns.encode();
        let selected = patterns
            .0
            .get_mut(pattern)
            .ok_or(InstrumentError::Invalid("Twin pattern index"))?;
        for (index, notes, velocity) in steps {
            let row = selected
                .steps
                .get_mut(index)
                .ok_or(InstrumentError::Invalid("Twin step index"))?;
            if notes.len() > NOTES
                || notes.iter().any(|&note| note > 127)
                || !(1..=127).contains(&velocity)
            {
                return Err(InstrumentError::Invalid("Twin pattern step"));
            }
            row.count = notes.len();
            row.notes[..row.count].copy_from_slice(&notes);
            row.velocity = f32::from(velocity) / 127.0;
        }
        self.write_pattern_changes(&before, &patterns)
    }

    fn write_pattern_changes(
        &mut self,
        before: &[u8],
        patterns: &Patterns,
    ) -> Result<(), InstrumentError> {
        let after = patterns.encode();
        if before == after {
            return Ok(());
        }
        self.expand_parameters()?;
        let start = self.pattern_block()?.start;
        // Keep native bytes outside the edited step or lane, including any extensions.
        let mut offset = PATTERN_HEADER;
        let mut write = |len| {
            let end = offset + len;
            if before[offset..end] != after[offset..end] {
                self.replace_bytes(start + offset..start + end, &after[offset..end]);
            }
            offset = end;
        };
        for _ in 0..PATTERNS {
            write(1);
            for _ in 0..STEPS {
                write(STEP_BYTES);
            }
            for _ in 0..LANES {
                write(MOTION_BYTES);
            }
        }
        Ok(())
    }

    fn pattern_block(&mut self) -> Result<Range<usize>, InstrumentError> {
        let layout = layout(&self.bytes)?;
        if let Some(range) = layout.patterns {
            return Ok(range);
        }
        let block = Patterns::default().encode();
        let at = layout.params.end;
        let start = at + 4;
        // Older states may omit the size field or contain an explicit zero.
        self.bytes.splice(
            at..start.min(self.bytes.len()),
            (block.len() as u32)
                .to_le_bytes()
                .into_iter()
                .chain(block.iter().copied()),
        );
        self.edited = true;
        Ok(start..start + block.len())
    }

    pub fn parameters(&self) -> Result<Vec<f32>, InstrumentError> {
        parameter_values(Some(&self.bytes))
    }

    pub(crate) fn with_parameter_value(
        mut self,
        index: usize,
        value: f32,
    ) -> Result<Vec<u8>, InstrumentError> {
        if index >= PARAMETERS.len() {
            return Err(InstrumentError::Invalid("Twin parameter index"));
        }
        if layout(&self.bytes)?.count() >= COUNT {
            self.bytes[8 + index * 4..12 + index * 4].copy_from_slice(&value.to_le_bytes());
        } else {
            self.write_parameters(&[(index, value)])?;
        }
        Ok(self.bytes)
    }

    /// Keep empty slots and gaps so the editor can address all four lanes by number.
    pub fn motion_lanes(&self, pattern: u8) -> Result<[MotionLane; LANES], InstrumentError> {
        let index = pattern_index(pattern)?;
        let (_, patterns) = read_state(Some(&self.bytes))?;
        Ok(patterns.0[index].lanes.each_ref().map(|lane| MotionLane {
            target: lane.target,
            smooth: lane.smooth,
            values: lane
                .values
                .map(|v| (v != UNSET).then_some(f32::from(v) / 65534.)),
        }))
    }

    pub fn pattern(&self, pattern: u8) -> Result<TwinPattern, InstrumentError> {
        let index = pattern_index(pattern)?;
        let (values, patterns) = read_state(Some(&self.bytes))?;
        let pattern = &patterns.0[index];
        Ok(TwinPattern {
            steps: pattern.steps[..pattern.length]
                .iter()
                .map(|step| TwinStep {
                    notes: step.notes[..step.count].to_vec(),
                    velocity: (step.velocity * 127.0).round() as u8,
                    gate: step.gate,
                })
                .collect(),
            motion: pattern
                .lanes
                .iter()
                .filter_map(|lane| {
                    let target = lane.target?;
                    Some(TwinMotion {
                        target,
                        id: PARAMETERS.get(target)?.id,
                        occupied_steps: lane.values[..pattern.length]
                            .iter()
                            .filter(|&&value| value != UNSET)
                            .count(),
                        smooth: lane.smooth,
                    })
                })
                .collect(),
            sequencer_on: values[Global::GSeqOn as usize] >= 0.5,
            arpeggiator: values[Global::GSeqKind as usize] >= 0.5,
        })
    }

    pub fn replace_pattern(
        &mut self,
        pattern: u8,
        rows: &[TwinStep],
        play: bool,
    ) -> Result<(), InstrumentError> {
        let index = pattern_index(pattern)?;
        if rows.is_empty() || rows.len() > STEPS {
            return Err(InstrumentError::Invalid(
                "Twin pattern requires 1 to 64 steps",
            ));
        }
        for row in rows {
            if row.notes.len() > NOTES
                || !(1..=127).contains(&row.velocity)
                || !(1..=TIE).contains(&row.gate)
                || row
                    .notes
                    .iter()
                    .enumerate()
                    .any(|(i, &pitch)| pitch > 127 || row.notes[..i].contains(&pitch))
            {
                return Err(InstrumentError::Invalid("Twin pattern step"));
            }
        }
        if play {
            self.write_parameters(&[
                (Global::GSeqOn as usize, 1.0),
                (Global::GSeqPattern as usize, f32::from(pattern) / 7.0),
            ])?;
        }
        let range = self.pattern_block()?;
        let start = range.start + PATTERN_HEADER + index * PATTERN_BYTES;
        self.replace_bytes(start..start + 1, &[rows.len() as u8]);
        for (index, row) in rows.iter().enumerate() {
            let at = start + 1 + index * STEP_BYTES;
            let mut bytes: [u8; STEP_BYTES] = self.bytes[at..at + STEP_BYTES].try_into().unwrap();
            bytes[0] = row.notes.len() as u8;
            bytes[1..1 + row.notes.len()].copy_from_slice(&row.notes);
            bytes[STEP_BYTES - 2] = row.velocity;
            bytes[STEP_BYTES - 1] = row.gate;
            self.replace_bytes(at..at + STEP_BYTES, &bytes);
        }
        Ok(())
    }

    pub fn set_morph_side(
        &mut self,
        part: TwinPart,
        side: TwinSide,
        values: &[(String, f32)],
    ) -> Result<(), InstrumentError> {
        let mut writes = Vec::with_capacity(values.len());
        for (id, value) in values {
            let (index, _) = side_parameter(part, side, id)
                .ok_or(InstrumentError::Invalid("unknown Twin side parameter"))?;
            if !(0.0..=1.0).contains(value) || writes.iter().any(|(seen, _)| *seen == index) {
                return Err(InstrumentError::Invalid(
                    "invalid or duplicate Twin side value",
                ));
            }
            writes.push((index, *value));
        }
        self.write_parameters(&writes)
    }

    pub fn copy_side(
        &mut self,
        part: TwinPart,
        operation: TwinCopy,
    ) -> Result<(), InstrumentError> {
        self.copy_range(
            side_index(part.index(), 0),
            side_index(part.index(), 1),
            SIDE,
            operation,
        )
    }

    pub fn copy_part(&mut self, operation: TwinCopy) -> Result<(), InstrumentError> {
        let lower = part_parameter_range(TwinPart::Lower);
        let upper = part_parameter_range(TwinPart::Upper);
        self.copy_range(lower.start, upper.start, lower.len(), operation)
    }

    pub fn routes(&self, part: TwinPart) -> Result<Vec<TwinRoute>, InstrumentError> {
        let (values, _) = read_state(Some(&self.bytes))?;
        Ok((1..=ROUTES as u8)
            .filter_map(|slot| {
                let [source, destination, a, b] = route_indexes(part, slot);
                let source = (values[source] * 63.0).round() as u8;
                let destination = (values[destination] * 255.0).round() as u8;
                (source > 0 && destination > 0).then_some(TwinRoute {
                    slot,
                    source,
                    destination,
                    depth_a: (values[a] - 0.5) * 2.0,
                    depth_b: (values[b] - 0.5) * 2.0,
                })
            })
            .collect())
    }

    pub fn set_route(
        &mut self,
        part: TwinPart,
        slot: Option<u8>,
        source: u8,
        destination: u8,
        depth_a: f32,
        depth_b: f32,
    ) -> Result<u8, InstrumentError> {
        if source == 0
            || usize::from(source) >= TWIN_ROUTE_SOURCES.len()
            || destination == 0
            || usize::from(destination) >= TWIN_ROUTE_DESTINATIONS.len()
            || !(-1.0..=1.0).contains(&depth_a)
            || !(-1.0..=1.0).contains(&depth_b)
        {
            return Err(InstrumentError::Invalid("Twin modulation route"));
        }
        let slot = match slot {
            Some(slot) => slot,
            None => {
                let routes = self.routes(part)?;
                (1..=ROUTES as u8)
                    .find(|slot| !routes.iter().any(|route| route.slot == *slot))
                    .ok_or(InstrumentError::Invalid("Twin modulation matrix is full"))?
            }
        };
        self.write_route(
            part,
            TwinRoute {
                slot,
                source,
                destination,
                depth_a,
                depth_b,
            },
        )?;
        Ok(slot)
    }

    pub fn remove_route(&mut self, part: TwinPart, slot: u8) -> Result<(), InstrumentError> {
        self.write_route(
            part,
            TwinRoute {
                slot,
                source: 0,
                destination: 0,
                depth_a: 0.0,
                depth_b: 0.0,
            },
        )
    }

    /// Convert the pattern's notes and playable motion, then turn off the sequencer.
    pub fn pattern_to_clip(&mut self, index: u8) -> Result<TwinClip, InstrumentError> {
        let clip = self.clip_for_pattern(index)?;
        self.write_parameters(&[(Global::GSeqOn as usize, 0.0)])?;
        Ok(clip)
    }

    pub fn can_convert_pattern(&self, index: u8) -> bool {
        self.clip_for_pattern(index).is_ok()
    }

    pub fn clip_pitch_range(&self) -> Result<Option<Range<u8>>, InstrumentError> {
        let (values, _) = read_state(Some(&self.bytes))?;
        Ok(clip_pitch_range(&values))
    }

    fn clip_for_pattern(&self, index: u8) -> Result<TwinClip, InstrumentError> {
        let pattern = self.pattern(index)?;
        let (values, patterns) = read_state(Some(&self.bytes))?;
        let value = |param: Global| values[param as usize];
        // Why a clip would not sound as the sequencer does: TwinPatterns.cs:235-276 at ea4778c2.
        let mut notes = pattern.steps.iter().flat_map(|step| &step.notes);
        let blocked = match clip_pitch_range(&values) {
            Some(range) => notes
                .any(|pitch| !range.contains(pitch))
                .then_some("a clip would play different parts: a step is across the split key"),
            None if steps(value(Global::GMode), 2.0) == 1 => Some(
                "a clip would play different parts: both in Layer, where the sequencer plays one",
            ),
            None => Some(
                "a clip would play different parts: one per key in Split, not both as the sequencer",
            ),
        };
        if let Some(reason) = blocked {
            return Err(InstrumentError::Invalid(reason));
        }
        let beat =
            [1.0, 0.5, 1.0 / 3.0, 0.25, 1.0 / 6.0, 0.125][steps(value(Global::GSeqRate), 5.0)];
        let swing = f64::from(value(Global::GSeqSwing) * 0.5) * beat;
        let on = |index: usize| index as f64 * beat + if index % 2 == 1 { swing } else { 0.0 };
        let mut length = pattern.steps.len() as f64 * beat;
        let mut notes = Vec::new();
        for (index, step) in pattern.steps.iter().enumerate() {
            for &pitch in &step.notes {
                let tied = |index: usize| {
                    pattern.steps[index].gate == TIE && pattern.steps[index].notes.contains(&pitch)
                };
                if index > 0 && tied(index - 1) {
                    continue;
                }
                let mut last = index;
                while tied(last)
                    && pattern
                        .steps
                        .get(last + 1)
                        .is_some_and(|next| next.notes.contains(&pitch))
                {
                    last += 1;
                }
                let gate = pattern.steps[last].gate.min(100);
                let mut end = on(last) + f64::from(gate) * 0.01 * beat;
                if let Some(next) = pattern.steps[last + 1..]
                    .iter()
                    .position(|step| step.notes.contains(&pitch))
                {
                    end = end.min(on(last + 1 + next));
                }
                length = length.max(end);
                notes.push(TwinClipNote {
                    pitch,
                    start: on(index),
                    length: end - on(index),
                    velocity: f32::from(step.velocity) / 127.0,
                });
            }
        }
        let mut motion: Vec<TwinClipMotion> = Vec::new();
        let raw = &patterns.0[usize::from(index)];
        for lane in &raw.lanes {
            let Some(target) = lane.target.filter(|&target| target < PARAMETERS.len()) else {
                continue;
            };
            if lane.values[..raw.length]
                .iter()
                .all(|&value| value == UNSET)
            {
                continue;
            }
            if !super::automation::motion_target(target) {
                return Err(InstrumentError::Unsupported(
                    "Twin motion parameter is unavailable for playback",
                ));
            }
            let id = PARAMETERS[target].id;
            let baked = TwinClipMotion {
                id,
                points: motion_points(lane, raw.length, beat, on, length, values[target]),
            };
            // The native converter replaces the same target each time it occurs.
            if let Some(previous) = motion.iter_mut().find(|previous| previous.id == id) {
                *previous = baked;
            } else {
                motion.push(baked);
            }
        }
        Ok(TwinClip {
            length,
            notes,
            motion,
        })
    }

    fn write_route(&mut self, part: TwinPart, route: TwinRoute) -> Result<(), InstrumentError> {
        if !(1..=ROUTES as u8).contains(&route.slot) {
            return Err(InstrumentError::Invalid(
                "Twin modulation slot must be 1 to 64",
            ));
        }
        let indexes = route_indexes(part, route.slot);
        let values = [
            f32::from(route.source) / 63.0,
            f32::from(route.destination) / 255.0,
            0.5 + route.depth_a * 0.5,
            0.5 + route.depth_b * 0.5,
        ];
        self.write_parameters(&std::array::from_fn::<_, 4, _>(|index| {
            (indexes[index], values[index])
        }))
    }

    fn copy_range(
        &mut self,
        a: usize,
        b: usize,
        len: usize,
        op: TwinCopy,
    ) -> Result<(), InstrumentError> {
        let (values, _) = read_state(Some(&self.bytes))?;
        let mut writes = Vec::with_capacity(len * 2);
        for offset in 0..len {
            if op != TwinCopy::SecondToFirst {
                writes.push((b + offset, values[a + offset]));
            }
            if op != TwinCopy::FirstToSecond {
                writes.push((a + offset, values[b + offset]));
            }
        }
        self.write_parameters(&writes)
    }

    fn write_parameters(&mut self, writes: &[(usize, f32)]) -> Result<(), InstrumentError> {
        let (values, _) = read_state(Some(&self.bytes))?;
        let mut writes = writes
            .iter()
            .copied()
            .filter(|(index, value)| values[*index] != *value)
            .peekable();
        if writes.peek().is_none() {
            return Ok(());
        }
        self.expand_parameters()?;
        for (index, value) in writes {
            self.replace_bytes(8 + 4 * index..12 + 4 * index, &value.to_le_bytes());
        }
        Ok(())
    }

    fn expand_parameters(&mut self) -> Result<(), InstrumentError> {
        let layout = layout(&self.bytes)?;
        let count = layout.count();
        if count < COUNT {
            let legacy = count == LEGACY_COUNT;
            let mut out = Vec::with_capacity(self.bytes.len() + (COUNT - count) * 4);
            out.extend(b"TWN1");
            out.extend((COUNT as u32).to_le_bytes());
            for param in PARAMETERS {
                out.extend(param.default.to_le_bytes());
            }
            let tail = layout.params.end;
            for (index, bytes) in self.bytes[layout.params].chunks_exact(4).enumerate() {
                let index = if legacy { from_legacy(index) } else { index };
                out[8 + 4 * index..12 + 4 * index].copy_from_slice(bytes);
            }
            out.extend(&self.bytes[tail..]);
            if legacy && layout.patterns.is_some() {
                let start = 12 + COUNT * 4 + PATTERN_HEADER + MOTION_OFFSET;
                for pattern in 0..PATTERNS {
                    for lane in 0..LANES {
                        let at = start + pattern * PATTERN_BYTES + lane * MOTION_BYTES;
                        let target = i16::from_le_bytes(out[at..at + 2].try_into().unwrap());
                        if (0..LEGACY_COUNT as i16).contains(&target) {
                            let target = from_legacy(target as usize) as i16;
                            out[at..at + 2].copy_from_slice(&target.to_le_bytes());
                        }
                    }
                }
            }
            self.bytes = out;
        }
        Ok(())
    }

    fn replace_bytes(&mut self, range: Range<usize>, bytes: &[u8]) {
        if self.bytes[range.clone()] != *bytes {
            self.bytes[range].copy_from_slice(bytes);
            self.edited = true;
        }
    }
}

fn motion_points(
    lane: &Lane,
    steps: usize,
    step_beats: f64,
    onset: impl Fn(usize) -> f64,
    length: f64,
    knob: f32,
) -> Vec<(f64, f32)> {
    let mut points = Vec::new();
    let pattern_end = onset(steps);
    let decode = |step, unset| match lane.values[step] {
        UNSET => unset,
        value => f32::from(value) / 65534.0,
    };
    for step in 0..steps {
        let start = onset(step);
        let next = if step + 1 < steps {
            onset(step + 1)
        } else {
            pattern_end.min(length)
        };
        let hold = start.max(next - MOTION_EDGE);
        let value = decode(step, knob);
        points.push((start, value));
        if lane.values[step] == UNSET || !lane.smooth {
            points.push((hold, value));
            continue;
        }
        let target = decode((step + 1) % steps, value);
        let glide_end = start + step_beats;
        if glide_end < hold {
            points.push((glide_end, target));
            points.push((hold, target));
        } else {
            points.push((
                hold,
                value + (target - value) * ((hold - start) / step_beats) as f32,
            ));
        }
    }
    if length > pattern_end + MOTION_EDGE {
        let first = decode(0, knob);
        points.push((pattern_end, first));
        points.push((length, first));
    }
    points
}

fn clip_pitch_range(values: &[f32]) -> Option<Range<u8>> {
    let mode = steps(values[Global::GMode as usize], 2.0);
    let target = steps(values[Global::GSeqTarget as usize], 2.0);
    let split = steps(values[Global::GSplitKey as usize], 127.0) as u8;
    match (mode, target) {
        (1, 0 | 1) | (2, 2) => None,
        (2, 0) => Some(0..split),
        (2, 1) => Some(split..128),
        _ => Some(0..128),
    }
}

fn pattern_index(pattern: u8) -> Result<usize, InstrumentError> {
    let pattern = usize::from(pattern);
    (pattern < PATTERNS)
        .then_some(pattern)
        .ok_or(InstrumentError::Invalid("Twin pattern index"))
}

fn route_indexes(part: TwinPart, slot: u8) -> [usize; 4] {
    let part = part.index();
    let offset = usize::from(slot - 1);
    let source = part_index(part) + ROUTE_START + offset * 2;
    [
        source,
        source + 1,
        side_index(part, 0) + SIDE_HEAD + offset,
        side_index(part, 1) + SIDE_HEAD + offset,
    ]
}
