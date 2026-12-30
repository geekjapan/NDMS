// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Instrument and Drum Rack routing follows Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use ndms_effects::{Frame, PrepareSpec, ProcessContext, Sidechain};
use ndms_instruments::{Helpers, Instrument};
use ndms_media::Audio;
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind, MidiTimeline};
use ndms_midi_effects::{MAX_BLOCK_NOTES, MidiCall, MidiChain};
use ndms_project::{ProjectDocument, RackGrainAddress};
use ndms_transport::{MeterMarker, TempoMap};
use serde_json::json;

use crate::audio::{AudioChild, Compensation, SkippedMacro};
use crate::midi::prepare_chain;
use crate::preview::{Level, Write};
use crate::{
    Chain, ChainDevice, Child, HostedEffectAddress, HostedInstrument, HostedInstrumentAddress,
    HostedTelemetry, LoadingMidi, MAX_LOADING_REPLAY_EVENTS, MacroMapping, RackError, RackHosts,
    RackKind, RackReadback, RackState,
};

mod fan_out;
mod preview;

const MAX_BLOCK: usize = 16_384;
const EVENT_CAPACITY: usize = MAX_BLOCK_NOTES * 4 + 1;
const SEED: u32 = 0x9E37_79B9;
type SidechainResolver<'audio, 'callback> =
    dyn FnMut(&[(usize, usize)]) -> Option<Sidechain<'audio>> + 'callback;

pub(crate) enum Source {
    Instrument(Instrument),
    Drum(Box<InstrumentRack>),
    Hosted(Box<dyn HostedInstrument>),
}

pub(crate) struct Pad {
    trigger: u8,
    group: i32,
    tune: Level,
    fall: Level,
    pub(crate) gain: f32,
}

struct Part {
    pre: Vec<Frame>,
    post: Vec<Frame>,
}

const MAX_SETTLE_SECONDS: f64 = 30.0;

#[derive(Clone, Copy)]
pub(crate) enum EffectTail {
    Idle,
    Fed,
    Ringing(u64),
    Settling(u64),
}

pub(crate) struct Branch {
    sampler: bool,
    pub(crate) source: Option<Source>,
    pub(crate) loading: Option<Box<LoadingMidi>>,
    pub(crate) effects: Vec<AudioChild>,
    pub(crate) tails: Vec<EffectTail>,
    pub(crate) midi: Option<MidiChain>,
    pub(crate) routed_pitches: u128,
    active: bool,
    key: [i32; 2],
    velocity: [i32; 2],
    gains: [f32; 2],
    gain: Level,
    pan: Level,
    pub(crate) pad: Option<Pad>,
    part: Option<Part>,
    /// Waits for the slowest worker of the other chains. See [`RackHosts::align_workers`].
    delay: Compensation,
    /// The same for the tap before the inserts.
    tap_delay: Compensation,
}

#[derive(Clone, Copy)]
pub(crate) enum MacroTarget {
    Gain(usize),
    Pan(usize),
    Tune(usize),
    Decay(usize),
    Audio(usize, usize, u32),
    Midi(usize, usize, usize, f32, f32),
    Leaf(usize, usize),
    Hosted(usize, u32),
    Drum(usize, usize),
}

fn macro_target(
    branches: &mut [Branch],
    mapping: MacroMapping,
    initial: f32,
) -> Option<MacroTarget> {
    let chain = usize::try_from(mapping.chain).ok()?;
    let branch = branches.get_mut(chain)?;
    match (mapping.device, mapping.parameter) {
        (-2, 0) => Some(MacroTarget::Gain(chain)),
        (-2, 1) => Some(MacroTarget::Pan(chain)),
        (-2, 2) if branch.pad.is_some() => Some(MacroTarget::Tune(chain)),
        (-2, 3) if branch.pad.is_some() => Some(MacroTarget::Decay(chain)),
        (-1, parameter) if parameter >= 0 => match branch.source.as_mut()? {
            Source::Hosted(host) => {
                let parameter = parameter as u32;
                host.bind_macro_parameter(parameter).then_some(())?;
                host.start_macro_parameter(parameter, mapping.value(initial));
                Some(MacroTarget::Hosted(chain, parameter))
            }
            Source::Instrument(_) => Some(MacroTarget::Leaf(chain, parameter as usize)),
            Source::Drum(rack) if rack.supports_macro(parameter as usize) => {
                Some(MacroTarget::Drum(chain, parameter as usize))
            }
            _ => None,
        },
        (device @ ..=-1000, parameter) if parameter >= 0 => {
            let slot = (-1000 - i64::from(device)) as usize;
            let spec = branch
                .midi
                .as_ref()?
                .kind(slot)?
                .param(parameter as usize)?;
            Some(MacroTarget::Midi(
                chain,
                slot,
                parameter as usize,
                spec.min,
                spec.max,
            ))
        }
        (slot, parameter) if slot >= 0 && parameter >= 0 => {
            let (slot, parameter) = (slot as usize, parameter as u32);
            let effect = branch.effects.get_mut(slot)?;
            if let AudioChild::Hosted(host) = effect {
                host.bind_macro_parameter(parameter).then_some(())?;
                host.start_macro_parameter(parameter, mapping.value(initial));
            } else if let AudioChild::Custom(custom) = effect {
                custom.set_parameter(parameter, mapping.value(initial));
            } else if !effect.supports_parameter(parameter) {
                return None;
            }
            Some(MacroTarget::Audio(chain, slot, parameter))
        }
        _ => None,
    }
}

/// The lowest tune that a drum pad or its macros can reach.
pub(crate) fn lowest_tune(state: &RackState, chain: usize) -> i32 {
    state
        .mappings
        .iter()
        .filter(|m| m.chain == chain as i32 && m.device == -2 && m.parameter == 2)
        .map(|m| m.min.min(m.max).round() as i32)
        .fold(state.chains[chain].tune, i32::min)
        .clamp(-48, 48)
}

/// The insert control of a link that `macro_target` refused.
fn fixed_control(branches: &[Branch], mapping: &MacroMapping) -> Option<String> {
    branches
        .get(usize::try_from(mapping.chain).ok()?)?
        .effects
        .get(usize::try_from(mapping.device).ok()?)?
        .control_name(u32::try_from(mapping.parameter).ok()?)
}

fn glide_frames(glide: f32, sample_rate: f64) -> f32 {
    (f64::from(glide.clamp(0.0, 1.0)) * 0.5 * sample_rate).round() as f32
}

fn pad_fall(decay: f32, sample_rate: f64) -> f32 {
    let decay = f64::from(decay.clamp(0.0, 1.0));
    if decay >= 0.999 {
        1.0
    } else {
        (-1.0 / (0.020 * 100_f64.powf(decay) * sample_rate)).exp() as f32
    }
}

impl Branch {
    /// End the notes that a chain's MIDI effects started, without rendering a frame.
    pub(crate) fn release_source(&mut self) {
        let event = MidiEvent {
            track: 0,
            role: 0,
            channel: 0,
            frame_offset: 0,
            kind: MidiEventKind::AllNotesOff,
        };
        match &mut self.source {
            Some(Source::Instrument(leaf)) => leaf.process(&mut [], &[event]),
            Some(Source::Drum(rack)) => {
                for branch in &mut rack.branches {
                    branch.release_source();
                }
            }
            Some(Source::Hosted(_)) | None => {}
        }
    }

    /// Whether a plug-in plays in this branch, or will once it has loaded.
    fn hosts_plugins(&self) -> bool {
        let source = match &self.source {
            Some(Source::Hosted(_)) => true,
            Some(Source::Drum(rack)) => rack.branches.iter().any(Self::hosts_plugins),
            Some(Source::Instrument(_)) => false,
            None => self.loading.is_some(),
        };
        source
            || self
                .effects
                .iter()
                .any(|effect| matches!(effect, AudioChild::Hosted(_)))
    }

    fn is_builtin(&self) -> bool {
        let native = match &self.source {
            Some(Source::Hosted(_)) => false,
            Some(Source::Drum(rack)) => rack.branches.iter().all(Self::is_builtin),
            Some(Source::Instrument(_)) | None => true,
        };
        native
            && !self
                .effects
                .iter()
                .any(|effect| matches!(effect, AudioChild::Hosted(_) | AudioChild::Custom(_)))
    }

    fn update_gains(&mut self) {
        let (gain, pan) = (self.gain.get(), self.pan.get());
        self.gains = [gain * (1.0 - pan.max(0.0)), gain * (1.0 + pan.min(0.0))];
    }
}

/// MIDI effects can change durations while preserving per-note expression routes.
#[derive(Clone, Copy, Default)]
pub struct NoteTimelines<'a> {
    pub expression: Option<&'a MidiTimeline>,
    pub lengths: Option<&'a MidiTimeline>,
}

pub struct InstrumentRack {
    pub(crate) branches: Vec<Branch>,
    /// Start and samples per beat of the host's call, for clip note lengths.
    midi_call: Option<(u64, f64)>,
    scratch: Vec<Frame>,
    fan_out: fan_out::FanOut,
    pad_groups: [u128; 128],
    loading_pad_groups: [u128; 128],
    volume: Level,
    pub(crate) macros: [Vec<(MacroMapping, MacroTarget)>; 8],
    skipped: Vec<SkippedMacro>,
    /// Macros with a saved link, also while the linked plug-in still loads.
    linked: [bool; 8],
    knobs: [Level; 8],
    pub(crate) rate: f64,
    track: usize,
    pub(crate) drum_time: Option<DrumTime>,
    pub(crate) mono: Option<Mono>,
    timed_events: Vec<MidiEvent>,
    mono_events: Vec<MidiEvent>,
    drum_events: Vec<MidiEvent>,
    routed: Vec<MidiEvent>,
    played: Vec<MidiEvent>,
    part_frames: usize,
    ramp_frames: usize,
    latent: usize,
    reported: usize,
    tail: u64,
    readback: Option<RackReadback>,
    damaged: Vec<crate::DamagedDevice>,
}

pub(crate) struct DrumTime {
    swing: Level,
    humanize: Level,
    pub(crate) rng: u32,
}

