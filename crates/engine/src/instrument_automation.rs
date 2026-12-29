// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use ndms_instruments::{
    AutomationBounds, Instrument, REGISTRATIONS, named_automation_parameter,
    twin_authoring::{twin_automation_parameter_supported, twin_parameter_index},
};
use ndms_mixer::{Automation, Point};
use ndms_project::ProjectDocument;
use ndms_racks::{InstrumentRack, MacroMapping, RackKind, RackState};
use ndms_transport::TempoMap;
use serde_json::Value;

use crate::{RenderError, TrackSource, rack::TrackInstrument};

#[derive(Clone, Copy, Eq, PartialEq)]
enum Address {
    Instrument(usize),
    Macro(usize),
    ChainInstrument(usize, usize),
    ChainMidi(usize, usize, usize),
}

struct Lane {
    address: Address,
    curve: Automation,
    applied: Option<f32>,
}

pub(crate) struct InstrumentAutomation {
    owns_lanes: bool,
    audio_tail: Option<u64>,
    lanes: Vec<Lane>,
}

impl InstrumentAutomation {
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
            lanes: Vec::new(),
        };
        if !matches!(
            instrument,
            TrackInstrument::Leaf(_) | TrackInstrument::Rack(..)
        ) {
            return Ok(prepared);
        }
        let kind = track["instrument"]["kind"].as_i64().unwrap_or(0);
        let lanes = track["automation"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|lane| instrument_lane(lane));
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
            let id = match &lane["pluginParamId"] {
                _ if midi => "",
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
            let address = if let Some(chain) = lane["chain"].as_u64() {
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
                    if !kind.automation_parameter_supported(parameter)
                        || (*kind == ndms_midi_effects::MidiEffectKind::Arpeggiator
                            && matches!(parameter, 0 | 3))
                    {
                        return Err(error("unsupported rack MIDI automation parameter"));
                    }
                    Some(Address::ChainMidi(chain, slot, parameter))
                } else {
                    parameter_index(i64::from(branch.instrument.kind), id)
                        .map(|index| Address::ChainInstrument(chain, index))
                }
            } else if matches!(kind, 3 | 4) {
                parameter_index(kind, id).map(Address::Macro)
            } else {
                parameter_index(kind, id).map(Address::Instrument)
            };
            let Some(address) = address else {
                // A lane for a replaced device remains authored.
                continue;
            };
            if kind == 18
                && let Address::Instrument(index) = address
            {
                if !twin_automation_parameter_supported(index) {
                    return Err(error(
                        "unsupported built-in instrument automation parameter",
                    ));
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
            if prepared.lanes.iter().any(|lane| lane.address == address) {
                return Err(error("duplicate built-in instrument automation parameter"));
            }
            prepared.lanes.push(Lane {
                address,
                curve,
                applied: None,
            });
        }
        if !prepared.lanes.is_empty() {
            prepared.audio_tail = match (instrument, rack) {
                (TrackInstrument::Leaf(leaf), _) => {
                    let mut bounds = BTreeMap::new();
                    for lane in &prepared.lanes {
                        if let Address::Instrument(index) = lane.address {
                            bounds.insert(index, TailLane::new(lane));
                        }
                    }
                    Some(leaf_tail(leaf, kind as i32, &bounds, sample_rate))
                }
                (TrackInstrument::Rack(rack, _), Some(state)) => {
                    Some(rack_tail(rack, &state, &prepared.lanes, sample_rate))
                }
                _ => None,
            };
        }
        Ok(prepared)
    }

    pub(crate) fn tail_frames(
        &self,
        instrument: &TrackInstrument,
        max_note_beats: f64,
    ) -> Option<u64> {
        match (self.audio_tail, instrument) {
            (Some(audio), TrackInstrument::Rack(rack, _)) => {
                audio.checked_add(rack.midi_tail_frames(max_note_beats)?)
            }
            (Some(audio), _) => Some(audio),
            (None, _) => instrument.tail_frames(max_note_beats),
        }
    }

    pub(crate) fn driven_by_cv(&mut self, parameter: usize) {
        self.lanes
            .retain(|lane| lane.address != Address::Instrument(parameter));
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
        self.lanes.retain(|lane| lane.address != target);
    }

    pub(crate) fn active(&self) -> bool {
        !self.lanes.is_empty()
    }

    pub(crate) fn applied(&self, index: usize) -> Option<f32> {
        self.lanes.iter().find(|lane| {
            matches!(lane.address, Address::Instrument(at) | Address::Macro(at) if at == index)
        })?.applied
    }

    pub(crate) fn apply(
        &mut self,
        instrument: &mut TrackInstrument,
        clock: AutomationClock<'_>,
        frame: u64,
        beat: f64,
        span: &mut usize,
    ) {
        for lane in &mut self.lanes {
            let value = lane.curve.sample_piece(
                frame,
                beat,
                |grid| clock.beat(grid),
                |beat| clock.sample(beat),
                span,
            );
            let value = if matches!(lane.address, Address::ChainMidi(..)) {
                value
            } else {
                value.clamp(0.0, 1.0)
            };
            match (lane.address, &mut *instrument) {
                (Address::Instrument(index), TrackInstrument::Leaf(leaf)) => {
                    leaf.set_automated_parameter(index, value);
                }
                (Address::Macro(index), TrackInstrument::Rack(rack, _)) => {
                    rack.set_macro(index, value)
                }
                (Address::ChainInstrument(chain, index), TrackInstrument::Rack(rack, _)) => {
                    rack.set_chain_instrument_parameter(chain, index, value);
                }
                (Address::ChainMidi(chain, slot, index), TrackInstrument::Rack(rack, _)) => {
                    rack.set_chain_midi_parameter(chain, slot, index, value);
                }
                _ => {}
            }
            lane.applied = Some(value);
        }
    }
}

