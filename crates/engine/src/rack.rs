// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::ProcessContext;
use ndms_instruments::Instrument;
use ndms_midi::{MidiEvent, MidiTimeline};
use ndms_midi_effects::{MAX_BLOCK_NOTES, MidiChain};
use ndms_project::ProjectDocument;
use ndms_racks::{InstrumentRack, MidiRack, RackKind, RackState};
use ndms_transport::{MeterMap, TempoMap};
use serde_json::Value;

use crate::{Frame, MIX_FRAMES, RenderError, instrument::push_bounded};

pub(crate) enum TrackInstrument {
    Leaf(Instrument),
    Rack(Box<InstrumentRack>, MeterMap),
}

impl TrackInstrument {
    pub(crate) fn prepare(
        doc: &ProjectDocument,
        track: &Value,
        rate: u32,
        tempo: &TempoMap,
        location: &str,
    ) -> Result<Self, RenderError> {
        let instrument = &track["instrument"];
        let kind = match instrument["kind"].as_i64() {
            Some(3) => RackKind::Instrument,
            Some(4) => RackKind::Drum,
            _ => return prepare_leaf(doc, track, rate, location),
        };
        if instrument["bypassed"].as_bool() == Some(true) {
            return prepare_leaf(doc, track, rate, location);
        }
        let state = load(doc, instrument, kind, location)?;
        let rack = InstrumentRack::prepare(doc, &state, rate, MIX_FRAMES, tempo)
            .map_err(|source| error(location, source))?;
        Ok(Self::Rack(
            Box::new(rack),
            MeterMap::from_manifest(doc.manifest())?,
        ))
    }

    pub(crate) fn is_rack(&self) -> bool {
        matches!(self, Self::Rack(..))
    }

    pub(crate) fn latency_frames(&self) -> usize {
        match self {
            Self::Leaf(_) => 0,
            Self::Rack(rack, _) => rack.latency_frames(),
        }
    }

    pub(crate) fn tail_frames(&self, max_note_beats: f64) -> Option<u64> {
        match self {
            Self::Leaf(leaf) => Some(leaf.tail_frames()),
            Self::Rack(rack, _) => {
                let intrinsic = rack
                    .tail_frames()
                    .saturating_sub(rack.midi_tail_frames(0.0)?);
                intrinsic.checked_add(rack.midi_tail_frames(max_note_beats)?)
            }
        }
    }

    pub(crate) fn reset(&mut self) {
        match self {
            Self::Leaf(leaf) => leaf.reset(),
            Self::Rack(rack, _) => rack.reset(),
        }
    }

    pub(crate) fn process(
        &mut self,
        frames: &mut [Frame],
        events: &[MidiEvent],
        rate: u32,
        start: u64,
        beat: f64,
        bpm: f64,
    ) {
        match self {
            Self::Leaf(leaf) => {
                leaf.set_transport(beat, f64::from(rate) * 60.0 / bpm, true);
                leaf.process(frames, events);
            }
            Self::Rack(rack, meter) => rack.process(
                frames,
                events,
                ProcessContext {
                    start_frame: start,
                    beat,
                    bpm,
                    beats_per_bar: meter.at_beat(beat).marker.beats_per_bar(),
                    sidechain: None,
                },
            ),
        }
    }
}

fn prepare_leaf(
    doc: &ProjectDocument,
    track: &Value,
    rate: u32,
    location: &str,
) -> Result<TrackInstrument, RenderError> {
    Instrument::prepare(doc, track, rate)
        .map(TrackInstrument::Leaf)
        .map_err(|source| RenderError::Instrument {
            location: location.into(),
            source,
        })
}

enum MidiStage {
    Leaf(MidiChain),
    Rack(Box<MidiRack>),
}

pub(crate) struct TrackMidi {
    stages: Vec<MidiStage>,
}

