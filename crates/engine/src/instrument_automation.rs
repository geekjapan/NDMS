// SPDX-License-Identifier: AGPL-3.0-only

use ndms_instruments::{
    REGISTRATIONS, named_automation_parameter,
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
    additive_tail: bool,
    lanes: Vec<Lane>,
    aurora_bends: Vec<Lane>,
}

pub(crate) fn prepare_tempo(mut tempo: TempoMap, tracks: &[TrackSource]) -> TempoMap {
    if tempo.has_tempo_lane()
        && tracks.iter().any(
            |track| matches!(track, TrackSource::Instrument(source) if source.automation.active()),
        )
    {
        tempo.prepare_playback();
    }
    tempo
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
            additive_tail: false,
            lanes: Vec::new(),
            aurora_bends: Vec::new(),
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
            let peak = curve.points().iter().map(|p| p.value).fold(0.0, f32::max);
            let mut include = |kind, index, value| {
                prepared.release =
                    prepared
                        .release
                        .max(ndms_instruments::automation_release_frames(
                            kind,
                            index,
                            value,
                            sample_rate,
                        ));
            };
            match (address, &rack) {
                (Address::Instrument(index) | Address::ChainInstrument(_, index), _) => {
                    include(target_kind as i32, index, peak);
                }
                (Address::Macro(index), Some(rack)) => {
                    let low = curve.points().iter().map(|p| p.value).fold(1.0, f32::min);
                    for mapping in &rack.mappings {
                        if mapping.macro_index == index as i32
                            && mapping.device == -1
                            && let Some(branch) = rack.chains.get(mapping.chain as usize)
                        {
                            include(
                                branch.instrument.kind,
                                mapping.parameter as usize,
                                mapping.value(low).max(mapping.value(peak)),
                            );
                        }
                    }
                }
                _ => {}
            }
            lanes.push(Lane {
                address,
                curve,
                applied: None,
            });
        }
        Ok(prepared)
    }

    pub(crate) fn tail_frames(
        &self,
        instrument: &TrackInstrument,
        max_note_beats: f64,
    ) -> Option<u64> {
        let base = instrument.tail_frames(max_note_beats)?;
        if self.additive_tail {
            base.checked_add(self.release)
        } else {
            Some(base.max(self.release))
        }
    }

    pub(crate) fn driven_by_cv(&mut self, parameter: usize) {
        for lanes in [&mut self.lanes, &mut self.aurora_bends] {
            lanes.retain(|lane| lane.address != Address::Instrument(parameter));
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
        frame: u64,
        span: usize,
        has_events: bool,
    ) {
        const { assert!(crate::MIX_FRAMES <= ndms_instruments::AURORA_BEND_FRAMES) }
        for lane in &mut self.aurora_bends {
            let block = match (lane.address, &mut *instrument) {
                (Address::Instrument(_), TrackInstrument::Leaf(leaf)) => {
                    if !has_events && span > 1 && leaf.active_voices() == Some(0) {
                        let end = clock.instrument_beat(frame.saturating_add(span as u64 - 1));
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
            if points.len() == 1 || clock.instrument_beat(frame) >= last.beat {
                block.fill(last.value.clamp(0.0, 1.0));
            } else {
                for (offset, value) in block.iter_mut().enumerate() {
                    let beat = clock.instrument_beat(frame.saturating_add(offset as u64));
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
        frame: u64,
        beat: f64,
        span: &mut usize,
    ) {
        if self.lanes.is_empty() {
            return;
        }
        let (beat, phase) = match clock {
            AutomationClock::Song { tempo, rate } if tempo.has_playback_table() => (
                tempo.playback_beat_at_sample(frame as f64, rate),
                tempo.sample_phase(),
            ),
            _ => (beat, 0.0),
        };
        // Nota's AutomationPieceTime floors the phased sample with a 1e-7 tolerance.
        let grid_offset = u64::from(phase < -1e-7);
        if frame < grid_offset {
            *span = 1;
        }
        let grid_frame = frame.saturating_sub(grid_offset);
        let grid_at = |grid| match clock {
            AutomationClock::Song { tempo, rate } => {
                tempo.playback_beat_at_sample(grid as f64 - phase, rate)
            }
            AutomationClock::Session { .. } => clock.beat(grid),
        };
        let mut grid_beat = None;
        for lane in &mut self.lanes {
            let value = lane.curve.sample_piece(
                grid_frame,
                beat,
                |grid| *grid_beat.get_or_insert_with(|| grid_at(grid)),
                |beat| clock.instrument_sample(beat) - (frame - grid_frame) as f64,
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
    fn instrument_beat(self, frame: u64) -> f64 {
        match self {
            Self::Song { tempo, rate } => tempo.playback_beat_at_sample(frame as f64, rate),
            Self::Session { .. } => self.beat(frame),
        }
    }

    fn instrument_sample(self, beat: f64) -> f64 {
        match self {
            Self::Song { tempo, rate } => tempo.playback_sample_at(beat, rate),
            Self::Session { .. } => self.sample(beat),
        }
    }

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

#[test]
fn playback_table_requires_an_active_instrument_lane() {
    use serde_json::json;

    let mut manifest = json!({
        "formatVersion":39, "transport":{"bpm":120},
        "master":{"automation":[{"target":6,"points":[
            {"beat":0,"value":120,"curve":-0.5}, {"beat":0.16,"value":165}
        ]}]},
        "tracks":[{"type":1, "instrument":{"kind":5}}]
    });
    let prepared = |manifest: &Value| {
        let doc = ProjectDocument::new()
            .with_manifest(manifest.clone())
            .unwrap();
        crate::Renderer::prepare(&doc, 48000)
            .unwrap()
            .tempo
            .has_playback_table()
    };
    assert!(!prepared(&manifest));
    manifest["tracks"][0]["automation"] = json!([{
        "target":3, "deviceIndex":-1, "pluginParamId":"bend", "suppressRead":true,
        "points":[{"beat":0,"value":0.2},{"beat":1,"value":0.8}]
    }]);
    assert!(!prepared(&manifest));
    manifest["tracks"][0]["automation"][0]["suppressRead"] = json!(false);
    assert!(prepared(&manifest));
    manifest["tracks"][0]["modulators"] = json!([{"id":0,"kind":4,"depth":0.2}]);
    manifest["tracks"][0]["cvLinks"] = json!([{"source":0,"targetKind":1,"device":-1,"param":144}]);
    assert!(!prepared(&manifest));
}
