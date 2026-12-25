// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::{ProcessContext, Processor};
use ndms_instruments::{Instrument, MosaicReadback, SAMPLE_PLAYHEADS};
use ndms_midi::{MidiEvent, MidiTimeline};
use ndms_midi_effects::{MAX_BLOCK_NOTES, MidiChain};
use ndms_project::ProjectDocument;
use ndms_racks::{InstrumentRack, MidiRack, RackKind, RackState};
use ndms_transport::{MeterMap, TempoMap};
use serde_json::Value;

use crate::{
    Frame, MIX_FRAMES, RenderError,
    custom::{CustomDevice, CustomPrograms},
    instrument::push_bounded,
    prepare::custom_device,
};

pub(crate) enum TrackInstrument {
    Leaf(Instrument),
    Rack(Box<InstrumentRack>, MeterMap),
    Custom(Box<CustomDevice>),
    ExternalMidi(Option<Box<dyn crate::ExternalMidiOutput>>),
    #[cfg(unix)]
    Hosted(Box<crate::hosted::HostedProcessor>),
}

impl TrackInstrument {
    pub(crate) fn prepare(
        doc: &ProjectDocument,
        track: &Value,
        rate: u32,
        tempo: &TempoMap,
        location: &str,
        custom: &CustomPrograms,
        (track_index, hosted): (usize, ndms_racks::RackHosts),
    ) -> Result<Self, RenderError> {
        let instrument = &track["instrument"];
        if instrument["kind"].as_i64() == Some(19) {
            return Ok(Self::ExternalMidi(None));
        }
        if instrument["kind"].as_i64() == Some(20) {
            if instrument["bypassed"].as_bool() == Some(true)
                || instrument["ndmsCustomDisabled"].as_bool() == Some(true)
            {
                let mut silent = track.clone();
                silent["instrument"] = serde_json::json!({"kind": -2});
                return prepare_leaf(doc, &silent, rate, location);
            }
            return custom_device(
                custom,
                doc,
                instrument,
                ndms_custom::Kind::Instrument,
                rate,
                location,
            )
            .map(Self::Custom);
        }

        let kind = match instrument["kind"].as_i64() {
            Some(3) => RackKind::Instrument,
            Some(4) => RackKind::Drum,
            _ => return prepare_leaf(doc, track, rate, location),
        };
        if instrument["bypassed"].as_bool() == Some(true) {
            return prepare_leaf(doc, track, rate, location);
        }
        let state = load(doc, instrument, kind, location)?;
        let rack = InstrumentRack::prepare_with_hosted(
            doc,
            &state,
            ndms_effects::PrepareSpec {
                sample_rate: rate,
                max_block: MIX_FRAMES,
            },
            tempo,
            Some(track_index),
            hosted,
        )
        .map_err(|source| error(location, source))?;
        Ok(Self::Rack(
            Box::new(rack),
            MeterMap::from_manifest(doc.manifest())?,
        ))
    }

    pub(crate) fn custom_device(&self) -> Option<&CustomDevice> {
        match self {
            Self::Custom(custom) => Some(custom),
            _ => None,
        }
    }

    pub(crate) fn set_cv_parameter(&mut self, outer: Option<usize>, parameter: u32, value: f32) {
        if outer.is_none()
            && let Self::Custom(custom) = self
        {
            custom.set_parameter(parameter, value);
        } else if let Some(rack) = self.rack_mut(outer) {
            rack.set_macro(parameter as usize, value);
        }
    }

    pub(crate) fn rack(&self, outer: Option<usize>) -> Option<&InstrumentRack> {
        let Self::Rack(rack, _) = self else {
            return None;
        };
        match outer {
            Some(outer) => rack.nested_drum(outer),
            None => Some(rack),
        }
    }

    pub(crate) fn rack_mut(&mut self, outer: Option<usize>) -> Option<&mut InstrumentRack> {
        let Self::Rack(rack, _) = self else {
            return None;
        };
        match outer {
            Some(outer) => rack.nested_drum_mut(outer),
            None => Some(rack),
        }
    }

