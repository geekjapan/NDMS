// SPDX-License-Identifier: AGPL-3.0-only
// Device routing and automation timing adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    fs::File,
    io::Read,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

use ndms_effects::{Effect, EffectError, PrepareSpec, ProcessContext, Processor, Sidechain};
use ndms_midi::SessionMeter;
use ndms_mixer::{
    EffectId, NodeId, Parameter, ParameterBlock, Sidechain as MixerSidechain, rack_path,
};
use ndms_project::ProjectDocument;
use ndms_racks::{AudioRack, CallClock, RackKind};
use ndms_transport::{MeterMap, TempoMap};
use serde_json::Value;

use crate::{
    EffectTarget, Frame, HostedInserts, MIX_FRAMES, RenderError, TrackSource,
    custom::{CustomDevice, CustomPrograms},
    host_call::HostCall,
    prepare::custom_device,
    rack,
    routing_activity::ActivityBlock,
    track_cell::{AppliedValue, TrackCell},
};
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use crate::{HostedTelemetry, hosted::HostedProcessor};

const SAMPLE_TOLERANCE: f64 = 1e-7;
/// Transport.cpp 81 reads the meter this far past the start of a call.
const METER_TOLERANCE: f64 = 1e-10;

mod rack_touch;

enum Insert {
    Leaf(Effect),
    Rack(Box<AudioRack>),
    Custom(Box<CustomDevice>),
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    Hosted(Box<HostedProcessor>),
}

impl Insert {
    fn latency_frames(&self) -> usize {
        match self {
            Self::Leaf(leaf) => leaf.latency_frames(),
            Self::Custom(custom) => custom.latency_frames(),
            Self::Rack(rack) => rack.latency_frames(),
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            Self::Hosted(hosted) => hosted.latency_frames(),
        }
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    fn reported_latency(&self) -> usize {
        match self {
            Self::Rack(rack) => rack.reported_latency(),
            Self::Hosted(hosted) => hosted.reported_latency(),
            _ => self.latency_frames(),
        }
    }

    fn tail_frames(&self) -> u64 {
        match self {
            Self::Leaf(leaf) => leaf.tail_frames(),
            Self::Custom(custom) => {
                tail_without_latency(custom.tail_frames(), custom.latency_frames())
            }
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            Self::Hosted(_) => 0,
            Self::Rack(rack) => tail_without_latency(rack.tail_frames(), rack.latency_frames()),
        }
    }

    fn begin_call(&mut self) {
        match self {
            Self::Leaf(leaf) => leaf.begin_call(),
            Self::Rack(rack) => rack.begin_call(),
            _ => {}
        }
    }

    fn sounds_without_input(&self) -> bool {
        match self {
            Self::Leaf(leaf) => leaf.sounds_without_input(),
            Self::Rack(rack) => rack.sounds_without_input(),
            _ => false,
        }
    }

    fn has_meters(&self) -> bool {
        matches!(self, Self::Leaf(_) | Self::Rack(_))
    }

    fn is_settled(&self) -> bool {
        match self {
            Self::Leaf(leaf) => leaf.is_idle(),
            Self::Rack(rack) => rack.is_settled(),
            _ => true,
        }
    }

    fn supports_parameter(&self, index: u32) -> bool {
        match self {
            Self::Leaf(leaf) => leaf.supports_parameter(index),
            Self::Custom(custom) => custom.supports_parameter(index),
            Self::Rack(rack) => rack.supports_parameter(index),
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            Self::Hosted(_) => false,
        }
    }

    /// Whether automation, a macro, CV or a controller can move this control.
    fn automates_parameter(&self, index: u32) -> bool {
        match self {
            Self::Leaf(leaf) => leaf.automates_parameter(index),
            _ => self.supports_parameter(index),
        }
    }

    fn control_name(&self, child: Option<(usize, usize)>, index: u32) -> Option<String> {
        match (self, child) {
            (Self::Rack(rack), Some((chain, slot))) => rack.chain_control_name(chain, slot, index),
            (Self::Leaf(leaf), None) => Some(ndms_racks::control_name(leaf, index)),
            _ => None,
        }
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        match self {
            Self::Leaf(leaf) => leaf.set_parameter(index, value),
            Self::Custom(custom) => custom.set_parameter(index, value),
            Self::Rack(rack) => rack.set_parameter(index, value),
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            Self::Hosted(_) => unreachable!("validated hosted automation"),
        }
    }

    fn set_bar_numerator(&mut self, numerator: u32) {
        match self {
            Self::Leaf(leaf) => leaf.set_bar_numerator(numerator),
            Self::Rack(rack) => rack.set_bar_numerator(numerator),
            _ => {}
        }
    }

    fn set_ramp_frames(&mut self, frames: usize) {
        match self {
            Self::Leaf(leaf) => leaf.set_ramp_frames(frames),
            Self::Rack(rack) => rack.set_ramp_frames(frames),
            _ => {}
        }
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        match self {
            Self::Leaf(leaf) => leaf.process(frames, context),
            Self::Custom(custom) => custom.process(frames, context),
            Self::Rack(rack) => rack.process(frames, context),
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            Self::Hosted(hosted) => {
                hosted.process_with_sidechain(frames, context.start_frame, &[], context.sidechain)
            }
        }
    }

    /// Start over for a move of the playhead.
    fn seek(&mut self) {
        match self {
            Self::Leaf(leaf) => leaf.reset_for_seek(),
            Self::Custom(custom) => custom.reset(),
            Self::Rack(rack) => rack.reset(),
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            Self::Hosted(hosted) => hosted.reset(),
        }
    }
}

impl Insert {
    /// Take over the state of the same device after an edit. Returns `Some(changed)` when it
    /// continues, or `None` when it starts again.
    fn continue_from(
        &mut self,
        previous: &mut Self,
        link: &crate::continuity::InsertLink,
        driven: impl Fn(Option<(usize, usize)>, u32) -> bool,
    ) -> Option<bool> {
        match (self, previous) {
            (Self::Leaf(next), Self::Leaf(old)) => {
                next.continue_edit_with_change(old, &link.edit, |param| driven(None, param))
            }
            (Self::Rack(next), Self::Rack(old)) => {
                Some(next.continue_from_with(old, &link.rack, driven))
            }
            (Self::Custom(next), Self::Custom(old)) if next.has_same_grant(old) => {
                let mut changed = old.restore_parameters_from(next, |param| driven(None, param));
                std::mem::swap(next, old);
                for &(index, value) in link.edit.controls() {
                    if !driven(None, index) {
                        next.set_parameter(index, value);
                        changed = true;
                    }
                }
                Some(changed)
            }
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            (Self::Hosted(next), Self::Hosted(old)) if next.can_continue_live_from(old) => {
                HostedProcessor::move_live_from(next, old);
                Some(false)
            }
            _ => None,
        }
    }
}

fn tail_without_latency(tail: u64, latency: usize) -> u64 {
    if tail == u64::MAX {
        tail
    } else {
        tail.saturating_sub(latency as u64)
    }
}

// Stopped inserts retain their own tail budget so that a silent delayed
// signal can still wake a later insert in the same chain.
enum Tail {
    Untracked,
    Idle,
    Fed,
    Ringing(u64),
    /// Silent, but the device has not gone to sleep and its meters still move.
    Settling(u64),
}

/// Nota stops a silent strip after this time when a device never sleeps (RenderTypes.h:44).
const MAX_SETTLE_SECONDS: f64 = 30.0;

pub(crate) struct Effects {
    pub(crate) midi_keys: crate::midi_keys::MidiKeys,
    tracks: Vec<Vec<Option<Insert>>>,
    master: Vec<Option<Insert>>,
    // One list per track, then Master.
    parked: Vec<Vec<Option<Insert>>>,
    clock: EffectClock,
    tails: Vec<Vec<Tail>>,
    held_beat: Option<f64>,
    /// The frame where the callback that holds the playhead begins.
    held_from: u64,
    /// Nota's current render segment on the tracks and on Master.
    segments: [HostCall; 2],
    segment_frame: u64,
    master_keyed: bool,
    pub(crate) offline: bool,
    pub(crate) sleep_inhibited: Option<Arc<AtomicBool>>,
    tail: u64,
    applied_rack_parameters: Vec<AppliedRackParameter>,
    pub(crate) skipped: crate::skipped::Skipped,
    cv_writes: Vec<AudioCvWrite>,
    parameter_previews: Vec<ParameterPreview>,
    active_parameter_previews: Vec<usize>,
}

/// The inserts of one track while another thread holds them.
#[derive(Default)]
pub(crate) struct InsertStrip {
    inserts: Vec<Option<Insert>>,
    tails: Vec<Tail>,
}

impl InsertStrip {
    pub fn len(&self) -> usize {
        self.inserts.len()
    }

    /// Whether an editor action waits for the next render.
    pub fn has_pending_action(&self) -> bool {
        self.inserts.iter().flatten().any(|insert| match insert {
            Insert::Leaf(effect) => effect.has_pending_action(),
            Insert::Rack(rack) => rack.has_pending_action(),
            _ => false,
        })
    }
}

pub(crate) struct ParameterPreview {
    pub effect: EffectTarget,
    pub parameter: u32,
    pub range: std::ops::RangeInclusive<f32>,
    value: Option<f32>,
}

struct AudioCvWrite {
    effect: EffectId,
    child: Option<(usize, usize)>,
    parameter: u32,
    value: f32,
}

struct AppliedRackParameter {
    effect: EffectId,
    child: (usize, usize),
    parameter: u32,
    value: AppliedValue,
}

/// Move an effect into a rack or out of it, and keep the receiving insert awake.
fn swap_regrouped(
    (inner, rack_tail): (&mut Effect, &mut Tail),
    (leaf, tail): (&mut Effect, &mut Tail),
    grouped: bool,
) {
    let edit = ndms_effects::EffectEdit::default();
    let (moved, tail) = if grouped {
        (inner.continue_edit_from(leaf, &edit), rack_tail)
    } else {
        (leaf.continue_edit_from(inner, &edit), tail)
    };
    if moved && matches!(tail, Tail::Idle) {
        *tail = Tail::Fed;
    }
}

impl Effects {
    pub(crate) fn set_sample_phase(&mut self, phase: f64) {
        self.clock.tempo.set_sample_phase(phase);
    }

