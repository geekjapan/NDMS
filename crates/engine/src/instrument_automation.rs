// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use ndms_instruments::{
    AutomationBounds, Instrument, REGISTRATIONS, named_automation_parameter,
    twin_authoring::{twin_automation_parameter_supported, twin_parameter_index},
};
use ndms_midi_effects::MidiCall;
use ndms_mixer::{Automation, NodeId, Point};
use ndms_project::ProjectDocument;
use ndms_racks::{InstrumentRack, MacroMapping, RackKind, RackState};
use ndms_transport::TempoMap;
use serde_json::Value;

use crate::{
    RenderError, TrackSource, host_call::HostCall, instrument::ClockPoint, rack::TrackInstrument,
};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Address {
    Instrument(usize),
    Macro(usize),
    ChainInstrument(usize, usize),
    PadInstrument(usize, usize, usize),
    ChainMidi(usize, usize, usize),
    ChainEffect(ndms_racks::HostedEffectAddress, u32),
}

impl Address {
    /// Rack MIDI children keep native units. Every other lane is normalized.
    fn bounded(self, value: f32) -> f32 {
        match self {
            // Built-in MIDI and audio effects hold their own units, as setLiveParam receives them.
            Self::ChainMidi(..) | Self::ChainEffect(..) => value,
            _ => value.clamp(0., 1.),
        }
    }

    fn write(self, instrument: &mut TrackInstrument, value: f32) {
        match (self, instrument) {
            (Self::Instrument(index), instrument) => {
                instrument.set_cv_parameter(None, index as u32, value);
            }
            (Self::Macro(index), TrackInstrument::Rack(rack, _)) => rack.set_macro(index, value),
            (Self::ChainInstrument(chain, index), TrackInstrument::Rack(rack, _)) => {
                rack.set_chain_instrument_parameter(chain, index, value);
            }
            (Self::ChainEffect(path, index), TrackInstrument::Rack(rack, _)) => {
                let rack = match path.drum {
                    Some(outer) => rack.nested_drum_mut(outer),
                    None => Some(rack.as_mut()),
                };
                if let Some(rack) = rack {
                    rack.set_chain_parameter(path.chain, path.slot, index, value);
                }
            }
            (Self::ChainMidi(chain, slot, index), TrackInstrument::Rack(rack, _)) => {
                rack.set_chain_midi_parameter(chain, slot, index, value);
            }
            _ => {}
        }
    }
}

struct Lane {
    address: Address,
    curve: Automation,
    applied: Option<f32>,
    can_restart_release: bool,
    twin_pattern: bool,
    rhythm_bank: bool,
    /// The value a rack effect returns to when its lane goes away.
    saved: Option<f32>,
    /// The control acts once and clears itself, so a short pulse must not fall between frames.
    momentary: bool,
}

/// An instrument control driven by CV and the range its cables can reach.
pub(crate) struct Cable {
    /// The rack chain holding a nested Drum rack, when the control is on one of its pads.
    pub(crate) outer: Option<usize>,
    /// Missing for the track's own instrument or its rack macros.
    pub(crate) chain: Option<usize>,
    /// Set when the control belongs to a MIDI effect of that chain.
    pub(crate) midi: Option<usize>,
    pub(crate) parameter: usize,
    pub(crate) range: [f32; 2],
}

pub(crate) struct InstrumentAutomation {
    owns_lanes: bool,
    audio_tail: Option<u64>,
    rhythm_hold_end: f64,
    midi_bounds: crate::midi_automation::RackMidiBounds,
    lanes: Vec<Lane>,
    aurora_bends: Vec<Lane>,
    /// Links that playback leaves out because their control does not move.
    pub(crate) skipped: Vec<String>,
}

impl InstrumentAutomation {
    pub(crate) fn drives_macro(&self, index: usize) -> bool {
        self.lanes
            .iter()
            .any(|lane| lane.address == Address::Macro(index))
    }

    pub(crate) fn drives_chain_effect(
        &self,
        address: ndms_racks::HostedEffectAddress,
        parameter: u32,
    ) -> bool {
        self.lanes
            .iter()
            .any(|lane| lane.address == Address::ChainEffect(address, parameter))
    }

    pub(crate) fn swap_curve(&mut self, address: Address, curve: &mut Automation) -> bool {
        let Some(lane) = self
            .lanes
            .iter_mut()
            .chain(&mut self.aurora_bends)
            .find(|lane| lane.address == address)
        else {
            return false;
        };
        std::mem::swap(&mut lane.curve, curve);
        true
    }