    pub(crate) fn follows_tempo(&self) -> bool {
        matches!(self, Self::Rack(..) | Self::Custom(_))
    }

    pub(crate) fn custom_faulted(&self) -> bool {
        matches!(self, Self::Custom(custom) if custom.faulted())
    }

    pub(crate) fn enable_part_tap(&mut self, part: usize) -> Result<(), RenderError> {
        match self {
            Self::Rack(rack, _) => rack
                .enable_part_tap(part)
                .map_err(|source| error("Instrument sidechain part", source)),
            Self::Leaf(instrument) => {
                instrument
                    .enable_part_tap(part, MIX_FRAMES)
                    .map_err(|source| RenderError::Instrument {
                        location: "Instrument sidechain part".into(),
                        source,
                    })
            }
            _ => Err(RenderError::Unsupported {
                location: "Instrument sidechain".into(),
                feature: "a part on a source with no prepared part taps".into(),
            }),
        }
    }

    pub(crate) fn begin_part_block(&mut self) {
        if let Self::Leaf(instrument) = self {
            instrument.begin_part_block();
        }
    }

    pub(crate) fn part_output(&self, part: usize) -> Option<&[Frame]> {
        match self {
            Self::Rack(rack, _) => rack.part_output(part, false),
            Self::Leaf(instrument) => instrument.part_output(part),
            _ => None,
        }
    }

    pub(crate) fn supports_lfo_preview(&self) -> bool {
        matches!(self, Self::Leaf(instrument) if instrument.supports_lfo_preview())
    }

    pub(crate) fn lfo_playback(
        &self,
        part: usize,
        lfo: usize,
    ) -> Option<ndms_instruments::LfoPlayback> {
        match self {
            Self::Leaf(instrument) => instrument.lfo_playback(part, lfo),
            _ => None,
        }
    }

    pub(crate) fn sample_playheads(&self) -> Option<[f32; SAMPLE_PLAYHEADS]> {
        match self {
            Self::Leaf(instrument) => instrument.sample_playheads(),
            _ => None,
        }
    }

    pub(crate) fn mosaic_readback(&self) -> Option<&MosaicReadback> {
        match self {
            Self::Leaf(instrument) => instrument.mosaic_readback(),
            _ => None,
        }
    }

    pub(crate) fn has_grain_scope(&self) -> bool {
        matches!(self, Self::Leaf(instrument) if instrument.has_grain_scope())
    }

    pub(crate) fn grain_scope(&self, output: &mut [f32]) -> usize {
        match self {
            Self::Leaf(instrument) => instrument.grain_scope(output),
            _ => 0,
        }
    }

    pub(crate) fn active_voices(&self) -> Option<usize> {
        match self {
            Self::Leaf(instrument) => instrument.active_voices(),
            _ => None,
        }
    }

    pub(crate) fn held_notes(&self, output: &mut [u8]) -> usize {
        match self {
            Self::Leaf(instrument) => instrument.held_notes(output),
            _ => 0,
        }
    }

    pub(crate) fn latency_frames(&self) -> usize {
        match self {
            Self::Leaf(_) | Self::ExternalMidi(_) => 0,
            #[cfg(unix)]
            Self::Hosted(hosted) => hosted.latency_frames(),
            Self::Custom(custom) => custom.latency_frames(),
            Self::Rack(rack, _) => rack.latency_frames(),
        }
    }

    pub(crate) fn tail_frames(&self, max_note_beats: f64) -> Option<u64> {
        match self {
            Self::Leaf(leaf) => Some(leaf.tail_frames()),
            Self::ExternalMidi(_) => Some(0),
            #[cfg(unix)]
            Self::Hosted(_) => Some(0),
            Self::Custom(custom) => Some(custom.tail_frames()),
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
            Self::ExternalMidi(destination) => {
                if let Some(destination) = destination {
                    destination.flush();
                }
            }
            #[cfg(unix)]
            Self::Hosted(hosted) => hosted.reset(),
            Self::Custom(custom) => custom.reset(),
            Self::Rack(rack, _) => rack.reset(),
        }
    }