    fn strip_mut(&mut self, node: NodeId) -> Option<&mut [Option<Insert>]> {
        Some(match node {
            NodeId::Track(track) => self.tracks.get_mut(track)?,
            NodeId::Master => &mut self.master,
        })
    }

    fn insert_mut(&mut self, id: EffectId) -> Option<&mut Insert> {
        self.strip_mut(id.node)?.get_mut(id.slot?)?.as_mut()
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn hosted_mut(&mut self, id: EffectId) -> Option<&mut HostedProcessor> {
        match self.insert_mut(id)? {
            Insert::Hosted(hosted) => Some(hosted),
            _ => None,
        }
    }

    pub(crate) fn parameter_previews(&self) -> &[ParameterPreview] {
        &self.parameter_previews
    }

    pub(crate) fn set_parameter_preview(
        &mut self,
        tracks: &mut [TrackSource],
        index: usize,
        value: Option<f32>,
    ) {
        let Some(preview) = self.parameter_previews.get_mut(index) else {
            return;
        };
        if preview.value == value || value.is_some_and(|value| !preview.range.contains(&value)) {
            return;
        }
        let previous = std::mem::replace(&mut preview.value, value);
        match (previous, value) {
            (None, Some(_)) => self.active_parameter_previews.push(index),
            (Some(_), None) => {
                self.active_parameter_previews
                    .retain(|&active| active != index);
            }
            _ => {}
        }
        self.apply_parameter_preview(tracks, index);
    }

    /// Empty strips and the same clock for the look-ahead worker.
    pub(crate) fn ahead(&self) -> Self {
        Self {
            midi_keys: Default::default(),
            tracks: self.tracks.iter().map(|_| Vec::new()).collect(),
            master: Vec::new(),
            clock: self.clock.clone(),
            tails: self.tails.iter().map(|_| Vec::new()).collect(),
            parked: self.parked.iter().map(|_| Vec::new()).collect(),
            held_beat: None,
            held_from: 0,
            segments: [HostCall::default(); 2],
            segment_frame: u64::MAX,
            master_keyed: false,
            offline: false,
            sleep_inhibited: None,
            tail: 0,
            applied_rack_parameters: Vec::new(),
            skipped: Default::default(),
            cv_writes: Vec::new(),
            parameter_previews: Vec::new(),
            active_parameter_previews: Vec::new(),
        }
    }

    pub(crate) fn swap_strip(&mut self, track: usize, strip: &mut InsertStrip) {
        std::mem::swap(&mut self.tracks[track], &mut strip.inserts);
        std::mem::swap(&mut self.tails[track], &mut strip.tails);
    }

    pub(crate) fn has_inserts(&self, track: usize) -> bool {
        self.tracks[track].iter().any(Option::is_some)
    }

    /// Whether every insert is built in. A Custom device answers to a grant that
    /// can end during playback, so none of its output is rendered in advance.
    pub(crate) fn renders_ahead(&self, track: usize) -> bool {
        !self.midi_keys.reaches(track)
            && self.tracks[track]
                .iter()
                .flatten()
                .all(|insert| match insert {
                    Insert::Leaf(_) => true,
                    Insert::Rack(rack) => rack.is_builtin(),
                    _ => false,
                })
    }

    pub(crate) fn previews_track(&self, track: usize) -> bool {
        self.active_parameter_previews
            .iter()
            .any(|&index| self.parameter_previews[index].effect.node() == NodeId::Track(track))
    }

    pub(crate) fn clear_parameter_previews(&mut self, tracks: &mut [TrackSource]) {
        while let Some(index) = self.active_parameter_previews.pop() {
            self.parameter_previews[index].value = None;
            self.apply_parameter_preview(tracks, index);
        }
    }

    fn apply_parameter_preview(&mut self, tracks: &mut [TrackSource], index: usize) {
        let ParameterPreview {
            effect,
            parameter,
            value,
            ..
        } = self.parameter_previews[index];
        match effect {
            EffectTarget::Insert(id) => {
                if let Some(Insert::Leaf(leaf)) = self.insert_mut(id) {
                    leaf.preview_parameter(parameter, value);
                }
            }
            EffectTarget::Rack { host, child } => {
                if let Some(Insert::Rack(rack)) = self.insert_mut(host) {
                    rack.preview_parameter(child, parameter, value);
                } else if let EffectId {
                    node: NodeId::Track(track),
                    slot: None,
                } = host
                    && let Some(TrackSource::Instrument(source)) = tracks.get_mut(track)
                    && let Some(rack) = source.instrument.rack_mut(None)
                {
                    rack.preview_parameter(child, parameter, value);
                }
            }
            EffectTarget::RackControl {
                node,
                rack,
                control,
            } => self.touch_rack_control(tracks, (node, rack, control), parameter, value),
            EffectTarget::Instrument { track } => {
                if let Some(TrackSource::Instrument(source)) = tracks.get_mut(track)
                    && let crate::rack::TrackInstrument::Leaf(leaf) = &mut source.instrument
                {
                    leaf.preview_parameter(parameter as usize, value);
                }
            }
            EffectTarget::Midi { track, slot } => {
                if let Some(TrackSource::Instrument(source)) = tracks.get_mut(track)
                    && let Some((chain, slot)) = source.chain.leaf_mut_at(slot)
                {
                    chain.preview_parameter(slot, parameter as usize, value);
                }
            }
            EffectTarget::RhythmVoice { track, voice, slot } => {
                if let Some(TrackSource::Instrument(source)) = tracks.get_mut(track)
                    && let crate::rack::TrackInstrument::Leaf(leaf) = &mut source.instrument
                {
                    leaf.preview_rhythm_effect(voice, slot, parameter, value);
                }
            }
        }
    }

    pub(crate) fn rack_readback(
        &self,
        node: NodeId,
        index: usize,
    ) -> Option<&ndms_racks::RackReadback> {
        let slot = Some(index);
        self.audio_rack(EffectId { node, slot })?.readback()
    }

    pub(crate) fn visit_effect_readbacks(
        &mut self,
        mut register: impl FnMut(crate::EffectReadback),
    ) {
        let strips = self
            .tracks
            .iter_mut()
            .enumerate()
            .map(|(track, strip)| (NodeId::Track(track), strip));
        for (node, strip) in strips.chain([(NodeId::Master, &mut self.master)]) {
            for (slot, insert) in strip.iter_mut().enumerate() {
                let Some(Insert::Leaf(effect)) = insert else {
                    continue;
                };
                let observer = effect.enable_observation();
                let actions = effect.enable_actions();
                if observer.is_some() || actions.is_some() {
                    register(crate::EffectReadback {
                        id: EffectId {
                            node,
                            slot: Some(slot),
                        },
                        observer,
                        actions,
                    });
                }
            }
        }
    }

    fn insert(&self, id: EffectId) -> Option<&Insert> {
        let strip = match id.node {
            NodeId::Track(track) => self.tracks.get(track)?,
            NodeId::Master => &self.master,
        };
        strip.get(id.slot?)?.as_ref()
    }

    /// Visit the devices that play only the readable part of their saved state, with the chain
    /// of one inside a rack.
    pub(crate) fn damaged_devices(
        &self,
        node: NodeId,
        found: &mut dyn FnMut(Option<&str>, ndms_racks::DamagedKind),
    ) {
        let strip = match node {
            NodeId::Track(track) => self.tracks.get(track),
            NodeId::Master => Some(&self.master),
        };
        for insert in strip.into_iter().flatten() {
            match insert {
                Some(Insert::Leaf(effect)) => {
                    if let Some(kind) = effect.damaged_kind() {
                        found(None, ndms_racks::DamagedKind::Effect(kind));
                    }
                }
                Some(Insert::Rack(rack)) => {
                    for child in rack.damaged_devices() {
                        found(Some(&child.chain), child.device);
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn is_hosted(&self, id: EffectId, child: Option<(usize, usize)>) -> bool {
        match (self.insert(id), child) {
            (Some(Insert::Rack(rack)), Some((chain, slot))) => {
                rack.is_hosted_chain_effect(chain, slot)
            }
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            (Some(Insert::Hosted(_)), None) => true,
            _ => false,
        }
    }

    /// The value from 0 to 1 of a plug-in or Custom control. Built-in effects keep their own
    /// ranges and return `None`.
    pub(crate) fn cv_default(
        &self,
        id: EffectId,
        child: Option<(usize, usize)>,
        parameter: u32,
    ) -> Option<f32> {
        match (self.insert(id)?, child) {
            (Insert::Rack(rack), Some((chain, slot))) => {
                rack.chain_effect_cv_default(chain, slot, parameter)
            }
            (Insert::Custom(custom), None) => custom.normalized_parameter(parameter),
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            (Insert::Hosted(hosted), None) => hosted.cv_default(parameter),
            _ => None,
        }
    }

    /// Reserves a plug-in's control for a cable, with the value it has without the cable.
    pub(crate) fn bind_cv(
        &mut self,
        id: EffectId,
        child: Option<(usize, usize)>,
        parameter: u32,
        base: f32,
    ) {
        match (self.insert_mut(id), child) {
            (Some(Insert::Rack(rack)), Some((chain, slot))) => {
                rack.bind_chain_effect_cv(chain, slot, parameter, base);
            }
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            (Some(Insert::Hosted(hosted)), None) => hosted.bind_cv(parameter, base),
            _ => {}
        }
    }

    fn leaf_effect(&self, id: EffectId) -> Option<&Effect> {
        let Insert::Leaf(effect) = self.insert(id)? else {
            return None;
        };
        Some(effect)
    }

    pub(crate) fn effect_kind_id(&self, id: EffectId) -> Option<&'static str> {
        self.leaf_effect(id)?.id()
    }

    pub(crate) fn level_measurement(&self, id: EffectId) -> Option<ndms_effects::LevelMeasurement> {
        let effect = self.leaf_effect(id)?;
        effect.level_measurement()
    }

    pub(crate) fn utility_gain_match(&self, id: EffectId) -> Option<ndms_effects::UtilityGain> {
        self.leaf_effect(id)?.utility_gain_match()
    }

    pub(crate) fn commit_auto_shift_learn(
        &mut self,
        id: EffectId,
    ) -> Option<ndms_effects::AutoShiftKey> {
        let Insert::Leaf(effect) = id
            .slot
            .and_then(|slot| self.strip_mut(id.node)?.get_mut(slot)?.as_mut())?
        else {
            return None;
        };
        effect.commit_auto_shift_learn()
    }

    pub(crate) fn run_builtin_action(
        &mut self,
        id: EffectId,
        kind: u32,
        action: ndms_effects::DeviceAction,
    ) -> bool {
        if !ndms_effects::accepts_live_action(kind, action) {
            return false;
        }
        let Some(Insert::Leaf(effect)) = id
            .slot
            .and_then(|slot| self.strip_mut(id.node)?.get_mut(slot)?.as_mut())
        else {
            return false;
        };
        effect.id() == ndms_effects::builtin_id(kind)
            && effect.device_action(action.id, action.index, action.value)
    }

    pub(crate) fn observer(&self, id: EffectId) -> Option<&ndms_effects::EffectObserver> {
        self.leaf_effect(id)?.observer()
    }

    pub(crate) fn action_sender(&self, id: EffectId) -> Option<&ndms_effects::ActionSender> {
        self.leaf_effect(id)?.action_sender()
    }

    pub(crate) fn measure_racks(&self, block: u32) {
        for insert in self.tracks.iter().chain([&self.master]).flatten().flatten() {
            if let Insert::Rack(rack) = insert
                && let Some(readback) = rack.readback()
            {
                readback.measure(block);
            }
        }
    }

    pub(crate) fn observe_audio_racks(
        &mut self,
        mut register: impl FnMut(NodeId, usize, ndms_racks::RackReadback),
    ) {
        let strips = self
            .tracks
            .iter_mut()
            .enumerate()
            .map(|(track, strip)| (NodeId::Track(track), strip));
        for (node, strip) in strips.chain([(NodeId::Master, &mut self.master)]) {
            for (index, insert) in strip.iter_mut().enumerate() {
                if let Some(Insert::Rack(rack)) = insert {
                    register(node, index, rack.observe());
                }
            }
        }
    }

    pub(crate) fn prepare(
        doc: &ProjectDocument,
        tempo: &TempoMap,
        sample_rate: f64,
        mut hosted: HostedInserts,
        custom: &CustomPrograms,
        sources: &[TrackSource],
    ) -> Result<Self, RenderError> {
        let manifest = doc.manifest();
        let mut applied_rack_parameters = Vec::new();
        let mut skipped = crate::skipped::Skipped::default();
        let mut midi_keys = crate::midi_keys::MidiKeys::default();
        let tracks = array(manifest, "tracks")?
            .iter()
            .enumerate()
            .map(|(index, track)| {
                let label = track["name"].as_str().filter(|name| !name.is_empty());
                let location = label.map_or_else(
                    || format!("Track {}", index + 1),
                    |name| format!("Track {} ({name})", index + 1),
                );
                prepare_strip(
                    doc,
                    track,
                    (NodeId::Track(index), &location),
                    sample_rate,
                    (&mut hosted, custom),
                    (&mut applied_rack_parameters, &mut skipped),
                    &mut midi_keys,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let master = prepare_strip(
            doc,
            &manifest["master"],
            (NodeId::Master, "Master"),
            sample_rate,
            (&mut hosted, custom),
            (&mut applied_rack_parameters, &mut skipped),
            &mut midi_keys,
        )?;
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        hosted.reject_unused_racks()?;
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if !hosted.is_empty() {
            return Err(RenderError::InvalidSetting(
                "unused hosted insert endpoints".into(),
            ));
        }
        let processors = tracks.iter().flatten().chain(&master).flatten();
        let active = processors.clone().next().is_some();
        let tail = processors
            .map(Insert::tail_frames)
            .try_fold(0_u64, |total, tail| {
                if total == u64::MAX || tail == u64::MAX {
                    Ok(u64::MAX)
                } else {
                    total.checked_add(tail).ok_or_else(|| {
                        RenderError::InvalidSetting("effect tails exceed the timeline".into())
                    })
                }
            })?;
        let clock = EffectClock::prepare(manifest, tempo, sample_rate, active)?;
        let tails = tracks
            .iter()
            .chain([&master])
            .map(|strip| {
                strip
                    .iter()
                    .map(|insert| {
                        if insert.as_ref().is_some_and(|insert| {
                            insert.has_meters()
                                || insert.tail_frames() != 0
                                || insert.latency_frames() != 0
                        }) {
                            Tail::Idle
                        } else {
                            Tail::Untracked
                        }
                    })
                    .collect()
            })
            .collect();
        let mut parameter_previews = Vec::new();
        let mut register = |effect, leaf: &Effect| {
            parameter_previews.extend(leaf.preview_controls().map(|(parameter, range)| {
                ParameterPreview {
                    effect,
                    parameter,
                    range,
                    value: None,
                }
            }));
        };
        let strips = tracks
            .iter()
            .enumerate()
            .map(|(track, strip)| (NodeId::Track(track), strip));
        for (node, strip) in strips.chain([(NodeId::Master, &master)]) {
            for (slot, insert) in strip.iter().enumerate() {
                let host = EffectId {
                    node,
                    slot: Some(slot),
                };
                match insert {
                    Some(Insert::Leaf(leaf)) => register(EffectTarget::Insert(host), leaf),
                    Some(Insert::Rack(rack)) => rack.visit_effects(|child, leaf| {
                        register(EffectTarget::Rack { host, child }, leaf)
                    }),
                    _ => {}
                }
            }
        }
        for (track, source) in sources.iter().enumerate() {
            if let TrackSource::Instrument(source) = source
                && let Some(rack) = source.instrument.rack(None)
            {
                let host = EffectId {
                    node: NodeId::Track(track),
                    slot: None,
                };
                rack.visit_effects(|child, leaf| {
                    register(EffectTarget::Rack { host, child }, leaf)
                });
            }
        }
        Self::register_rack_controls(sources, &tracks, &master, &mut parameter_previews);
        let active_parameter_previews = Vec::with_capacity(parameter_previews.len());
        let parked = (tracks.iter().chain([&master]))
            .map(|strip| strip.iter().map(|_| None).collect())
            .collect();
        let keyed = |route: &Value| route["sidechainSource"].as_i64().unwrap_or(-1) >= 0;
        let nested = |route: &Value| route["source"].as_i64().unwrap_or(-1) >= 0;
        let master_keyed = array(&manifest["master"], "devices")?.iter().any(keyed)
            || array(&manifest["master"], "nestedSidechains")?
                .iter()
                .any(nested);
        Ok(Self {
            tracks,
            master,
            parked,
            clock,
            tails,
            held_beat: None,
            held_from: 0,
            segments: [HostCall::default(); 2],
            segment_frame: u64::MAX,
            master_keyed,
            offline: false,
            sleep_inhibited: None,
            tail,
            applied_rack_parameters,
            skipped,
            cv_writes: Vec::new(),
            parameter_previews,
            active_parameter_previews,
            midi_keys,
        })
    }

    pub(crate) fn cv_output(
        &self,
        id: EffectId,
        child: Option<(usize, usize)>,
        parameter: u32,
    ) -> Option<f32> {
        match (self.insert(id)?, child) {
            (Insert::Leaf(effect), None) => effect.cv_output(parameter),
            (Insert::Rack(rack), Some((chain, slot))) => {
                rack.chain_cv_output(chain, slot, parameter)
            }
            _ => None,
        }
    }

    pub(crate) fn supports_cv(
        &self,
        id: EffectId,
        child: Option<(usize, usize)>,
        parameter: u32,
    ) -> bool {
        match (self.insert(id), child) {
            (Some(Insert::Rack(rack)), Some((chain, slot))) => {
                rack.supports_chain_parameter(chain, slot, parameter)
            }
            (Some(insert), None) => insert.automates_parameter(parameter),
            _ => false,
        }
    }

    /// The name of a control of an insert or of a device inside its rack.
    pub(crate) fn control_name(
        &self,
        id: EffectId,
        child: Option<(usize, usize)>,
        parameter: u32,
    ) -> Option<String> {
        self.insert(id)?.control_name(child, parameter)
    }

    pub(crate) fn reserve_cv_writes(&mut self, count: usize) {
        self.cv_writes.reserve_exact(count);
    }

    pub(crate) fn clear_cv_writes(&mut self) {
        self.cv_writes.clear();
    }

    pub(crate) fn set_cv(
        &mut self,
        effect: EffectId,
        child: Option<(usize, usize)>,
        parameter: u32,
        value: f32,
    ) {
        self.cv_writes.push(AudioCvWrite {
            effect,
            child,
            parameter,
            value,
        });
    }

    pub(crate) fn latency(&self, id: EffectId) -> usize {
        self.insert(id).map_or(0, Insert::latency_frames)
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn reported_latency(&self, id: EffectId) -> usize {
        self.insert(id).map_or(0, Insert::reported_latency)
    }

    pub(crate) fn strip_latency(&self, node: NodeId) -> usize {
        let strip = match node {
            NodeId::Track(index) => &self.tracks[index],
            NodeId::Master => &self.master,
        };
        strip
            .iter()
            .flatten()
            .map(Insert::latency_frames)
            .fold(0, usize::saturating_add)
    }

    pub(crate) fn tail_frames(&self) -> u64 {
        self.tail
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tracks
            .iter()
            .flatten()
            .chain(&self.master)
            .all(Option::is_none)
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn hosted_telemetry(&self) -> HostedTelemetry {
        let mut total = HostedTelemetry::default();
        for insert in self.tracks.iter().flatten().chain(&self.master).flatten() {
            match insert {
                Insert::Hosted(hosted) => total.merge(hosted.telemetry()),
                Insert::Rack(rack) => total.merge(rack.hosted_telemetry()),
                _ => {}
            }
        }
        total
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn wait_for_pending_hosted_insert_wet(
        &mut self,
        deadline: std::time::Instant,
    ) -> Result<(), String> {
        for insert in self
            .tracks
            .iter_mut()
            .flatten()
            .chain(&mut self.master)
            .flatten()
        {
            if let Insert::Hosted(hosted) = insert {
                hosted.wait_for_pending_wet(deadline)?;
            }
        }
        Ok(())
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn take_hosted_error(&mut self) -> Option<ndms_plugins::PluginError> {
        self.tracks
            .iter_mut()
            .flatten()
            .chain(&mut self.master)
            .flatten()
            .find_map(|insert| {
                if let Insert::Hosted(hosted) = insert {
                    hosted.take_error()
                } else {
                    None
                }
            })
    }

    pub(crate) fn set_render_mode(
        &mut self,
        position: u64,
        preview_position: Option<u64>,
        offline: bool,
    ) {
        self.held_from = position;
        self.held_beat = preview_position.map(|frame| {
            self.clock
                .tempo
                .beat_at_sample(frame as f64, self.clock.sample_rate)
        });
        self.offline = offline;
    }

    /// Record the frames left in Nota's render segment. Tracks follow the CV control
    /// interval; Master spans the whole callback unless CV or a key feeds it.
    pub(crate) fn begin_segment(&mut self, frame: u64, frames: usize, control: usize) {
        let master = if self.master_segmented() {
            control
        } else {
            frames
        };
        let continues = frame > self.segment_frame;
        self.segment_frame = frame;
        for (segment, frames) in self.segments.iter_mut().zip([control, master]) {
            let end = frame.saturating_add(frames as u64);
            if !(continues && frame < segment.end && segment.end == end) {
                *segment = HostCall { start: frame, end };
            }
        }
    }

    pub(crate) fn track_segment(&self) -> HostCall {
        self.segments[0]
    }

    fn master_segmented(&self) -> bool {
        self.master_keyed
            || self
                .cv_writes
                .iter()
                .any(|write| write.effect.node == NodeId::Master)
    }

    pub(crate) fn needs_stopped_idle_render(&self, tracks: &[crate::TrackSource]) -> bool {
        let settling = |tail: &Tail| matches!(tail, Tail::Settling(_));
        if self.tails.iter().flatten().any(settling) {
            return true;
        }
        self.tracks
            .iter()
            .zip(tracks)
            .map(|(strip, track)| (strip, matches!(track, crate::TrackSource::Instrument(_))))
            .chain([(&self.master, false)])
            .any(|(strip, instrument)| {
                strip.iter().flatten().any(|insert| match insert {
                    Insert::Leaf(effect) if instrument => effect.needs_stopped_idle_render(),
                    Insert::Rack(rack) if instrument => rack.needs_stopped_idle_render(),
                    Insert::Leaf(effect) => effect.has_pending_update(),
                    Insert::Rack(rack) => rack.has_pending_update(),
                    _ => false,
                })
            })
    }

    pub(crate) fn has_ringing_inserts(&self) -> bool {
        self.tails
            .iter()
            .flatten()
            .any(|tail| matches!(tail, Tail::Fed | Tail::Ringing(_)))
            || self
                .tracks
                .iter()
                .chain([&self.master])
                .flatten()
                .flatten()
                .any(Insert::sounds_without_input)
    }

    fn audio_rack(&self, id: EffectId) -> Option<&AudioRack> {
        match self.insert(id)? {
            Insert::Rack(rack) => Some(rack),
            _ => None,
        }
    }

    pub(crate) fn has_strata(&self, id: EffectId) -> bool {
        self.effect_kind_id(id) == Some("strata")
            || self.audio_rack(id).is_some_and(AudioRack::has_strata)
    }

    pub(crate) fn continue_strata(&mut self, previous: &mut Self, id: EffectId) {
        let (Some(Insert::Leaf(next)), Some(Insert::Leaf(old))) =
            (self.insert_mut(id), previous.insert_mut(id))
        else {
            return;
        };
        if next.id() == Some("strata") && old.id() == Some("strata") {
            std::mem::swap(next, old);
        }
    }

    pub(crate) fn visit_effects_mut(&mut self, visit: &mut dyn FnMut(&mut Effect)) {
        for insert in self.tracks.iter_mut().chain([&mut self.master]).flatten() {
            match insert {
                Some(Insert::Leaf(effect)) => visit(effect),
                Some(Insert::Rack(rack)) => rack.visit_effects_mut(visit),
                _ => {}
            }
        }
    }

    pub(crate) fn continue_all_strata(&mut self, previous: &mut Self) {
        self.continue_matching_inserts(previous, |next, old| {
            matches!((next, old), (Some(Insert::Leaf(next)), Some(Insert::Leaf(old)))
                if next.id() == Some("strata") && old.id() == Some("strata"))
        });
        let old = previous.tracks.iter_mut().chain([&mut previous.master]);
        let next = self.tracks.iter_mut().chain([&mut self.master]);
        for (next, old) in next
            .zip(old)
            .flat_map(|(next, old)| next.iter_mut().zip(old))
        {
            if let (Some(Insert::Rack(next)), Some(Insert::Rack(old))) = (next, old) {
                next.continue_strata_from(old);
            }
        }
    }

    pub(crate) fn replacement_count(&self) -> usize {
        self.tracks
            .iter()
            .chain([&self.master])
            .flatten()
            .filter(|item| matches!(item, Some(Insert::Custom(device)) if device.replacing()))
            .count()
    }

    pub(crate) fn can_attach_hosted_from(&self, previous: &Self) -> bool {
        self.tracks.len() == previous.tracks.len()
            && self
                .tracks
                .iter()
                .chain([&self.master])
                .zip(previous.tracks.iter().chain([&previous.master]))
                .all(|(next, old)| {
                    next.len() == old.len()
                        && next.iter().zip(old).all(|(next, old)| match (next, old) {
                            #[cfg(any(
                                unix,
                                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                            ))]
                            (Some(Insert::Hosted(next)), Some(Insert::Hosted(old))) => {
                                next.can_continue_live_from(old)
                            }
                            #[cfg(any(
                                unix,
                                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                            ))]
                            (Some(Insert::Hosted(next)), None) => next.is_prepared_live(),
                            #[cfg(any(
                                unix,
                                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                            ))]
                            (Some(Insert::Rack(next)), Some(Insert::Rack(old))) => {
                                next.can_attach_hosted_from(old)
                            }
                            #[cfg(any(
                                unix,
                                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                            ))]
                            (Some(Insert::Hosted(_)), _) | (_, Some(Insert::Hosted(_))) => false,
                            (Some(Insert::Custom(next)), Some(Insert::Custom(old))) => {
                                next.can_attach_from(old)
                            }
                            (Some(Insert::Custom(next)), None) => {
                                !next.replacing()
                                    && next.is_approved()
                                    && next.latency_frames() == 0
                            }
                            (Some(next), Some(old)) => {
                                std::mem::discriminant(next) == std::mem::discriminant(old)
                            }
                            (None, None) => true,
                            _ => false,
                        })
                })
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn continue_hosted_from(&mut self, previous: &mut Self) {
        let next = self.tracks.iter_mut().chain([&mut self.master]);
        let old = previous.tracks.iter_mut().chain([&mut previous.master]);
        let tails = self.tails.iter_mut().zip(&mut previous.tails);
        for ((next, old), (tail, old_tail)) in
            next.zip(old)
                .zip(tails)
                .flat_map(|((next, old), (tails, old_tails))| {
                    next.iter_mut()
                        .zip(old)
                        .zip(tails.iter_mut().zip(old_tails))
                })
        {
            match (next, old) {
                (Some(Insert::Hosted(next)), Some(Insert::Hosted(old))) => {
                    HostedProcessor::move_live_from(next, old)
                }
                // continue_unchanged already moved racks with no live hosted children.
                (Some(Insert::Rack(next)), Some(Insert::Rack(old)))
                    if !(next.is_builtin() && old.is_builtin()) =>
                {
                    next.continue_hosted_from(old);
                    if !matches!(tail, Tail::Untracked) && !matches!(old_tail, Tail::Untracked) {
                        std::mem::swap(tail, old_tail);
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn fade_in_custom_approvals(&mut self, previous: &mut Self) {
        let next = self.tracks.iter_mut().chain([&mut self.master]);
        let old = previous.tracks.iter_mut().chain([&mut previous.master]);
        for (next, old) in next
            .zip(old)
            .flat_map(|(next, old)| next.iter_mut().zip(old))
        {
            match (next, old) {
                (Some(Insert::Custom(next)), None) => next.fade_in_after_approval(),
                (Some(Insert::Custom(next)), Some(Insert::Custom(old)))
                    if !next.has_same_grant(old) =>
                {
                    next.fade_from(old)
                }
                _ => {}
            }
        }
    }

    pub(crate) fn take_retired_custom_fade(
        &mut self,
        playing: bool,
        pending: &mut bool,
    ) -> Option<Box<dyn Send>> {
        self.tracks
            .iter_mut()
            .chain([&mut self.master])
            .flatten()
            .find_map(|insert| match insert {
                Some(Insert::Custom(custom)) => custom.take_retired_fade(playing, pending),
                _ => None,
            })
    }

    pub(crate) fn continue_unchanged(&mut self, previous: &mut Self) {
        self.continue_matching_inserts(previous, |next, old| match (next, old) {
            (Some(Insert::Leaf(next)), Some(Insert::Leaf(old))) => {
                next.id() == old.id() && next.latency_frames() == old.latency_frames()
            }
            (Some(Insert::Rack(next)), Some(Insert::Rack(old))) => {
                next.is_builtin() && old.is_builtin()
            }
            (Some(Insert::Custom(next)), Some(Insert::Custom(old))) => next.has_same_grant(old),
            _ => false,
        });
    }

    /// Move every insert that the map links, with its tail.
    pub(crate) fn continue_from(
        &mut self,
        previous: &mut Self,
        map: &crate::GraphMap,
        mixer: &ndms_mixer::Mixer,
        modulation: Option<&crate::modulation::Modulation>,
        midi_cc: &[Vec<crate::midi_effects::CcRoute>],
    ) {
        self.midi_keys.continue_from(&mut previous.midi_keys, map);
        for (index, parameter) in self.applied_rack_parameters.iter_mut().enumerate() {
            let old = &previous.applied_rack_parameters;
            let Some((effect, child)) = map.device_before(parameter.effect, Some(parameter.child))
            else {
                continue;
            };
            let same = |old: &&AppliedRackParameter| {
                (old.effect, Some(old.child), old.parameter) == (effect, child, parameter.parameter)
            };
            // An unmoved row is at the same index.
            let old = old
                .get(index)
                .filter(same)
                .or_else(|| old.iter().find(same));
            parameter.value.set(old.and_then(|old| old.value.get()));
        }
        for regroup in map.regrouped() {
            self.continue_regrouped(previous, regroup);
        }
        let master = self.tracks.len();
        for strip in 0..=master {
            for slot in 0..self.tails[strip].len() {
                let node = if strip == master {
                    NodeId::Master
                } else {
                    NodeId::Track(strip)
                };
                let id = EffectId {
                    node,
                    slot: Some(slot),
                };
                let Some(link) = map.insert(id) else {
                    continue;
                };
                let (next, tail, parked) = self.place(id);
                let (old, old_tail, old_parked) = previous.place(map.insert_place(link));
                // A seek marks every tail idle, but a bypassed device keeps what it holds.
                let resumed = old.is_none();
                let old = if resumed { old_parked } else { old };
                if let (Some(next), Some(old)) = (next.as_mut(), old.as_mut()) {
                    let is_rack = matches!(next, Insert::Rack(_));
                    let cc = match node {
                        NodeId::Track(track) => midi_cc.get(track).map_or(&[][..], Vec::as_slice),
                        NodeId::Master => &[],
                    };
                    let driven = |child: Option<(usize, usize)>, param: u32| {
                        mixer.automates_effect(id, child, |lane| match lane {
                            Parameter::Builtin(index) => index as u32 == param,
                            Parameter::Plugin(name) if is_rack && child.is_none() => {
                                name.strip_prefix("macro")
                                    .and_then(|rest| rest.parse::<u32>().ok())
                                    == Some(param)
                            }
                            Parameter::Plugin(_) => false,
                        }) || modulation
                            .is_some_and(|modulation| modulation.drives_audio(id, child, param))
                            || cc
                                .iter()
                                .any(|route| route.drives_insert(slot, child, param))
                    };
                    if let Some(changed) = next.continue_from(old, link, driven) {
                        std::mem::swap(tail, old_tail);
                        if (resumed || changed || !link.edit.is_unchanged())
                            && matches!(tail, Tail::Idle | Tail::Ringing(_))
                        {
                            *tail = Tail::Fed;
                        }
                    }
                } else if link.parked && matches!(link.rack, ndms_racks::RackMap::Unchanged) {
                    // The hosted worker of a bypassed plug-in is stopped.
                    if let Some(Insert::Leaf(_) | Insert::Rack(_) | Insert::Custom(_)) = old
                        && !matches!(link.edit, ndms_effects::EffectEdit::Morph)
                    {
                        std::mem::swap(parked, old);
                        std::mem::swap(tail, old_tail);
                        for &(index, value) in link.edit.controls() {
                            if let Some(insert) = parked {
                                insert.set_parameter(index, value);
                            }
                        }
                    }
                }
                let keyed = |child| self.midi_keys.at(id).any(|key| key.child() == child);
                let row = match node {
                    NodeId::Track(track) => &mut self.tracks[track],
                    NodeId::Master => &mut self.master,
                };
                match &mut row[slot] {
                    Some(Insert::Leaf(leaf)) if !keyed(None) => leaf.disconnect_midi_key(),
                    Some(Insert::Rack(rack)) => {
                        rack.disconnect_midi_keys(|chain, slot| keyed(Some((chain, slot))));
                    }
                    _ => {}
                }
            }
        }
    }

    /// Move the inserts that went into a new rack, or came out of one.
    fn continue_regrouped(&mut self, previous: &mut Self, regroup: &crate::continuity::Regroup) {
        let place = |node, slot| EffectId {
            node,
            slot: Some(slot),
        };
        let (racked, flat, rack, leaves) = if regroup.grouped {
            (&mut *self, &mut *previous, regroup.next, regroup.old)
        } else {
            (&mut *previous, &mut *self, regroup.old, regroup.next)
        };
        let (Some(Insert::Rack(rack)), rack_tail, _) = racked.place(place(rack, regroup.slot))
        else {
            return;
        };
        for index in 0..regroup.count {
            let (leaf, tail, _) = flat.place(place(leaves, regroup.slot + index));
            if let (Some(inner), Some(Insert::Leaf(leaf))) = (rack.grouped_effect_mut(index), leaf)
            {
                swap_regrouped((inner, rack_tail), (leaf, tail), regroup.grouped);
            }
        }
    }

    /// The same for the effects that an instrument rack holds.
    pub(crate) fn regroup_with_instrument(
        &mut self,
        (track, next): (usize, &mut crate::rack::TrackInstrument),
        (previous, old_track, old): (&mut Self, usize, &mut crate::rack::TrackInstrument),
        edit: &crate::continuity::InstrumentEdit,
    ) {
        use crate::{continuity::InstrumentEdit, rack::TrackInstrument};

        let (count, grouped, instrument, flat, track) = match *edit {
            InstrumentEdit::Grouped { effects } => (effects, true, next, previous, old_track),
            InstrumentEdit::Ungrouped { effects } => (effects, false, old, self, track),
            _ => return,
        };
        let TrackInstrument::Rack(rack, _) = instrument else {
            return;
        };
        for slot in 0..count {
            let (leaf, tail, _) = flat.place(EffectId {
                node: NodeId::Track(track),
                slot: Some(slot),
            });
            if let (Some(inner), Some(Insert::Leaf(leaf))) = (rack.grouped_effect_mut(slot), leaf) {
                // The rack plays its own tail out.
                swap_regrouped((inner, &mut Tail::Untracked), (leaf, tail), grouped);
            }
        }
    }

    /// An insert, its tail, and the state that it keeps while it is bypassed.
    fn place(&mut self, id: EffectId) -> (&mut Option<Insert>, &mut Tail, &mut Option<Insert>) {
        let slot = id.slot.expect("insert slot");
        let (strip, inserts) = match id.node {
            NodeId::Track(track) => (track, &mut self.tracks[track]),
            NodeId::Master => (self.tails.len() - 1, &mut self.master),
        };
        (
            &mut inserts[slot],
            &mut self.tails[strip][slot],
            &mut self.parked[strip][slot],
        )
    }

    fn continue_matching_inserts(
        &mut self,
        previous: &mut Self,
        matches: impl Fn(&Option<Insert>, &Option<Insert>) -> bool,
    ) {
        let old = previous.tracks.iter_mut().chain([&mut previous.master]);
        let next = self.tracks.iter_mut().chain([&mut self.master]);
        for ((strip, old_strip), (tails, old_tails)) in next
            .zip(old)
            .zip(self.tails.iter_mut().zip(&mut previous.tails))
        {
            for ((next, old), (tail, old_tail)) in strip
                .iter_mut()
                .zip(old_strip)
                .zip(tails.iter_mut().zip(old_tails))
            {
                if matches(next, old) {
                    std::mem::swap(next, old);
                    std::mem::swap(tail, old_tail);
                }
            }
        }
    }

    pub(crate) fn seek(&mut self) {
        for tail in self.tails.iter_mut().flatten() {
            if !matches!(tail, Tail::Untracked) {
                *tail = Tail::Idle;
            }
        }
        self.midi_keys.reset();
        for parameter in &self.applied_rack_parameters {
            parameter.value.set(None);
        }
        for effect in self
            .tracks
            .iter_mut()
            .flatten()
            .chain(&mut self.master)
            .flatten()
        {
            effect.seek();
        }
    }

    pub(crate) fn set_session_meter(
        &mut self,
        start: u64,
        fallback: Option<SessionMeter>,
        points: &[crate::instrument::ClockPoint],
    ) {
        if self.clock.meter.has_markers() {
            return;
        }
        self.clock.session_meters.clear();
        let mut previous = None;
        for point in points {
            if point.meter != previous {
                previous = point.meter;
                self.clock
                    .session_meters
                    .push((start.saturating_add(point.offset as u64), previous));
            }
        }
        if points.is_empty() && fallback.is_some() {
            self.clock.session_meters.push((start, fallback));
        }
    }

    pub(crate) fn applied_rack_parameter(
        &self,
        effect: EffectId,
        child: (usize, usize),
        parameter: u32,
    ) -> Option<f32> {
        self.applied_rack_parameters
            .iter()
            .find(|entry| {
                entry.effect == effect && entry.child == child && entry.parameter == parameter
            })
            .and_then(|entry| entry.value.get())
    }

    /// Whether the strip hosts a plug-in, which keeps the whole strip on the
    /// audio thread.
    pub(crate) fn renders_on_audio_thread(&self, track: usize) -> bool {
        self.tracks[track]
            .iter()
            .flatten()
            .any(|insert| match insert {
                Insert::Rack(rack) => rack.hosts_plugins(),
                #[cfg(any(
                    unix,
                    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                ))]
                Insert::Hosted(_) => true,
                Insert::Leaf(_) | Insert::Custom(_) => false,
            })
    }

    /// Prepare the racks to share their chains with idle workers. Returns into how many
    /// parts the widest one can split.
    pub(crate) fn reserve_helpers(&mut self) -> usize {
        let inserts = self.tracks.iter_mut().flatten().flatten();
        let parts = inserts.map(|insert| match insert {
            Insert::Rack(rack) => rack.reserve_helpers(),
            _ => 0,
        });
        parts.max().unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn set_leaf_parameter(&mut self, track: usize, parameter: u32, value: f32) {
        let Some(Insert::Leaf(effect)) = &mut self.tracks[track][0] else {
            unreachable!("built-in insert");
        };
        effect.set_parameter(parameter, value);
    }

    /// Lend every insert to the strands of one block.
    pub(crate) fn block(&mut self) -> EffectBlock<'_> {
        let master_segmented = self.master_segmented();
        EffectBlock {
            midi_keys: &self.midi_keys,
            strips: TrackCell::slice(&mut self.tracks),
            master: &TrackCell::slice(std::slice::from_mut(&mut self.master))[0],
            clock: &self.clock,
            tails: TrackCell::slice(&mut self.tails),
            held_beat: self.held_beat,
            held_from: self.held_from,
            offline: self.offline,
            sleep_inhibited: self.sleep_inhibited.as_deref(),
            applied_rack_parameters: &self.applied_rack_parameters,
            cv_writes: &self.cv_writes,
            segments: self.segments,
            master_segmented,
        }
    }
}

/// The inserts of one graph while a block renders. Each strand processes its
/// own strip. Everything else is fixed for the block.
#[derive(Clone, Copy)]
pub(crate) struct EffectBlock<'a> {
    midi_keys: &'a crate::midi_keys::MidiKeys,
    strips: &'a [TrackCell<Vec<Option<Insert>>>],
    master: &'a TrackCell<Vec<Option<Insert>>>,
    clock: &'a EffectClock,
    tails: &'a [TrackCell<Vec<Tail>>],
    held_beat: Option<f64>,
    held_from: u64,
    pub offline: bool,
    sleep_inhibited: Option<&'a AtomicBool>,
    applied_rack_parameters: &'a [AppliedRackParameter],
    cv_writes: &'a [AudioCvWrite],
    segments: [HostCall; 2],
    master_segmented: bool,
}

impl EffectBlock<'_> {
    /// Report the MIDI that this span brought to the detectors of an insert and its children.
    ///
    /// # Safety
    /// This thread must hold the strip of `id` alone.
    pub(crate) unsafe fn report_midi_keys(&self, id: EffectId, activity: ActivityBlock<'_>) {
        let Some(slot) = id.slot else { return };
        let strip = match id.node {
            NodeId::Track(index) => &self.strips[index],
            NodeId::Master => self.master,
        };
        // SAFETY: guaranteed by the caller.
        let insert = unsafe { strip.read() }.get(slot).and_then(Option::as_ref);
        for key in self.midi_keys.at(id).filter(|key| key.struck()) {
            match (key.child, insert) {
                (None, _) => activity.midi_key(id.node, slot),
                (Some((chain, child)), Some(Insert::Rack(rack))) => {
                    if let Some(readback) = rack.readback() {
                        readback.midi_key(chain, ndms_racks::ChainDevice::Audio(child));
                    }
                }
                _ => {}
            }
        }
    }

    /// The segment on `node` and whether tempo changes divide it.
    fn segment(&self, node: NodeId) -> (HostCall, bool) {
        let rolling = self.held_beat.is_none();
        match node {
            NodeId::Track(_) => (self.segments[0], rolling),
            NodeId::Master => (self.segments[1], rolling && self.master_segmented),
        }
    }

    /// # Safety
    /// This thread must hold the strip of id alone. Its source and any track
    /// whose part keys it must have rendered, with no writer until this returns.
    pub(crate) unsafe fn process(
        &self,
        id: EffectId,
        start: u64,
        frames: &mut [Frame],
        key: MixerSidechain<'_>,
        automation: ParameterBlock<'_>,
        (tracks, midi_cc, helpers): (
            crate::Tracks<'_>,
            &[crate::midi_effects::CcRoute],
            Option<&dyn ndms_instruments::Helpers>,
        ),
    ) -> bool {
        let Some(slot) = id.slot else { return false };
        let segment = self.segment(id.node);
        let (strip, tail_index) = match id.node {
            NodeId::Track(index) => (&self.strips[index], index),
            NodeId::Master => (self.master, self.tails.len() - 1),
        };
        // SAFETY: the caller holds this strip alone, including its tails.
        let (strip, tails) = unsafe { (strip.write(), self.tails[tail_index].write()) };
        let preview = self.held_beat.is_some();
        if !preview
            && !self
                .sleep_inhibited
                .is_some_and(|inhibited| inhibited.load(Relaxed))
            && let NodeId::Track(track) = id.node
            && !key.connected
            && automation.addressed_lanes().next().is_none()
            && !self.midi_keys.connected(id)
            && !midi_cc
                .iter()
                .any(|route| route.insert_child(slot).is_some())
            && strip
                .iter()
                .flatten()
                .all(|insert| matches!(insert, Insert::Leaf(effect) if effect.is_idle()))
            // SAFETY: the caller guarantees this strip's finished source.
            && matches!(unsafe { tracks.rendered(track) }, crate::TrackSource::Instrument(source)
                if source.instrument.active_voices() == Some(0))
            && frames.iter().all(|frame| *frame == [0.0; 2])
        {
            let Some(Insert::Leaf(leaf)) = &mut strip[slot] else {
                return false;
            };
            if self.offline {
                leaf.advance_offline_history(frames.len());
            }
            let mut offset = 0;
            while offset < frames.len() {
                let frame = start.saturating_add(offset as u64);
                let span = self.clock.limit_span(frame, frames.len() - offset);
                leaf.set_ramp_frames(self.clock.call(segment, frame, span).left(frame));
                leaf.skip_silence(span);
                offset += span;
            }
            return false;
        }
        let Some(effect) = strip[slot].as_mut() else {
            return false;
        };
        let tail = &mut tails[slot];
        if !matches!(tail, Tail::Untracked) && (preview || !matches!(tail, Tail::Fed)) {
            if effect.sounds_without_input() || frames.iter().any(|frame| *frame != [0.0; 2]) {
                *tail = Tail::Fed;
            } else if preview {
                let elapsed = frames.len() as u64;
                let remaining = match *tail {
                    Tail::Fed => effect
                        .tail_frames()
                        .saturating_add(effect.latency_frames() as u64),
                    Tail::Ringing(remaining) => remaining,
                    Tail::Untracked | Tail::Idle | Tail::Settling(_) => 0,
                };
                let settling = match *tail {
                    Tail::Idle => 0,
                    Tail::Settling(remaining) => remaining.saturating_sub(elapsed),
                    _ => (MAX_SETTLE_SECONDS * self.clock.sample_rate) as u64,
                };
                *tail = if remaining == u64::MAX {
                    Tail::Ringing(u64::MAX)
                } else if remaining > elapsed {
                    Tail::Ringing(remaining - elapsed)
                } else if settling != 0 && !effect.is_settled() {
                    Tail::Settling(settling)
                } else {
                    Tail::Idle
                };
            }
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Insert::Hosted(hosted) = effect {
            for write in self
                .cv_writes
                .iter()
                .filter(|write| write.effect == id && write.child.is_none())
            {
                hosted.set_cv(write.parameter, write.value);
            }
            // SAFETY: the caller guarantees a finished keying track.
            let key = unsafe { effect_sidechain(tracks, key, 0, frames.len()) };
            hosted.process_with_sidechain(frames, start, &[], key);
            return false;
        }
        let mut offset = 0;
        while offset < frames.len() {
            let frame = start.saturating_add(offset as u64);
            let beat = self
                .clock
                .tempo
                .beat_at_sample(frame as f64, self.clock.sample_rate);
            let mut span = self.clock.limit_span(frame, frames.len() - offset);
            let segment = self.clock.call(segment, frame, span);
            let host_span = segment.left(frame);
            let mut call = segment;
            self.midi_keys.send(id, offset, &mut span, |child, key| {
                match (&mut *effect, child) {
                    (Insert::Leaf(leaf), None) => leaf.set_midi_key(key),
                    (Insert::Rack(rack), Some((chain, slot))) => {
                        rack.set_chain_midi_key(chain, slot, key);
                    }
                    _ => unreachable!("prepared MIDI key destination"),
                }
            });
            let next_meter = self
                .clock
                .session_meters
                .partition_point(|&(at, _)| at <= frame);
            if let Some(&(next, _)) = self.clock.session_meters.get(next_meter) {
                span = span.min((next - frame) as usize);
            }
            let meter = next_meter
                .checked_sub(1)
                .and_then(|index| self.clock.session_meters[index].1);
            for (child, parameter, lane) in automation.addressed_lanes() {
                let parameter = match (&*effect, parameter) {
                    (_, Parameter::Builtin(index)) => index as u32,
                    (Insert::Rack(rack), Parameter::Plugin(id)) => {
                        let Some(parameter) = rack.parameter_index(id) else {
                            continue;
                        };
                        parameter
                    }
                    _ => unreachable!("validated insert automation"),
                };
                let mut piece = host_span;
                let value = if let Some(held) = self.held_beat {
                    lane.value_at(held)
                } else {
                    self.clock.sample(lane, frame, &mut piece)
                };
                span = span.min(piece);
                let part = self.clock.piece(lane, segment, (frame, beat), piece);
                if let Some(child) = child {
                    let Insert::Rack(rack) = effect else {
                        unreachable!("validated rack automation")
                    };
                    rack.limit_chain_call(child.0, child.1, part.start..part.end, |call| {
                        let call = HostCall {
                            start: call.start,
                            end: call.end,
                        };
                        (!preview).then(|| self.clock.at(call, call.start, frame, meter))
                    });
                    rack.set_chain_parameter(child.0, child.1, parameter, value);
                    if let Some(entry) = self.applied_rack_parameters.iter().find(|entry| {
                        entry.effect == id && entry.child == child && entry.parameter == parameter
                    }) {
                        entry.value.set(Some(value));
                    }
                } else {
                    call = HostCall {
                        start: call.start.max(part.start),
                        end: call.end.min(part.end),
                    };
                    effect.set_parameter(parameter, value);
                }
            }
            for write in self.cv_writes.iter().filter(|write| write.effect == id) {
                match (&mut *effect, write.child) {
                    (Insert::Rack(rack), Some((chain, slot))) => {
                        rack.set_chain_effect_cv(chain, slot, write.parameter, write.value);
                    }
                    (effect, None) => {
                        effect.set_parameter(write.parameter, write.value);
                    }
                    _ => unreachable!("validated audio CV target"),
                }
            }
            for (route, child) in midi_cc
                .iter()
                .filter_map(|route| Some((route, route.insert_child(slot)?)))
            {
                let NodeId::Track(track) = id.node else {
                    continue;
                };
                // SAFETY: the caller guarantees this strip's finished source.
                let source = unsafe { tracks.rendered(track) };
                let value = route.insert_value(source, frame, &mut span);
                match (value, child, &mut *effect) {
                    (Some(value), None, effect) => {
                        effect.set_parameter(route.parameter, value);
                    }
                    (Some(value), Some((chain, slot)), Insert::Rack(rack)) => {
                        rack.set_chain_parameter(chain, slot, route.parameter, value);
                    }
                    _ => {}
                }
            }
            // Nota sets every control at the start of a call before it plans the call
            // (EngineAutomation.cpp 185-204).
            if frame == segment.start {
                effect.begin_call();
                if let Insert::Rack(rack) = &mut *effect
                    && !preview
                {
                    let last = segment.end - 1;
                    for (child, parameter, lane) in automation.addressed_lanes() {
                        if let (Some((chain, slot)), Parameter::Builtin(index)) = (child, parameter)
                        {
                            let value = self.clock.sample(lane, last, &mut 1);
                            rack.end_call_with(chain, slot, index as u32, value);
                        }
                    }
                }
            }
            if self.offline {
                match effect {
                    Insert::Leaf(leaf) => leaf.prepare_offline_span(&mut span),
                    Insert::Rack(rack) => rack.prepare_offline_span(&mut span),
                    _ => {}
                }
            }
            let end = offset + span;
            // SAFETY: the caller guarantees a finished keying track.
            let key = unsafe { effect_sidechain(tracks, key, offset, end) };
            // A rack hands on the tempo of a macro split, but not of the first one, and
            // never its meter (RackDevice.cpp 153–157).
            let (timed, metered) = match effect {
                Insert::Rack(_) if call.start == segment.start => (segment, segment.start),
                Insert::Rack(_) => (call, segment.start),
                _ => (call, call.start),
            };
            let clock = if let Some(held) = self.held_beat {
                // Every callback of a stopped song begins at the playhead
                // (RenderGraphExecutor.cpp:151).
                let passed = frame.saturating_sub(self.held_from);
                self.clock.stopped(held, passed, meter)
            } else {
                self.clock.at(timed, metered, frame, meter)
            };
            effect.set_bar_numerator(clock.bar_numerator);
            let context = device_context(&clock, frame, !preview, key);
            let block = &mut frames[offset..end];
            effect.set_ramp_frames(call.left(frame));
            match effect {
                Insert::Rack(rack) => rack.process_with_helpers(
                    block,
                    context,
                    |path| {
                        let &[child] = path else { return None };
                        let key = automation.rack_sidechain(child)?;
                        // SAFETY: the caller guarantees a finished keying track.
                        unsafe { effect_sidechain(tracks, key, offset, end) }
                    },
                    helpers,
                ),
                _ => effect.process(block, context),
            }
            offset = end;
        }
        matches!(effect, Insert::Custom(custom) if custom.faulted())
            || matches!(effect, Insert::Rack(rack) if rack.custom_faulted())
    }
}

/// # Safety
/// A track whose part is the key must have rendered, with no writer while the
/// result is in use.
unsafe fn effect_sidechain<'a>(
    tracks: crate::Tracks<'a>,
    key: MixerSidechain<'a>,
    offset: usize,
    end: usize,
) -> Option<Sidechain<'a>> {
    if !key.connected {
        return None;
    }
    let data = match key.part {
        // SAFETY: guaranteed by the caller.
        Some(part) => unsafe { tracks.part(part) }.unwrap_or_default(),
        None => key.frames,
    };
    Some(Sidechain {
        frames: crate::key_span(data, offset..end),
        gain_db: key.gain_db,
        mix: key.mix,
    })
}

fn device_context<'a>(
    clock: &CallClock,
    start_frame: u64,
    playing: bool,
    sidechain: Option<Sidechain<'a>>,
) -> ProcessContext<'a> {
    ProcessContext {
        start_frame,
        beat: clock.beat,
        bpm: clock.bpm,
        playing,
        beats_per_bar: clock.beats_per_bar,
        sidechain,
    }
}

