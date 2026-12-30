// SPDX-License-Identifier: AGPL-3.0-only

use ndms_custom::PassedNotes;
use ndms_effects::{ProcessContext, Processor};
use ndms_instruments::{Instrument, MosaicReadback, SAMPLE_PLAYHEADS};
use ndms_midi::{MidiEvent, MidiTimeline};
use ndms_midi_effects::{MAX_BLOCK_NOTES, MidiCall, MidiChain};
use ndms_project::ProjectDocument;
use ndms_racks::{InstrumentRack, MidiRack, RackKind, RackState};
use ndms_transport::{MeterMap, MeterMarker, TempoMap};
use serde_json::Value;

use crate::{
    Frame, InstrumentKeys, MIX_FRAMES, RenderError, SessionMeter,
    custom::{CustomDevice, CustomPrograms},
    host_call::HostCall,
    instrument::{ClockPoint, push_bounded},
    instrument_automation::AutomationClock,
    midi_automation::{MidiAutomation, Sampling},
    prepare::custom_device,
};

pub(crate) enum TrackInstrument {
    Leaf(Instrument),
    Rack(Box<InstrumentRack>, MeterMap),
    Custom(Box<CustomDevice>),
    ExternalMidi(Option<Box<dyn crate::ExternalMidiOutput>>),
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    Hosted(Box<crate::hosted::HostedProcessor>),
}

impl TrackInstrument {
    pub(crate) fn has_device(&self) -> bool {
        !matches!(self, Self::Leaf(instrument) if !instrument.has_device())
    }