pub(crate) struct Mono {
    pub(crate) pressed: Vec<MidiEvent>,
    glide: Level,
    /// Length of the bend in progress, fixed when its note started.
    pub(crate) total: u64,
    pub(crate) remaining: u64,
    pub(crate) bend: f32,
}

impl InstrumentRack {
    /// Restore unchanged native branches through an append at this rack or a nested drum rack.
    pub fn continue_appended_chain(&mut self, previous: &mut Self, outer: Option<usize>) -> bool {
        if self.rate != previous.rate || !self.is_builtin() || !previous.is_builtin() {
            return false;
        }
        if let Some(outer) = outer {
            if self.branches.len() != previous.branches.len() {
                return false;
            }
            let (Some(current), Some(old)) = (
                self.branches.get_mut(outer),
                previous.branches.get_mut(outer),
            ) else {
                return false;
            };
            let (Some(Source::Drum(current_drum)), Some(Source::Drum(old_drum))) =
                (&mut current.source, &mut old.source)
            else {
                return false;
            };
            if !current_drum.continue_appended_chain(old_drum, None) {
                return false;
            }
            std::mem::swap(&mut current.effects, &mut old.effects);
            std::mem::swap(&mut current.midi, &mut old.midi);
        } else if self.branches.len() != previous.branches.len() + 1 {
            return false;
        }
        for (index, (next, old)) in self
            .branches
            .iter_mut()
            .zip(&mut previous.branches)
            .enumerate()
        {
            if Some(index) != outer {
                std::mem::swap(next, old);
            }
        }
        std::mem::swap(&mut self.drum_time, &mut previous.drum_time);
        std::mem::swap(&mut self.mono, &mut previous.mono);
        true
    }

    /// Move runtime state between matching racks while keeping the newly prepared clock and readers.
    pub fn continue_unchanged_from(&mut self, previous: &mut Self) -> bool {
        if !self.can_continue_unchanged_from(previous) {
            return false;
        }
        self.move_runtime_from(previous, false);
        true
    }

    fn can_continue_unchanged_from(&self, previous: &Self) -> bool {
        self.rate == previous.rate
            && self.branches.len() == previous.branches.len()
            && self.is_builtin()
            && previous.is_builtin()
            && self
                .branches
                .iter()
                .zip(&previous.branches)
                .all(|(next, old)| match (&next.source, &old.source) {
                    (Some(Source::Instrument(next)), Some(Source::Instrument(old))) => {
                        next.can_continue_midi_routing() && old.can_continue_midi_routing()
                    }
                    (Some(Source::Drum(next)), Some(Source::Drum(old))) => {
                        next.can_continue_unchanged_from(old)
                    }
                    (None, None) => true,
                    _ => false,
                })
    }

    pub fn can_attach_hosted_from(&self, previous: &Self) -> bool {
        self.rate == previous.rate
            && self.branches.len() == previous.branches.len()
            && self
                .branches
                .iter()
                .zip(&previous.branches)
                .all(|(next, old)| {
                    let source_matches = match (&next.source, &old.source) {
                        (Some(Source::Hosted(next)), Some(Source::Hosted(old))) => {
                            next.can_continue_from(old.as_ref())
                        }
                        (Some(Source::Hosted(next)), None) => next.is_prepared_live(),
                        (Some(Source::Drum(next)), Some(Source::Drum(old))) => {
                            next.can_attach_hosted_from(old)
                        }
                        (Some(Source::Instrument(_)), Some(Source::Instrument(_)))
                        | (None, None) => true,
                        _ => false,
                    };
                    source_matches
                        && next.effects.len() == old.effects.len()
                        && next
                            .effects
                            .iter()
                            .zip(&old.effects)
                            .all(|(next, old)| next.can_attach_hosted_from(old))
                })
    }

    pub fn continue_hosted_from(&mut self, previous: &mut Self) {
        self.move_runtime_from(previous, true);
    }

    fn move_runtime_from(&mut self, previous: &mut Self, hosted: bool) {
        std::mem::swap(&mut self.drum_time, &mut previous.drum_time);
        std::mem::swap(&mut self.mono, &mut previous.mono);
        for (next, old) in self.branches.iter_mut().zip(&mut previous.branches) {
            if hosted {
                std::mem::swap(&mut next.loading, &mut old.loading);
            }
            match (&mut next.source, &mut old.source) {
                (Some(Source::Instrument(next)), Some(Source::Instrument(old)))
                    if !hosted
                        || (next.can_continue_midi_routing()
                            && old.can_continue_midi_routing()) =>
                {
                    next.continue_midi_routing_from(old);
                }
                (Some(Source::Drum(next)), Some(Source::Drum(old))) => {
                    next.move_runtime_from(old, hosted)
                }
                (Some(Source::Hosted(next)), Some(Source::Hosted(old))) if hosted => {
                    next.continue_from(old.as_mut());
                }
                _ => {}
            }
            if let (Some(next), Some(old)) = (&mut next.pad, &old.pad) {
                next.gain = old.gain;
            }
            if let (Some(next_midi), Some(old_midi)) = (&mut next.midi, &mut old.midi) {
                next.routed_pitches = old.routed_pitches;
                next_midi.continue_midi_routing_from(old_midi);
            }
            if next.tails.len() == old.tails.len() {
                std::mem::swap(&mut next.tails, &mut old.tails);
            }
            for (next, old) in next.effects.iter_mut().zip(&mut old.effects) {
                match (next, old) {
                    (AudioChild::Effect(next), AudioChild::Effect(old)) => {
                        next.continue_observed_runtime_from(old);
                    }
                    (AudioChild::Custom(next), AudioChild::Custom(old)) if hosted => {
                        std::mem::swap(next, old)
                    }
                    (AudioChild::Hosted(next), AudioChild::Hosted(old)) if hosted => {
                        next.continue_from(old.as_mut())
                    }
                    _ => {}
                }
            }
        }
    }