#[derive(Clone)]
struct EffectClock {
    tempo: TempoMap,
    meter: MeterMap,
    sample_rate: f64,
    boundaries: Vec<f64>,
    session_meters: Vec<(u64, Option<SessionMeter>)>,
}

impl EffectClock {
    /// The value of a lane at `frame`. Shortens `piece` to the part of the lane that holds it.
    fn sample(&self, lane: &ndms_mixer::Automation, frame: u64, piece: &mut usize) -> f32 {
        let beat_at = |frame| self.tempo.beat_at_sample(frame as f64, self.sample_rate);
        lane.sample_piece(
            frame,
            beat_at(frame),
            beat_at,
            |beat| self.tempo.sample_at(beat, self.sample_rate),
            piece,
        )
    }

    fn prepare(
        manifest: &Value,
        tempo: &TempoMap,
        sample_rate: f64,
        active: bool,
    ) -> Result<Self, RenderError> {
        let mut boundaries = Vec::new();
        let meter = if active {
            let meter = MeterMap::from_manifest(manifest)?;
            let meter_beats = meter
                .regions()
                .iter()
                .skip(1)
                .map(|region| region.start_beat);
            boundaries.extend(
                tempo
                    .change_beats()
                    .skip(1)
                    .chain(meter_beats)
                    .map(|beat| tempo.sample_at(beat, sample_rate) - SAMPLE_TOLERANCE),
            );
            boundaries.sort_unstable_by(f64::total_cmp);
            boundaries.dedup();
            meter
        } else {
            MeterMap::default()
        };
        Ok(Self {
            tempo: tempo.clone(),
            meter,
            sample_rate,
            boundaries,
            session_meters: Vec::with_capacity(MIX_FRAMES),
        })
    }