    pub(crate) fn prepare(
        document: &ProjectDocument,
        track: &Value,
        instrument: &TrackInstrument,
        sample_rate: f64,
        location: &str,
    ) -> Result<Self, RenderError> {
        let mut prepared = Self {
            owns_lanes: false,
            audio_tail: None,
            rhythm_hold_end: 0.,
            midi_bounds: Default::default(),
            lanes: Vec::new(),
            aurora_bends: Vec::new(),
            skipped: Vec::new(),
        };
        if let TrackInstrument::Rack(rack, _) = instrument {
            let skipped = &mut prepared.skipped;
            skipped.extend(crate::skipped::macros(location, rack.skipped_macros()));
            rack.visit_nested_drums(|chain, drum| {
                let location = format!("{location}, chain {}", chain + 1);
                skipped.extend(crate::skipped::macros(&location, drum.skipped_macros()));
            });
        }
        if !matches!(
            instrument,
            TrackInstrument::Leaf(_) | TrackInstrument::Rack(..) | TrackInstrument::Custom(_)
        ) {
            return Ok(prepared);
        }
        let kind = track["instrument"]["kind"].as_i64().unwrap_or(0);
        let lanes = track["automation"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|lane| {
                instrument_lane(lane)
                    || (matches!(kind, 3 | 4) && instrument_effect(lane).is_some())
            });
        let mut rack = None;
        let error = |reason| RenderError::InvalidSetting(format!("{location}: {reason}"));
        for lane in lanes {
            prepared.owns_lanes = true;
            let suppress = match &lane["suppressRead"] {
                Value::Null => false,
                Value::Bool(value) => *value,
                _ => return Err(error("invalid instrument automation suppression flag")),
            };
            let points: Vec<Point> = match &lane["points"] {
                Value::Null => continue,
                rows => serde_json::from_value(rows.clone())
                    .map_err(|_| error("invalid instrument automation points"))?,
            };
            if suppress || points.is_empty() {
                continue;
            }
            let midi = lane["target"].as_i64() == Some(4);
            let effect = instrument_effect(lane);
            let id = match &lane["pluginParamId"] {
                _ if midi || effect.is_some() => "",
                Value::String(id) if !id.is_empty() => id,
                Value::String(_) | Value::Null if lane["paramIndex"].as_i64() == Some(-1) => {
                    continue;
                }
                _ => return Err(error("invalid instrument automation parameter ID")),
            };
            if rack.is_none() && matches!(instrument, TrackInstrument::Rack(..)) {
                let rack_kind = if kind == 3 {
                    RackKind::Instrument
                } else {
                    RackKind::Drum
                };
                rack = Some(crate::rack::load(
                    document,
                    &track["instrument"],
                    rack_kind,
                    location,
                )?);
            }
            let mut saved = None;
            let address = if let Some(path) = effect {
                let root = rack.as_ref();
                let rack = match path.drum {
                    Some(outer) => {
                        root.and_then(|r| r.chains.get(outer)?.instrument.payload.rack())
                    }
                    None => root,
                };
                let Some(child) =
                    rack.and_then(|r| r.chains.get(path.chain)?.effects.get(path.slot))
                else {
                    continue;
                };
                let index = lane["paramIndex"]
                    .as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| error("invalid rack audio automation parameter"))?;
                if !child.plugin_id.is_empty()
                    || !matches!(instrument, TrackInstrument::Rack(rack, _)
                    if effect_owner(rack, path).is_some_and(|rack| {
                        rack.supports_chain_parameter(path.chain, path.slot, index)
                    }))
                {
                    prepared.skipped.push(crate::skipped::fixed(
                        &format!("{location}, chain {}", path.chain + 1),
                        &crate::skipped::effect_control(i64::from(child.kind), index),
                        "automation",
                    ));
                    continue;
                }
                let slot = index as usize;
                saved = child.params.get(slot).copied().or_else(|| {
                    ndms_effects::builtin_parameters(u32::try_from(child.kind).ok()?)?
                        .get(slot)
                        .map(|parameter| parameter.default)
                });
                Some(Address::ChainEffect(path, index))
            } else if let Some(chain) = lane["chain"].as_u64() {
                let chain = chain as usize;
                let Some(branch) = rack.as_ref().and_then(|rack| rack.chains.get(chain)) else {
                    continue;
                };
                if midi {
                    let slot = lane["slot"]
                        .as_i64()
                        .and_then(|slot| (-1000_i64).checked_sub(slot))
                        .and_then(|slot| usize::try_from(slot).ok())
                        .ok_or_else(|| error("invalid rack MIDI automation slot"))?;
                    let parameter = lane["paramIndex"]
                        .as_u64()
                        .and_then(|value| usize::try_from(value).ok())
                        .ok_or_else(|| error("invalid rack MIDI automation parameter"))?;
                    let Some(kind) = branch.midi.get(slot).and_then(|child| {
                        ndms_midi_effects::MidiEffectKind::ALL.get(child.kind as usize)
                    }) else {
                        continue;
                    };
                    if !kind.automation_parameter_playable(parameter) {
                        prepared.skipped.push(crate::skipped::fixed(
                            &format!("{location}, chain {}", chain + 1),
                            &crate::skipped::midi_control(*kind, parameter),
                            "automation",
                        ));
                        continue;
                    }
                    if !crate::midi_automation::valid_points(
                        *kind == ndms_midi_effects::MidiEffectKind::Arpeggiator && parameter == 2,
                        &points,
                    ) {
                        return Err(error("invalid rack MIDI automation points"));
                    }
                    Some(Address::ChainMidi(chain, slot, parameter))
                } else {
                    parameter_index(i64::from(branch.instrument.kind), id)
                        .map(|index| Address::ChainInstrument(chain, index))
                }
            } else if let TrackInstrument::Custom(custom) = instrument {
                ndms_custom::instrument_parameter_slot(custom.parameters(), id)
                    .map(Address::Instrument)
            } else if matches!(kind, 3 | 4) {
                parameter_index(kind, id).map(Address::Macro)
            } else {
                parameter_index(kind, id).map(Address::Instrument)
            };
            let Some(address) = address else {
                // A lane for a replaced device remains authored.
                continue;
            };
            let target_kind = match (address, &rack) {
                (Address::ChainInstrument(chain, _), Some(rack)) => {
                    i64::from(rack.chains[chain].instrument.kind)
                }
                _ => kind,
            };
            if target_kind == 18
                && let Address::Instrument(index) | Address::ChainInstrument(_, index) = address
            {
                if !twin_automation_parameter_supported(index) {
                    prepared
                        .skipped
                        .push(crate::skipped::fixed(location, id, "automation"));
                    continue;
                }
                if points
                    .iter()
                    .any(|point| point.beat < 0.0 || !(0.0..=1.0).contains(&point.value))
                    || points.windows(2).any(|pair| pair[0].beat > pair[1].beat)
                {
                    return Err(error("invalid normalized instrument automation points"));
                }
            }
            let curve = Automation::new(points)
                .map_err(|_| error("invalid instrument automation curve"))?;
            if let Some(state) = &rack {
                match address {
                    Address::ChainMidi(chain, slot, index) => {
                        prepared
                            .midi_bounds
                            .insert(state, Some((chain, slot)), index, &curve)
                    }
                    Address::Macro(index) if matches!(instrument, TrackInstrument::Rack(rack, _) if rack.supports_macro(index)) => {
                        prepared.midi_bounds.insert(state, None, index, &curve)
                    }
                    _ => {}
                }
            }
            let target_kind = match (address, &rack) {
                (Address::ChainInstrument(chain, _), Some(rack)) => {
                    i64::from(rack.chains[chain].instrument.kind)
                }
                _ => kind,
            };
            let lanes = if target_kind == 5 && id == "bend" {
                &mut prepared.aurora_bends
            } else {
                &mut prepared.lanes
            };
            if lanes.iter().any(|lane| lane.address == address) {
                return Err(error("duplicate built-in instrument automation parameter"));
            }
            lanes.push(Lane {
                address,
                curve,
                applied: None,
                can_restart_release: false,
                twin_pattern: target_kind == 18 && id == "seq.pattern",
                rhythm_bank: target_kind == 12 && id == "bank",
                saved,
                momentary: target_kind == 8 && id == "reset",
            });
        }
        if !prepared.lanes.is_empty() {
            prepared.measure_tail(instrument, kind, rack.as_ref(), &[], sample_rate);
        }
        Ok(prepared)
    }

    /// A cable can hold any value it reaches for as long as the song plays.
    /// Replace the tail once the modulation graph is known.
    pub(crate) fn reserve_cables(
        &mut self,
        document: &ProjectDocument,
        track: &Value,
        instrument: &TrackInstrument,
        cables: &[Cable],
        sample_rate: f64,
    ) -> Result<(), RenderError> {
        let kind = track["instrument"]["kind"].as_i64().unwrap_or(0);
        let rack = match (instrument, kind) {
            (TrackInstrument::Leaf(_), _) => None,
            (TrackInstrument::Rack(..), 3) => Some(RackKind::Instrument),
            (TrackInstrument::Rack(..), 4) => Some(RackKind::Drum),
            _ => return Ok(()),
        }
        .map(|kind| crate::rack::load(document, &track["instrument"], kind, "CV instrument rack"))
        .transpose()?;
        if let Some(state) = &rack {
            for cable in cables.iter().filter(|cable| cable.outer.is_none()) {
                let child = match (cable.chain, cable.midi) {
                    (Some(chain), Some(slot)) => Some((chain, slot)),
                    (None, _) => None,
                    (Some(_), None) => continue,
                };
                self.midi_bounds
                    .widen(state, child, cable.parameter, cable.range);
            }
        }
        let wired = cables
            .iter()
            .filter(|cable| cable.midi.is_none())
            .map(|cable| {
                let index = cable.parameter;
                let address = match (cable.outer, cable.chain) {
                    (Some(outer), Some(chain)) => Address::PadInstrument(outer, chain, index),
                    (Some(chain), None) | (None, Some(chain)) => {
                        Address::ChainInstrument(chain, index)
                    }
                    (None, None) if rack.is_some() => Address::Macro(index),
                    (None, None) => Address::Instrument(index),
                };
                Ok(Lane {
                    address,
                    curve: held_range(cable.range)?,
                    applied: None,
                    can_restart_release: false,
                    twin_pattern: false,
                    rhythm_bank: false,
                    saved: None,
                    momentary: false,
                })
            })
            .collect::<Result<Vec<_>, RenderError>>()?;
        for lane in &mut self.lanes {
            lane.can_restart_release = false;
        }
        self.rhythm_hold_end = 0.;
        self.measure_tail(instrument, kind, rack.as_ref(), &wired, sample_rate);
        Ok(())
    }

    fn measure_tail(
        &mut self,
        instrument: &TrackInstrument,
        kind: i64,
        rack: Option<&RackState>,
        wired: &[Lane],
        sample_rate: f64,
    ) {
        let lanes: Vec<_> = (self.lanes.iter().enumerate())
            .map(|(origin, lane)| (lane.address, TailLane::new(Some(origin), lane)))
            .chain(
                wired
                    .iter()
                    .map(|lane| (lane.address, TailLane::new(None, lane))),
            )
            .collect();
        let mut restarts = Vec::new();
        let tail = match (instrument, rack) {
            (TrackInstrument::Leaf(leaf), _) => {
                let bounds = lanes
                    .iter()
                    .filter_map(|&(address, lane)| match address {
                        Address::Instrument(index) => Some((index, lane)),
                        _ => None,
                    })
                    .collect();
                Some(leaf_tail(
                    leaf,
                    kind as i32,
                    &bounds,
                    sample_rate,
                    &mut restarts,
                    &mut self.rhythm_hold_end,
                ))
            }
            (TrackInstrument::Rack(rack, _), Some(state)) => Some(rack_tail(
                rack,
                state,
                &lanes,
                sample_rate,
                &mut restarts,
                &mut self.rhythm_hold_end,
            )),
            _ => None,
        };
        // A straight release resumes at its current level. A cable alternating with
        // a bent curve still spends at least half of every cycle falling.
        self.audio_tail = tail.map(|frames| {
            if restarts.contains(&None) {
                frames.saturating_mul(2)
            } else {
                frames
            }
        });
        for origin in restarts.into_iter().flatten() {
            self.lanes[origin].can_restart_release = true;
        }
    }

    pub(crate) fn tail_frames(
        &self,
        instrument: &TrackInstrument,
        max_note_beats: f64,
        last_note: u64,
        tempo: &TempoMap,
        sample_rate: f64,
    ) -> Option<u64> {
        let Some(audio) = self.audio_tail else {
            return instrument.tail_frames(max_note_beats);
        };
        let midi = match instrument {
            TrackInstrument::Rack(rack, _) => rack
                .midi_tail_frames_with(max_note_beats, |chain, slot, param| {
                    self.midi_bounds.get(chain, slot, param)
                })?,
            _ => 0,
        };
        let release = last_note.checked_add(midi)?;
        let mut end = release.checked_add(audio)?;
        if self.rhythm_hold_end > 0. {
            let thaw = tempo.sample_at(self.rhythm_hold_end, sample_rate).ceil() as u64;
            end = end.max(thaw.checked_add(audio)?);
        }
        let mut changes = Vec::new();
        for lane in self.lanes.iter().filter(|lane| lane.can_restart_release) {
            for pair in lane.curve.points().windows(2) {
                if pair[0].value != pair[1].value {
                    let frame = |p: Point| tempo.sample_at(p.beat, sample_rate).ceil() as u64;
                    let stop = frame(pair[1]);
                    if stop > release {
                        changes.push((frame(pair[0]), stop));
                    }
                }
            }
        }
        // A bend introduced after a linear span starts from the current level.
        // Once every voice has stopped a later step cannot bring one back.
        changes.sort_unstable();
        for (start, stop) in changes {
            if start >= end {
                break;
            }
            // A monotone segment can only cross the straight point once.
            // A later switch of exponential mode gets its own interval.
            end = end.max(stop.min(end).checked_add(audio)?);
        }
        end.checked_sub(last_note)
    }

    /// Effects keep their DSP state across an edit, so a lane that is no longer
    /// there would otherwise leave its last value behind.
    pub(crate) fn release_effects_from(&self, previous: &Self, instrument: &mut TrackInstrument) {
        let TrackInstrument::Rack(rack, _) = instrument else {
            return;
        };
        for lane in &previous.lanes {
            if let (Address::ChainEffect(path, index), Some(value)) = (lane.address, lane.saved)
                && lane.applied.is_some()
                && !self.lanes.iter().any(|next| next.address == lane.address)
            {
                set_effect(rack, path, index, value);
            }
        }
    }

    pub(crate) fn driven_by_cv(&mut self, parameter: usize) {
        for lanes in [&mut self.lanes, &mut self.aurora_bends] {
            lanes.retain(|lane| lane.address != Address::Instrument(parameter));
        }
    }

    pub(crate) fn chain_driven_by_cv(
        &mut self,
        chain: usize,
        slot: Option<usize>,
        parameter: usize,
    ) {
        let target = match slot {
            Some(slot) => Address::ChainMidi(chain, slot, parameter),
            None => Address::ChainInstrument(chain, parameter),
        };
        for lanes in [&mut self.lanes, &mut self.aurora_bends] {
            lanes.retain(|lane| lane.address != target);
        }
    }

    pub(crate) fn active(&self) -> bool {
        !self.lanes.is_empty() || !self.aurora_bends.is_empty()
    }

    pub(crate) fn applied(&self, index: usize) -> Option<f32> {
        self.lanes.iter().chain(&self.aurora_bends).find(|lane| {
            matches!(lane.address, Address::Instrument(at) | Address::Macro(at) if at == index)
        })?.applied
    }

    pub(crate) fn fill_aurora_bends(
        &mut self,
        instrument: &mut TrackInstrument,
        clock: AutomationClock<'_>,
        parked: Option<f64>,
        frame: u64,
        span: usize,
        has_events: bool,
    ) {
        const { assert!(crate::MIX_FRAMES <= ndms_instruments::AURORA_BEND_FRAMES) }
        for lane in &mut self.aurora_bends {
            let block = match (lane.address, &mut *instrument) {
                (Address::Instrument(_), TrackInstrument::Leaf(leaf)) => {
                    if !has_events && span > 1 && leaf.active_voices() == Some(0) {
                        let end = parked
                            .unwrap_or_else(|| clock.beat(frame.saturating_add(span as u64 - 1)));
                        lane.applied = Some(lane.curve.value_at(end).clamp(0.0, 1.0));
                        continue;
                    }
                    leaf.aurora_bend_block(span)
                }
                (Address::ChainInstrument(chain, _), TrackInstrument::Rack(rack, _)) => {
                    rack.chain_aurora_bend_block(chain, span)
                }
                _ => None,
            };
            let Some(block) = block else { continue };
            let points = lane.curve.points();
            let last = points.last().unwrap();
            if let Some(beat) = parked {
                block.fill(lane.curve.value_at(beat).clamp(0.0, 1.0));
            } else if points.len() == 1 || clock.beat(frame) >= last.beat {
                block.fill(last.value.clamp(0.0, 1.0));
            } else {
                for (offset, value) in block.iter_mut().enumerate() {
                    let beat = clock.beat(frame.saturating_add(offset as u64));
                    *value = lane.curve.value_at(beat).clamp(0.0, 1.0);
                }
            }
            lane.applied = block.last().copied();
        }
    }

    pub(crate) fn apply(
        &mut self,
        instrument: &mut TrackInstrument,
        clock: AutomationClock<'_>,
        parked: Option<f64>,
        (frame, beat): (u64, f64),
        host_span: usize,
        span: &mut usize,
    ) -> usize {
        let mut ramp = host_span;
        if self.lanes.is_empty() {
            return ramp;
        }
        if let Some(beat) = parked {
            for lane in &mut self.lanes {
                let value = lane.address.bounded(lane.curve.value_at(beat));
                lane.applied = Some(value);
                lane.address.write(instrument, value);
            }
            return ramp;
        }
        let beat = match clock {
            AutomationClock::Song { tempo, .. } if tempo.has_tempo_lane() => clock.beat(frame),
            _ => beat,
        };
        let grid = Grid::new(clock, frame);
        if frame < grid.offset {
            *span = 1;
        }
        let mut grid_beat = None;
        for lane in &mut self.lanes {
            let mut piece = host_span;
            let value = lane.curve.sample_piece(
                grid.frame,
                beat,
                |frame| *grid_beat.get_or_insert_with(|| grid.beat(frame)),
                |beat| grid.sample(beat),
                &mut piece,
            );
            *span = (*span).min(piece);
            if matches!(lane.address, Address::Macro(_)) {
                ramp = ramp.min(piece);
            }
            // Twin reads its pattern lane on the nominal step, independently
            // of swing. Every step rate is a multiple of 1/24 beat. Split at
            // those beats even when a ramp crosses between control samples.
            let value = if lane.twin_pattern {
                let tick = (beat * 24. + 1e-9).floor();
                let next = clock.sample((tick + 1.) / 24.) - frame as f64;
                *span = (*span).min((next - 1e-7).ceil().max(1.) as usize);
                let at = tick / 24.;
                if frame as f64 - clock.sample(at) < 1. - 1e-7 {
                    lane.curve.value_at(at + 1e-7)
                } else {
                    value
                }
            } else {
                value
            };
            // A Reset recorded at another rate or tempo can begin and end between two frames.
            // Play its highest point on the first frame that is not before it.
            let value = if lane.momentary {
                let points = lane.curve.points();
                let passed = points.partition_point(|point| point.beat <= beat + 1e-10);
                points[..passed]
                    .iter()
                    .rev()
                    .take_while(|point| frame as f64 - clock.sample(point.beat) < 1. - 1e-7)
                    .fold(value, |value, point| value.max(point.value))
            } else {
                value
            };
            let value = lane.address.bounded(value);
            lane.applied = Some(value);
            // RhythmMachine samples a bank lane at the unswung grid beat.
            // A seek can start inside the delay before an odd step fires.
            let value = if lane.rhythm_bank {
                let step = (beat * 4. + 1e-9).floor() * 0.25;
                let next = clock.sample(step + 0.25) - frame as f64;
                *span = (*span).min((next - 1e-7).ceil().max(1.) as usize);
                lane.curve.value_at(step + 1e-7).clamp(0., 1.)
            } else {
                value
            };
            lane.address.write(instrument, value);
        }
        ramp
    }
}