    /// The built-in instrument of the single chain that grouping makes.
    pub fn grouped_instrument_mut(&mut self) -> Option<&mut Instrument> {
        match self.branches.as_mut_slice() {
            [branch] => match branch.source.as_mut()? {
                Source::Instrument(instrument) => Some(instrument),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn has_strata(&self) -> bool {
        self.branches.iter().any(|branch| {
            crate::audio::has_strata(&branch.effects)
                || matches!(&branch.source, Some(Source::Drum(nested)) if nested.has_strata())
        })
    }

    /// Keep the observed Strata loops playing when only the tempo changed. A loop that has moved
    /// with the voices stays where it is.
    pub fn continue_strata_from(&mut self, previous: &mut Self) {
        for (next, old) in self.branches.iter_mut().zip(&mut previous.branches) {
            if self.readback.is_some() {
                if next.tails.len() == old.tails.len() {
                    std::mem::swap(&mut next.tails, &mut old.tails);
                }
                for (next, old) in next.effects.iter_mut().zip(&mut old.effects) {
                    if let (AudioChild::Effect(next), AudioChild::Effect(old)) = (next, old)
                        && next.id() == Some("strata")
                    {
                        next.continue_observed_runtime_from(old);
                    }
                }
            }
            if let (Some(Source::Drum(next)), Some(Source::Drum(old))) =
                (&mut next.source, &mut old.source)
            {
                next.continue_strata_from(old);
            }
        }
    }

    /// A new rack must admit releases for notes that entered its chain before grouping.
    pub fn seed_grouped_midi_pitches(&mut self, pitches: u128) {
        if let [branch] = self.branches.as_mut_slice() {
            branch.routed_pitches = pitches;
        }
    }

    pub fn grouped_midi_chain_mut(&mut self) -> Option<&mut MidiChain> {
        self.branches.first_mut()?.midi.as_mut()
    }

    pub fn custom_faulted(&self) -> bool {
        self.branches.iter().any(|branch| {
            branch.effects.iter().any(AudioChild::custom_faulted)
                || matches!(&branch.source, Some(Source::Drum(rack)) if rack.custom_faulted())
        })
    }

    pub fn hosts_plugins(&self) -> bool {
        self.branches.iter().any(Branch::hosts_plugins)
    }

    pub fn is_builtin(&self) -> bool {
        self.branches.iter().all(Branch::is_builtin)
    }

    /// Whether an editor action waits for the next render of any child.
    pub fn has_pending_action(&self) -> bool {
        self.branches.iter().any(|branch| {
            let source = match &branch.source {
                Some(Source::Instrument(instrument)) => instrument.awaits_action(),
                Some(Source::Drum(rack)) => rack.has_pending_action(),
                Some(Source::Hosted(_)) | None => false,
            };
            source || branch.effects.iter().any(AudioChild::has_pending_action)
        })
    }

    /// Resolve pending insert changes before dispatching offline branch rendering.
    pub fn prepare_offline_inserts(&mut self, span: &mut usize) {
        for branch in &mut self.branches {
            if let Some(Source::Drum(nested)) = &mut branch.source {
                nested.prepare_offline_inserts(span);
            }
            if branch.processes_inserts() {
                for effect in &mut branch.effects {
                    effect.prepare_offline_span(span);
                }
            }
        }
    }

    pub fn needs_stopped_idle_render(&self) -> bool {
        self.branches.iter().any(|branch| {
            let source = match &branch.source {
                Some(Source::Instrument(instrument)) => instrument.needs_stopped_idle_render(),
                Some(Source::Drum(rack)) => rack.needs_stopped_idle_render(),
                Some(Source::Hosted(_)) | None => false,
            };
            source
                || (branch.processes_inserts()
                    && (branch
                        .effects
                        .iter()
                        .any(AudioChild::needs_stopped_idle_render)
                        || branch
                            .tails
                            .iter()
                            .any(|tail| matches!(tail, EffectTail::Settling(_)))))
        })
    }

    /// A built-in effect of the single chain that grouping makes.
    pub fn grouped_effect_mut(&mut self, slot: usize) -> Option<&mut ndms_effects::Effect> {
        let [branch] = self.branches.as_mut_slice() else {
            return None;
        };
        match branch.effects.get_mut(slot)? {
            AudioChild::Effect(effect) => Some(effect),
            _ => None,
        }
    }

    /// Whether a chain insert is still ringing after a transport stop.
    pub fn has_ringing_effects(&self) -> bool {
        self.branches.iter().any(|branch| {
            matches!(&branch.source, Some(Source::Drum(rack)) if rack.has_ringing_effects())
                || (branch.processes_inserts()
                    && branch
                        .tails
                        .iter()
                        .any(|tail| matches!(tail, EffectTail::Fed | EffectTail::Ringing(_))))
        })
    }

    /// Whether a chain insert keeps sounding after every voice has ended.
    pub fn sounds_without_input(&self) -> bool {
        self.branches.iter().any(|branch| {
            matches!(&branch.source, Some(Source::Drum(rack)) if rack.sounds_without_input())
                || (branch.processes_inserts()
                    && branch.effects.iter().any(AudioChild::sounds_without_input))
        })
    }

    /// Visits the running built-in effects of every chain, nested Drum Racks included.
    pub fn visit_effects_mut(&mut self, visit: &mut dyn FnMut(&mut ndms_effects::Effect)) {
        for branch in &mut self.branches {
            if let Some(Source::Drum(rack)) = &mut branch.source {
                rack.visit_effects_mut(visit);
            }
            for child in &mut branch.effects {
                child.visit_effect_mut(visit);
            }
        }
    }

    pub fn continue_grouped_effect(&mut self, slot: usize, previous: &mut ndms_effects::Effect) {
        if let Some(AudioChild::Effect(next)) = self
            .branches
            .first_mut()
            .and_then(|branch| branch.effects.get_mut(slot))
        {
            crate::continue_builtin_effect(next, previous);
        }
    }

    pub fn child_cc_value(&self, chain: usize, slot: usize) -> Option<f32> {
        self.branches.get(chain)?.midi.as_ref()?.cc_value(slot)
    }

    pub fn audition_active(&self) -> bool {
        self.readback.is_some()
            && self.branches.iter().any(|branch| match &branch.source {
                Some(Source::Instrument(instrument)) => instrument.audition_active(),
                Some(Source::Drum(rack)) => rack.audition_active(),
                Some(Source::Hosted(_)) | None => false,
            })
    }

    pub fn readback(&self) -> Option<&RackReadback> {
        self.readback.as_ref()
    }

    /// Enables meter/activity observation on the control thread.
    pub fn observe(&mut self) -> RackReadback {
        self.readback
            .get_or_insert_with(|| {
                let midi = self
                    .branches
                    .iter_mut()
                    .map(|branch| {
                        branch
                            .midi
                            .as_mut()
                            .map_or_else(Vec::new, crate::observation::observe_midi)
                    })
                    .collect();
                let effects = self
                    .branches
                    .iter_mut()
                    .map(|branch| branch.effects.iter_mut().map(AudioChild::observe).collect())
                    .collect();
                let count = self.branches.len();
                let instruments = self
                    .branches
                    .iter_mut()
                    .map(|branch| match &mut branch.source {
                        Some(Source::Instrument(instrument)) => Some(instrument),
                        _ => None,
                    });
                RackReadback::new(count, instruments, midi, effects)
            })
            .clone()
    }

    pub fn prepare(
        doc: &ProjectDocument,
        state: &RackState,
        sample_rate: impl Into<f64>,
        max_block: usize,
        tempo: &TempoMap,
    ) -> Result<Self, RackError> {
        Self::prepare_for_track(doc, state, sample_rate, max_block, tempo, None)
    }

    pub fn prepare_for_track(
        doc: &ProjectDocument,
        state: &RackState,
        sample_rate: impl Into<f64>,
        max_block: usize,
        tempo: &TempoMap,
        track: Option<usize>,
    ) -> Result<Self, RackError> {
        Self::prepare_with_hosted(
            doc,
            state,
            PrepareSpec {
                sample_rate,
                max_block,
            },
            tempo,
            track,
            RackHosts::default(),
        )
    }

    pub fn prepare_with_hosted(
        doc: &ProjectDocument,
        state: &RackState,
        spec: PrepareSpec<impl Into<f64>>,
        tempo: &TempoMap,
        track: Option<usize>,
        mut hosts: RackHosts,
    ) -> Result<Self, RackError> {
        let spec = PrepareSpec {
            sample_rate: spec.sample_rate.into(),
            max_block: spec.max_block,
        };
        let damaged = state.damaged_devices();
        let mut state = state.clone();
        state.apply_initial_macros()?;
        let mut rack = Self::prepare_applied(
            doc,
            &state,
            spec,
            tempo,
            0,
            track.map(|track| (track, None)),
            &mut hosts,
        )?;
        if !hosts.custom.is_empty() || !hosts.effects.is_empty() || !hosts.instruments.is_empty() {
            return Err(RackError::Invalid("unused hosted rack binding"));
        }
        rack.damaged = damaged;
        Ok(rack)
    }

    /// The devices that play only the readable part of their saved state.
    pub fn damaged_devices(&self) -> &[crate::DamagedDevice] {
        &self.damaged
    }

    fn prepare_applied(
        doc: &ProjectDocument,
        state: &RackState,
        spec: PrepareSpec<f64>,
        tempo: &TempoMap,
        depth: usize,
        rack_location: Option<(usize, Option<usize>)>,
        hosts: &mut RackHosts,
    ) -> Result<Self, RackError> {
        let sample_rate = spec.sample_rate;
        let max_block = spec.max_block;
        if !matches!(state.kind, RackKind::Instrument | RackKind::Drum)
            || !crate::valid_processing_rate(sample_rate)
            || max_block == 0
            || depth > 1
            || state.chains.len() > 128
            || ![state.volume, state.glide, state.swing, state.humanize]
                .into_iter()
                .all(f32::is_finite)
        {
            return Err(RackError::Invalid("instrument rack render configuration"));
        }
        let drum = state.kind == RackKind::Drum;
        let max_block = max_block.min(MAX_BLOCK);
        let spec = PrepareSpec {
            sample_rate,
            max_block,
        };
        let solo = state.chains.iter().any(|chain| chain.solo);
        let mut branches = Vec::with_capacity(state.chains.len());
        let mut pad_groups = [0; 128];
        let mut loading_pad_groups = [0; 128];
        let mut longest_beat = None;
        let mut tail = 0;
        let mut latent = 0;
        let mut reported = 0;
        let mut workers = Vec::with_capacity(state.chains.len());
        for (index, chain) in state.chains.iter().enumerate() {
            if ![chain.gain, chain.pan, chain.decay]
                .into_iter()
                .all(f32::is_finite)
                || !(-1..=127).contains(&chain.trigger)
            {
                return Err(RackError::Invalid("rack chain render controls"));
            }
            let address = rack_location.map(|(track, drum)| RackGrainAddress {
                track,
                drum,
                chain: index,
            });
            let mut source = prepare_source(doc, chain, spec, tempo, depth, address, hosts)?;
            let loading = if source.is_none()
                && hosts.allow_unavailable
                && !chain.instrument.bypassed
                && chain.instrument.is_hosted_effect()
            {
                Some(Box::new(LoadingMidi::new().map_err(|_| {
                    RackError::Invalid("rack loading MIDI capacity")
                })?))
            } else {
                None
            };
            let pad = if drum && chain.trigger >= 0 {
                if chain.instrument.kind == 1
                    && let Some(Source::Instrument(leaf)) = &mut source
                {
                    let lowest_tune = lowest_tune(state, index);
                    leaf.enable_sampler_pad_at((chain.trigger + lowest_tune).clamp(0, 127) as u8);
                    leaf.set_samples_per_beat(*longest_beat.get_or_insert_with(|| {
                        let slowest = tempo
                            .change_beats()
                            .map(|beat| tempo.bpm_at(beat).min(tempo.bpm_before(beat)))
                            .fold(f64::INFINITY, f64::min);
                        sample_rate * 60. / slowest
                    }));
                }
                if source.is_some() {
                    pad_groups[chain.trigger as usize] |= 1_u128 << index;
                }
                if source.is_some() || loading.is_some() {
                    loading_pad_groups[chain.trigger as usize] |= 1_u128 << index;
                }
                Some(Pad {
                    trigger: chain.trigger as u8,
                    group: chain.choke_group,
                    tune: Level::new(chain.tune.clamp(-48, 48) as f32),
                    fall: Level::new(pad_fall(chain.decay, sample_rate)),
                    gain: 0.0,
                })
            } else {
                None
            };
            let midi = if chain.midi.is_empty() {
                None
            } else {
                if drum || index >= 16 {
                    return Err(RackError::Unsupported(
                        "MIDI device placement in instrument rack",
                    ));
                }
                Some(prepare_chain(chain, sample_rate, tempo)?.nested())
            };
            let effects = chain
                .effects
                .iter()
                .enumerate()
                .map(|(slot, child)| {
                    AudioChild::prepare_hosted(
                        child,
                        spec,
                        hosts,
                        HostedEffectAddress {
                            drum: address.and_then(|address| address.drum),
                            chain: index,
                            slot,
                        },
                        hosts.allow_unavailable,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            let pan = chain.pan.clamp(-1.0, 1.0);
            let gain = chain.gain;
            let source_tail = match &mut source {
                Some(Source::Instrument(leaf)) => {
                    if let Some((track, None)) = rack_location {
                        leaf.reserve_automation_tail(&doc.manifest()["tracks"][track], Some(index));
                    }
                    leaf.tail_frames()
                }
                Some(Source::Drum(nested)) => nested
                    .tail
                    .saturating_add(nested.midi_tail_frames(0.0).unwrap_or(u64::MAX)),
                Some(Source::Hosted(_)) | None => 0,
            };
            let source_latency = match &source {
                Some(Source::Drum(nested)) => nested.latency_frames(),
                Some(Source::Hosted(host)) => host.latency_frames(),
                _ => 0,
            };
            let insert_tail = effects
                .iter()
                .fold(source_tail, |sum, effect| sum.saturating_add(effect.tail()));
            let chain_latency = effects.iter().fold(source_latency, |latency, effect| {
                latency.saturating_add(effect.latency())
            });
            latent = latent.max(chain_latency);
            let source_reported = match &source {
                Some(Source::Drum(nested)) => nested.reported_latency(),
                Some(Source::Hosted(host)) => source_latency - host.pipeline_frames(),
                _ => source_latency,
            };
            let chain_reported = effects.iter().fold(source_reported, |latency, effect| {
                latency.saturating_add(effect.reported_latency())
            });
            reported = reported.max(chain_reported);
            workers.push([
                chain_latency.saturating_sub(chain_reported),
                source_latency.saturating_sub(source_reported),
            ]);
            tail = tail.max(insert_tail);
            let tails = vec![EffectTail::Idle; effects.len()];
            branches.push(Branch {
                sampler: chain.instrument.kind == 1,
                source,
                loading,
                effects,
                tails,
                midi,
                routed_pitches: 0,
                active: !chain.mute && (!solo || chain.solo),
                key: chain.key,
                velocity: chain.velocity,
                gains: [gain * (1.0 - pan.max(0.0)), gain * (1.0 + pan.min(0.0))],
                gain: Level::new(gain),
                pan: Level::new(pan),
                pad,
                part: None,
                delay: Compensation::default(),
                tap_delay: Compensation::default(),
            });
        }
        if hosts.align_workers {
            let slowest = workers.iter().map(|[chain, _]| *chain).max().unwrap_or(0);
            for (branch, [chain, source]) in branches.iter_mut().zip(workers) {
                branch.delay = Compensation::new(slowest - chain);
                branch.tap_delay = Compensation::new(slowest - source);
            }
            latent = reported.saturating_add(slowest);
        }
        let routing_capacity = EVENT_CAPACITY
            + if branches.iter().any(|branch| {
                branch.loading.is_some() || matches!(branch.source, Some(Source::Hosted(_)))
            }) {
                MAX_LOADING_REPLAY_EVENTS
            } else {
                0
            };
        // Nota ignores a link whose device is gone or whose control does not move, and plays
        // the macro's other links (RackState.cpp:405).
        let mut macros: [Vec<_>; 8] = Default::default();
        let mut skipped = Vec::new();
        for mapping in &state.mappings {
            let index = mapping.macro_index as usize;
            let Some(targets) = macros.get_mut(index) else {
                continue;
            };
            if let Some(target) = macro_target(&mut branches, *mapping, state.macro_values[index]) {
                targets.push((*mapping, target));
            } else if let Some(control) = fixed_control(&branches, mapping) {
                skipped.push(SkippedMacro { index, control });
            }
        }
        Ok(Self {
            branches,
            midi_call: None,
            scratch: vec![[0.0; 2]; max_block],
            fan_out: fan_out::FanOut::default(),
            pad_groups,
            loading_pad_groups,
            volume: Level::new(state.volume.clamp(0.0, 4.0)),
            macros,
            skipped,
            linked: std::array::from_fn(|index| {
                (state.mappings.iter()).any(|mapping| mapping.macro_index == index as i32)
            }),
            knobs: state.macro_values.map(Level::new),
            rate: sample_rate,
            track: rack_location.map_or(0, |(track, _)| track),
            drum_time: drum.then_some(DrumTime {
                swing: Level::new(state.swing.clamp(0.0, 1.0)),
                humanize: Level::new(state.humanize.clamp(0.0, 1.0)),
                rng: SEED,
            }),
            mono: (state.mono && !drum).then(|| Mono {
                pressed: Vec::with_capacity(128),
                glide: Level::new(glide_frames(state.glide, sample_rate)),
                total: 0,
                remaining: 0,
                bend: 0.0,
            }),
            timed_events: Vec::with_capacity(EVENT_CAPACITY),
            mono_events: Vec::with_capacity(EVENT_CAPACITY),
            drum_events: Vec::with_capacity(EVENT_CAPACITY),
            routed: Vec::with_capacity(routing_capacity),
            played: Vec::with_capacity(routing_capacity),
            part_frames: 0,
            ramp_frames: 0,
            latent,
            reported,
            readback: None,
            damaged: Vec::new(),
            tail,
        })
    }

    pub fn reset(&mut self) {
        if let Some(readback) = &self.readback {
            readback.clear();
        }
        if let Some(mono) = &mut self.mono {
            mono.pressed.clear();
            mono.remaining = 0;
        }
        if let Some(drum) = &mut self.drum_time {
            drum.rng = SEED;
        }
        self.part_frames = 0;
        for branch in &mut self.branches {
            if let Some(loading) = &mut branch.loading {
                loading.clear();
            }
            match &mut branch.source {
                Some(Source::Instrument(leaf)) => leaf.reset(),
                Some(Source::Drum(nested)) => nested.reset(),
                Some(Source::Hosted(host)) => host.reset(),
                None => {}
            }
            if let Some(pad) = &mut branch.pad {
                pad.gain = 0.0;
            }
            branch.delay.invalidate();
            branch.tap_delay.invalidate();
            if let Some(midi) = &mut branch.midi {
                branch.routed_pitches = 0;
                midi.reset();
            }
            for effect in &mut branch.effects {
                effect.seek();
            }
            branch.tails.fill(EffectTail::Idle);
        }
    }

    /// Release voices and MIDI state on transport stop while letting chain effects ring out
    /// (Nota RenderBlockLoop.cpp:427-445, RackInstrument.cpp:377-390, DrumRack.cpp:60-65).
    pub fn reset_voices_for_stop(&mut self) {
        if let Some(mono) = &mut self.mono {
            mono.pressed.clear();
            mono.remaining = 0;
        }
        if let Some(drum) = &mut self.drum_time {
            drum.rng = SEED;
        }
        self.part_frames = 0;
        for branch in &mut self.branches {
            if let Some(loading) = &mut branch.loading {
                loading.clear();
            }
            match &mut branch.source {
                Some(Source::Instrument(leaf)) => leaf.reset(),
                Some(Source::Drum(nested)) => nested.reset_voices_for_stop(),
                Some(Source::Hosted(host)) => host.reset(),
                None => {}
            }
            if let Some(midi) = &mut branch.midi {
                branch.routed_pitches = 0;
                midi.reset();
            }
        }
    }

    /// End the notes of every chain when playback jumps. The effects of the chains ring on
    /// (racks/RackInstrument.cpp 377-392 and racks/DrumRack.cpp 60-66).
    pub fn release_for_playback_seek(&mut self) {
        if let Some(mono) = &mut self.mono {
            mono.pressed.clear();
            mono.remaining = 0;
        }
        for branch in &mut self.branches {
            if let Some(loading) = &mut branch.loading {
                loading.clear();
            }
            match &mut branch.source {
                Some(Source::Instrument(leaf)) => leaf.release_for_playback_seek(),
                Some(Source::Drum(nested)) => nested.release_for_playback_seek(),
                Some(Source::Hosted(host)) => host.reset(),
                None => {}
            }
            if let Some(midi) = &mut branch.midi {
                branch.routed_pitches = 0;
                midi.reset();
            }
        }
    }

    pub fn has_chain_midi_effects(&self) -> bool {
        self.branches.iter().any(|branch| branch.midi.is_some())
    }

    /// The host's call around the next frames, for the MIDI effects in every chain.
    pub fn set_midi_call(&mut self, call: Option<MidiCall>) {
        self.midi_call = call.map(|call| (call.start, call.samples_per_beat));
        for branch in &mut self.branches {
            if let Some(midi) = &mut branch.midi {
                midi.set_call(call);
            }
            if let Some(Source::Drum(rack)) = &mut branch.source {
                rack.set_midi_call(call);
            }
        }
    }

    pub fn midi_forget_roll(&mut self) {
        for midi in self.branches.iter_mut().filter_map(|b| b.midi.as_mut()) {
            midi.forget_roll();
        }
    }

    pub fn midi_set_sample_phase(&mut self, phase: f64) {
        for branch in &mut self.branches {
            if let Some(midi) = &mut branch.midi {
                midi.set_sample_phase(phase);
            }
        }
    }

    pub fn midi_time_jump(&mut self, beats: f64) {
        for branch in &mut self.branches {
            if let Some(midi) = &mut branch.midi {
                midi.time_jump(beats);
            }
            if let Some(Source::Drum(nested)) = &mut branch.source {
                nested.midi_time_jump(beats);
            }
        }
    }

    /// The song loops back to `beat`.
    pub fn loop_to(&mut self, beat: f64) {
        for branch in &mut self.branches {
            match &mut branch.source {
                Some(Source::Instrument(leaf)) => leaf.loop_to(beat),
                Some(Source::Drum(nested)) => nested.loop_to(beat),
                _ => {}
            }
        }
    }

    /// The tail after the last note that reaches a source. The caller adds the rack's
    /// own MIDI tail, which depends on the length of the incoming notes.
    pub fn audio_tail_frames(&self) -> u64 {
        self.tail
    }

    /// Re-evaluate each source before adding its own inserts and taking the longest
    /// parallel chain. The first index identifies the parent of a nested drum rack, whose
    /// delayed MIDI is part of its parent's audio tail.
    /// The caller adds the rack's MIDI tail separately.
    pub fn audio_tail_frames_with(
        &self,
        mut leaf_tail: impl FnMut(Option<usize>, usize, &Instrument) -> u64,
        nested_midi: impl Fn(usize, usize, usize, usize) -> Option<[f32; 2]>,
    ) -> u64 {
        fn audio_tail(
            rack: &InstrumentRack,
            parent: Option<usize>,
            leaf_tail: &mut impl FnMut(Option<usize>, usize, &Instrument) -> u64,
            nested_midi: &impl Fn(usize, usize, usize, usize) -> Option<[f32; 2]>,
        ) -> u64 {
            rack.branches
                .iter()
                .enumerate()
                .map(|(chain, branch)| {
                    let source = match &branch.source {
                        Some(Source::Instrument(leaf)) => leaf_tail(parent, chain, leaf),
                        Some(Source::Drum(nested)) => {
                            audio_tail(nested, Some(chain), leaf_tail, nested_midi).saturating_add(
                                nested
                                    .midi_tail_frames_with(0.0, |pad, slot, param| {
                                        nested_midi(chain, pad, slot, param)
                                    })
                                    .unwrap_or(u64::MAX),
                            )
                        }
                        Some(Source::Hosted(_)) | None => 0,
                    };
                    branch
                        .effects
                        .iter()
                        .fold(source, |sum, effect| sum.saturating_add(effect.tail()))
                })
                .max()
                .unwrap_or(0)
        }
        audio_tail(self, None, &mut leaf_tail, &nested_midi)
    }

    pub fn midi_tail_frames(&self, max_note_beats: f64) -> Option<u64> {
        self.midi_tail_frames_with(max_note_beats, |_, _, _| None)
    }

    pub fn midi_tail_frames_with(
        &self,
        max_note_beats: f64,
        bounds: impl Fn(usize, usize, usize) -> Option<[f32; 2]>,
    ) -> Option<u64> {
        let mut tail = 0;
        for (chain, branch) in self.branches.iter().enumerate() {
            if let Some(midi) = &branch.midi {
                let output = midi.tail_with_automation(
                    ndms_midi_effects::MidiTail::new(max_note_beats),
                    |slot, param| bounds(chain, slot, param),
                )?;
                tail = tail.max(output.frames);
            }
        }
        Some(tail)
    }

    pub fn hosted_telemetry(&self) -> HostedTelemetry {
        let mut total = HostedTelemetry::default();
        for branch in &self.branches {
            match &branch.source {
                Some(Source::Hosted(host)) => total.merge(host.telemetry()),
                Some(Source::Drum(rack)) => total.merge(rack.hosted_telemetry()),
                _ => {}
            }
            for effect in &branch.effects {
                total.merge(effect.hosted_telemetry());
            }
        }
        total
    }

    pub fn latency_frames(&self) -> usize {
        self.latent
    }

    /// The latency without the time that plug-in workers add.
    pub fn reported_latency(&self) -> usize {
        self.reported
    }

    /// Set the signature's numerator for the next processing span.
    pub fn set_bar_numerator(&mut self, numerator: u32) {
        for branch in &mut self.branches {
            if let Some(Source::Drum(nested)) = &mut branch.source {
                nested.set_bar_numerator(numerator);
            }
            for effect in &mut branch.effects {
                effect.set_bar_numerator(numerator);
            }
        }
    }

    pub fn observe_nested_drums(&mut self, mut register: impl FnMut(usize, RackReadback)) {
        for (index, branch) in self.branches.iter_mut().enumerate() {
            if let Some(Source::Drum(nested)) = &mut branch.source {
                register(index, nested.observe());
            }
        }
    }

    pub fn visit_nested_drums(&self, mut visit: impl FnMut(usize, &InstrumentRack)) {
        for (index, branch) in self.branches.iter().enumerate() {
            if let Some(Source::Drum(nested)) = &branch.source {
                visit(index, nested);
            }
        }
    }

    pub fn nested_drum(&self, outer: usize) -> Option<&InstrumentRack> {
        match self.branches.get(outer)?.source.as_ref()? {
            Source::Drum(rack) => Some(rack),
            Source::Instrument(_) | Source::Hosted(_) => None,
        }
    }

    pub fn nested_drum_mut(&mut self, outer: usize) -> Option<&mut InstrumentRack> {
        match self.branches.get_mut(outer)?.source.as_mut()? {
            Source::Drum(rack) => Some(rack),
            Source::Instrument(_) | Source::Hosted(_) => None,
        }
    }

    pub fn visit_effects(&self, mut visit: impl FnMut(HostedEffectAddress, &ndms_effects::Effect)) {
        for (chain, branch) in self.branches.iter().enumerate() {
            AudioChild::visit_effects(&branch.effects, None, chain, &mut visit);
            if let Some(drum) = self.nested_drum(chain) {
                for (pad, nested) in drum.branches.iter().enumerate() {
                    AudioChild::visit_effects(&nested.effects, Some(chain), pad, &mut visit);
                }
            }
        }
    }

    pub fn preview_parameter(
        &mut self,
        child: HostedEffectAddress,
        parameter: u32,
        value: Option<f32>,
    ) {
        let rack = match child.drum {
            Some(outer) => self.nested_drum_mut(outer),
            None => Some(self),
        };
        if let Some(AudioChild::Effect(effect)) = rack
            .and_then(|rack| rack.branches.get_mut(child.chain))
            .and_then(|branch| branch.effects.get_mut(child.slot))
        {
            effect.preview_parameter(parameter, value);
        }
    }

    pub fn chain_cv_output(&self, chain: usize, slot: usize, parameter: u32) -> Option<f32> {
        let AudioChild::Effect(effect) = self.branches.get(chain)?.effects.get(slot)? else {
            return None;
        };
        effect.cv_output(parameter)
    }

    pub fn supports_chain_parameter(&self, chain: usize, slot: usize, parameter: u32) -> bool {
        self.branches
            .get(chain)
            .and_then(|branch| branch.effects.get(slot))
            .is_some_and(|device| device.supports_parameter(parameter))
    }

    /// Missing for a child that is gone or bypassed.
    pub fn chain_control_name(&self, chain: usize, slot: usize, parameter: u32) -> Option<String> {
        self.branches
            .get(chain)?
            .effects
            .get(slot)?
            .control_name(parameter)
    }

    pub fn set_chain_parameter(&mut self, chain: usize, slot: usize, parameter: u32, value: f32) {
        if let Some(device) = self
            .branches
            .get_mut(chain)
            .and_then(|branch| branch.effects.get_mut(slot))
        {
            device.set_parameter(parameter, value);
        }
    }

    pub fn is_hosted_chain_effect(&self, chain: usize, slot: usize) -> bool {
        matches!(
            self.branches
                .get(chain)
                .and_then(|branch| branch.effects.get(slot)),
            Some(AudioChild::Hosted(_) | AudioChild::UnavailableHosted)
        )
    }

    /// The value from 0 to 1 of a plug-in or Custom control in a chain. Built-in effects
    /// keep their own ranges and return `None`.
    pub fn chain_effect_cv_default(
        &self,
        chain: usize,
        slot: usize,
        parameter: u32,
    ) -> Option<f32> {
        self.branches
            .get(chain)?
            .effects
            .get(slot)?
            .cv_default(parameter)
    }

    /// Reserves a plug-in's control for a cable, with the value it has without the cable.
    pub fn bind_chain_effect_cv(&mut self, chain: usize, slot: usize, parameter: u32, base: f32) {
        if let Some(AudioChild::Hosted(host)) = self
            .branches
            .get_mut(chain)
            .and_then(|chain| chain.effects.get_mut(slot))
        {
            host.bind_cv(parameter, base);
        }
    }

    /// A cable's value: from 0 to 1 for a plug-in or Custom control.
    pub fn set_chain_effect_cv(&mut self, chain: usize, slot: usize, parameter: u32, value: f32) {
        match self
            .branches
            .get_mut(chain)
            .and_then(|chain| chain.effects.get_mut(slot))
        {
            Some(AudioChild::Hosted(host)) => host.set_cv(parameter, value),
            Some(device) => device.set_parameter(parameter, value),
            None => {}
        }
    }

    pub fn set_chain_midi_parameter(
        &mut self,
        chain: usize,
        slot: usize,
        parameter: usize,
        value: f32,
    ) {
        if let Some(midi) = self
            .branches
            .get_mut(chain)
            .and_then(|branch| branch.midi.as_mut())
        {
            midi.set_parameter(slot, parameter, value);
        }
    }

    /// Fill only the selected Aurora child's next block, before routing MIDI.
    pub fn chain_aurora_bend_block(&mut self, chain: usize, frames: usize) -> Option<&mut [f32]> {
        match self.branches.get_mut(chain)?.source.as_mut()? {
            Source::Instrument(leaf) => leaf.aurora_bend_block(frames),
            _ => None,
        }
    }

    pub fn set_chain_instrument_parameter(&mut self, chain: usize, index: usize, value: f32) {
        if let Some(branch) = self.branches.get_mut(chain) {
            match &mut branch.source {
                Some(Source::Instrument(leaf)) => leaf.set_automated_parameter(index, value),
                Some(Source::Drum(rack)) => rack.set_macro(index, value),
                Some(Source::Hosted(host)) => host.set_cv(index as u32, value),
                None => {}
            }
        }
    }

    pub fn chain_hosted_instrument(&mut self, chain: usize) -> Option<&mut dyn HostedInstrument> {
        match self.branches.get_mut(chain)?.source.as_mut()? {
            Source::Hosted(host) => Some(host.as_mut()),
            _ => None,
        }
    }

    pub fn chain_hosted_cv_default(&self, chain: usize, index: u32) -> Option<f32> {
        match self.branches.get(chain)?.source.as_ref()? {
            Source::Hosted(host) => host.cv_default(index),
            _ => None,
        }
    }

    pub fn supports_macro(&self, index: usize) -> bool {
        index < self.macros.len()
    }

    pub fn skipped_macros(&self) -> &[SkippedMacro] {
        &self.skipped
    }

    pub fn set_macro(&mut self, index: usize, value: f32) {
        if value.is_finite() {
            self.write_macro(index, Write::Playback(value));
        }
    }

    /// Allocates a track's pre-insert and post-chain buffers for a requested pad or chain.
    pub fn enable_part_tap(&mut self, chain: usize) -> Result<(), RackError> {
        let branch = self
            .branches
            .get_mut(chain)
            .ok_or(RackError::Invalid("rack tap chain"))?;
        branch.part.get_or_insert_with(|| Part {
            pre: vec![[0.0; 2]; self.scratch.len()],
            post: vec![[0.0; 2]; self.scratch.len()],
        });
        Ok(())
    }

    pub fn part_output(&self, chain: usize, pre: bool) -> Option<&[Frame]> {
        let part = self.branches.get(chain)?.part.as_ref()?;
        Some(&(if pre { &part.pre } else { &part.post })[..self.part_frames])
    }

    /// Hand the signature a launched scene set to every instrument in the rack.
    pub fn set_scene_meter(&mut self, meter: Option<MeterMarker>) {
        for branch in &mut self.branches {
            match &mut branch.source {
                Some(Source::Instrument(leaf)) => leaf.set_scene_meter(meter),
                Some(Source::Drum(nested)) => nested.set_scene_meter(meter),
                _ => {}
            }
        }
    }

    /// Set where Nota would end the rack call that starts with the next `process`.
    /// See [`ndms_effects::Processor::set_ramp_frames`].
    pub fn set_ramp_frames(&mut self, frames: usize) {
        self.ramp_frames = frames;
    }

    pub fn process(
        &mut self,
        output: &mut [Frame],
        events: &[MidiEvent],
        context: ProcessContext<'_>,
    ) {
        self.process_with_sidechains(output, events, context, |_| None);
    }

    /// The resolver supplies independently routed insert keys indexed by chain and slot.
    pub fn process_with_sidechains<'a>(
        &mut self,
        output: &mut [Frame],
        events: &[MidiEvent],
        context: ProcessContext<'a>,
        sidechain: impl FnMut(&[(usize, usize)]) -> Option<Sidechain<'a>>,
    ) {
        self.process_routed(output, events, context, sidechain, |_, _| true);
    }

    pub fn process_routed<'a>(
        &mut self,
        output: &mut [Frame],
        events: &[MidiEvent],
        context: ProcessContext<'a>,
        sidechain: impl FnMut(&[(usize, usize)]) -> Option<Sidechain<'a>>,
        admit: impl Fn(usize, &MidiEvent) -> bool,
    ) {
        self.process_routed_offline(output, events, context, sidechain, admit, None);
    }

    /// Renders independent native chains with threads that the caller can spare.
    /// Admission and insert-key callbacks run in chain order before parallel DSP.
    pub fn process_routed_offline<'a>(
        &mut self,
        output: &mut [Frame],
        events: &[MidiEvent],
        context: ProcessContext<'a>,
        sidechain: impl FnMut(&[(usize, usize)]) -> Option<Sidechain<'a>>,
        admit: impl Fn(usize, &MidiEvent) -> bool,
        helpers: Option<&dyn Helpers>,
    ) {
        self.process_routed_with_timeline(
            output,
            (events, None),
            context,
            sidechain,
            admit,
            helpers,
        );
    }

    /// Supply the clip timeline only while note IDs still carry their original durations.
    pub fn process_routed_with_timeline<'a>(
        &mut self,
        output: &mut [Frame],
        (events, timeline): (&[MidiEvent], Option<&MidiTimeline>),
        context: ProcessContext<'a>,
        sidechain: impl FnMut(&[(usize, usize)]) -> Option<Sidechain<'a>>,
        admit: impl Fn(usize, &MidiEvent) -> bool,
        helpers: Option<&dyn Helpers>,
    ) {
        let sources = NoteTimelines {
            expression: timeline,
            lengths: timeline,
        };
        self.process_with_routes(
            output,
            (events, sources),
            context,
            sidechain,
            admit,
            helpers,
        );
    }

    pub fn process_with_routes<'a>(
        &mut self,
        output: &mut [Frame],
        (events, timeline): (&[MidiEvent], NoteTimelines<'_>),
        context: ProcessContext<'a>,
        mut sidechain: impl FnMut(&[(usize, usize)]) -> Option<Sidechain<'a>>,
        admit: impl Fn(usize, &MidiEvent) -> bool,
        helpers: Option<&dyn Helpers>,
    ) {
        let cap = self.scratch.len();
        if output.len() <= cap {
            self.block(
                output,
                (events, timeline),
                context,
                &mut sidechain,
                &admit,
                helpers,
            );
            return;
        }
        let mut remaining = events;
        let mut offset = 0;
        let frames = output.len();
        let ramp = std::mem::take(&mut self.ramp_frames);
        for chunk in output.chunks_mut(cap) {
            let end = offset + chunk.len();
            self.ramp_frames = ramp.saturating_sub(offset);
            self.timed_events.clear();
            let count = remaining.partition_point(|event| {
                let frame = event.frame_offset as usize;
                frame < end || (end == frames && frame == end)
            });
            self.timed_events
                .extend(
                    remaining[..count]
                        .iter()
                        .take(EVENT_CAPACITY)
                        .map(|event| MidiEvent {
                            frame_offset: event.frame_offset.saturating_sub(offset as u32),
                            ..*event
                        }),
                );
            let mut staged = std::mem::take(&mut self.timed_events);
            let start = context.start_frame.saturating_add(offset as u64);
            let sub = ProcessContext {
                start_frame: start,
                beat: context.beat + offset as f64 * context.bpm / (60.0 * self.rate),
                ..context
            };
            self.block(
                chunk,
                (&staged, timeline),
                sub,
                &mut |path| {
                    sidechain(path).and_then(|source| {
                        Some(Sidechain {
                            frames: source.frames.get(offset..end)?,
                            ..source
                        })
                    })
                },
                &admit,
                helpers,
            );
            staged.clear();
            self.timed_events = staged;
            remaining = &remaining[count..];
            offset = end;
        }
        self.part_frames = 0;
    }

    fn block<'a>(
        &mut self,
        output: &mut [Frame],
        (events, timeline): (&[MidiEvent], NoteTimelines<'_>),
        context: ProcessContext<'a>,
        sidechain: &mut SidechainResolver<'a, '_>,
        admit: &dyn Fn(usize, &MidiEvent) -> bool,
        helpers: Option<&dyn Helpers>,
    ) {
        output.fill([0.0; 2]);
        let fan_out = helpers.filter(|&helpers| self.can_fan_out(helpers, output.len()));
        self.part_frames = output.len();
        if output.is_empty() {
            return;
        }
        let ramp_frames = std::mem::take(&mut self.ramp_frames);
        let spb = self.rate * 60.0 / context.bpm;
        let events = if let Some(drum) = &mut self.drum_time {
            drum.events(
                events,
                &mut self.drum_events,
                output.len(),
                context.beat,
                spb,
            )
        } else {
            events
        };
        let plain_events = if let Some(mono) = &mut self.mono {
            mono.events(events, &mut self.mono_events, output.len())
        } else {
            events
        };
        let groups: [i32; 128] = std::array::from_fn(|index| {
            self.branches
                .get(index)
                .and_then(|branch| branch.pad.as_ref())
                .map_or(0, |pad| pad.group)
        });
        let routing = BlockRouting {
            timeline: timeline.lengths,
            midi_call: self.midi_call,
            events,
            plain_events,
            pads: &self.pad_groups,
            loading_pads: &self.loading_pad_groups,
            groups: &groups,
            admit,
            drum: self.drum_time.is_some(),
            readback: self.readback.as_ref(),
        };
        let dsp = BlockDsp {
            context,
            timeline: timeline.expression,
            rate: self.rate,
            samples_per_beat: spb,
            ramp_frames,
            readback: self.readback.as_ref(),
        };
        if let Some(helpers) = fan_out {
            let volume = self.volume.get();
            fan_out::render(
                (&mut self.branches, &mut self.fan_out),
                (&mut self.routed, &mut self.played),
                &routing,
                dsp,
                sidechain,
                (helpers, output.len()),
                |branch, frames| branch.mix(frames, output, volume),
            );
            return;
        }
        let scratch = &mut self.scratch[..output.len()];
        for (index, branch) in self.branches.iter_mut().enumerate() {
            if let Some(readback) = dsp.readback {
                readback.set(index, 0.0);
            }
            if branch.source.is_none() && branch.loading.is_none() {
                continue;
            }
            let events = routing.route(
                index,
                branch,
                dsp.context.start_frame,
                scratch.len(),
                &mut self.routed,
                &mut self.played,
            );
            if let Some(loading) = &mut branch.loading {
                if branch.source.is_none() {
                    loading.remember(events);
                    continue;
                }
                if !loading.is_empty() {
                    if !loading.resume(self.track, events) {
                        continue;
                    }
                    loading.clear();
                }
            }
            branch.render(index, scratch, events, dsp, sidechain, helpers);
            branch.mix(scratch, output, self.volume.get());
        }
    }
}

struct BlockRouting<'a> {
    timeline: Option<&'a MidiTimeline>,
    midi_call: Option<(u64, f64)>,
    events: &'a [MidiEvent],
    plain_events: &'a [MidiEvent],
    pads: &'a [u128; 128],
    loading_pads: &'a [u128; 128],
    groups: &'a [i32; 128],
    admit: &'a dyn Fn(usize, &MidiEvent) -> bool,
    drum: bool,
    readback: Option<&'a RackReadback>,
}

impl BlockRouting<'_> {
    fn route<'a>(
        &self,
        index: usize,
        branch: &mut Branch,
        start_frame: u64,
        frames: usize,
        routed: &'a mut Vec<MidiEvent>,
        played: &'a mut Vec<MidiEvent>,
    ) -> &'a mut Vec<MidiEvent> {
        routed.clear();
        if let Some(pad) = &branch.pad {
            // Pending hits update pending history without interrupting audible siblings.
            let pads = if branch.source.is_none() {
                self.loading_pads
            } else {
                self.pads
            };
            let hosted =
                branch.loading.is_some() || matches!(branch.source, Some(Source::Hosted(_)));
            let damper = match &branch.source {
                Some(Source::Instrument(instrument)) => instrument.has_damper(),
                _ => hosted,
            };
            route_pad(
                pad,
                pads,
                self.groups,
                self.events,
                routed,
                (hosted, damper),
            );
        } else if !self.drum {
            let incoming = if branch.midi.is_some() {
                self.events
            } else {
                self.plain_events
            };
            routed.extend(
                incoming
                    .iter()
                    .filter(|event| (self.admit)(index, event) && branch.admit_event(event))
                    .take(EVENT_CAPACITY)
                    .copied(),
            );
        }
        if let Some(midi) = &mut branch.midi {
            played.clear();
            midi.process_limited_observed(
                start_frame,
                frames as u32,
                routed,
                ndms_midi_effects::MAX_BLOCK_NOTES,
                (
                    |id| self.timeline?.note_length_beats(id, self.midi_call),
                    |_| false,
                ),
                |event, _| {
                    if played.len() < EVENT_CAPACITY {
                        played.push(event);
                    }
                },
                |slot| {
                    if let Some(readback) = self.readback {
                        readback.midi_output(index, slot);
                    }
                },
            );
            played
        } else {
            routed
        }
    }
}

