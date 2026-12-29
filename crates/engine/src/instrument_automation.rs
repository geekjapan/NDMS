// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use ndms_instruments::{
    AutomationBounds, REGISTRATIONS, named_automation_parameter,
    twin_authoring::{twin_automation_parameter_supported, twin_parameter_index},
};
use ndms_mixer::{Automation, Point};
use ndms_project::ProjectDocument;
use ndms_racks::RackKind;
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
    release: u64,
    audio_tail: Option<u64>,
    additive_tail: bool,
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
            release: 0,
            audio_tail: None,
            additive_tail: false,
            lanes: Vec::new(),
        };
        if !matches!(
            instrument,
            TrackInstrument::Leaf(_) | TrackInstrument::Rack(..)
        ) {
            return Ok(prepared);
        }
        let kind = track["instrument"]["kind"].as_i64().unwrap_or(0);
        // A rack or Aurora can have delay/reverb after the amplitude envelope.
        prepared.additive_tail = matches!(instrument, TrackInstrument::Rack(..)) || kind == 5;
        let lanes = track["automation"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|lane| instrument_lane(lane));
        let mut rack = None;
        let mut bounds = BTreeMap::<(Option<usize>, usize), AutomationBounds>::new();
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
            let [low, peak] = curve.points().iter().fold([1_f32, 0_f32], |[lo, hi], p| {
                let value = p.value.clamp(0., 1.);
                [lo.min(value), hi.max(value)]
            });
            let mut include = |parent, chain, kind, index, [a, b]: [f32; 2]| {
                if matches!(kind, 8 | 15) {
                    if let (Address::Macro(index), TrackInstrument::Rack(rack, _)) =
                        (address, instrument)
                        && !rack.supports_macro(index)
                    {
                        return;
                    }
                    // Just like apply(), the last lane driving a given control wins.
                    bounds
                        .entry((parent, chain))
                        .or_default()
                        .insert(index, [a.min(b).clamp(0., 1.), a.max(b).clamp(0., 1.)]);
                } else {
                    prepared.release =
                        prepared
                            .release
                            .max(ndms_instruments::automation_release_frames(
                                kind,
                                index,
                                a.max(b),
                                sample_rate,
                            ));
                }
            };
            let mut include_chain = |chain: usize, index: usize, range: [f32; 2]| {
                let Some(branch) = rack.as_ref().and_then(|rack| rack.chains.get(chain)) else {
                    return;
                };
                if let Some(drum) = branch.instrument.payload.rack() {
                    let TrackInstrument::Rack(prepared, _) = instrument else {
                        return;
                    };
                    if !prepared
                        .nested_drum(chain)
                        .is_some_and(|rack| rack.supports_macro(index))
                    {
                        return;
                    }
                    for mapping in &drum.mappings {
                        let pad = mapping.chain as usize;
                        if mapping.macro_index == index as i32
                            && mapping.device == -1
                            && let Some(child) = drum.chains.get(pad)
                            && matches!(child.instrument.kind, 8 | 15)
                        {
                            include(
                                Some(chain),
                                pad,
                                child.instrument.kind,
                                mapping.parameter as usize,
                                range.map(|v| mapping.value(v)),
                            );
                        }
                    }
                } else {
                    include(None, chain, branch.instrument.kind, index, range);
                }
            };
            match (address, &rack) {
                (Address::Instrument(index), _) => {
                    include(None, 0, kind as i32, index, [low, peak])
                }
                (Address::ChainInstrument(chain, index), _) => {
                    include_chain(chain, index, [low, peak])
                }
                (Address::Macro(index), Some(rack)) => {
                    for mapping in &rack.mappings {
                        if mapping.macro_index == index as i32 && mapping.device == -1 {
                            include_chain(
                                mapping.chain as usize,
                                mapping.parameter as usize,
                                [mapping.value(low), mapping.value(peak)],
                            );
                        }
                    }
                }
                _ => {}
            }
            prepared.lanes.push(Lane {
                address,
                curve,
                applied: None,
            });
        }
        if !bounds.is_empty() {
            prepared.audio_tail = match instrument {
                TrackInstrument::Leaf(leaf) => {
                    Some(leaf.tail_frames_with_automation(&bounds[&(None, 0)]))
                }
                TrackInstrument::Rack(rack, _) => {
                    Some(rack.audio_tail_frames_with(|parent, chain, leaf| {
                        bounds.get(&(parent, chain)).map_or_else(
                            || leaf.tail_frames(),
                            |values| leaf.tail_frames_with_automation(values),
                        )
                    }))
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
        let base = match (self.audio_tail, instrument) {
            (Some(audio), TrackInstrument::Rack(rack, _)) => {
                audio.checked_add(rack.midi_tail_frames(max_note_beats)?)?
            }
            (Some(audio), _) => audio,
            (None, _) => instrument.tail_frames(max_note_beats)?,
        };
        if self.additive_tail {
            base.checked_add(self.release)
        } else {
            Some(base.max(self.release))
        }
    }

    pub(crate) fn driven_by_cv(&mut self, parameter: usize) {
        self.lanes
            .retain(|lane| lane.address != Address::Instrument(parameter));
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