// Keep the underlying breakpoints through both levels of rack mapping. Extrema
// alone cannot distinguish a cable from two jacks used at different times.
#[derive(Clone, Copy)]
struct TailLane<'a> {
    /// Index of the authored lane. Missing for a cable.
    origin: Option<usize>,
    points: &'a [Point],
    mappings: [Option<&'a MacroMapping>; 2],
    range: [f32; 2],
}

/// The range as a ramp that outlasts any song, so neither end reads as a held value.
fn held_range([low, high]: [f32; 2]) -> Result<Automation, RenderError> {
    let point = |beat, value| Point {
        beat,
        value,
        curve: 0.,
    };
    Automation::new(vec![point(0., low), point(1e8, high)])
        .map_err(|_| RenderError::InvalidSetting("invalid CV range".into()))
}

impl<'a> TailLane<'a> {
    fn new(origin: Option<usize>, lane: &'a Lane) -> Self {
        let points = lane.curve.points();
        let range = points.iter().fold([1_f32, 0_f32], |[lo, hi], p| {
            let value = p.value.clamp(0., 1.);
            [lo.min(value), hi.max(value)]
        });
        Self {
            origin,
            points,
            mappings: [None; 2],
            range,
        }
    }

    fn mapped(self, mapping: &'a MacroMapping) -> Self {
        let [a, b] = self.range.map(|v| mapping.value(v).clamp(0., 1.));
        Self {
            mappings: [self.mappings[1], Some(mapping)],
            range: [a.min(b), a.max(b)],
            ..self
        }
    }