#[derive(Clone, Copy)]
struct BlockDsp<'audio, 'rack> {
    context: ProcessContext<'audio>,
    timeline: Option<&'rack MidiTimeline>,
    rate: f64,
    samples_per_beat: f64,
    ramp_frames: usize,
    readback: Option<&'rack RackReadback>,
}

impl Branch {
    // A release-triggered MIDI effect must only see releases for admitted onsets.
    // As in RackInstrument::runBlockMidi, each press opens its pitch until release.
    fn admit_event(&mut self, event: &MidiEvent) -> bool {
        if let Some((pitch, velocity)) = note_on(event) {
            let admitted = contains(self.key, pitch) && contains(self.velocity, velocity);
            if admitted && self.midi.is_some() {
                self.routed_pitches |= 1 << pitch;
            }
            return admitted;
        }
        if self.midi.is_some() {
            match event.kind {
                MidiEventKind::NoteOff { pitch, .. } | MidiEventKind::NoteOn { pitch, .. } => {
                    let bit = 1u128 << pitch.min(127);
                    let admitted = self.routed_pitches & bit != 0;
                    self.routed_pitches &= !bit;
                    return admitted;
                }
                MidiEventKind::AllNotesOff => self.routed_pitches = 0,
                _ => {}
            }
        }
        true
    }

