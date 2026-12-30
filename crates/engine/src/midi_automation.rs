// SPDX-License-Identifier: AGPL-3.0-only
// MIDI automation piece playback adapted from Nota's MidiDevice.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_midi_effects::MidiEffectKind;
use ndms_mixer::{Automation, Point};
use ndms_project::ProjectDocument;
use ndms_racks::{RackKind, RackState};
use serde_json::Value;

use crate::{
    RenderError,
    host_call::HostCall,
    instrument_automation::{AutomationClock, Grid},
};

#[derive(Clone, Copy)]
pub(crate) enum Sampling {
    /// Live input on a stopped transport reads every lane at the parked beat.
    Parked(f64),
    BlockStart,
    SongGrid,
}

#[derive(Default)]
pub(crate) struct MidiAutomation {
    lanes: Vec<Lane>,
    cv: std::collections::BTreeMap<usize, [f32; 2]>,
    pub(crate) rack_bounds: RackMidiBounds,
    /// Lanes that playback leaves out because their control does not move.
    pub(crate) skipped: Vec<String>,
}

/// Chain, slot and parameter of a rack's MIDI child.
type ChildParameter = (usize, usize, usize);

/// Macro values are normalized. MIDI child lanes use the device's own units.
/// Resolve both in the same write order as playback, including reversed ranges.
#[derive(Default)]
pub(crate) struct RackMidiBounds(std::collections::BTreeMap<ChildParameter, [f32; 2]>);

/// The MIDI child that one mapping of a macro moves, and how far. The card's page and a
/// retired control change no note.
fn mapped_child(
    rack: &RackState,
    mapping: &ndms_racks::MacroMapping,
    range: [f32; 2],
) -> Option<(ChildParameter, [f32; 2])> {
    let slot = usize::try_from(-1000 - i64::from(mapping.device)).ok()?;
    let (chain, param) = (mapping.chain as usize, mapping.parameter as usize);
    let child = rack.chains.get(chain)?.midi.get(slot)?;
    let kind = MidiEffectKind::ALL.get(child.kind as usize)?;
    let spec = kind.cv_parameter(param)?;
    let [a, b] = range.map(|v| mapping.value(v).clamp(spec.min, spec.max));
    Some(((chain, slot, param), [a.min(b), a.max(b)]))
}

impl RackMidiBounds {
    /// CV is written after any lane, so a control that has both can take either range.
    pub(crate) fn widen(
        &mut self,
        rack: &RackState,
        child: Option<(usize, usize)>,
        parameter: usize,
        range: [f32; 2],
    ) {
        let mut widen = |key, [lo, hi]: [f32; 2]| {
            let known = self.0.entry(key).or_insert([lo, hi]);
            *known = [known[0].min(lo), known[1].max(hi)];
        };
        if let Some((chain, slot)) = child {
            widen((chain, slot, parameter), range);
            return;
        }
        for mapping in &rack.mappings {
            if mapping.macro_index == parameter as i32
                && let Some((key, range)) = mapped_child(rack, mapping, range)
            {
                widen(key, range);
            }
        }
    }

    pub(crate) fn insert(
        &mut self,
        rack: &RackState,
        child: Option<(usize, usize)>,
        parameter: usize,
        curve: &Automation,
    ) {
        let range = curve_bounds(curve);
        if let Some((chain, slot)) = child {
            self.0.insert((chain, slot, parameter), range);
            return;
        }
        for mapping in &rack.mappings {
            if mapping.macro_index == parameter as i32
                && let Some((key, range)) = mapped_child(rack, mapping, range)
            {
                self.0.insert(key, range);
            }
        }
    }

    pub(crate) fn get(&self, chain: usize, slot: usize, param: usize) -> Option<[f32; 2]> {
        self.0.get(&(chain, slot, param)).copied()
    }
}

struct Lane {
    child: Option<(usize, usize)>,
    parameter: usize,
    curve: Automation,
    driven_by_cv: bool,
}