    fn first(&self) -> f32 {
        self.mappings
            .iter()
            .flatten()
            .fold(self.points[0].value.clamp(0., 1.), |v, m| {
                m.value(v).clamp(0., 1.)
            })
    }
}

type TailLanes<'a> = BTreeMap<usize, TailLane<'a>>;

fn disconnected(mut fields: [Option<TailLane<'_>>; 3]) -> bool {
    if fields.iter().flatten().count() < 2 {
        return false;
    }
    // A constant zero jack or centred depth breaks the circuit. Any ramp
    // with a non-neutral endpoint may conduct for its full interval.
    let mut previous = fields.map(|field| field.map(|f| f.first()));
    loop {
        let mut open = false;
        let mut next = f64::INFINITY;
        for (i, lane) in fields.iter().enumerate() {
            let off = if i == 2 { 0.5 } else { 0. };
            let until = if let Some(lane) = lane {
                next = next.min(lane.points[0].beat);
                Some(lane.first())
            } else {
                previous[i]
            };
            open |= previous[i] == Some(off) && until == Some(off);
        }
        if !open {
            return false;
        }
        if !next.is_finite() {
            return true;
        }
        // Consume both sides of a step together, just as sample_piece does.
        for (i, field) in fields.iter_mut().enumerate() {
            while let Some(lane) = field
                && lane.points[0].beat == next
            {
                previous[i] = Some(lane.first());
                lane.points = &lane.points[1..];
                if lane.points.is_empty() {
                    *field = None;
                }
            }
        }
    }
}

fn leaf_tail(
    leaf: &Instrument,
    kind: i32,
    lanes: &TailLanes<'_>,
    sample_rate: f64,
    restarts: &mut Vec<Option<usize>>,
    rhythm_hold_end: &mut f64,
) -> u64 {
    let mut bounds: AutomationBounds = lanes.iter().map(|(&i, lane)| (i, lane.range)).collect();
    if kind == 15 {
        for source in (109..=144).step_by(3) {
            let fields = [source, source + 1, source + 2].map(|index| lanes.get(&index).copied());
            if disconnected(fields) {
                bounds.insert(source, [0.; 2]);
            }
        }
    }
    let base = leaf.tail_frames_with_automation(&bounds);
    if kind == 12 && base == u64::MAX {
        // A Rhythm macro can hold delay/reverb past the last note. Only a
        // hold still active after the final macro move has no finite tail.
        for (&index, &lane) in lanes.range(85..=92) {
            if lane.origin.is_none() {
                // A cable never settles. Measure the hold from the saved macro.
                bounds.remove(&index);
                continue;
            }
            let last = &lane.points[lane.points.len() - 1..];
            *rhythm_hold_end = rhythm_hold_end.max(last[0].beat);
            let terminal = TailLane {
                points: last,
                ..lane
            }
            .first();
            bounds.insert(index, [terminal; 2]);
        }
        return leaf.tail_frames_with_automation(&bounds);
    }
    for (&index, lane) in lanes {
        if leaf.can_restart_release(index, &bounds) {
            restarts.push(lane.origin);
        }
    }
    if matches!(kind, 1 | 2 | 8 | 9 | 15 | 16 | 17) {
        return base;
    }
    let release = bounds
        .iter()
        .map(|(&index, &[_, peak])| {
            ndms_instruments::automation_release_frames(kind, index, peak, sample_rate)
        })
        .max()
        .unwrap_or(0);
    if kind == 5 {
        // Aurora's preset includes delay and reverb after the envelope.
        base.saturating_add(release)
    } else {
        base.max(release)
    }
}

fn rack_tail<'a>(
    rack: &InstrumentRack,
    state: &'a RackState,
    lanes: &[(Address, TailLane<'a>)],
    sample_rate: f64,
    restarts: &mut Vec<Option<usize>>,
    rhythm_hold_end: &mut f64,
) -> u64 {
    let mut bounds = BTreeMap::<(Option<usize>, usize), TailLanes<'a>>::new();
    let mut nested_midi = BTreeMap::<usize, crate::midi_automation::RackMidiBounds>::new();
    // Resolve the same mappings, in the same write order, as set_macro and apply.
    let mut include = |chain: usize, index: usize, lane: TailLane<'a>| {
        if let Some(drum) = rack.nested_drum(chain) {
            if drum.supports_macro(index)
                && let Some(state) = state.chains[chain].instrument.payload.rack()
            {
                nested_midi
                    .entry(chain)
                    .or_default()
                    .widen(state, None, index, lane.range);
                map_macro(state, index, lane, |pad, param, mapped| {
                    bounds
                        .entry((Some(chain), pad))
                        .or_default()
                        .insert(param, mapped);
                });
            }
        } else {
            bounds.entry((None, chain)).or_default().insert(index, lane);
        }
    };
    let mut pads = Vec::new();
    for &(address, lane) in lanes {
        match address {
            Address::ChainInstrument(chain, index) => include(chain, index, lane),
            Address::Macro(index) if rack.supports_macro(index) => {
                map_macro(state, index, lane, &mut include);
            }
            Address::PadInstrument(outer, pad, index) => pads.push((outer, pad, index, lane)),
            _ => {}
        }
    }
    for (outer, pad, index, lane) in pads {
        bounds
            .entry((Some(outer), pad))
            .or_default()
            .insert(index, lane);
    }
    let source = |parent: Option<usize>, chain: usize, leaf: &Instrument| {
        let Some(values) = bounds.get(&(parent, chain)) else {
            return leaf.tail_frames();
        };
        let state = parent
            .and_then(|outer| state.chains[outer].instrument.payload.rack())
            .unwrap_or(state);
        leaf_tail(
            leaf,
            state.chains[chain].instrument.kind,
            values,
            sample_rate,
            restarts,
            rhythm_hold_end,
        )
    };
    rack.audio_tail_frames_with(source, |outer, pad, slot, param| {
        nested_midi.get(&outer)?.get(pad, slot, param)
    })
}

fn map_macro<'a>(
    rack: &'a RackState,
    index: usize,
    lane: TailLane<'a>,
    mut include: impl FnMut(usize, usize, TailLane<'a>),
) {
    for mapping in &rack.mappings {
        if mapping.macro_index == index as i32 && mapping.device == -1 {
            include(
                mapping.chain as usize,
                mapping.parameter as usize,
                lane.mapped(mapping),
            );
        }
    }
}

pub(crate) fn parameter_index(kind: i64, id: &str) -> Option<usize> {
    match (kind, id) {
        (3 | 4, _) => id
            .strip_prefix("macro")?
            .parse::<usize>()
            .ok()?
            .checked_sub(1)
            .filter(|index| *index < 8),
        (18, _) => twin_parameter_index(id),
        _ => {
            let registration = REGISTRATIONS
                .iter()
                .find(|entry| i64::from(entry.kind) == kind)?;
            let index = registration
                .parameters
                .iter()
                .position(|parameter| parameter.id == id)?;
            named_automation_parameter(registration.kind, index).map(|_| index)
        }
    }
}

fn instrument_lane(lane: &Value) -> bool {
    lane["deviceIndex"].as_i64().unwrap_or(-1) == -1
        && match lane["target"].as_i64() {
            Some(3) => lane["slot"].as_i64().unwrap_or(-1) == -1,
            Some(4) => {
                lane["chain"].as_u64().is_some()
                    && lane["slot"].as_i64().is_some_and(|slot| slot <= -1000)
            }
            _ => false,
        }
}

fn set_effect(
    rack: &mut InstrumentRack,
    path: ndms_racks::HostedEffectAddress,
    parameter: u32,
    value: f32,
) {
    let rack = match path.drum {
        Some(outer) => rack.nested_drum_mut(outer),
        None => Some(rack),
    };
    if let Some(rack) = rack {
        rack.set_chain_parameter(path.chain, path.slot, parameter, value);
    }
}

fn effect_owner(
    rack: &InstrumentRack,
    path: ndms_racks::HostedEffectAddress,
) -> Option<&InstrumentRack> {
    match path.drum {
        Some(outer) => rack.nested_drum(outer),
        None => Some(rack),
    }
}

pub(crate) fn instrument_effect(lane: &Value) -> Option<ndms_racks::HostedEffectAddress> {
    if lane["target"] != 2 {
        return None;
    }
    let host = i32::try_from(lane["deviceIndex"].as_i64().unwrap_or(-1)).ok()?;
    let drum = match host {
        -1 => None,
        ..=ndms_racks::grouping::DRUM_BASE => {
            Some((ndms_racks::grouping::DRUM_BASE - host) as usize)
        }
        _ => return None,
    };
    Some(ndms_racks::HostedEffectAddress {
        drum,
        chain: usize::try_from(lane["chain"].as_u64()?).ok()?,
        slot: usize::try_from(lane["slot"].as_u64()?).ok()?,
    })
}

fn suppressed_effect(owner: &Value, lane: &Value) -> bool {
    if lane["target"] != 2 || lane["suppressRead"] != true {
        return false;
    }
    lane["deviceIndex"].as_u64().is_some_and(|index| {
        let kind = &owner["devices"][index as usize]["builtinKind"];
        kind == 28 || (kind == 5 && lane["chain"].is_u64() && lane["slot"].is_u64())
    })
}

pub(crate) fn mixer_document(
    document: &ProjectDocument,
    tracks: &[TrackSource],
    skipped: &crate::skipped::Skipped,
) -> Result<Option<ProjectDocument>, RenderError> {
    let root = document.manifest();
    let mut projection = None;
    for index in 0..=tracks.len() {
        let track = tracks.get(index);
        let (owner, node) = if track.is_some() {
            (&root["tracks"][index], NodeId::Track(index))
        } else {
            (&root["master"], NodeId::Master)
        };
        let Some(lanes) = owner["automation"].as_array() else {
            continue;
        };
        let owns =
            matches!(track, Some(TrackSource::Instrument(source)) if source.automation.owns_lanes);
        for (i, lane) in lanes.iter().enumerate() {
            let skip = (owns && (instrument_lane(lane) || instrument_effect(lane).is_some()))
                || suppressed_effect(owner, lane)
                || skipped.has_lane(node, i);
            if !skip {
                continue;
            }
            let manifest = projection.get_or_insert_with(|| root.clone());
            let row = if track.is_some() {
                &mut manifest["tracks"][index]
            } else {
                &mut manifest["master"]
            };
            row["automation"][i]["points"] = Value::Array(Vec::new());
        }
    }
    projection
        .map(|manifest| document.with_manifest(manifest))
        .transpose()
        .map_err(|error| RenderError::InvalidSetting(error.to_string()))
}

#[derive(Clone, Copy)]
pub(crate) enum AutomationClock<'a> {
    Song {
        tempo: &'a TempoMap,
        rate: f64,
    },
    Session {
        start: u64,
        beat: f64,
        bpm: f64,
        rate: f64,
    },
}