    fn processes_inserts(&self) -> bool {
        self.active || self.part.is_some() || self.pad.is_some()
    }

    fn render<'a>(
        &mut self,
        index: usize,
        scratch: &mut [Frame],
        events: &[MidiEvent],
        dsp: BlockDsp<'a, '_>,
        sidechain: &mut SidechainResolver<'a, '_>,
        helpers: Option<&dyn Helpers>,
    ) {
        let context = dsp.context;
        match &mut self.source {
            Some(Source::Instrument(leaf)) => {
                leaf.set_transport(context.beat, dsp.samples_per_beat, context.playing);
                leaf.process_with_helpers(scratch, events, None, helpers);
                if let Some(readback) = dsp.readback {
                    readback.update_voices(index, leaf, self.sampler, events);
                }
            }
            Some(Source::Drum(nested)) => {
                nested.set_ramp_frames(dsp.ramp_frames);
                nested.process_with_routes(
                    scratch,
                    (
                        events,
                        NoteTimelines {
                            expression: dsp.timeline,
                            lengths: None,
                        },
                    ),
                    context,
                    |path| match path {
                        &[pad] => sidechain(&[(index, 0), pad]),
                        _ => None,
                    },
                    |_, _| true,
                    helpers,
                );
            }
            Some(Source::Hosted(host)) => {
                scratch.fill([0.0; 2]);
                host.process_with_routes(scratch, events, context, dsp.timeline);
            }
            None => return,
        }
        // A muted chain still measures its instrument (RackInstrument.cpp 574-575).
        if let Some(readback) = dsp.readback {
            readback.output(index, ChainDevice::Instrument, scratch);
        }
        if let Some(part) = &mut self.part {
            let pre = &mut part.pre[..scratch.len()];
            pre.copy_from_slice(scratch);
            self.tap_delay.process(pre);
        }
        if !self.processes_inserts() {
            return;
        }
        for (slot, effect) in self.effects.iter_mut().enumerate() {
            if let Some(tail) = self.tails.get_mut(slot) {
                update_effect_tail(tail, effect, scratch, !context.playing, dsp.rate);
            }
            effect.set_ramp_frames(dsp.ramp_frames);
            let sidechain = sidechain(&[(index, slot)]);
            effect.process(
                scratch,
                ProcessContext {
                    sidechain,
                    ..context
                },
            );
            if let Some(readback) = dsp.readback {
                let device = ChainDevice::Audio(slot);
                if let Some(key) = sidechain.filter(|_| !effect.passes_through()) {
                    readback.key(index, device, key.frames);
                }
                readback.output(index, device, scratch);
            }
        }
        if let Some(pad) = &mut self.pad {
            apply_decay(pad, events, scratch);
        }
        self.delay.process(scratch);
        if let Some(part) = &mut self.part {
            for (out, input) in part.post.iter_mut().zip(scratch.iter()) {
                *out = [input[0] * self.gains[0], input[1] * self.gains[1]];
            }
        }
        if self.active
            && let Some(readback) = dsp.readback
        {
            readback.peak(index, scratch, [self.gain.get(); 2]);
        }
    }

    fn mix(&self, scratch: &[Frame], output: &mut [Frame], volume: f32) {
        if self.active {
            let gains = self.gains.map(|gain| gain * volume);
            for (out, input) in output.iter_mut().zip(scratch.iter()) {
                out[0] += input[0] * gains[0];
                out[1] += input[1] * gains[1];
            }
        }
    }
}