    pub(crate) fn prepare(
        doc: &ProjectDocument,
        track: &Value,
        rate: f64,
        tempo: &TempoMap,
        location: &str,
        custom: &CustomPrograms,
        (track_index, hosted): (usize, ndms_racks::RackHosts),
    ) -> Result<Self, RenderError> {
        let instrument = &track["instrument"];
        if instrument["kind"].as_i64() == Some(-1)
            && instrument["pluginId"].as_str().is_none_or(str::is_empty)
        {
            let fallback = serde_json::json!({
                "instrument": {"kind": 0, "bypassed": instrument["bypassed"]}
            });
            return prepare_leaf(doc, &fallback, rate, location);
        }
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

        if instrument["kind"] == 17
            && let Some(loader) = &hosted.mosaic
        {
            return loader
                .prepare_track(doc, track, track_index, rate)
                .map(Self::Leaf)
                .map_err(|source| RenderError::Instrument {
                    location: location.into(),
                    source,
                });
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
        let mut hosted = hosted;
        custom.prepare_rack(
            crate::EffectId {
                node: crate::NodeId::Track(track_index),
                slot: None,
            },
            &state,
            &mut hosted,
            rate,
            location,
        )?;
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

    pub(crate) fn preserve_live_midi_edges(&self) -> bool {
        matches!(self, Self::ExternalMidi(Some(output)) if output.preserve_live_edges())
    }

    pub(crate) fn output_manages_note_releases(&self) -> bool {
        matches!(self, Self::ExternalMidi(Some(output)) if output.manages_note_releases())
    }

    pub(crate) fn suppress_midi_note_replays(&self) -> bool {
        matches!(self, Self::ExternalMidi(Some(output)) if output.suppress_note_replays())
    }

    /// Prepare to share this instrument with idle workers. Returns into how many parts it
    /// can split.
    pub(crate) fn reserve_helpers(&mut self) -> usize {
        match self {
            Self::Leaf(leaf) => leaf.helper_tasks(),
            Self::Rack(rack, _) => rack.reserve_helpers(),
            _ => 0,
        }
    }

    /// A plug-in, also inside a rack, keeps its whole strip on the audio thread.
    pub(crate) fn renders_on_audio_thread(&self) -> bool {
        match self {
            Self::Rack(rack, _) => rack.hosts_plugins(),
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            Self::Hosted(_) => true,
            Self::Leaf(_) | Self::Custom(_) | Self::ExternalMidi(_) => false,
        }
    }

    pub(crate) fn is_native(&self) -> bool {
        match self {
            Self::Leaf(_) => true,
            Self::Rack(rack, _) => rack.is_builtin(),
            _ => false,
        }
    }

    /// Whether an editor action waits for the next render.
    pub(crate) fn has_pending_action(&self) -> bool {
        match self {
            Self::Leaf(leaf) => leaf.awaits_action(),
            Self::Rack(rack, _) => rack.has_pending_action(),
            _ => false,
        }
    }
    pub(crate) fn can_attach_hosted_from(&self, previous: &Self) -> bool {
        match (self, previous) {
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            (Self::Hosted(next), Self::Hosted(old)) => next.can_continue_live_from(old),
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            (Self::Hosted(next), Self::Leaf(old)) if !old.has_device() => next.is_prepared_live(),
            (Self::Rack(next, _), Self::Rack(old, _)) => next.can_attach_hosted_from(old),
            (Self::Custom(next), Self::Custom(old)) => next.can_attach_from(old),
            _ => std::mem::discriminant(self) == std::mem::discriminant(previous),
        }
    }

    pub(crate) fn replaces_custom(&self, previous: &Self) -> bool {
        matches!((self, previous), (Self::Custom(next), Self::Custom(old))
            if !next.has_same_grant(old))
    }

    pub(crate) fn take_retired_custom_fade(
        &mut self,
        playing: bool,
        pending: &mut bool,
    ) -> Option<Box<dyn Send>> {
        match self {
            Self::Custom(custom) => custom.take_retired_fade(playing, pending),
            _ => None,
        }
    }

    pub(crate) fn continue_hosted_attachment(
        &mut self,
        previous: &mut Self,
        playing: bool,
    ) -> bool {
        match (self, previous) {
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            (Self::Hosted(next), Self::Hosted(old)) => {
                crate::hosted::HostedProcessor::move_live_from(next, old);
                true
            }
            (Self::Rack(next, _), Self::Rack(old, _)) => {
                next.continue_hosted_from(old);
                true
            }
            (Self::Custom(next), Self::Custom(old)) => {
                if next.has_same_grant(old) {
                    std::mem::swap(next, old);
                    true
                } else {
                    next.continue_channel_expression_from(old);
                    if playing {
                        next.fade_from(old);
                    }
                    false
                }
            }
            (Self::ExternalMidi(next), Self::ExternalMidi(old)) if next.is_none() => {
                *next = old.take();
                true
            }
            (next, old) => next.continue_unchanged(old),
        }
    }

    /// Take over the voices of the same device after an edit. Returns whether they play on.
    pub(crate) fn continue_from(
        &mut self,
        previous: &mut Self,
        edit: &crate::continuity::InstrumentEdit,
        macro_driven: impl Fn(usize) -> bool,
        effect_driven: impl Fn(ndms_racks::HostedEffectAddress, u32) -> bool,
    ) -> bool {
        use crate::continuity::InstrumentEdit;

        match (self, previous, edit) {
            (Self::Leaf(next), Self::Leaf(old), InstrumentEdit::Kept) => {
                next.continue_midi_routing_from(old);
                true
            }
            (Self::Leaf(next), Self::Leaf(old), InstrumentEdit::Rebuilt) => {
                next.continue_program_from(old)
            }
            (Self::Rack(next, _), Self::Rack(old, _), InstrumentEdit::Rack(map)) => {
                next.continue_from_with(old, map, macro_driven, effect_driven);
                true
            }
            (Self::Rack(next, _), Self::Leaf(old), InstrumentEdit::Grouped { .. }) => next
                .grouped_instrument_mut()
                .map(|next| next.continue_midi_routing_from(old))
                .is_some(),
            (Self::Leaf(next), Self::Rack(old, _), InstrumentEdit::Ungrouped { .. }) => old
                .grouped_instrument_mut()
                .map(|old| next.continue_midi_routing_from(old))
                .is_some(),
            (Self::Custom(next), Self::Custom(old), InstrumentEdit::Kept)
                if next.has_same_grant(old) =>
            {
                std::mem::swap(next, old);
                true
            }
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            (Self::Hosted(next), Self::Hosted(old), InstrumentEdit::Kept)
                if next.can_continue_live_from(old) =>
            {
                crate::hosted::HostedProcessor::move_live_from(next, old);
                true
            }
            // The output holds the notes. Both graphs write to the same one.
            (Self::ExternalMidi(Some(next)), Self::ExternalMidi(Some(old)), _) => next
                .route_identity()
                .is_some_and(|route| old.route_identity() == Some(route)),
            _ => false,
        }
    }

    pub(crate) fn continue_unchanged(&mut self, previous: &mut Self) -> bool {
        match (self, previous) {
            (Self::Leaf(next), Self::Leaf(old)) => {
                if next.can_continue_midi_routing() && old.can_continue_midi_routing() {
                    next.continue_midi_routing_from(old);
                } else {
                    std::mem::swap(next, old);
                }
                true
            }
            (Self::Rack(next, _), Self::Rack(old, _)) => next.continue_unchanged_from(old),
            _ => false,
        }
    }

    pub(crate) fn instrument_actions(&mut self) -> Option<ndms_effects::ActionSender> {
        match self {
            Self::Leaf(leaf) => leaf.enable_actions(),
            _ => None,
        }
    }

    pub(crate) fn pitch_wheel(&mut self) -> Option<ndms_instruments::PitchWheel> {
        match self {
            Self::Leaf(leaf) => leaf.enable_pitch_wheel(),
            _ => None,
        }
    }

    pub(crate) fn observe_synth_scope(&mut self) -> Option<ndms_instruments::InstrumentScope> {
        match self {
            Self::Leaf(leaf) => leaf.observe_synth_scope(),
            _ => None,
        }
    }

    pub(crate) fn custom_device(&self) -> Option<&CustomDevice> {
        match self {
            Self::Custom(custom) => Some(custom),
            _ => None,
        }
    }

    pub(crate) fn set_cv_parameter(&mut self, outer: Option<usize>, parameter: u32, value: f32) {
        match (outer, self) {
            (None, Self::Custom(custom)) => custom.set_parameter(parameter, value),
            (None, Self::Leaf(leaf)) => leaf.set_automated_parameter(parameter as usize, value),
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            (None, Self::Hosted(hosted)) => hosted.set_cv(parameter, value),
            (outer, instrument) => {
                if let Some(rack) = instrument.rack_mut(outer) {
                    rack.set_macro(parameter as usize, value);
                }
            }
        }
    }

    pub(crate) fn hosted_cv_default(&self, _parameter: u32) -> Option<f32> {
        match self {
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            Self::Hosted(hosted) => hosted.cv_default(_parameter),
            _ => None,
        }
    }

    pub(crate) fn bind_hosted_cv(&mut self, _parameter: u32, _base: f32) {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Self::Hosted(hosted) = self {
            hosted.bind_cv(_parameter, _base);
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

    /// The song loops `beats` away, to `beat`.
    pub(crate) fn midi_time_jump(&mut self, beats: f64) {
        if let Self::Rack(rack, _) = self {
            rack.midi_time_jump(beats);
        }
    }

    /// The song looped to `beat`, with nothing cut off.
    pub(crate) fn loop_to(&mut self, beat: f64) {
        match self {
            Self::Rack(rack, _) => rack.loop_to(beat),
            Self::Leaf(leaf) => leaf.loop_to(beat),
            _ => {}
        }
    }

    pub(crate) fn custom_faulted(&self) -> bool {
        matches!(self, Self::Custom(custom) if custom.faulted())
            || matches!(self, Self::Rack(rack, _) if rack.custom_faulted())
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

    pub(crate) fn part_output(&self, part: usize, pre: bool) -> Option<&[Frame]> {
        match self {
            Self::Rack(rack, _) => rack.part_output(part, pre),
            Self::Leaf(instrument) => instrument.part_output(part, pre),
            _ => None,
        }
    }

    pub(crate) fn twin_input(&self) -> Option<std::sync::Arc<ndms_instruments::TwinInput>> {
        match self {
            Self::Leaf(instrument) => ndms_instruments::TwinInput::observe(instrument),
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
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            Self::Hosted(hosted) => hosted.latency_frames(),
            Self::Custom(custom) => custom.latency_frames(),
            Self::Rack(rack, _) => rack.latency_frames(),
        }
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn reported_latency(&self) -> usize {
        match self {
            Self::Hosted(hosted) => hosted.reported_latency(),
            Self::Rack(rack, _) => rack.reported_latency(),
            _ => self.latency_frames(),
        }
    }

    pub(crate) fn tail_frames(&self, max_note_beats: f64) -> Option<u64> {
        match self {
            Self::Leaf(leaf) => Some(leaf.tail_frames()),
            Self::ExternalMidi(_) => Some(0),
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            Self::Hosted(_) => Some(0),
            Self::Custom(custom) => Some(custom.tail_frames()),
            Self::Rack(rack, _) => rack
                .audio_tail_frames()
                .checked_add(rack.midi_tail_frames(max_note_beats)?),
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
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            Self::Hosted(hosted) => hosted.reset(),
            Self::Custom(custom) => custom.reset(),
            Self::Rack(rack, _) => rack.reset(),
        }
    }

    /// The pinned transport hands its signature to every instrument, wherever it sits
    /// (RenderHelpers.h:305, RackInstrument.h:51).
    fn set_scene_meter(&mut self, meter: Option<SessionMeter>) {
        let meter = meter
            .map(|meter| MeterMarker::new(0, meter.numerator.into(), meter.denominator.into()));
        match self {
            Self::Leaf(leaf) => leaf.set_scene_meter(meter),
            Self::Rack(rack, _) => rack.set_scene_meter(meter),
            _ => {}
        }
    }

    pub(crate) fn reset_voices_for_stop(&mut self) {
        match self {
            Self::Rack(rack, _) => rack.reset_voices_for_stop(),
            _ => self.reset(),
        }
    }
    pub(crate) fn process(
        &mut self,
        (frames, keys): (&mut [Frame], InstrumentKeys<'_>),
        events: &[MidiEvent],
        rate: f64,
        start: u64,
        beat: f64,
        bpm: f64,
    ) {
        self.set_scene_meter(keys.scene_meter);
        match self {
            Self::ExternalMidi(destination) => {
                if let Some(destination) = destination {
                    destination.submit_at(
                        events,
                        rate,
                        start,
                        crate::ExternalMidiLive {
                            pending: keys.rack_replays,
                            replayed_notes: keys.external_replays,
                        },
                    );
                }
                frames.fill([0.0; 2]);
            }
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            Self::Hosted(hosted) => {
                hosted.process_instrument(frames, start, events, keys.notes.expression)
            }
            Self::Leaf(leaf) => {
                leaf.set_transport(beat, rate * 60.0 / bpm, !keys.stopped);
                leaf.process_with_helpers(frames, events, keys.direct, keys.helpers);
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
            Self::Rack(rack, meter) => {
                let len = frames.len();
                let marker = crate::meter_at(meter, beat, keys.scene_meter);
                rack.set_bar_numerator(marker.numerator);
                rack.process_with_routes(
                    frames,
                    (events, keys.notes),
                    ProcessContext {
                        start_frame: start,
                        beat,
                        bpm,
                        playing: !keys.stopped,
                        beats_per_bar: marker.beats_per_bar(),
                        sidechain: None,
                    },
                    |path| keys.rack(path, start, len),
                    |chain, event| {
                        !keys
                            .rack_replays
                            .iter()
                            .any(|replay| replay.excludes_rack_event(chain, event))
                    },
                    keys.helpers,
                );
            }
        }
    }
}

fn prepare_leaf(
    doc: &ProjectDocument,
    track: &Value,
    rate: f64,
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
    Custom(usize, Box<CustomDevice>),
    /// A Custom effect that waits for its approval. Notes pass it unchanged.
    Waiting(usize, PassedNotes),
}

pub(crate) struct TrackMidi {
    stages: Vec<MidiStage>,
    pub(crate) automation: Vec<MidiAutomation>,
}

impl TrackMidi {
    pub(crate) fn is_native(&self) -> bool {
        self.stages
            .iter()
            .all(|stage| !matches!(stage, MidiStage::Custom(..)))
    }

    pub(crate) fn continue_midi_routing_from(&mut self, previous: &mut Self) {
        for (next, old) in self.stages.iter_mut().zip(&mut previous.stages) {
            match (next, old) {
                (MidiStage::Leaf(_, next), MidiStage::Leaf(_, old)) => {
                    next.continue_midi_routing_from(old);
                }
                (MidiStage::Rack(_, next), MidiStage::Rack(_, old)) => {
                    next.continue_midi_routing_from(old);
                }
                (MidiStage::Waiting(_, next), MidiStage::Waiting(_, old)) => {
                    std::mem::swap(next, old);
                }
                _ => {}
            }
        }
    }

    /// Keep the notes held in the same MIDI effects after an edit of their controls.
    pub(crate) fn continue_from(
        &mut self,
        previous: &mut Self,
        link: &crate::continuity::MidiLink,
    ) {
        self.continue_midi_routing_from(previous);
        for (next, old) in self.stages.iter_mut().zip(&mut previous.stages) {
            if let (MidiStage::Custom(slot, next), MidiStage::Custom(_, old)) = (next, old)
                && next.has_same_grant(old)
            {
                std::mem::swap(next, old);
                for &(_, index, value) in link.controls.iter().filter(|(at, ..)| at == slot) {
                    ndms_effects::Processor::set_parameter(next.as_mut(), index, value);
                }
            }
        }
    }

    fn custom_stage(&self, device: usize) -> Option<&MidiStage> {
        self.stages.iter().find(|stage| {
            matches!(stage, MidiStage::Custom(slot, _) | MidiStage::Waiting(slot, _)
                if *slot == device)
        })
    }

    fn custom_stage_mut(&mut self, device: usize) -> Option<&mut MidiStage> {
        self.stages.iter_mut().find(|stage| {
            matches!(stage, MidiStage::Custom(slot, _) | MidiStage::Waiting(slot, _)
                if *slot == device)
        })
    }

    /// Whether every Custom effect here can start or continue while `previous` plays.
    pub(crate) fn can_attach_custom_from(&self, previous: &Self) -> bool {
        self.stages.iter().all(|stage| match stage {
            MidiStage::Custom(slot, next) => match previous.custom_stage(*slot) {
                Some(MidiStage::Custom(_, old)) => {
                    next.has_same_grant(old) || next.can_attach_from(old)
                }
                Some(MidiStage::Waiting(..)) => next.is_approved() && !next.replacing(),
                _ => false,
            },
            _ => true,
        })
    }

    pub(crate) fn replacing_custom(&self) -> usize {
        self.stages
            .iter()
            .filter(|stage| matches!(stage, MidiStage::Custom(_, custom) if custom.replacing()))
            .count()
    }

    fn changes_custom_of(&self, previous: &Self) -> bool {
        self.stages.iter().any(|stage| match stage {
            MidiStage::Custom(slot, next) => !matches!(previous.custom_stage(*slot),
                Some(MidiStage::Custom(_, old)) if next.has_same_grant(old)),
            MidiStage::Waiting(slot, _) => {
                matches!(previous.custom_stage(*slot), Some(MidiStage::Custom(..)))
            }
            _ => false,
        })
    }

    /// Swap in the Custom effects that changed and end the notes that the old ones left
    /// sounding. Every other device keeps its state (CustomMidiEffectDsp.cpp:32-41).
    fn continue_around_custom(&mut self, previous: &mut Self) {
        for stage in &mut self.stages {
            match stage {
                MidiStage::Leaf(first, chain) => {
                    let devices = (0..).take_while(|&offset| chain.kind(offset).is_some());
                    for offset in 0..devices.count() {
                        if let Some((old, from)) = previous.leaf_mut_at(*first + offset) {
                            chain.continue_processor(offset, old, from);
                        }
                    }
                }
                MidiStage::Rack(slot, rack) => {
                    if let Some(old) = previous.midi_rack_mut(*slot) {
                        rack.continue_midi_routing_from(old);
                    }
                }
                MidiStage::Custom(slot, next) => match previous.custom_stage_mut(*slot) {
                    Some(MidiStage::Custom(_, old)) if next.has_same_grant(old) => {
                        std::mem::swap(next, old);
                    }
                    Some(MidiStage::Custom(_, old)) => next.end_midi_notes_of(old),
                    Some(MidiStage::Waiting(_, passed)) => next.end_passed_midi_notes(passed),
                    _ => {}
                },
                MidiStage::Waiting(slot, next) => {
                    if let Some(MidiStage::Waiting(_, old)) = previous.custom_stage_mut(*slot) {
                        std::mem::swap(next, old);
                    }
                }
            }
        }
    }

    pub(crate) fn continue_hosted_attachment(&mut self, previous: &mut Self) {
        if self.changes_custom_of(previous) {
            self.continue_around_custom(previous);
            return;
        }
        std::mem::swap(self, previous);
        for (active, prepared) in self.stages.iter_mut().zip(&mut previous.stages) {
            if let (
                MidiStage::Leaf(active_first, active),
                MidiStage::Leaf(prepared_first, prepared),
            ) = (active, prepared)
                && active_first == prepared_first
            {
                active.adopt_observers_from(prepared);
            }
        }
    }

    pub(crate) fn seed_grouped_midi_rack(
        &mut self,
        old: &Self,
        first: usize,
        count: usize,
    ) -> bool {
        let Some((input, offset)) = old.leaf_at(first) else {
            return false;
        };
        let Some((output, end)) = first
            .checked_add(count)
            .and_then(|end| end.checked_sub(1))
            .and_then(|last| old.leaf_at(last))
        else {
            return false;
        };
        let (Some(input), Some(output)) = (
            input.held_by_pitch_at(offset),
            output.held_by_pitch_at(end + 1),
        ) else {
            return false;
        };
        if let Some(rack) = self.midi_rack_mut(first) {
            rack.continue_grouped_notes(input, output);
            true
        } else {
            false
        }
    }

    pub(crate) fn continue_grouped(
        &mut self,
        old: &mut Self,
        first: usize,
        moved: usize,
        inserted: usize,
        mut grouped: Option<&mut MidiChain>,
    ) {
        let Some(end) = first.checked_add(moved) else {
            return;
        };
        for index in 0..old.automation.len() {
            let destination = if index < first {
                Some(index)
            } else if index >= end {
                Some(index - moved + inserted)
            } else {
                None
            };
            if let Some((before, from)) = old.leaf_mut_at(index) {
                if let Some(destination) = destination {
                    if let Some((next, to)) = self.leaf_mut_at(destination) {
                        next.continue_processor(to, before, from);
                    }
                } else if let Some(next) = grouped.as_deref_mut() {
                    next.continue_processor(index - first, before, from);
                } else if let Some(next) = self
                    .midi_rack_mut(first)
                    .and_then(MidiRack::grouped_midi_chain_mut)
                {
                    next.continue_processor(index - first, before, from);
                }
            } else if let Some(destination) = destination
                && let (Some(next), Some(before)) =
                    (self.midi_rack_mut(destination), old.midi_rack_mut(index))
            {
                std::mem::swap(next, before);
            }
        }
    }

    /// Take back the MIDI effects that a rack held. They keep their notes themselves.
    pub(crate) fn continue_ungrouped(
        &mut self,
        old: &mut Self,
        (first, moved, removed): (usize, usize, usize),
        mut grouped: Option<&mut MidiChain>,
    ) {
        for index in 0..self.automation.len() {
            let from = if index < first {
                index
            } else if index >= first + moved {
                index - moved + removed
            } else {
                let held = match grouped.as_deref_mut() {
                    Some(chain) => Some(chain),
                    None => (old.midi_rack_mut(first)).and_then(MidiRack::grouped_midi_chain_mut),
                };
                if let (Some((next, to)), Some(held)) = (self.leaf_mut_at(index), held) {
                    next.continue_processor(to, held, index - first);
                }
                continue;
            };
            if let (Some((next, to)), Some((before, from))) =
                (self.leaf_mut_at(index), old.leaf_mut_at(from))
            {
                next.continue_processor(to, before, from);
            } else if let (Some(next), Some(before)) =
                (self.midi_rack_mut(index), old.midi_rack_mut(from))
            {
                std::mem::swap(next, before);
            }
        }
    }

    pub(crate) fn leaf_at(&self, index: usize) -> Option<(&MidiChain, usize)> {
        self.stages.iter().find_map(|stage| {
            if let MidiStage::Leaf(first, chain) = stage {
                let offset = index.checked_sub(*first)?;
                chain.kind(offset)?;
                Some((chain, offset))
            } else {
                None
            }
        })
    }

    pub(crate) fn leaf_mut_at(&mut self, index: usize) -> Option<(&mut MidiChain, usize)> {
        self.stages.iter_mut().find_map(|stage| {
            if let MidiStage::Leaf(first, chain) = stage {
                let offset = index.checked_sub(*first)?;
                chain.kind(offset)?;
                Some((chain, offset))
            } else {
                None
            }
        })
    }

    pub(crate) fn visit_devices(
        &self,
        mut visit: impl FnMut(usize, ndms_midi_effects::MidiEffectKind),
    ) {
        for stage in &self.stages {
            if let MidiStage::Leaf(first, chain) = stage {
                for (offset, kind) in (0..).map_while(|i| Some((i, chain.kind(i)?))) {
                    visit(first + offset, kind);
                }
            }
        }
    }

    pub(crate) fn visit_racks(&self, mut visit: impl FnMut(usize, &MidiRack)) {
        for stage in &self.stages {
            if let MidiStage::Rack(slot, rack) = stage {
                visit(*slot, rack);
            }
        }
    }

    pub(crate) fn midi_rack_mut(&mut self, index: usize) -> Option<&mut MidiRack> {
        self.stages.iter_mut().find_map(|stage| match stage {
            MidiStage::Rack(slot, rack) if *slot == index => Some(rack.as_mut()),
            _ => None,
        })
    }

    pub(crate) fn child_step_cc(
        &self,
        rack: usize,
        chain: usize,
        slot: usize,
    ) -> Option<&ndms_midi_effects::StepCc> {
        self.stages.iter().find_map(|stage| match stage {
            MidiStage::Rack(index, stage) if *index == rack => stage.child_step_cc(chain, slot),
            _ => None,
        })
    }

    pub(crate) fn step_cc(&self, source: usize) -> Option<&ndms_midi_effects::StepCc> {
        self.stages.iter().find_map(|stage| match stage {
            MidiStage::Leaf(first, chain) => chain.step_cc(source.checked_sub(*first)?),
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

    pub(crate) fn measure_racks(&self, block: u32) {
        for stage in &self.stages {
            if let MidiStage::Rack(_, rack) = stage
                && let Some(readback) = rack.readback()
            {
                readback.measure(block);
            }
        }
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
        rate: f64,
        tempo: &TempoMap,
        location: &str,
        custom: &CustomPrograms,
    ) -> Result<Self, RenderError> {
        let devices = track["midiEffects"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let mut automation = MidiAutomation::prepare(doc, track, devices, location)?;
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
                return Ok(Self {
                    stages: Vec::new(),
                    automation,
                });
            }
            return Ok(Self {
                stages: vec![leaf],
                automation,
            });
        }
        let mut leaf_track = track.clone();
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
                        stages.push(MidiStage::Custom(
                            index,
                            custom_device(
                                custom,
                                doc,
                                device,
                                ndms_custom::Kind::Midi,
                                rate,
                                &rack_location,
                            )?,
                        ));
                    } else {
                        stages.push(MidiStage::Waiting(index, PassedNotes::default()));
                    }
                }
                None | Some(Value::Null | Value::Bool(false)) => {
                    let state = load(doc, device, RackKind::Midi, &rack_location)?;
                    automation[index].prepare_rack(&state);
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
        Ok(Self { stages, automation })
    }

    /// Notices for the lanes that playback leaves out.
    pub(crate) fn skipped(&self) -> impl Iterator<Item = &String> {
        self.automation.iter().flat_map(|device| &device.skipped)
    }

    pub(crate) fn custom_cv_value(&self, device: usize, parameter: u32) -> Option<f32> {
        self.stages.iter().find_map(|stage| match stage {
            MidiStage::Custom(index, custom) if *index == device => {
                custom.normalized_parameter(parameter)
            }
            _ => None,
        })
    }

    pub(crate) fn set_cv(
        &mut self,
        device: usize,
        child: Option<(usize, usize)>,
        parameter: usize,
        value: f32,
    ) {
        if let Some(automation) = self.automation.get_mut(device) {
            automation.driven_by_cv(child, parameter);
        }
        for stage in &mut self.stages {
            match stage {
                MidiStage::Leaf(first, chain) if child.is_none() => {
                    if let Some(index) = device.checked_sub(*first)
                        && chain.set_parameter(index, parameter, value)
                    {
                        return;
                    }
                }
                MidiStage::Custom(slot, _) | MidiStage::Rack(slot, _) if device == *slot => {
                    stage.set_automated(0, child, parameter, value);
                    return;
                }
                _ => {}
            }
        }
    }

    /// Reserve the range that CV can reach before the song's length is worked out.
    /// A rack passes its state, so a macro can be followed to the children it moves.
    pub(crate) fn reserve_cv(
        &mut self,
        device: usize,
        child: Option<(usize, usize)>,
        parameter: usize,
        range: [f32; 2],
        rack: Option<&ndms_racks::RackState>,
    ) {
        let Some(automation) = self.automation.get_mut(device) else {
            return;
        };
        match rack {
            Some(rack) => automation.rack_bounds.widen(rack, child, parameter, range),
            None => automation.reserve_cv(parameter, range),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.stages.is_empty()
    }

    pub(crate) fn forget_roll(&mut self) {
        for stage in &mut self.stages {
            match stage {
                MidiStage::Leaf(_, chain) => chain.forget_roll(),
                MidiStage::Rack(_, rack) => rack.forget_roll(),
                MidiStage::Custom(..) | MidiStage::Waiting(..) => {}
            }
        }
    }
    pub(crate) fn set_sample_phase(&mut self, phase: f64) {
        for stage in &mut self.stages {
            match stage {
                MidiStage::Leaf(_, chain) => chain.set_sample_phase(phase),
                MidiStage::Rack(_, rack) => rack.set_sample_phase(phase),
                MidiStage::Custom(..) | MidiStage::Waiting(..) => {}
            }
        }
    }

    pub(crate) fn time_jump(&mut self, beats: f64) {
        for stage in &mut self.stages {
            match stage {
                MidiStage::Leaf(_, chain) => chain.time_jump(beats),
                MidiStage::Rack(_, rack) => rack.time_jump(beats),
                MidiStage::Custom(..) | MidiStage::Waiting(..) => {}
            }
        }
    }

    /// The song goes on at `start`, with nothing cut off. Custom effects count frames, not beats.
    pub(crate) fn continue_at(&mut self, start: u64) {
        for stage in &mut self.stages {
            if let MidiStage::Custom(_, custom) = stage {
                custom.continue_midi_at(start);
            }
        }
    }

    pub(crate) fn uses_intermediate(&self) -> bool {
        self.stages.len() > 1
    }

    pub(crate) fn preserves_note_lengths(&self) -> bool {
        self.stages.iter().all(MidiStage::preserves_note_lengths)
    }

    pub(crate) fn tail(&self, max_note_beats: f64) -> Option<ndms_midi_effects::MidiTail> {
        let mut tail = ndms_midi_effects::MidiTail::new(max_note_beats);
        for stage in &self.stages {
            match stage {
                MidiStage::Leaf(index, chain) => {
                    tail = chain.tail_with_automation(tail, |slot, parameter| {
                        self.automation.get(index + slot)?.bounds(parameter)
                    })?;
                }
                MidiStage::Custom(_, custom) => {
                    tail.frames = tail.frames.checked_add(custom.tail_frames())?
                }
                MidiStage::Waiting(..) => {}
                MidiStage::Rack(index, rack) => {
                    let bounds = &self.automation[*index].rack_bounds;
                    tail = rack.tail_with_automation(tail, |chain, slot, param| {
                        bounds.get(chain, slot, param)
                    })?;
                }
            }
        }
        Some(tail)
    }

    pub(crate) fn reset(&mut self) {
        for stage in &mut self.stages {
            match stage {
                MidiStage::Leaf(_, chain) => chain.reset(),
                MidiStage::Custom(_, custom) => custom.reset(),
                MidiStage::Rack(_, rack) => rack.reset(),
                MidiStage::Waiting(_, passed) => passed.clear(),
            }
        }
    }

    pub(crate) fn custom_faulted(&self) -> bool {
        self.stages
            .iter()
            .any(|stage| matches!(stage, MidiStage::Custom(_, custom) if custom.faulted()))
    }

    pub(crate) fn process(
        &mut self,
        timeline: &MidiTimeline,
        (clock, segment, points): (AutomationClock<'_>, HostCall, &[ClockPoint]),
        start: u64,
        (frames, track, activity, sampling, track_panic): (
            u32,
            usize,
            Option<crate::routing_activity::ActivityBlock<'_>>,
            Sampling,
            bool,
        ),
        (input, replays): (&mut [MidiEvent], &[crate::LiveMidiEvent]),
        (output, intermediate): (&mut Vec<MidiEvent>, &mut Vec<MidiEvent>),
    ) -> bool {
        let mut clip_lengths = true;
        for (index, stage) in self.stages.iter_mut().enumerate() {
            if index != 0 {
                std::mem::swap(output, intermediate);
            }
            let mut source = if index == 0 {
                &mut *input
            } else {
                intermediate.as_mut_slice()
            };
            output.clear();
            // Keep adjacent leaves in one chain so each device sees the
            // duration produced upstream, including an unknown live duration.
            let automation = match stage {
                MidiStage::Waiting(..) => &[][..],
                MidiStage::Leaf(first, chain) => &self.automation[*first..*first + chain.len()],
                MidiStage::Rack(slot, _) | MidiStage::Custom(slot, _) => {
                    std::slice::from_ref(&self.automation[*slot])
                }
            };
            let mut offset = 0;
            let mut note_limit = MAX_BLOCK_NOTES;
            while offset < frames {
                let frame = start.saturating_add(u64::from(offset));
                let mut span = (frames - offset) as usize;
                let next = points.partition_point(|point| point.offset <= offset as usize);
                let clock = points[..next].last().map_or(clock, |point| {
                    if let Some(next) = points.get(next) {
                        span = span.min(next.offset - offset as usize);
                    }
                    clock.session(start + point.offset as u64, point)
                });
                let beat = clock.beat(frame);
                let call = clock.call(segment, frame, 1);
                span = span.min(call.left(frame));
                let rolling = !matches!(sampling, Sampling::Parked(_));
                let midi_call = clock.midi_call(call);
                stage.set_call(rolling.then_some(midi_call));
                for (slot, automation) in automation.iter().enumerate() {
                    if matches!(sampling, Sampling::SongGrid) {
                        automation.pieces(clock, (frame, beat), call, |child, piece| {
                            stage.set_piece(slot, child, clock.midi_call(piece));
                        });
                    }
                    automation.apply(
                        (clock, sampling),
                        frame,
                        beat,
                        &mut span,
                        |child, parameter, value| {
                            stage.set_automated(slot, child, parameter, value);
                        },
                    );
                }
                let span = span as u32;
                let count = source.partition_point(|event| event.frame_offset < offset + span);
                let (piece, remaining) = source.split_at_mut(count);
                for event in piece.iter_mut() {
                    event.frame_offset -= offset;
                }
                let mut overflow = false;
                let valid = stage.process(
                    (frame, clock),
                    (span, track, activity),
                    (piece, note_limit, track_panic),
                    (
                        |note| {
                            let call = (segment.start, midi_call.samples_per_beat);
                            clip_lengths
                                .then(|| timeline.note_length_beats(note, rolling.then_some(call)))
                                .flatten()
                        },
                        |event| replays.iter().any(|queued| queued.replays_note(event)),
                    ),
                    |mut event| {
                        event.frame_offset += offset;
                        if matches!(
                            event.kind,
                            ndms_midi::MidiEventKind::NoteOn { .. }
                                | ndms_midi::MidiEventKind::NoteOff { .. }
                        ) {
                            note_limit = note_limit.saturating_sub(1);
                        }
                        overflow |= !push_bounded(output, event);
                    },
                );
                for event in piece {
                    event.frame_offset += offset;
                }
                if !valid || overflow {
                    return false;
                }
                source = remaining;
                offset += span;
            }
            clip_lengths &= stage.preserves_note_lengths();
            if let (Some(activity), MidiStage::Rack(slot, _)) = (activity, stage)
                && output.iter().any(crate::instrument::is_activity_event)
            {
                activity.midi_effect(track, *slot);
            }
        }
        true
    }
}

impl MidiStage {
    fn preserves_note_lengths(&self) -> bool {
        match self {
            Self::Leaf(_, chain) => chain.preserves_note_lengths(),
            Self::Rack(_, rack) => rack.preserves_note_lengths(),
            Self::Custom(..) => false,
            Self::Waiting(..) => true,
        }
    }

    fn set_call(&mut self, call: Option<MidiCall>) {
        match self {
            Self::Leaf(_, chain) => chain.set_call(call),
            Self::Rack(_, rack) => rack.set_call(call),
            Self::Custom(..) | Self::Waiting(..) => {}
        }
    }

    /// Narrow the call for a device whose own lanes divide it.
    fn set_piece(&mut self, device: usize, child: Option<(usize, usize)>, piece: MidiCall) {
        match (self, child) {
            (Self::Leaf(_, chain), None) => chain.set_device_call(device, piece),
            (Self::Rack(_, rack), None) => rack.set_call(Some(piece)),
            (Self::Rack(_, rack), Some((chain, slot))) => rack.set_child_call(chain, slot, piece),
            _ => {}
        }
    }

    fn set_automated(
        &mut self,
        device: usize,
        child: Option<(usize, usize)>,
        parameter: usize,
        value: f32,
    ) {
        match (self, child) {
            (Self::Custom(_, custom), None) => custom.set_parameter(parameter as u32, value),
            (Self::Leaf(_, chain), None) => {
                chain.set_parameter(device, parameter, value);
            }
            (Self::Rack(_, rack), None) => {
                rack.set_macro(parameter, value);
            }
            (Self::Rack(_, rack), Some((chain, slot))) => {
                rack.set_chain_parameter(chain, slot, parameter, value);
            }
            _ => {}
        }
    }

    fn process(
        &mut self,
        (start, clock): (u64, AutomationClock<'_>),
        (frames, track, activity): (
            u32,
            usize,
            Option<crate::routing_activity::ActivityBlock<'_>>,
        ),
        (input, note_limit, track_panic): (&[MidiEvent], usize, bool),
        (duration, is_replay): (impl Fn(u64) -> Option<f64>, impl Fn(MidiEvent) -> bool),
        mut emit: impl FnMut(MidiEvent),
    ) -> bool {
        match self {
            Self::Leaf(first, chain) => chain.process_limited_observed(
                start,
                frames,
                input,
                note_limit,
                (duration, is_replay),
                |event, _| emit(event),
                |slot| {
                    if let Some(activity) = activity {
                        activity.midi_effect(track, *first + slot);
                    }
                },
            ),
            Self::Custom(_, custom) => {
                let beat = clock.beat(start);
                let _ = custom.process_midi_limited(
                    frames as usize,
                    input,
                    ndms_custom::ProcessContext {
                        start_frame: start,
                        beat,
                        bpm: clock.bpm(beat),
                        playing: true,
                    },
                    (note_limit, track_panic),
                    emit,
                );
                true
            }
            Self::Waiting(_, passed) => {
                for &event in input {
                    passed.pass(event, track_panic);
                    emit(event);
                }
                true
            }
            Self::Rack(_, rack) => rack.process_limited_with_replays(
                start,
                frames,
                input,
                note_limit,
                (duration, is_replay),
                emit,
            ),
        }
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