// Keep the underlying breakpoints through both levels of rack mapping. Extrema
// alone cannot distinguish a cable from two jacks used at different times.
#[derive(Clone, Copy)]
struct TailLane<'a> {
    points: &'a [Point],
    mappings: [Option<&'a MacroMapping>; 2],
    range: [f32; 2],
}

impl<'a> TailLane<'a> {
    fn new(lane: &'a Lane) -> Self {
        let points = lane.curve.points();
        let range = points.iter().fold([1_f32, 0_f32], |[lo, hi], p| {
            let value = p.value.clamp(0., 1.);
            [lo.min(value), hi.max(value)]
        });
        Self {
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

fn leaf_tail(leaf: &Instrument, kind: i32, lanes: &TailLanes<'_>, sample_rate: f64) -> u64 {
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
    if matches!(kind, 8 | 15) {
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
    lanes: &'a [Lane],
    sample_rate: f64,
) -> u64 {
    let mut bounds = BTreeMap::<(Option<usize>, usize), TailLanes<'a>>::new();
    // Resolve the same mappings, in the same write order, as set_macro and apply.
    let mut include = |chain: usize, index: usize, lane: TailLane<'a>| {
        if let Some(drum) = rack.nested_drum(chain) {
            if drum.supports_macro(index)
                && let Some(state) = state.chains[chain].instrument.payload.rack()
            {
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
    for lane in lanes {
        match lane.address {
            Address::ChainInstrument(chain, index) => include(chain, index, TailLane::new(lane)),
            Address::Macro(index) if rack.supports_macro(index) => {
                map_macro(state, index, TailLane::new(lane), &mut include);
            }
            _ => {}
        }
    }
    rack.audio_tail_frames_with(|parent, chain, leaf| {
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
        )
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

fn parameter_index(kind: i64, id: &str) -> Option<usize> {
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

pub(crate) fn mixer_document(
    document: &ProjectDocument,
    tracks: &[TrackSource],
) -> Result<Option<ProjectDocument>, RenderError> {
    let mut projection = None;
    for (index, track) in tracks.iter().enumerate() {
        if matches!(track, TrackSource::Instrument(source) if source.automation.owns_lanes) {
            let manifest = projection.get_or_insert_with(|| document.manifest().clone());
            if let Some(lanes) = manifest["tracks"][index]["automation"].as_array_mut() {
                lanes.retain(|lane| !instrument_lane(lane));
            }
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

impl AutomationClock<'_> {
    pub(crate) fn beat(self, frame: u64) -> f64 {
        match self {
            Self::Song { tempo, rate } => tempo.frame_to_beat(frame, rate),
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
            Self::Song { tempo, .. } => tempo.bpm_at(beat),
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