fn update_effect_tail(
    tail: &mut EffectTail,
    effect: &AudioChild,
    frames: &[Frame],
    preview: bool,
    sample_rate: f64,
) {
    if matches!(effect, AudioChild::Bypassed | AudioChild::UnavailableHosted) {
        *tail = EffectTail::Idle;
        return;
    }
    if effect.sounds_without_input() || frames.iter().any(|frame| *frame != [0.0; 2]) {
        *tail = EffectTail::Fed;
    } else if preview {
        let elapsed = frames.len() as u64;
        let remaining = match *tail {
            EffectTail::Fed => effect.tail().saturating_add(effect.latency() as u64),
            EffectTail::Ringing(remaining) => remaining,
            EffectTail::Idle | EffectTail::Settling(_) => 0,
        };
        let settling = match *tail {
            EffectTail::Idle => 0,
            EffectTail::Settling(remaining) => remaining.saturating_sub(elapsed),
            _ => (MAX_SETTLE_SECONDS * sample_rate) as u64,
        };
        *tail = if remaining == u64::MAX {
            EffectTail::Ringing(u64::MAX)
        } else if effect.is_settled() == Some(true) {
            EffectTail::Idle
        } else if remaining > elapsed {
            EffectTail::Ringing(remaining - elapsed)
        } else if settling != 0 && effect.is_settled() == Some(false) {
            EffectTail::Settling(settling)
        } else {
            EffectTail::Idle
        };
    }
}