impl TrackMidi {
    pub(crate) fn prepare(
        doc: &ProjectDocument,
        track: &Value,
        rate: u32,
        tempo: &TempoMap,
        location: &str,
    ) -> Result<Self, RenderError> {
        let devices = track["midiEffects"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let prepare_leaf = |track: &Value| {
            MidiChain::prepare(track, rate, tempo)
                .map(MidiStage::Leaf)
                .map_err(|source| RenderError::MidiEffects {
                    location: location.into(),
                    source,
                })
        };
        if !devices
            .iter()
            .any(|device| device["kind"].as_i64() == Some(6))
        {
            let leaf = prepare_leaf(track)?;
            if matches!(&leaf, MidiStage::Leaf(chain) if chain.is_empty()) {
                return Ok(Self { stages: Vec::new() });
            }
            return Ok(Self { stages: vec![leaf] });
        }
        // Validate track-wide MIDI automation even when all devices are racks.
        let mut leaf_track = track.clone();
        leaf_track["midiEffects"] = Value::Array(Vec::new());
        prepare_leaf(&leaf_track)?;
        let mut stages = Vec::new();
        let mut first = 0;
        for (index, device) in devices.iter().enumerate() {
            if device["kind"].as_i64() != Some(6) {
                continue;
            }
            if first < index {
                leaf_track["midiEffects"] = Value::Array(devices[first..index].to_vec());
                stages.push(prepare_leaf(&leaf_track)?);
            }
            let rack_location = format!("{location}, MIDI insert {}", index + 1);
            match device.get("bypassed") {
                None | Some(Value::Null | Value::Bool(false)) => {
                    let state = load(doc, device, RackKind::Midi, &rack_location)?;
                    let rack = MidiRack::prepare(&state, rate, tempo)
                        .map_err(|source| error(&rack_location, source))?;
                    stages.push(MidiStage::Rack(Box::new(rack)));
                }
                Some(Value::Bool(true)) => {}
                Some(_) => {
                    return Err(RenderError::InvalidSetting(format!(
                        "{rack_location}: bypassed must be a boolean"
                    )));
                }
            }
            first = index + 1;
        }
        if first < devices.len() {
            leaf_track["midiEffects"] = Value::Array(devices[first..].to_vec());
            stages.push(prepare_leaf(&leaf_track)?);
        }
        Ok(Self { stages })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.stages.is_empty()
    }

    pub(crate) fn uses_intermediate(&self) -> bool {
        self.stages.len() > 1
    }

    pub(crate) fn tail_frames(&self, max_note_beats: f64) -> Option<u64> {
        let mut sum = 0_u64;
        for stage in &self.stages {
            let tail = match stage {
                MidiStage::Leaf(chain) => chain.tail_frames(max_note_beats),
                MidiStage::Rack(rack) => rack.tail_frames(max_note_beats),
            }?;
            sum = sum.checked_add(tail)?;
        }
        Some(sum)
    }

    pub(crate) fn reset(&mut self) {
        for stage in &mut self.stages {
            match stage {
                MidiStage::Leaf(chain) => chain.reset(),
                MidiStage::Rack(rack) => rack.reset(),
            }
        }
    }

    pub(crate) fn process(
        &mut self,
        timeline: &MidiTimeline,
        start: u64,
        frames: u32,
        input: &[MidiEvent],
        output: &mut Vec<MidiEvent>,
        intermediate: &mut Vec<MidiEvent>,
    ) -> bool {
        for (index, stage) in self.stages.iter_mut().enumerate() {
            let mut overflow = false;
            if index != 0 {
                std::mem::swap(output, intermediate);
            }
            let source = if index == 0 {
                input
            } else {
                intermediate.as_slice()
            };
            output.clear();
            let duration = |note| timeline.arrangement_note_length_beats(note);
            let emit = |event| overflow |= !push_bounded(output, event);
            let valid = match stage {
                MidiStage::Leaf(chain) => chain.process_limited_checked(
                    start,
                    frames,
                    source,
                    MAX_BLOCK_NOTES,
                    duration,
                    emit,
                ),
                MidiStage::Rack(rack) => rack.process_limited_checked(
                    start,
                    frames,
                    source,
                    MAX_BLOCK_NOTES,
                    duration,
                    emit,
                ),
            };
            if !valid || overflow {
                return false;
            }
        }
        true
    }
}

pub(crate) fn load(
    doc: &ProjectDocument,
    device: &Value,
    kind: RackKind,
    location: &str,
) -> Result<RackState, RenderError> {
    let state = match device.get("state") {
        None | Some(Value::Null) => None,
        Some(Value::String(state)) if !state.is_empty() => Some(state.as_str()),
        _ => {
            return Err(RenderError::InvalidSetting(format!(
                "{location}: invalid rack state reference"
            )));
        }
    };
    ndms_racks::read_state(doc, kind, state).map_err(|source| error(location, source))
}

pub(crate) fn error(location: &str, source: ndms_racks::RackError) -> RenderError {
    RenderError::Rack {
        location: location.into(),
        source,
    }
}