    fn limit_span(&self, frame: u64, remaining: usize) -> usize {
        let origin = frame as f64 + self.tempo.sample_phase();
        let next = self.boundaries.partition_point(|&next| next <= origin);
        self.boundaries.get(next).map_or(remaining, |&next| {
            remaining.min((next - origin).ceil() as usize)
        })
    }

    /// The call Nota would make into a device here, before its own automation divides it.
    fn call(&self, (segment, divided): (HostCall, bool), frame: u64, frames: usize) -> HostCall {
        let lane = divided.then_some((&self.tempo, self.sample_rate));
        segment.around(lane, frame, frames)
    }

    /// The part of `call` that Nota renders between two splits of `lane`.
    fn piece(
        &self,
        lane: &ndms_mixer::Automation,
        call: HostCall,
        (frame, beat): (u64, f64),
        frames: usize,
    ) -> HostCall {
        let start = if self.tempo.has_tempo_lane() {
            lane.piece_start(frame, beat, |beat| {
                self.tempo.sample_at(beat, self.sample_rate)
            })
        } else {
            call.start
        };
        HostCall {
            start: call.start.max(start),
            end: call.end.min(frame.saturating_add(frames as u64)),
        }
    }

    /// Beat and tempo that a device reads at `frame` of `call`, and the signature that Nota
    /// read at `metered`.
    fn at(
        &self,
        call: HostCall,
        metered: u64,
        frame: u64,
        scene: Option<SessionMeter>,
    ) -> CallClock {
        let (beat, bpm) = call.clock(&self.tempo, self.sample_rate, frame);
        let first = self.tempo.beat_at_sample(metered as f64, self.sample_rate);
        self.clock((beat, bpm), first + METER_TOLERANCE, scene)
    }