fn prepare_source(
    doc: &ProjectDocument,
    chain: &Chain,
    spec: PrepareSpec<f64>,
    tempo: &TempoMap,
    depth: usize,
    address: Option<RackGrainAddress>,
    hosts: &mut RackHosts,
) -> Result<Option<Source>, RackError> {
    let Child {
        kind,
        plugin_id,
        payload,
        ..
    } = &chain.instrument;
    if let Some(host) = address.and_then(|address| {
        hosts.instruments.remove(&HostedInstrumentAddress {
            drum: address.drum,
            chain: address.chain,
        })
    }) {
        if *kind != -1 || chain.instrument.bypassed || plugin_id != host.identifier() {
            return Err(RackError::Invalid(
                "hosted instrument binding does not match rack child",
            ));
        }
        return Ok(Some(Source::Hosted(host)));
    }
    if *kind == -1 {
        return if plugin_id.is_empty()
            || chain.instrument.bypassed
            || (hosts.allow_unavailable && payload.bytes().is_some())
        {
            Ok(None)
        } else {
            Err(RackError::Unsupported("hosted instrument in rack"))
        };
    }
    if *kind == 4 {
        if depth != 0 {
            return Err(RackError::Invalid("rack nesting exceeds one level"));
        }
        let nested = payload
            .rack()
            .ok_or(RackError::Invalid("nested drum rack state"))?;
        return Ok(Some(Source::Drum(Box::new(
            InstrumentRack::prepare_applied(
                doc,
                nested,
                spec,
                tempo,
                depth + 1,
                address.map(|address| (address.track, Some(address.chain))),
                hosts,
            )?,
        ))));
    }
    let state = payload.bytes().filter(|bytes| !bytes.is_empty());
    if *kind == 10
        && let Some(sample) = address.and_then(|address| doc.rack_grain_source(address))
    {
        return Ok(Some(Source::Instrument(Instrument::prepare_rack_grain(
            sample.audio.clone(),
            sample.root,
            state,
            spec.sample_rate,
        )?)));
    }
    if *kind != 1 {
        let mut instrument = json!({"kind": kind});
        if *kind == 10
            && let Some(address) = address
            && let Some(sample) = crate::grain::sample(doc, address)?
        {
            instrument["sampler"] = sample;
        }
        if *kind == 17
            && let Some(address) = address
        {
            instrument["mosaicSamples"] =
                doc.manifest()["tracks"][address.track]["instrument"]["mosaicSamples"].clone();
            if let Some(loader) = &hosts.mosaic {
                return Ok(Some(Source::Instrument(loader.prepare_chain(
                    doc,
                    &instrument,
                    state,
                    address,
                    spec.sample_rate,
                )?)));
            }
        }
        return Ok(Some(Source::Instrument(Instrument::prepare_with_state(
            doc,
            &instrument,
            state,
            spec.sample_rate,
        )?)));
    }
    let Some(sample) = chain
        .sampler
        .as_ref()
        .filter(|sample| !sample.samples.is_empty())
    else {
        return Ok(None);
    };
    let sample_rate = sample.sample_rate.round();
    if !(1.0..=f64::from(u32::MAX)).contains(&sample_rate) || !matches!(sample.channels, 1 | 2) {
        return Err(RackError::Invalid("embedded sample format"));
    }
    let frames = sample
        .samples
        .chunks_exact(sample.channels as usize)
        .map(|frame| [frame[0], *frame.get(1).unwrap_or(&frame[0])])
        .collect();
    let audio = Audio {
        sample_rate: sample_rate as u32,
        frames,
    };
    let root =
        u8::try_from(sample.root).map_err(|_| RackError::Invalid("embedded sampler root note"))?;
    Ok(Some(Source::Instrument(
        Instrument::prepare_embedded_sampler(
            audio,
            root,
            sample.loop_enabled,
            state,
            spec.sample_rate,
        )?,
    )))
}

fn contains([low, high]: [i32; 2], value: u8) -> bool {
    (low..=high).contains(&i32::from(value))
}

fn note_on(event: &MidiEvent) -> Option<(u8, u8)> {
    match event.kind {
        MidiEventKind::NoteOn {
            pitch, velocity, ..
        } if pitch <= 127 && velocity > 0.0 => Some((pitch, ndms_midi::velocity_byte(velocity))),
        _ => None,
    }
}