impl MidiAutomation {
    pub(crate) fn swap_curve(
        &mut self,
        child: Option<(usize, usize)>,
        parameter: usize,
        curve: &mut Automation,
    ) -> bool {
        let Some(lane) = self
            .lanes
            .iter_mut()
            .find(|lane| !lane.driven_by_cv && lane.child == child && lane.parameter == parameter)
        else {
            return false;
        };
        std::mem::swap(&mut lane.curve, curve);
        true
    }

    pub(crate) fn prepare(
        document: &ProjectDocument,
        track: &Value,
        devices: &[Value],
        location: &str,
    ) -> Result<Vec<Self>, RenderError> {
        let invalid =
            || RenderError::InvalidSetting(format!("{location}: invalid MIDI effect automation"));
        let mut groups = Vec::new();
        groups.resize_with(devices.len(), Self::default);
        let lanes = match track.get("automation") {
            None | Some(Value::Null) => return Ok(groups),
            Some(lanes) => lanes.as_array().ok_or_else(invalid)?,
        };
        let mut racks = std::collections::BTreeMap::new();
        for lane in lanes
            .iter()
            .filter(|lane| lane["target"].as_i64() == Some(4))
        {
            let points: Vec<Point> = match &lane["points"] {
                Value::Null => continue,
                rows => serde_json::from_value(rows.clone()).map_err(|_| invalid())?,
            };
            if points.is_empty() {
                continue;
            }
            let host = lane["deviceIndex"].as_i64().ok_or_else(invalid)?;
            let (index, child) = match lane["chain"].as_u64() {
                Some(chain) if host <= -1000 => {
                    let slot = lane["slot"]
                        .as_i64()
                        .and_then(|slot| (-1000_i64).checked_sub(slot))
                        .and_then(|slot| usize::try_from(slot).ok())
                        .ok_or_else(invalid)?;
                    (
                        usize::try_from(-1000 - host).map_err(|_| invalid())?,
                        Some((chain as usize, slot)),
                    )
                }
                Some(_) if host == -1 => continue,
                None if lane["chain"].is_null()
                    && lane["slot"].is_null()
                    && lane["chainUid"].is_null() =>
                {
                    (usize::try_from(host).map_err(|_| invalid())?, None)
                }
                _ => return Err(invalid()),
            };
            let suppressed = match lane.get("suppressRead") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(value)) => *value,
                _ => return Err(invalid()),
            };
            // Saved lanes can outlive a removed device or parameter.
            let Some(device) = devices.get(index) else {
                continue;
            };
            let parameter = lane["paramIndex"]
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or_else(invalid)?;
            if suppressed || device["bypassed"].as_bool() == Some(true) {
                continue;
            }
            let mut kind = device["kind"].as_i64();
            if let Some((chain, slot)) = child {
                if kind != Some(6) {
                    continue;
                }
                if let std::collections::btree_map::Entry::Vacant(entry) = racks.entry(index) {
                    entry.insert(crate::rack::load(
                        document,
                        device,
                        RackKind::Midi,
                        location,
                    )?);
                }
                let Some(device) = racks[&index]
                    .chains
                    .get(chain)
                    .and_then(|chain| chain.midi.get(slot))
                else {
                    continue;
                };
                kind = Some(i64::from(device.kind));
            }
            let moves = match kind {
                Some(7) if child.is_none() => {
                    if device["ndmsCustomDisabled"] == true
                        || parameter >= ndms_custom::MAX_PARAMETERS
                    {
                        continue;
                    }
                    true
                }
                Some(6) if child.is_none() => parameter < 8,
                Some(kind) => MidiEffectKind::ALL
                    .get(kind as usize)
                    .is_some_and(|kind| kind.automation_parameter_playable(parameter)),
                None => false,
            };
            if !moves {
                let control = kind
                    .and_then(|kind| MidiEffectKind::ALL.get(kind as usize))
                    .map_or_else(
                        || format!("Parameter {}", parameter + 1),
                        |kind| crate::skipped::midi_control(*kind, parameter),
                    );
                groups[index].skipped.push(crate::skipped::fixed(
                    &format!("{location}, MIDI effect {}", index + 1),
                    &control,
                    "automation",
                ));
                continue;
            }
            if !valid_points(kind == Some(0) && parameter == 2, &points) {
                return Err(invalid());
            }
            let curve = Automation::new(points).map_err(|_| invalid())?;
            let params = &mut groups[index].lanes;
            if let Some(existing) = params
                .iter_mut()
                .find(|lane| lane.child == child && lane.parameter == parameter)
            {
                existing.curve = curve;
            } else {
                params.push(Lane {
                    child,
                    parameter,
                    curve,
                    driven_by_cv: false,
                });
            }
        }
        Ok(groups)
    }

    pub(crate) fn prepare_rack(&mut self, rack: &RackState) {
        for lane in &self.lanes {
            self.rack_bounds
                .insert(rack, lane.child, lane.parameter, &lane.curve);
        }
    }

    pub(crate) fn reserve_cv(&mut self, parameter: usize, range: [f32; 2]) {
        self.cv.insert(parameter, range);
    }

    /// CV replaces a lane on the same parameter.
    pub(crate) fn bounds(&self, parameter: usize) -> Option<[f32; 2]> {
        if let Some(&range) = self.cv.get(&parameter) {
            return Some(range);
        }
        let lane = self
            .lanes
            .iter()
            .find(|lane| lane.child.is_none() && lane.parameter == parameter)?;
        Some(curve_bounds(&lane.curve))
    }

    pub(crate) fn driven_by_cv(&mut self, child: Option<(usize, usize)>, parameter: usize) {
        if let Some(lane) = self
            .lanes
            .iter_mut()
            .find(|lane| lane.child == child && lane.parameter == parameter)
        {
            lane.driven_by_cv = true;
        }
    }

    /// The pieces of `call` that Nota renders around `frame`: one for every macro lane together
    /// and, inside it, one for each child with lanes of its own.
    pub(crate) fn pieces(
        &self,
        clock: AutomationClock<'_>,
        (frame, beat): (u64, f64),
        mut call: HostCall,
        mut set: impl FnMut(Option<(usize, usize)>, HostCall),
    ) {
        let lanes = || self.lanes.iter().filter(|lane| !lane.driven_by_cv);
        let grid = Grid::new(clock, frame);
        let split = |mut piece: HostCall, child| {
            for lane in lanes().filter(|lane| lane.child == child) {
                let mut span = piece.left(frame);
                let sample = |beat| grid.sample(beat);
                lane.curve
                    .sample_piece(grid.frame, beat, |_| beat, sample, &mut span);
                let start = lane.curve.piece_start(grid.frame, beat, sample);
                piece = HostCall {
                    start: piece.start.max(grid.song_frame(start)),
                    end: frame.saturating_add(span as u64),
                };
            }
            piece
        };
        call = split(call, None);
        set(None, call);
        for lane in lanes().filter(|lane| lane.child.is_some()) {
            set(lane.child, split(call, lane.child));
        }
    }

    pub(crate) fn apply(
        &self,
        (clock, sampling): (AutomationClock<'_>, Sampling),
        frame: u64,
        beat: f64,
        span: &mut usize,
        mut set: impl FnMut(Option<(usize, usize)>, usize, f32),
    ) {
        let grid = Grid::new(clock, frame);
        for lane in self.lanes.iter().filter(|lane| !lane.driven_by_cv) {
            let value = match sampling {
                Sampling::Parked(beat) => lane.curve.value_at(beat),
                Sampling::BlockStart => lane.curve.value_at(beat),
                Sampling::SongGrid => lane.curve.sample_piece(
                    grid.frame,
                    beat,
                    |frame| grid.beat(frame),
                    |beat| grid.sample(beat),
                    span,
                ),
            };
            set(lane.child, lane.parameter, value);
        }
    }
}

pub(crate) fn valid_points(arp_free_rate: bool, points: &[Point]) -> bool {
    let max = if arp_free_rate { 50. } else { 1_000_000. };
    points
        .iter()
        .all(|point| point.beat >= 0. && (-1_000_000.0..=max).contains(&point.value))
        && points.windows(2).all(|pair| pair[0].beat <= pair[1].beat)
}

fn curve_bounds(curve: &Automation) -> [f32; 2] {
    curve
        .points()
        .iter()
        .fold([f32::INFINITY, f32::NEG_INFINITY], |[lo, hi], point| {
            [lo.min(point.value), hi.max(point.value)]
        })
}