    /// The clock `passed` frames into a call that holds the playhead at beat `held`.
    fn stopped(&self, held: f64, passed: u64, scene: Option<SessionMeter>) -> CallClock {
        let bpm = self.tempo.clock_bpm(held);
        let beat = held + passed as f64 * bpm / (60.0 * self.sample_rate);
        self.clock((beat, bpm), beat, scene)
    }

    fn clock(
        &self,
        (beat, bpm): (f64, f64),
        metered: f64,
        scene: Option<SessionMeter>,
    ) -> CallClock {
        let marker = crate::meter_at(&self.meter, metered, scene);
        CallClock {
            beat,
            bpm,
            beats_per_bar: marker.beats_per_bar(),
            bar_numerator: marker.numerator,
        }
    }
}

fn prepare_strip(
    doc: &ProjectDocument,
    owner: &Value,
    (node, location): (NodeId, &str),
    sample_rate: f64,
    (hosted, custom): (&mut HostedInserts, &CustomPrograms),
    lanes: (&mut Vec<AppliedRackParameter>, &mut crate::skipped::Skipped),
    midi_keys: &mut crate::midi_keys::MidiKeys,
) -> Result<Vec<Option<Insert>>, RenderError> {
    let processors = array(owner, "devices")?
        .iter()
        .enumerate()
        .map(|(slot, device)| {
            let location = format!("{location}, insert {}", slot + 1);
            prepare_insert(
                doc,
                (owner, device),
                EffectId {
                    node,
                    slot: Some(slot),
                },
                &location,
                sample_rate,
                (hosted, custom),
                midi_keys,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    for (slot, processor) in processors.iter().enumerate() {
        if let Some(Insert::Rack(rack)) = processor {
            let location = format!("{location}, insert {}", slot + 1);
            lanes
                .1
                .notices
                .extend(crate::skipped::macros(&location, rack.skipped_macros()));
        }
    }
    resolve_lanes(owner, &processors, node, location, lanes)?;
    Ok(processors)
}

fn prepare_insert(
    doc: &ProjectDocument,
    (owner, device): (&Value, &Value),
    id: EffectId,
    location: &str,
    sample_rate: f64,
    (_hosted, custom): (&mut HostedInserts, &CustomPrograms),
    midi_keys: &mut crate::midi_keys::MidiKeys,
) -> Result<Option<Insert>, RenderError> {
    if !device.is_object() {
        return Err(invalid(location, "device must be an object"));
    }
    match device.get("bypassed") {
        Some(Value::Bool(true)) => return Ok(None),
        None | Some(Value::Bool(false)) => {}
        Some(_) => return Err(invalid(location, "bypassed must be a boolean")),
    }
    let kind = integer(device, "builtinKind", 0, location)?;
    if kind < 0 {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(hosted) = _hosted.take(id) {
            return Ok(Some(Insert::Hosted(Box::new(hosted))));
        }
        let Some(name) = device["pluginId"].as_str().filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        return Err(unsupported(location, format!("hosted effect {name}")));
    }
    let kind =
        u32::try_from(kind).map_err(|_| unsupported(location, format!("effect kind {kind}")))?;
    if kind == 28 {
        if device["ndmsCustomDisabled"].as_bool() == Some(true) {
            return Ok(None);
        }
        if integer(device, "sidechainSource", -1, location)? >= 0 {
            return Err(unsupported(location, "custom device sidechain"));
        }
        return custom_device(
            custom,
            doc,
            device,
            ndms_custom::Kind::Audio,
            sample_rate,
            location,
        )
        .map(|custom| Some(Insert::Custom(custom)));
    }
    if kind == 5 {
        if integer(device, "sidechainSource", -1, location)? >= 0 {
            return Err(unsupported(location, "effect rack host sidechain"));
        }
        let state = rack::load(doc, device, RackKind::Audio, location)?;
        let child_key = |chain: usize, slot: usize, child: &ndms_racks::Child| {
            crate::midi_keys::key_mode(
                doc,
                owner,
                (id.slot, Some((chain, slot))),
                child.kind as u32,
                |index| child.params.get(index).copied(),
                &state.mappings,
            )
        };
        for route in array(owner, "nestedSidechains")? {
            let host = route["host"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok());
            if host != id.slot || integer(route, "source", -1, location)? < 0 {
                continue;
            }
            let Some((chain, child)) = rack_path(route)? else {
                return Err(invalid(location, "nested sidechain path"));
            };
            let leaf = state
                .chains
                .get(chain)
                .and_then(|chain| chain.effects.get(child))
                .ok_or_else(|| invalid(location, "nested sidechain child does not exist"))?;
            if let Some(mode) = child_key(chain, child, leaf) {
                midi_keys.connect(id, Some((chain, child)), route, doc, mode)?;
            }
            if !leaf.bypassed
                && !leaf.is_hosted_effect()
                && ndms_effects::builtin_accepts_sidechain(leaf.kind as u32) != Some(true)
            {
                return Err(unsupported(location, "rack child audio sidechain"));
            }
        }
        for (chain, branch) in state.chains.iter().enumerate() {
            for (slot, child) in branch.effects.iter().enumerate() {
                if let Some(
                    mode @ (ndms_effects::MidiKeyMode::Trigger | ndms_effects::MidiKeyMode::Tuning),
                ) = child_key(chain, slot, child)
                    && !child.bypassed
                    && !midi_keys.at(id).any(|key| key.child == Some((chain, slot)))
                {
                    midi_keys.connect(id, Some((chain, slot)), &Value::Null, doc, mode)?;
                }
            }
        }
        let spec = PrepareSpec {
            sample_rate,
            max_block: MIX_FRAMES,
        };
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        let mut hosts = _hosted.take_rack(id);
        #[cfg(not(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        )))]
        let mut hosts = ndms_racks::RackHosts::default();
        custom.prepare_rack(id, &state, &mut hosts, sample_rate, location)?;
        let rack = AudioRack::prepare_with_bindings(&state, spec, hosts)
            .map_err(|source| rack::error(location, source))?;
        return Ok(Some(Insert::Rack(Box::new(rack))));
    }
    let key = crate::midi_keys::key_mode(
        doc,
        owner,
        (id.slot, None),
        kind,
        |index| device["params"][index].as_f64().map(|value| value as f32),
        &[],
    );
    if let Some(mode) = key {
        midi_keys.connect(id, None, device, doc, mode)?;
    }
    let id = ndms_effects::builtin_id(kind);
    if !ndms_effects::builtin_is_supported(kind) {
        return Err(unsupported(
            location,
            id.map_or_else(
                || format!("effect kind {kind}"),
                |id| format!("effect {id}"),
            ),
        ));
    }
    if integer(device, "sidechainSource", -1, location)? >= 0
        && ndms_effects::builtin_accepts_sidechain(kind) != Some(true)
    {
        return Err(unsupported(
            location,
            format!("effect {} sidechain", id.unwrap_or("unknown")),
        ));
    }
    let bytes = match device.get("state") {
        // Not opened at all, so a missing file does not matter either.
        _ if !ndms_effects::builtin_reads_state(kind) => None,
        None | Some(Value::Null) => None,
        // Nota reads a missing file as no state (ProjectService.cs 1642-1646).
        Some(Value::String(path))
            if path.replace('\\', "/").starts_with("plugin-states/")
                && doc.lacks_state_file(path) =>
        {
            Some(Vec::new())
        }
        Some(Value::String(path)) if !path.is_empty() => {
            let limit = if kind == 15 {
                ndms_project::MAX_STRATA_STATE_BYTES
            } else {
                ndms_project::MAX_STATE_BYTES
            };
            Some(read_state(doc, path, limit as u64, location)?)
        }
        Some(_) => {
            return Err(invalid(
                location,
                "state must be a nonempty bundle reference",
            ));
        }
    };
    Effect::prepare_saved(device, bytes.as_deref(), sample_rate, MIX_FRAMES)
        .map(|effect| Some(Insert::Leaf(effect)))
        .map_err(|error| effect_error(location, error))
}

fn read_state(
    doc: &ProjectDocument,
    state: &str,
    limit: u64,
    location: &str,
) -> Result<Vec<u8>, RenderError> {
    if !state.replace('\\', "/").starts_with("plugin-states/") {
        return Err(invalid(location, "state must be in plugin-states/"));
    }
    let path = doc
        .resolve_bundle_file(state)
        .map_err(|error| invalid(location, format!("state {state:?}: {error}")))?;
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|error| invalid(location, format!("state {state:?}: {error}")))?;
    if bytes.len() as u64 > limit {
        return Err(invalid(location, "effect state exceeds maximum size"));
    }
    Ok(bytes)
}

/// Record the rack lanes that playback applies, and the lanes that it leaves out.
fn resolve_lanes(
    owner: &Value,
    processors: &[Option<Insert>],
    node: NodeId,
    location: &str,
    (applied, skipped): (&mut Vec<AppliedRackParameter>, &mut crate::skipped::Skipped),
) -> Result<(), RenderError> {
    for (row, lane) in array(owner, "automation")?.iter().enumerate() {
        if !matches!(lane["target"].as_i64(), Some(2 | 3))
            || lane["points"].as_array().is_none_or(Vec::is_empty)
        {
            continue;
        }
        let slot = integer(lane, "deviceIndex", -1, location)?;
        let Some(effect) = usize::try_from(slot)
            .ok()
            .and_then(|slot| processors.get(slot))
            .and_then(Option::as_ref)
        else {
            continue;
        };
        let location = format!("{location}, insert {}", slot + 1);
        if lane["target"].as_i64() == Some(3) {
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            if matches!(effect, Insert::Hosted(_)) {
                continue;
            }
            if let Insert::Rack(rack) = effect
                && rack_path(lane)?
                    .is_none_or(|(chain, slot)| rack.is_hosted_chain_effect(chain, slot))
            {
                continue;
            }
            skipped.lane(node, row, &location, lane["pluginParamId"].as_str());
            continue;
        }
        let parameter = integer(lane, "paramIndex", -1, &location)?;
        let Ok(index) = u32::try_from(parameter) else {
            return Err(invalid(
                &location,
                "invalid effect automation parameter index",
            ));
        };
        let child = rack_path(lane)?;
        let supported = match (effect, child) {
            (Insert::Rack(rack), Some((chain, slot))) => {
                rack.supports_chain_parameter(chain, slot, index)
            }
            // A script edit can retire a slot. Its saved lane stays dormant.
            (Insert::Custom(_), None) => (index as usize) < ndms_custom::MAX_PARAMETERS,
            (_, None) => effect.automates_parameter(index),
            _ => false,
        };
        if !supported {
            let control = effect.control_name(child, index);
            skipped.lane(node, row, &location, control.as_deref());
            continue;
        }
        if let Some(child) = child {
            let effect = EffectId {
                node,
                slot: usize::try_from(slot).ok(),
            };
            if !applied.iter().any(|entry| {
                entry.effect == effect && entry.child == child && entry.parameter == index
            }) {
                applied.push(AppliedRackParameter {
                    effect,
                    child,
                    parameter: index,
                    value: AppliedValue::default(),
                });
            }
        }
    }
    Ok(())
}

fn array<'a>(value: &'a Value, field: &str) -> Result<&'a [Value], RenderError> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(RenderError::InvalidSetting(format!(
            "{field} must be an array"
        ))),
    }
}

fn integer(value: &Value, field: &str, default: i64, location: &str) -> Result<i64, RenderError> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_i64()
            .ok_or_else(|| invalid(location, format!("{field} must be an integer"))),
    }
}

fn invalid(location: &str, reason: impl std::fmt::Display) -> RenderError {
    RenderError::InvalidSetting(format!("{location}: {reason}"))
}

fn unsupported(location: &str, feature: impl Into<String>) -> RenderError {
    RenderError::Unsupported {
        location: location.to_owned(),
        feature: feature.into(),
    }
}

fn effect_error(location: &str, error: EffectError) -> RenderError {
    let mut cause = &error;
    while let EffectError::Device { source, .. } = cause {
        cause = source;
    }
    match cause {
        EffectError::Invalid(_) => invalid(location, error),
        _ => unsupported(location, error.to_string()),
    }
}