    pub(crate) fn process(
        &mut self,
        (frames, key): (&mut [Frame], Option<&[Frame]>),
        events: &[MidiEvent],
        rate: u32,
        start: u64,
        beat: f64,
        bpm: f64,
    ) {
        match self {
            Self::ExternalMidi(destination) => {
                if let Some(destination) = destination {
                    destination.submit(events, rate);
                }
                frames.fill([0.0; 2]);
            }
            #[cfg(unix)]
            Self::Hosted(hosted) => hosted.process(frames, start, events),
            Self::Leaf(leaf) => {
                leaf.set_transport(beat, f64::from(rate) * 60.0 / bpm, true);
                leaf.process_with_key(frames, events, key);
            }
            Self::Custom(custom) => {
                let _ = custom.process_instrument(
                    frames,
                    events,
                    ndms_custom::ProcessContext {
                        start_frame: start,
                        beat,
                        bpm,
                        playing: true,
                    },
                );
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
    Leaf(usize, MidiChain),
    Rack(usize, Box<MidiRack>),
    Custom(Box<CustomDevice>),
}

pub(crate) struct TrackMidi {
    stages: Vec<MidiStage>,
}

impl TrackMidi {
    pub(crate) fn child_cc_value(&self, rack: usize, chain: usize, slot: usize) -> Option<f32> {
        self.stages.iter().find_map(|stage| match stage {
            MidiStage::Rack(index, stage) if *index == rack => stage.child_cc_value(chain, slot),
            _ => None,
        })
    }

    pub(crate) fn cc_value(&self, source: usize) -> Option<f32> {
        self.stages.iter().find_map(|stage| match stage {
            MidiStage::Leaf(first, chain) => chain.cc_value(source.checked_sub(*first)?),
            _ => None,
        })
    }

    pub(crate) fn observe_leaves(
        &mut self,
        mut register: impl FnMut(usize, ndms_midi_effects::MidiEffectObserver),
    ) {
        for stage in &mut self.stages {
            if let MidiStage::Leaf(first, chain) = stage {
                for index in 0.. {
                    if chain.kind(index).is_none() {
                        break;
                    }
                    if let Some(observer) = chain.observe(index) {
                        register(*first + index, observer);
                    }
                }
            }
        }
    }

    pub(crate) fn midi_effect_observer(
        &self,
        index: usize,
    ) -> Option<&ndms_midi_effects::MidiEffectObserver> {
        self.stages.iter().find_map(|stage| match stage {
            MidiStage::Leaf(first, chain) => chain.observer(index.checked_sub(*first)?),
            _ => None,
        })
    }

    pub(crate) fn rack_readback(&self, target: usize) -> Option<&ndms_racks::RackReadback> {
        self.stages.iter().find_map(|stage| match stage {
            MidiStage::Rack(index, rack) if *index == target => rack.readback(),
            _ => None,
        })
    }

    pub(crate) fn observe_racks(
        &mut self,
        mut register: impl FnMut(usize, ndms_racks::RackReadback),
    ) {
        for stage in &mut self.stages {
            if let MidiStage::Rack(index, rack) = stage {
                register(*index, rack.observe());
            }
        }
    }

    pub(crate) fn prepare(
        doc: &ProjectDocument,
        track: &Value,
        rate: u32,
        tempo: &TempoMap,
        location: &str,
        custom: &CustomPrograms,
    ) -> Result<Self, RenderError> {
        let devices = track["midiEffects"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let prepare_leaf = |track: &Value, first| {
            MidiChain::prepare(track, rate, tempo)
                .map(|chain| MidiStage::Leaf(first, chain))
                .map_err(|source| RenderError::MidiEffects {
                    location: location.into(),
                    source,
                })
        };
        if !devices
            .iter()
            .any(|device| matches!(device["kind"].as_i64(), Some(6 | 7)))
        {
            let leaf = prepare_leaf(track, 0)?;
            if matches!(&leaf, MidiStage::Leaf(_, chain) if chain.is_empty()) {
                return Ok(Self { stages: Vec::new() });
            }
            return Ok(Self { stages: vec![leaf] });
        }
        // Validate track-wide MIDI automation even when all devices are racks.
        let mut leaf_track = track.clone();
        leaf_track["midiEffects"] = Value::Array(Vec::new());
        prepare_leaf(&leaf_track, 0)?;
        let mut stages = Vec::new();
        let mut first = 0;
        for (index, device) in devices.iter().enumerate() {
            let kind = match device["kind"].as_i64() {
                Some(kind @ (6 | 7)) => kind,
                _ => continue,
            };
            if first < index {
                leaf_track["midiEffects"] = Value::Array(devices[first..index].to_vec());
                stages.push(prepare_leaf(&leaf_track, first)?);
            }
            let rack_location = format!("{location}, MIDI insert {}", index + 1);
            match device.get("bypassed") {
                None | Some(Value::Null | Value::Bool(false)) if kind == 7 => {
                    if device["ndmsCustomDisabled"].as_bool() != Some(true) {
                        stages.push(MidiStage::Custom(custom_device(
                            custom,
                            doc,
                            device,
                            ndms_custom::Kind::Midi,
                            rate,
                            &rack_location,
                        )?));
                    }
                }
                None | Some(Value::Null | Value::Bool(false)) => {
                    let state = load(doc, device, RackKind::Midi, &rack_location)?;
                    let rack = MidiRack::prepare(&state, rate, tempo)
                        .map_err(|source| error(&rack_location, source))?;
                    stages.push(MidiStage::Rack(index, Box::new(rack)));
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
            stages.push(prepare_leaf(&leaf_track, first)?);
        }
        Ok(Self { stages })
    }

    pub(crate) fn set_cv(&mut self, device: usize, parameter: usize, value: f32) {
        for stage in &mut self.stages {
            match stage {
                MidiStage::Leaf(first, chain) => {
                    if let Some(index) = device.checked_sub(*first)
                        && chain.set_parameter(index, parameter, value)
                    {
                        return;
                    }
                }
                MidiStage::Rack(slot, rack) if device == *slot => {
                    let _ = rack.set_macro(parameter, value);
                    return;
                }
                _ => {}
            }
        }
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
                MidiStage::Leaf(_, chain) => chain.tail_frames(max_note_beats),
                MidiStage::Custom(custom) => Some(custom.tail_frames()),
                MidiStage::Rack(_, rack) => rack.tail_frames(max_note_beats),
            }?;
            sum = sum.checked_add(tail)?;
        }
        Some(sum)
    }

    pub(crate) fn reset(&mut self) {
        for stage in &mut self.stages {
            match stage {
                MidiStage::Leaf(_, chain) => chain.reset(),
                MidiStage::Custom(custom) => custom.reset(),
                MidiStage::Rack(_, rack) => rack.reset(),
            }
        }
    }

    pub(crate) fn custom_faulted(&self) -> bool {
        self.stages
            .iter()
            .any(|stage| matches!(stage, MidiStage::Custom(custom) if custom.faulted()))
    }

    pub(crate) fn process(
        &mut self,
        timeline: &MidiTimeline,
        (start, beat, bpm): (u64, f64, f64),
        (frames, track, activity): (
            u32,
            usize,
            Option<crate::routing_activity::ActivityBlock<'_>>,
        ),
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
                MidiStage::Leaf(first, chain) => chain.process_limited_observed(
                    start,
                    frames,
                    source,
                    MAX_BLOCK_NOTES,
                    duration,
                    emit,
                    |slot| {
                        if let Some(activity) = activity {
                            activity.midi_effect(track, *first + slot);
                        }
                    },
                ),
                MidiStage::Custom(custom) => {
                    let _ = custom.process_midi(
                        frames as usize,
                        source,
                        ndms_custom::ProcessContext {
                            start_frame: start,
                            beat,
                            bpm,
                            playing: true,
                        },
                        emit,
                    );
                    true
                }
                MidiStage::Rack(_, rack) => rack.process_limited_checked(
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
            if let (Some(activity), MidiStage::Rack(slot, _)) = (activity, stage)
                && output.iter().any(crate::instrument::is_activity_event)
            {
                activity.midi_effect(track, *slot);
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