/// Nota samples ramps on every 64th sample of the song (AutomationPieceTime). A loop wrap or a
/// seek can leave the playhead between two samples, which moves frames against that grid.
#[derive(Clone, Copy)]
pub(crate) struct Grid<'a> {
    clock: AutomationClock<'a>,
    phase: f64,
    offset: u64,
    pub frame: u64,
}

impl<'a> Grid<'a> {
    pub(crate) fn new(clock: AutomationClock<'a>, frame: u64) -> Self {
        let phase = match clock {
            AutomationClock::Song { tempo, .. } => tempo.sample_phase(),
            AutomationClock::Session { .. } => 0.0,
        };
        // Nota floors the phased sample with a 1e-7 tolerance.
        let offset = u64::from(phase < -1e-7);
        Self {
            clock,
            phase,
            offset,
            frame: frame.saturating_sub(offset),
        }
    }

    pub(crate) fn beat(self, frame: u64) -> f64 {
        match self.clock {
            AutomationClock::Song { tempo, rate } => {
                tempo.beat_at_sample(frame as f64 - self.phase, rate)
            }
            AutomationClock::Session { .. } => self.clock.beat(frame),
        }
    }

    pub(crate) fn sample(self, beat: f64) -> f64 {
        self.clock.sample(beat) - self.offset as f64
    }