fn route_pad(
    pad: &Pad,
    pads: &[u128; 128],
    groups: &[i32; 128],
    input: &[MidiEvent],
    output: &mut Vec<MidiEvent>,
    (hosted, damper): (bool, bool),
) {
    let mut last_hit = None;
    let tune = pad.tune.get() as i32;
    for event in input.iter().take(EVENT_CAPACITY) {
        let tuned = |pitch| (i32::from(pitch) + tune).clamp(0, 127) as u8;
        let kind = match event.kind.with_normalized_controller() {
            MidiEventKind::ArticulationAction { .. } if hosted => event.kind,
            // A Drum Rack leaves the pedal to its pads (DrumRack.h:29): it holds no note of a
            // pad that has no damper.
            MidiEventKind::Controller {
                controller: 64 | 66,
                ..
            }
            | MidiEventKind::AddressedPedal { .. } => {
                if !damper {
                    continue;
                }
                event.kind
            }
            MidiEventKind::Expression {
                note_id,
                pitch,
                dimension,
                value,
            } if hosted && pitch == pad.trigger => MidiEventKind::Expression {
                note_id,
                pitch: tuned(pitch),
                dimension,
                value,
            },
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } if pitch == pad.trigger && velocity > 0.0 => {
                last_hit = Some(event.frame_offset);
                MidiEventKind::NoteOn {
                    note_id,
                    pitch: tuned(pitch),
                    velocity,
                }
            }
            MidiEventKind::NoteOn {
                pitch, velocity, ..
            } if velocity > 0.0 => {
                let Some(mut candidates) = pads.get(pitch as usize).copied() else {
                    continue;
                };
                let mut choked = false;
                if pad.group > 0 && last_hit != Some(event.frame_offset) {
                    while candidates != 0 {
                        let index = candidates.trailing_zeros() as usize;
                        candidates &= candidates - 1;
                        if groups[index] == pad.group {
                            choked = true;
                            break;
                        }
                    }
                }
                if !choked {
                    continue;
                }
                MidiEventKind::AllNotesOff
            }
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            } if pitch == pad.trigger => MidiEventKind::NoteOff {
                note_id,
                pitch: tuned(pitch),
                velocity: 0,
            },
            MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity,
            } if pitch == pad.trigger => MidiEventKind::NoteOff {
                note_id,
                pitch: tuned(pitch),
                velocity,
            },
            MidiEventKind::AllNotesOff
            | MidiEventKind::Controller {
                controller: 120 | 123,
                ..
            } => MidiEventKind::AllNotesOff,
            // Every pad hears the wheels, the other controllers and a program change
            // (RackInstrument.cpp:394-425).
            MidiEventKind::Controller { .. } | MidiEventKind::ProgramChange { .. } => event.kind,
            MidiEventKind::Expression { .. } if !hosted => event.kind,
            _ => continue,
        };
        output.push(MidiEvent { kind, ..*event });
    }
}

fn apply_decay(pad: &mut Pad, events: &[MidiEvent], output: &mut [Frame]) {
    let fall = pad.fall.get();
    if fall == 1.0 {
        return;
    }
    let mut hits = events
        .iter()
        .filter(|event| note_on(event).is_some())
        .peekable();
    for (position, frame) in output.iter_mut().enumerate() {
        while hits
            .next_if(|event| event.frame_offset as usize == position)
            .is_some()
        {
            pad.gain = 1.0;
        }
        frame[0] *= pad.gain;
        frame[1] *= pad.gain;
        pad.gain *= fall;
    }
    if hits
        .next_if(|event| event.frame_offset as usize == output.len())
        .is_some()
    {
        pad.gain = 1.0;
    }
}

impl DrumTime {
    fn events<'a>(
        &mut self,
        input: &'a [MidiEvent],
        output: &'a mut Vec<MidiEvent>,
        frames: usize,
        beat: f64,
        spb: f64,
    ) -> &'a [MidiEvent] {
        let (swing_amount, humanize) = (self.swing.get(), self.humanize.get());
        if (swing_amount == 0.0 && humanize == 0.0) || !spb.is_finite() || spb <= 0.0 {
            return input;
        }
        output.clear();
        let step_frames = spb * 0.25;
        let mut jitter = 0.0;
        let mut last = None;
        for event in input.iter().take(MAX_BLOCK_NOTES) {
            let mut event = *event;
            if note_on(&event).is_some() {
                let step =
                    (beat * 4.0 + f64::from(event.frame_offset) / step_frames).round() as i64;
                let swing = if step & 1 != 0 {
                    f64::from(swing_amount) * step_frames * 0.6
                } else {
                    0.0
                };
                if humanize > 0.0 && last != Some(event.frame_offset) {
                    last = Some(event.frame_offset);
                    self.rng = self.rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    jitter = f64::from((self.rng >> 9) & 0xffff) / 65535.0
                        * f64::from(humanize)
                        * step_frames
                        * 0.35;
                }
                event.frame_offset = event
                    .frame_offset
                    .saturating_add((swing + jitter).round() as u32)
                    .min(frames.saturating_sub(1) as u32);
            }
            output.push(event);
        }
        output.sort_unstable_by_key(|event| {
            (
                event.frame_offset,
                event_priority(event),
                note_identity(event),
            )
        });
        output
    }
}

impl Mono {
    fn events<'a>(
        &mut self,
        input: &[MidiEvent],
        output: &'a mut Vec<MidiEvent>,
        frames: usize,
    ) -> &'a [MidiEvent] {
        output.clear();
        let mut cursor = 0;
        for event in input.iter().take(MAX_BLOCK_NOTES) {
            if event.frame_offset > frames as u32 {
                break;
            }
            self.advance(cursor, event.frame_offset, output);
            cursor = event.frame_offset;
            let held = self.pressed.last().copied();
            match event.kind {
                MidiEventKind::NoteOn {
                    pitch, velocity, ..
                } if velocity > 0.0 && pitch <= 127 => {
                    if let Some(index) = self
                        .pressed
                        .iter()
                        .position(|other| note_pitch(other) == pitch)
                    {
                        self.pressed.remove(index);
                    }
                    if let Some(previous) = held {
                        output.push(key_off(previous, cursor, 0));
                    }
                    self.pressed.push(*event);
                    self.start(
                        *event,
                        held.map(|previous| note_pitch(&previous)),
                        cursor,
                        output,
                    );
                }
                MidiEventKind::NoteOn {
                    pitch,
                    velocity: 0.0,
                    ..
                }
                | MidiEventKind::NoteOff { pitch, .. } => {
                    let Some(index) = self.pressed.iter().position(|other| {
                        note_pitch(other) == pitch && note_identity(other) == note_identity(event)
                    }) else {
                        continue;
                    };
                    let was_sounding = index + 1 == self.pressed.len();
                    let released = self.pressed.remove(index);
                    if was_sounding {
                        let velocity = match event.kind {
                            MidiEventKind::NoteOff { velocity, .. } => velocity,
                            _ => 0,
                        };
                        output.push(key_off(released, cursor, velocity));
                        self.remaining = 0;
                        if let Some(back) = self.pressed.last().copied() {
                            self.start(back, Some(pitch), cursor, output);
                        }
                    }
                }
                MidiEventKind::AllNotesOff
                | MidiEventKind::Controller {
                    controller: 120 | 123,
                    ..
                }
                | MidiEventKind::ControlChange {
                    controller: 120 | 123,
                    ..
                } => {
                    self.pressed.clear();
                    self.remaining = 0;
                    output.push(*event);
                }
                _ => output.push(*event),
            }
        }
        self.advance(cursor, frames as u32, output);
        output
    }

    fn start(
        &mut self,
        note: MidiEvent,
        previous: Option<u8>,
        frame: u32,
        output: &mut Vec<MidiEvent>,
    ) {
        output.push(MidiEvent {
            frame_offset: frame,
            ..note
        });
        self.bend = previous.map_or(0.0, |pitch| f32::from(pitch) - f32::from(note_pitch(&note)));
        self.total = self.glide.get() as u64;
        self.remaining = if self.bend == 0.0 { 0 } else { self.total };
        if self.remaining > 0 {
            output.push(pitch_bend(note, frame, self.bend));
        }
    }

    fn advance(&mut self, from: u32, to: u32, output: &mut Vec<MidiEvent>) {
        if from >= to || self.remaining == 0 {
            return;
        }
        self.remaining = self.remaining.saturating_sub(u64::from(to - from));
        if let Some(&sounding) = self.pressed.last() {
            output.push(pitch_bend(
                sounding,
                from,
                self.bend * (self.remaining as f32 / self.total as f32),
            ));
        }
    }
}

fn event_priority(event: &MidiEvent) -> u8 {
    match event.kind {
        MidiEventKind::AllNotesOff => 0,
        MidiEventKind::NoteOff { .. } | MidiEventKind::NoteOn { velocity: 0.0, .. } => 1,
        MidiEventKind::NoteOn { .. } => 3,
        _ => 2,
    }
}

fn note_identity(event: &MidiEvent) -> u64 {
    match event.kind {
        MidiEventKind::NoteOff { note_id, .. }
        | MidiEventKind::NoteOn { note_id, .. }
        | MidiEventKind::Expression { note_id, .. } => note_id,
        _ => 0,
    }
}

fn note_pitch(event: &MidiEvent) -> u8 {
    match event.kind {
        MidiEventKind::NoteOn { pitch, .. } | MidiEventKind::NoteOff { pitch, .. } => pitch,
        _ => unreachable!("held entries are note events"),
    }
}

fn key_off(event: MidiEvent, frame_offset: u32, velocity: u8) -> MidiEvent {
    MidiEvent {
        frame_offset,
        kind: MidiEventKind::NoteOff {
            note_id: note_identity(&event),
            pitch: note_pitch(&event),
            velocity,
        },
        ..event
    }
}

fn pitch_bend(event: MidiEvent, frame_offset: u32, value: f32) -> MidiEvent {
    MidiEvent {
        frame_offset,
        kind: MidiEventKind::Expression {
            note_id: note_identity(&event),
            pitch: note_pitch(&event),
            dimension: ExpressionDimension::Pitch,
            value,
        },
        ..event
    }
}