    /// The song frame that plays `frame` of the grid.
    pub(crate) fn song_frame(self, frame: u64) -> u64 {
        frame + self.offset
    }
}

impl AutomationClock<'_> {
    /// The call Nota makes into the instrument around `frame`.
    pub(crate) fn call(self, segment: HostCall, frame: u64, frames: usize) -> HostCall {
        let lane = match self {
            Self::Song { tempo, rate } => Some((tempo, rate)),
            Self::Session { .. } => None,
        };
        segment.around(lane, frame, frames)
    }

    /// The Session clock from `point`, which starts at `start`.
    pub(crate) fn session(self, start: u64, point: &ClockPoint) -> Self {
        let (Self::Song { rate, .. } | Self::Session { rate, .. }) = self;
        Self::Session {
            start,
            beat: point.beat,
            bpm: point.bpm,
            rate,
        }
    }

    /// The clock that Nota passes to a MIDI effect for `call`.
    pub(crate) fn midi_call(self, call: HostCall) -> MidiCall {
        let (beat, samples_per_beat) = match self {
            Self::Song { tempo, rate } => call.line(tempo, rate),
            Self::Session { bpm, rate, .. } => (self.beat(call.start), 60.0 * rate / bpm),
        };
        MidiCall {
            start: call.start,
            end: call.end,
            beat,
            samples_per_beat,
        }
    }

    /// Beat and tempo the instrument reads at `frame` of `call`.
    pub(crate) fn at(self, call: HostCall, frame: u64) -> (f64, f64) {
        match self {
            Self::Song { tempo, rate } => call.clock(tempo, rate, frame),
            Self::Session { bpm, .. } => (self.beat(frame), bpm),
        }
    }

    pub(crate) fn beat(self, frame: u64) -> f64 {
        match self {
            Self::Song { tempo, rate } => tempo.beat_at_sample(frame as f64, rate),
            Self::Session {
                start,
                beat,
                bpm,
                rate,
            } => beat + (frame as f64 - start as f64) * (bpm / (60.0 * rate)),
        }
    }

    pub(crate) fn bpm(self, beat: f64) -> f64 {
        match self {
            Self::Song { tempo, .. } => tempo.clock_bpm(beat),
            Self::Session { bpm, .. } => bpm,
        }
    }

    pub(crate) fn sample(self, point: f64) -> f64 {
        match self {
            Self::Song { tempo, rate } => tempo.sample_at(point, rate),
            Self::Session {
                start,
                beat,
                bpm,
                rate,
            } => start as f64 + (point - beat) * (60.0 * rate / bpm),
        }
    }
}

// Nota plays a whole song on one TempoMap (TempoMap.h:66, 121), with or without instrument lanes.
#[test]
fn every_song_plays_on_the_table_whether_or_not_an_instrument_lane_is_active() {
    use serde_json::json;

    let mut manifest = json!({
        "formatVersion":39, "transport":{"bpm":120},
        "master":{"automation":[{"target":6,"points":[
            {"beat":0,"value":120,"curve":-0.5}, {"beat":0.16,"value":165}
        ]}]},
        "tracks":[{"type":1, "instrument":{"kind":5}}]
    });
    let check = |manifest: &Value| {
        let doc = ProjectDocument::new()
            .with_manifest(manifest.clone())
            .unwrap();
        let renderer = crate::Renderer::prepare(&doc, 48000).unwrap();
        let beat = renderer.tempo.frame_to_beat(3548, 48000);
        assert!((beat - 0.15936187531350673).abs() < 1e-13, "{beat}");
    };
    check(&manifest);
    manifest["tracks"][0]["automation"] = json!([{
        "target":3, "deviceIndex":-1, "pluginParamId":"bend", "suppressRead":true,
        "points":[{"beat":0,"value":0.2},{"beat":1,"value":0.8}]
    }]);
    check(&manifest);
    manifest["tracks"][0]["automation"][0]["suppressRead"] = json!(false);
    check(&manifest);
    manifest["tracks"][0]["modulators"] = json!([{"id":0,"kind":4,"depth":0.2}]);
    manifest["tracks"][0]["cvLinks"] = json!([{"source":0,"targetKind":1,"device":-1,"param":144}]);
    check(&manifest);
}
