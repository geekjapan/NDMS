// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Adapted from RackDevice.cpp and RackCore.h at Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use std::ops::Range;

use ndms_effects::{Effect, Frame, PrepareSpec, ProcessContext, Processor, Sidechain};
use ndms_instruments::{Helpers, for_each};
use serde_json::json;

use crate::{
    ChainDevice, Child, CustomEffect, HostedEffect, HostedEffectAddress, HostedEffects,
    HostedTelemetry, MacroMapping, RackControl, RackError, RackHosts, RackKind, RackReadback,
    RackState, hosted,
    lanes::{self, KEYS, Keys, LANES, Lane, MIN_FRAMES},
    preview::{Level, Write},
};

const MAX_BLOCK: usize = 16_384;
const MAX_COMPENSATION: usize = 65_535;
/// RackCore.h:396 names a macro by its place, whatever the user calls it.
pub const MACRO_IDS: [&str; 8] = [
    "macro1", "macro2", "macro3", "macro4", "macro5", "macro6", "macro7", "macro8",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Parallel,
    Series,
    Select,
}

pub struct AudioRack {
    pub(crate) chains: Vec<PreparedChain>,
    mode: Mode,
    volume: Level,
    wet: Level,
    selector: Level,
    selector_follow: bool,
    pub(crate) mappings: [Vec<Binding>; 8],
    skipped: Vec<SkippedMacro>,
    macros: [Level; 8],
    buffers: [Vec<Frame>; 3],
    /// One for each chain that can sound beside others. Empty until something splits the rack.
    lanes: Vec<Lane>,
    pub(crate) dry_delay: Compensation,
    latency: usize,
    compensated: bool,
    reported: usize,
    tail: u64,
    pub(crate) sample_rate: f64,
    ramp_frames: usize,
    readback: Option<RackReadback>,
    damaged: Vec<crate::DamagedDevice>,
}

/// The transport a device reads when its own automation splits a rack's call.
#[derive(Clone, Copy, Debug)]
pub struct CallClock {
    pub beat: f64,
    pub bpm: f64,
    pub beats_per_bar: f64,
    pub bar_numerator: u32,
}

#[derive(Clone, Copy)]
struct ChildCall {
    start: u64,
    end: u64,
    clock: Option<CallClock>,
}

impl ChildCall {
    const WHOLE: Self = Self {
        start: 0,
        end: u64::MAX,
        clock: None,
    };
}

/// A saved macro link that playback leaves out because its control does not move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedMacro {
    pub index: usize,
    pub control: String,
}

/// How a notice names a built-in effect's control.
pub fn control_name(effect: &Effect, parameter: u32) -> String {
    effect
        .parameter_name(parameter)
        .map_or_else(|| numbered(parameter), str::to_string)
}

fn numbered(parameter: u32) -> String {
    format!("Parameter {}", u64::from(parameter) + 1)
}

pub(crate) struct PreparedChain {
    pub(crate) devices: Vec<AudioChild>,
    /// Shorter ramp spans set by the devices' own automation for the next call.
    calls: Vec<ChildCall>,
    gain: Level,
    pan: Level,
    active: bool,
    zone: [f32; 2],
    /// Latency at the start and at the end of the current call.
    call_latency: [usize; 2],
    pub(crate) delay: Compensation,
}

pub(crate) enum AudioChild {
    Bypassed,
    UnavailableHosted,
    Effect(Effect),
    Custom(Box<dyn CustomEffect>),
    Hosted(Box<dyn HostedEffect>),
}

pub(crate) struct Binding {
    pub(crate) target: Target,
    mapping: MacroMapping,
}

pub(crate) enum Target {
    Selector,
    Gain(usize),
    Pan(usize),
    Parameter {
        chain: usize,
        slot: usize,
        parameter: u32,
    },
    HostedParameter {
        chain: usize,
        slot: usize,
        parameter: u32,
    },
}

/// Delays a path to align it with the longest one. A new delay starts from silence, like
/// Nota's (RackDevice.cpp 25-53).
#[derive(Default)]
pub(crate) struct Compensation {
    ring: Vec<Frame>,
    delay: usize,
    head: usize,
    filled: usize,
}

impl Compensation {
    pub(crate) fn new(frames: usize) -> Self {
        let len = frames.min(MAX_COMPENSATION);
        Self {
            ring: vec![[0.; 2]; len],
            delay: len,
            ..Self::default()
        }
    }

    pub(crate) fn process(&mut self, frames: &mut [Frame]) {
        let delay = self.delay;
        self.process_delay(frames, delay);
    }

    fn process_delay(&mut self, frames: &mut [Frame], delay: usize) {
        let delay = delay.min(self.ring.len());
        if delay != self.delay {
            self.delay = delay;
            self.head = 0;
            self.filled = 0;
        }
        if delay == 0 {
            return;
        }
        for frame in frames {
            let stored = std::mem::replace(&mut self.ring[self.head], *frame);
            *frame = if self.filled == delay {
                stored
            } else {
                self.filled += 1;
                [0.; 2]
            };
            self.head += 1;
            if self.head == delay {
                self.head = 0;
            }
        }
    }

    pub(crate) fn continue_from(&mut self, previous: &mut Self) {
        // Nota invalidates queued frames when the compensation delay changes.
        if self.ring.len() == previous.ring.len() {
            std::mem::swap(self, previous);
        }
    }

    pub(crate) fn invalidate(&mut self) {
        self.filled = 0;
    }
}

pub(crate) fn has_strata(devices: &[AudioChild]) -> bool {
    devices.iter().any(AudioChild::is_strata)
}

/// Move a live built-in effect into an already prepared slot of the same processor.
pub fn continue_builtin_effect(current: &mut Effect, previous: &mut Effect) {
    if current.id() == previous.id() && current.latency_frames() == previous.latency_frames() {
        std::mem::swap(current, previous);
    }
}

impl AudioRack {
    /// The latency without the time that plug-in workers add.
    pub fn reported_latency(&self) -> usize {
        self.reported
    }

    pub fn can_attach_hosted_from(&self, previous: &Self) -> bool {
        self.sample_rate == previous.sample_rate
            && self.mode == previous.mode
            && self.chains.len() == previous.chains.len()
            && self.chains.iter().zip(&previous.chains).all(|(next, old)| {
                next.devices.len() == old.devices.len()
                    && next
                        .devices
                        .iter()
                        .zip(&old.devices)
                        .all(|(next, old)| next.can_attach_hosted_from(old))
            })
    }

    /// Carry live DSP and its readback into a validated hosted attachment.
    pub fn continue_hosted_from(&mut self, previous: &mut Self) {
        self.dry_delay.continue_from(&mut previous.dry_delay);
        let keep_prepared_readback = self.readback.is_some() && previous.readback.is_none();
        if !keep_prepared_readback {
            std::mem::swap(&mut self.readback, &mut previous.readback);
        }
        for (next, old) in self.chains.iter_mut().zip(&mut previous.chains) {
            next.delay.continue_from(&mut old.delay);
            for (next, old) in next.devices.iter_mut().zip(&mut old.devices) {
                match (next, old) {
                    (AudioChild::Custom(next), AudioChild::Custom(old)) => {
                        std::mem::swap(next, old)
                    }
                    (AudioChild::Hosted(next), AudioChild::Hosted(old)) => {
                        next.continue_from(old.as_mut());
                    }
                    (AudioChild::Effect(next), AudioChild::Effect(old))
                        if keep_prepared_readback
                            && (next.observer().is_some() || next.action_sender().is_some()) =>
                    {
                        next.continue_with_prepared_observation_from(old);
                    }
                    (AudioChild::Effect(next), AudioChild::Effect(old)) => {
                        // Live parameters can change reported latency after preparation.
                        std::mem::swap(next, old);
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn has_strata(&self) -> bool {
        self.chains.iter().any(|chain| has_strata(&chain.devices))
    }

    /// Keep every running Strata loop when only the tempo changed. The loops move with their
    /// readback and queued actions.
    pub fn continue_strata_from(&mut self, previous: &mut Self) {
        for (next, old) in self.chains.iter_mut().zip(&mut previous.chains) {
            for (next, old) in next.devices.iter_mut().zip(&mut old.devices) {
                if next.is_strata() && old.is_strata() {
                    std::mem::swap(next, old);
                }
            }
        }
    }

    pub fn hosted_telemetry(&self) -> HostedTelemetry {
        let mut total = HostedTelemetry::default();
        for child in self.chains.iter().flat_map(|chain| &chain.devices) {
            total.merge(child.hosted_telemetry());
        }
        total
    }

    pub fn custom_faulted(&self) -> bool {
        self.chains
            .iter()
            .flat_map(|chain| &chain.devices)
            .any(AudioChild::custom_faulted)
    }

    pub fn hosts_plugins(&self) -> bool {
        self.chains
            .iter()
            .flat_map(|chain| &chain.devices)
            .any(|child| matches!(child, AudioChild::Hosted(_)))
    }

    pub fn is_builtin(&self) -> bool {
        self.chains.iter().all(|chain| {
            chain
                .devices
                .iter()
                .all(|child| !matches!(child, AudioChild::Hosted(_) | AudioChild::Custom(_)))
        })
    }

    /// Whether an editor action waits for the next render of any child.
    pub fn has_pending_action(&self) -> bool {
        self.chains
            .iter()
            .flat_map(|chain| &chain.devices)
            .any(AudioChild::has_pending_action)
    }

    pub fn needs_stopped_idle_render(&self) -> bool {
        self.chains.iter().any(|chain| {
            chain.active
                && chain
                    .devices
                    .iter()
                    .any(AudioChild::needs_stopped_idle_render)
        })
    }

    /// Whether every built-in effect in the rack has gone to sleep.
    pub fn is_settled(&self) -> bool {
        self.chains
            .iter()
            .filter(|chain| chain.active)
            .flat_map(|chain| &chain.devices)
            .all(|child| !matches!(child, AudioChild::Effect(effect) if !effect.is_idle()))
    }

    fn any_effect_heard_in_silence(&self, test: fn(&Effect) -> bool) -> bool {
        let selector = if self.selector_follow {
            0.0
        } else {
            self.selector.get()
        };
        self.chains.iter().any(|chain| {
            chain.active
                && (self.mode != Mode::Select
                    || (chain.zone[0]..=chain.zone[1]).contains(&selector))
                && chain
                    .devices
                    .iter()
                    .any(|child| matches!(child, AudioChild::Effect(effect) if test(effect)))
        })
    }

    /// Visits the running built-in effects of every chain.
    pub fn visit_effects_mut(&mut self, visit: &mut dyn FnMut(&mut Effect)) {
        for chain in &mut self.chains {
            for child in &mut chain.devices {
                child.visit_effect_mut(visit);
            }
        }
    }

    pub fn readback(&self) -> Option<&RackReadback> {
        self.readback.as_ref()
    }

    /// Enables meter/activity observation on the control thread.
    pub fn observe(&mut self) -> RackReadback {
        self.readback
            .get_or_insert_with(|| {
                let effects = self
                    .chains
                    .iter_mut()
                    .map(|chain| chain.devices.iter_mut().map(AudioChild::observe).collect())
                    .collect();
                RackReadback::new(self.chains.len(), std::iter::empty(), Vec::new(), effects)
            })
            .clone()
    }

    /// Replace a freshly prepared built-in child with the matching live processor.
    /// A built-in device of the single chain that grouping makes.
    pub fn grouped_effect_mut(&mut self, slot: usize) -> Option<&mut Effect> {
        let [chain] = self.chains.as_mut_slice() else {
            return None;
        };
        match chain.devices.get_mut(slot)? {
            AudioChild::Effect(effect) => Some(effect),
            _ => None,
        }
    }

    pub fn prepare(
        state: &RackState,
        spec: PrepareSpec<impl Into<f64>>,
    ) -> Result<Self, RackError> {
        Self::prepare_with_hosted(state, spec, HostedEffects::new())
    }

    pub fn prepare_with_hosted(
        state: &RackState,
        spec: PrepareSpec<impl Into<f64>>,
        effects: HostedEffects,
    ) -> Result<Self, RackError> {
        Self::prepare_with_bindings(
            state,
            spec,
            RackHosts {
                effects,
                ..Default::default()
            },
        )
    }

    pub fn prepare_with_bindings(
        state: &RackState,
        spec: PrepareSpec<impl Into<f64>>,
        mut hosts: RackHosts,
    ) -> Result<Self, RackError> {
        let spec = PrepareSpec {
            sample_rate: spec.sample_rate.into(),
            max_block: spec.max_block,
        };
        let damaged = state.damaged_devices();
        let resolved;
        let state = if state.mappings.is_empty() {
            state
        } else {
            let mut macros = state.clone();
            macros.apply_initial_macros()?;
            resolved = macros;
            &resolved
        };
        let mut rack = Self::prepare_applied(state, spec, &mut hosts)?;
        if !hosts.effects.is_empty() || !hosts.custom.is_empty() || !hosts.instruments.is_empty() {
            return Err(RackError::Invalid("unused hosted rack effect binding"));
        }
        rack.damaged = damaged;
        Ok(rack)
    }

    /// The devices that play only the readable part of their saved state.
    pub fn damaged_devices(&self) -> &[crate::DamagedDevice] {
        &self.damaged
    }

    fn prepare_applied(
        state: &RackState,
        spec: PrepareSpec<f64>,
        hosts: &mut RackHosts,
    ) -> Result<Self, RackError> {
        if state.kind != RackKind::Audio
            || !crate::valid_processing_rate(spec.sample_rate)
            || spec.max_block == 0
        {
            return Err(RackError::Invalid(
                "audio rack kind or render specification",
            ));
        }
        let mode = match state.mode {
            0 => Mode::Parallel,
            1 => Mode::Series,
            2 => Mode::Select,
            _ => return Err(RackError::Invalid("audio rack mode")),
        };
        let cap = spec.max_block.min(MAX_BLOCK);
        let spec = PrepareSpec {
            max_block: cap,
            ..spec
        };
        if ![state.volume, state.dry_wet, state.selector]
            .iter()
            .all(|v| v.is_finite())
        {
            return Err(RackError::Invalid("non-finite audio rack control"));
        }
        let any_solo = state.chains.iter().any(|chain| chain.solo);
        let mut latency = 0usize;
        // A lane can lengthen the look-ahead of a child while the rack plays.
        let mut longest = 0usize;
        let mut reported = 0usize;
        let mut workers = 0usize;
        let mut tail = 0u64;
        let mut timings = Vec::with_capacity(state.chains.len());
        let mut chains = Vec::with_capacity(state.chains.len());
        for (index, chain) in state.chains.iter().enumerate() {
            if !chain.gain.is_finite() || !chain.pan.is_finite() {
                return Err(RackError::Invalid("non-finite audio rack chain control"));
            }
            // Nota's audio rack keeps the built-in source slot in state but processes only audio inserts.
            if !chain.instrument.plugin_id.is_empty()
                || chain.instrument.payload.rack().is_some()
                || !chain.midi.is_empty()
            {
                return Err(RackError::Unsupported("non-audio child in audio rack"));
            }
            let devices = chain
                .effects
                .iter()
                .enumerate()
                .map(|(slot, child)| {
                    let address = HostedEffectAddress {
                        drum: None,
                        chain: index,
                        slot,
                    };
                    AudioChild::prepare_hosted(child, spec, hosts, address, true)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let active = !chain.mute && (!any_solo || chain.solo);
            let chain_latency = devices
                .iter()
                .fold(0usize, |sum, dev| sum.saturating_add(dev.latency()));
            let chain_reported = devices.iter().fold(0usize, |sum, dev| {
                sum.saturating_add(dev.reported_latency())
            });
            let chain_tail = devices.iter().fold(chain_latency as u64, |sum, dev| {
                sum.saturating_add(dev.tail())
            });
            let chain_longest = devices
                .iter()
                .fold(0usize, |sum, dev| sum.saturating_add(dev.latency_limit()));
            let chain_workers = if hosts.align_workers {
                chain_latency.saturating_sub(chain_reported)
            } else {
                0
            };
            if mode == Mode::Series {
                if active {
                    latency = latency.saturating_add(chain_latency);
                    longest = longest.saturating_add(chain_longest);
                    reported = reported.saturating_add(chain_reported);
                    workers = workers.saturating_add(chain_workers);
                    tail = tail.saturating_add(chain_tail);
                }
            } else {
                latency = latency.max(chain_latency);
                longest = longest.max(chain_longest);
                reported = reported.max(chain_reported);
                workers = workers.max(chain_workers);
            }
            let aligned = if state.pdc {
                chain_latency
            } else {
                chain_workers
            };
            timings.push((aligned, chain_tail));
            chains.push(PreparedChain {
                calls: vec![ChildCall::WHOLE; devices.len()],
                devices,
                gain: Level::new(chain.gain),
                pan: Level::new(chain.pan),
                active,
                // Audio Select keeps the legacy velocity-zone slots in v9+ blobs.
                zone: chain.velocity.map(|edge| edge as f32 / 127.),
                call_latency: [aligned; 2],
                delay: Compensation::default(),
            });
        }
        if !state.pdc {
            // The switch leaves what the plug-ins report in the sound, but not the workers' time.
            latency = workers;
            longest = workers;
            reported = 0;
        }
        if mode != Mode::Series {
            for (chain, (aligned, chain_tail)) in chains.iter_mut().zip(timings) {
                let delay = latency.saturating_sub(aligned);
                chain.delay = Compensation::new(if state.pdc && longest > latency {
                    longest
                } else {
                    delay
                });
                if chain.active {
                    tail = tail.max(chain_tail.saturating_add(delay.min(MAX_COMPENSATION) as u64));
                }
            }
        }
        let (bindings, skipped) = make_bindings(&mut chains, &state.mappings)?;
        for (index, bindings) in bindings.iter().enumerate() {
            for binding in bindings {
                if let Target::Parameter {
                    chain,
                    slot,
                    parameter,
                } = binding.target
                    && let AudioChild::Custom(effect) = &mut chains[chain].devices[slot]
                {
                    effect
                        .set_parameter(parameter, binding.mapping.value(state.macro_values[index]));
                }
                if let Target::HostedParameter {
                    chain,
                    slot,
                    parameter,
                } = binding.target
                    && let AudioChild::Hosted(host) = &mut chains[chain].devices[slot]
                {
                    host.start_macro_parameter(
                        parameter,
                        binding.mapping.value(state.macro_values[index]),
                    );
                }
            }
        }
        Ok(Self {
            chains,
            mode,
            volume: Level::new(state.volume),
            wet: Level::new(state.dry_wet),
            selector: Level::new(state.selector),
            selector_follow: state.selector_follow,
            mappings: bindings,
            skipped,
            macros: std::array::from_fn(|index| Level::new(state.macro_values[index])),
            buffers: std::array::from_fn(|_| vec![[0.; 2]; cap]),
            lanes: Vec::new(),
            dry_delay: Compensation::new(longest),
            latency,
            compensated: state.pdc,
            reported,
            tail: tail.max(latency.min(MAX_COMPENSATION) as u64),
            readback: None,
            damaged: Vec::new(),
            ramp_frames: 0,
            sample_rate: spec.sample_rate,
        })
    }

    /// The resolver receives the chain and effect slot of the requested leaf.
    /// Returned key audio uses the same frame range as the input to this method.
    pub fn is_hosted_chain_effect(&self, chain: usize, slot: usize) -> bool {
        matches!(
            self.chains
                .get(chain)
                .and_then(|chain| chain.devices.get(slot)),
            Some(AudioChild::Hosted(_) | AudioChild::UnavailableHosted)
        )
    }

    pub fn visit_effects(&self, mut visit: impl FnMut(HostedEffectAddress, &Effect)) {
        for (chain, branch) in self.chains.iter().enumerate() {
            AudioChild::visit_effects(&branch.devices, None, chain, &mut visit);
        }
    }

    pub fn preview_parameter(
        &mut self,
        child: HostedEffectAddress,
        parameter: u32,
        value: Option<f32>,
    ) {
        if child.drum.is_none()
            && let Some(AudioChild::Effect(effect)) = self
                .chains
                .get_mut(child.chain)
                .and_then(|branch| branch.devices.get_mut(child.slot))
        {
            effect.preview_parameter(parameter, value);
        }
    }

    /// Enumerate the continuous controls an editor can hold on this rack.
    pub fn visit_controls(
        &self,
        mut visit: impl FnMut(RackControl, u32, std::ops::RangeInclusive<f32>),
    ) {
        for (index, bindings) in self.mappings.iter().enumerate() {
            if !bindings.is_empty() {
                visit(RackControl::Macro, index as u32, 0.0..=1.0);
            }
        }
        visit(RackControl::Volume, 0, 0.0..=4.0);
        visit(RackControl::DryWet, 0, 0.0..=1.0);
        visit(RackControl::Selector, 0, 0.0..=1.0);
        for chain in 0..self.chains.len() {
            visit(RackControl::Gain(chain), 0, 0.0..=4.0);
            visit(RackControl::Pan(chain), 0, -1.0..=1.0);
        }
    }

    /// Hold a control over playback, or return it to the latest played value.
    pub fn preview_control(&mut self, control: RackControl, parameter: u32, value: Option<f32>) {
        let write = Write::touch(value);
        let level = match control {
            RackControl::Macro => return self.write_macro(parameter as usize, write),
            RackControl::Volume => Some(&mut self.volume),
            RackControl::DryWet => Some(&mut self.wet),
            RackControl::Selector => Some(&mut self.selector),
            RackControl::Gain(chain) => self.chains.get_mut(chain).map(|chain| &mut chain.gain),
            RackControl::Pan(chain) => self.chains.get_mut(chain).map(|chain| &mut chain.pan),
            _ => None,
        };
        if let Some(level) = level {
            level.write(write);
        }
    }

    fn write_macro(&mut self, index: usize, write: Write) {
        let (Some(bindings), Some(knob)) = (self.mappings.get(index), self.macros.get_mut(index))
        else {
            return;
        };
        knob.write(write);
        // Plug-ins and Custom DSP keep no held value, so they follow the knob itself.
        let heard = knob.get();
        for binding in bindings {
            let mapping = &binding.mapping;
            let write = write.map(|value| mapping.value(value));
            match binding.target {
                Target::Selector => self.selector.write(write.map(|v| v.clamp(0., 1.))),
                Target::Gain(chain) => self.chains[chain]
                    .gain
                    .write(write.map(|v| v.clamp(0., 4.))),
                Target::Pan(chain) => self.chains[chain]
                    .pan
                    .write(write.map(|v| v.clamp(-1., 1.))),
                Target::Parameter {
                    chain,
                    slot,
                    parameter,
                }
                | Target::HostedParameter {
                    chain,
                    slot,
                    parameter,
                } => {
                    let chain = &mut self.chains[chain];
                    let device = &mut chain.devices[slot];
                    let previous = device.playing_latency();
                    device.write_macro(parameter, write, mapping.value(heard));
                    // The macro moves the control before the call.
                    let latency = device.playing_latency();
                    if latency != previous {
                        chain.call_latency = chain.call_latency.map(|sum| sum - previous + latency);
                    }
                }
            }
        }
    }

    pub fn chain_cv_output(&self, chain: usize, slot: usize, parameter: u32) -> Option<f32> {
        let AudioChild::Effect(effect) = self.chains.get(chain)?.devices.get(slot)? else {
            return None;
        };
        effect.cv_output(parameter)
    }

    pub fn supports_chain_parameter(&self, chain: usize, slot: usize, parameter: u32) -> bool {
        self.chains
            .get(chain)
            .and_then(|chain| chain.devices.get(slot))
            .is_some_and(|device| device.supports_parameter(parameter))
    }

    /// Missing for a child that is gone or bypassed.
    pub fn chain_control_name(&self, chain: usize, slot: usize, parameter: u32) -> Option<String> {
        self.chains
            .get(chain)?
            .devices
            .get(slot)?
            .control_name(parameter)
    }

    pub fn skipped_macros(&self) -> &[SkippedMacro] {
        &self.skipped
    }

    pub fn set_chain_parameter(&mut self, chain: usize, slot: usize, parameter: u32, value: f32) {
        if let Some(device) = self
            .chains
            .get_mut(chain)
            .and_then(|chain| chain.devices.get_mut(slot))
        {
            device.set_parameter(parameter, value);
        }
    }

    /// The value from 0 to 1 of a plug-in or Custom control in a chain. Built-in effects
    /// keep their own ranges and return `None`.
    pub fn chain_effect_cv_default(
        &self,
        chain: usize,
        slot: usize,
        parameter: u32,
    ) -> Option<f32> {
        self.chains
            .get(chain)?
            .devices
            .get(slot)?
            .cv_default(parameter)
    }

    /// Reserves a plug-in's control for a cable, with the value it has without the cable.
    pub fn bind_chain_effect_cv(&mut self, chain: usize, slot: usize, parameter: u32, base: f32) {
        if let Some(AudioChild::Hosted(host)) = self
            .chains
            .get_mut(chain)
            .and_then(|chain| chain.devices.get_mut(slot))
        {
            host.bind_cv(parameter, base);
        }
    }

    /// A cable's value: from 0 to 1 for a plug-in or Custom control.
    pub fn set_chain_effect_cv(&mut self, chain: usize, slot: usize, parameter: u32, value: f32) {
        match self
            .chains
            .get_mut(chain)
            .and_then(|chain| chain.devices.get_mut(slot))
        {
            Some(AudioChild::Hosted(host)) => host.set_cv(parameter, value),
            Some(device) => device.set_parameter(parameter, value),
            None => {}
        }
    }

    /// Narrow a chain device's next call to the song frames of its own automation split.
    /// The device then reads the clock that `clock` gives for the narrowed call. Other
    /// devices keep the rack's clock and the span given by [`Processor::set_ramp_frames`].
    pub fn limit_chain_call(
        &mut self,
        chain: usize,
        slot: usize,
        frames: Range<u64>,
        clock: impl FnOnce(Range<u64>) -> Option<CallClock>,
    ) {
        if let Some(call) = self
            .chains
            .get_mut(chain)
            .and_then(|chain| chain.calls.get_mut(slot))
        {
            call.start = call.start.max(frames.start);
            call.end = call.end.min(frames.end);
            call.clock = clock(call.start..call.end);
        }
    }

    pub fn set_chain_midi_key_mask(&mut self, chain: usize, slot: usize, mask: Option<u16>) {
        if let Some(AudioChild::Effect(device)) = self
            .chains
            .get_mut(chain)
            .and_then(|chain| chain.devices.get_mut(slot))
        {
            device.set_midi_key_mask(mask);
        }
    }

    pub fn set_chain_midi_key(&mut self, chain: usize, slot: usize, key: ndms_effects::MidiKey) {
        if let Some(AudioChild::Effect(device)) = self
            .chains
            .get_mut(chain)
            .and_then(|chain| chain.devices.get_mut(slot))
        {
            device.set_midi_key(key);
        }
    }

    /// Start a call of the engine, once its lanes are set.
    pub fn begin_call(&mut self) {
        for chain in &mut self.chains {
            if self.compensated {
                chain.call_latency = [chain.playing_latency(); 2];
            }
            for device in &mut chain.devices {
                if let AudioChild::Effect(effect) = device {
                    effect.begin_call();
                }
            }
        }
    }

    /// Let go of the keys that `keyed` does not name by chain and slot.
    pub fn disconnect_midi_keys(&mut self, keyed: impl Fn(usize, usize) -> bool) {
        for (index, chain) in self.chains.iter_mut().enumerate() {
            for (slot, device) in chain.devices.iter_mut().enumerate() {
                if let AudioChild::Effect(device) = device
                    && !keyed(index, slot)
                {
                    device.disconnect_midi_key();
                }
            }
        }
    }

    /// Set the signature's numerator for the next processing span.
    pub fn set_bar_numerator(&mut self, numerator: u32) {
        for device in self.chains.iter_mut().flat_map(|chain| &mut chain.devices) {
            device.set_bar_numerator(numerator);
        }
    }

    /// Allocate what a device callback needs to split this rack. Returns how many chains
    /// can sound at once, or 0 when the rack stays whole.
    pub fn reserve_helpers(&mut self) -> usize {
        let active = self.chains.iter().filter(|chain| chain.active);
        let chains = active.clone().count();
        if self.mode == Mode::Series || !is_worth_splitting(active) {
            return 0;
        }
        self.lanes.resize_with(chains, Lane::default);
        for lane in &mut self.lanes {
            lane.reserve(self.buffers[0].len());
        }
        chains
    }

    pub fn process_with_sidechains<'a>(
        &mut self,
        frames: &mut [Frame],
        context: ProcessContext<'a>,
        sidechain: impl FnMut(&[(usize, usize)]) -> Option<Sidechain<'a>>,
    ) {
        self.process_with_helpers(frames, context, sidechain, None);
    }

    /// Render with threads that the caller can spare. The output does not depend on them.
    pub fn process_with_helpers<'a>(
        &mut self,
        frames: &mut [Frame],
        context: ProcessContext<'a>,
        mut sidechain: impl FnMut(&[(usize, usize)]) -> Option<Sidechain<'a>>,
        helpers: Option<&dyn Helpers>,
    ) {
        if self.chains.is_empty() {
            return;
        }
        // Only an offline render may allocate here.
        if self.lanes.is_empty() && helpers.is_some_and(|helpers| helpers.is_offline()) {
            self.reserve_helpers();
        }
        let ramp = std::mem::take(&mut self.ramp_frames);
        let cap = self.buffers[0].len();
        for (i, frames) in frames.chunks_mut(cap).enumerate() {
            let offset = i * cap;
            for chain in &mut self.chains {
                for (device, call) in chain.devices.iter_mut().zip(&chain.calls) {
                    let limit = usize::try_from(call.end.saturating_sub(context.start_frame))
                        .unwrap_or(usize::MAX);
                    device.set_ramp_frames(ramp.min(limit).saturating_sub(offset));
                }
            }
            let ctx = ProcessContext {
                start_frame: context.start_frame.saturating_add(offset as u64),
                beat: context.beat + offset as f64 * context.bpm / (self.sample_rate * 60.),
                sidechain: None,
                ..context
            };
            let count = frames.len();
            let mut key = |path: &[(usize, usize)]| {
                let key = sidechain(path)?;
                let frames = key.frames.get(offset..offset + count)?;
                Some(Sidechain { frames, ..key })
            };
            self.process_chunk(frames, ctx, offset, &mut key, helpers);
        }
        for chain in &mut self.chains {
            chain.calls.fill(ChildCall::WHOLE);
        }
    }

    /// Nota aligns the paths by the look-aheads at the start of a call, but takes the latency
    /// of a chain after its devices have played the call (RackDevice.cpp 60-79, 221 and 266).
    fn call_latency(&self) -> usize {
        let latencies = self
            .chains
            .iter()
            .filter(|chain| self.mode != Mode::Series || chain.active)
            .map(|chain| chain.call_latency[0]);
        match self.mode {
            _ if !self.compensated => self.latency,
            Mode::Series => latencies.fold(0, usize::saturating_add),
            _ => latencies.max().unwrap_or(0),
        }
    }

    /// Tell the rack the value that a lane leaves on a control at the end of this call.
    pub fn end_call_with(&mut self, chain: usize, slot: usize, parameter: u32, value: f32) {
        if self.compensated
            && let Some(chain) = self.chains.get_mut(chain)
            && let Some(AudioChild::Effect(effect)) = chain.devices.get_mut(slot)
        {
            let latency = effect.latency_frames_with(parameter, value);
            chain.call_latency[1] =
                chain.call_latency[1] - effect.playing_latency_frames() + latency;
        }
    }

    fn process_chunk<'a>(
        &mut self,
        frames: &mut [Frame],
        ctx: ProcessContext<'a>,
        offset: usize,
        sidechain: &mut impl FnMut(&[(usize, usize)]) -> Option<Sidechain<'a>>,
        helpers: Option<&dyn Helpers>,
    ) {
        let count = frames.len();
        let input = &mut self.buffers[0][..count];
        input.copy_from_slice(frames);
        let selector = if self.mode == Mode::Select && self.selector_follow {
            level_selector(input)
        } else {
            self.selector.get()
        };
        if let Some(readback) = &self.readback {
            readback.select(selector);
        }
        let latency = self.call_latency();
        let [input, sum, scratch] = &mut self.buffers;
        let (input, sum, scratch) = (
            &mut input[..count],
            &mut sum[..count],
            &mut scratch[..count],
        );
        if self.mode == Mode::Series {
            sum.copy_from_slice(input);
            for (index, chain) in self.chains.iter_mut().enumerate() {
                let mut peak = 0.0_f32;
                if chain.active {
                    chain.render(
                        index,
                        sum,
                        (ctx, self.sample_rate, self.readback.as_ref()),
                        offset,
                        sidechain,
                    );
                    let gain = chain.gain.get();
                    for sample in sum.iter_mut().flatten() {
                        *sample *= gain;
                        if self.readback.is_some() {
                            peak = peak.max(sample.abs());
                        }
                    }
                }
                if let Some(readback) = &self.readback {
                    readback.set(index, peak);
                }
            }
        } else {
            sum.fill([0.; 2]);
            let zone = (self.mode == Mode::Select).then_some(selector);
            for (index, chain) in self.chains.iter_mut().enumerate() {
                if !chain.sounds(zone) {
                    chain.delay.invalidate();
                    if let Some(readback) = &self.readback {
                        readback.set(index, 0.0);
                    }
                }
            }
            let helpers = helpers.filter(|_| {
                let sounding = self.chains.iter().filter(|chain| chain.sounds(zone));
                count >= MIN_FRAMES
                    && sounding.clone().count() <= self.lanes.len()
                    && is_worth_splitting(sounding)
            });
            let sounding = self.chains.iter_mut().enumerate();
            let sounding = sounding.filter(|(_, chain)| chain.sounds(zone));
            let readback = self.readback.as_ref();
            let sample_rate = self.sample_rate;
            let compensated = self.compensated;
            if let Some(helpers) = helpers {
                let mut keys = Keys::new();
                let mut jobs: [_; LANES] = [const { None }; LANES];
                let mut used = 0;
                for ((index, chain), lane) in sounding.zip(&mut self.lanes) {
                    for slot in chain.running() {
                        keys.ask(&[(index, slot)], &mut *sidechain);
                    }
                    jobs[used] = Some((index, chain, lane));
                    used += 1;
                }
                let input = &*input;
                for_each(helpers, &mut jobs[..used], |_, job| {
                    if let Some((index, chain, lane)) = job {
                        let frames = lane.frames(count);
                        frames.copy_from_slice(input);
                        chain.render(
                            *index,
                            frames,
                            (ctx, sample_rate, readback),
                            offset,
                            &mut |path| keys.find(path),
                        );
                    }
                });
                for (index, chain, lane) in jobs[..used].iter_mut().flatten() {
                    chain.mix(
                        *index,
                        lane.frames(count),
                        sum,
                        (compensated, latency),
                        readback,
                    );
                }
            } else {
                for (index, chain) in sounding {
                    scratch.copy_from_slice(input);
                    chain.render(
                        index,
                        scratch,
                        (ctx, sample_rate, readback),
                        offset,
                        sidechain,
                    );
                    chain.mix(index, scratch, sum, (compensated, latency), readback);
                }
            }
        }
        self.dry_delay.process_delay(input, latency);
        let (wet, volume) = (self.wet.get(), self.volume.get());
        let dry = 1. - wet;
        for ((out, input), sum) in frames.iter_mut().zip(input).zip(sum) {
            for ch in 0..2 {
                out[ch] = (input[ch] * dry + sum[ch] * wet) * volume;
            }
        }
    }
}

/// Whether these chains sound faster side by side, and can.
fn is_worth_splitting<'a>(chains: impl Iterator<Item = &'a PreparedChain> + Clone) -> bool {
    let effects = chains.clone().map(|chain| chain.running().count()).sum();
    lanes::is_worth_splitting(chains.clone().count(), effects)
        && effects <= KEYS
        && chains.clone().count() <= LANES
        && chains
            .flat_map(|chain| &chain.devices)
            .all(|device| !matches!(device, AudioChild::Hosted(_) | AudioChild::Custom(_)))
}

impl PreparedChain {
    /// Select mode plays only the chains whose zone holds the selector.
    fn sounds(&self, selector: Option<f32>) -> bool {
        self.active && selector.is_none_or(|at| !(at < self.zone[0] || at > self.zone[1]))
    }

    fn running(&self) -> impl Iterator<Item = usize> {
        let slots = self.devices.iter().enumerate();
        slots.filter_map(|(slot, device)| device.is_running().then_some(slot))
    }

    /// The latency of the chain at the look-aheads that its devices play with now.
    fn playing_latency(&self) -> usize {
        self.devices
            .iter()
            .map(AudioChild::playing_latency)
            .fold(0, usize::saturating_add)
    }

    fn render<'a>(
        &mut self,
        chain: usize,
        frames: &mut [Frame],
        (ctx, rate, readback): (ProcessContext<'a>, f64, Option<&RackReadback>),
        offset: usize,
        sidechain: &mut impl FnMut(&[(usize, usize)]) -> Option<Sidechain<'a>>,
    ) {
        for (slot, device) in self.devices.iter_mut().enumerate() {
            if !device.passes_through() {
                let sidechain = sidechain(&[(chain, slot)]);
                if let (Some(readback), Some(key)) = (readback, sidechain) {
                    readback.key(chain, ChainDevice::Audio(slot), key.frames);
                }
                let ctx = match self.calls[slot].clock {
                    Some(clock) => {
                        device.set_bar_numerator(clock.bar_numerator);
                        ProcessContext {
                            beat: clock.beat + offset as f64 * clock.bpm / (rate * 60.),
                            bpm: clock.bpm,
                            beats_per_bar: clock.beats_per_bar,
                            ..ctx
                        }
                    }
                    None => ctx,
                };
                device.process(frames, ProcessContext { sidechain, ..ctx });
            }
            // A bypassed device passes its input on (RackDevice.cpp 239-245, 284-290).
            if let Some(readback) = readback {
                readback.output(chain, ChainDevice::Audio(slot), frames);
            }
        }
    }

    fn mix(
        &mut self,
        index: usize,
        frames: &mut [Frame],
        sum: &mut [Frame],
        (compensated, latency): (bool, usize),
        readback: Option<&RackReadback>,
    ) {
        if compensated {
            self.delay
                .process_delay(frames, latency.saturating_sub(self.call_latency[1]));
        } else {
            self.delay.process(frames);
        }
        let (gain, pan) = (self.gain.get(), self.pan.get());
        let left = gain * (1. - pan.max(0.));
        let right = gain * (1. + pan.min(0.));
        let mut peak = 0.0_f32;
        for (sum, source) in sum.iter_mut().zip(frames.iter()) {
            let l = source[0] * left;
            let r = source[1] * right;
            sum[0] += l;
            sum[1] += r;
            if readback.is_some() {
                peak = peak.max(l.abs()).max(r.abs());
            }
        }
        if let Some(readback) = readback {
            readback.set(index, peak);
        }
    }
}

impl AudioChild {
    pub(crate) fn visit_effect_mut(&mut self, visit: &mut dyn FnMut(&mut Effect)) {
        if let Self::Effect(effect) = self {
            visit(effect);
        }
    }

    pub(crate) fn passes_through(&self) -> bool {
        matches!(self, Self::Bypassed | Self::UnavailableHosted)
    }

    pub(crate) fn is_running(&self) -> bool {
        !self.passes_through()
    }

    pub(crate) fn visit_effects(
        devices: &[Self],
        drum: Option<usize>,
        chain: usize,
        visit: &mut impl FnMut(HostedEffectAddress, &Effect),
    ) {
        for (slot, device) in devices.iter().enumerate() {
            if let Self::Effect(effect) = device {
                visit(HostedEffectAddress { drum, chain, slot }, effect);
            }
        }
    }

    pub(crate) fn prepare_offline_span(&mut self, span: &mut usize) {
        if let Self::Effect(effect) = self {
            effect.prepare_offline_span(span);
        }
    }

    pub(crate) fn has_pending_action(&self) -> bool {
        matches!(self, Self::Effect(effect) if effect.has_pending_action())
    }

    pub(crate) fn needs_stopped_idle_render(&self) -> bool {
        matches!(self, Self::Effect(effect) if effect.needs_stopped_idle_render())
    }

    pub(crate) fn sounds_without_input(&self) -> bool {
        matches!(self, Self::Effect(effect) if effect.sounds_without_input())
    }

    pub(crate) fn is_settled(&self) -> Option<bool> {
        match self {
            Self::Effect(effect) => Some(effect.is_idle()),
            Self::Bypassed | Self::UnavailableHosted => Some(true),
            Self::Hosted(_) | Self::Custom(_) => None,
        }
    }

    pub(crate) fn observe(&mut self) -> crate::observation::AudioObservation {
        match self {
            Self::Effect(effect) => (effect.enable_observation(), effect.enable_nested_actions()),
            Self::Bypassed | Self::UnavailableHosted | Self::Hosted(_) | Self::Custom(_) => {
                (None, None)
            }
        }
    }

    pub(crate) fn prepare_hosted(
        child: &Child,
        spec: PrepareSpec<f64>,
        hosts: &mut RackHosts,
        address: HostedEffectAddress,
        allow_unavailable: bool,
    ) -> Result<Self, RackError> {
        if child.kind == 28 && child.plugin_id.is_empty() && !child.bypassed {
            return Ok(hosts
                .custom
                .remove(&address)
                .map_or(Self::Bypassed, Self::Custom));
        }
        if let Some(host) = hosted::take(&mut hosts.effects, address, child)? {
            return Ok(Self::Hosted(host));
        }
        if allow_unavailable && child.is_hosted_effect() {
            return Ok(Self::UnavailableHosted);
        }
        Self::prepare(child, spec)
    }

    pub(crate) fn can_attach_hosted_from(&self, previous: &Self) -> bool {
        match (self, previous) {
            (Self::Custom(next), Self::Custom(old)) => next.same_grant(old.as_ref()),
            (Self::Custom(next), Self::Bypassed) => next.latency_frames() == 0,
            (Self::Hosted(next), Self::Hosted(old)) => next.can_continue_from(old.as_ref()),
            (Self::Hosted(next), Self::UnavailableHosted) => next.is_prepared_live(),
            (Self::Effect(next), Self::Effect(old)) => next.id() == old.id(),
            (Self::Bypassed, Self::Bypassed)
            | (Self::UnavailableHosted, Self::UnavailableHosted) => true,
            _ => false,
        }
    }

    pub(crate) fn prepare(child: &Child, spec: PrepareSpec<f64>) -> Result<Self, RackError> {
        if child.kind == 5 || child.payload.rack().is_some() {
            return Err(RackError::Unsupported("rack in an effect chain"));
        }
        if child.bypassed {
            return Ok(Self::Bypassed);
        }
        if child.kind < 0 || !child.plugin_id.is_empty() {
            return Err(RackError::Unsupported("hosted effect in audio rack"));
        }
        let dto = json!({ "builtinKind": child.kind, "params": child.params });
        let effect = Effect::prepare_with_state(
            &dto,
            child.payload.bytes().filter(|bytes| !bytes.is_empty()),
            spec.sample_rate,
            spec.max_block,
        )
        .map_err(RackError::Effect)?;
        Ok(Self::Effect(effect))
    }

    fn is_strata(&self) -> bool {
        matches!(self, Self::Effect(effect) if effect.id() == Some("strata"))
    }

    pub(crate) fn set_bar_numerator(&mut self, numerator: u32) {
        if let Self::Effect(effect) = self {
            effect.set_bar_numerator(numerator);
        }
    }

    pub(crate) fn set_ramp_frames(&mut self, frames: usize) {
        if let Self::Effect(effect) = self {
            effect.set_ramp_frames(frames);
        }
    }

    pub(crate) fn process(&mut self, frames: &mut [Frame], ctx: ProcessContext<'_>) {
        match self {
            Self::Bypassed | Self::UnavailableHosted => {}
            Self::Custom(effect) => effect.process(frames, ctx),
            Self::Effect(effect) => effect.process(frames, ctx),
            Self::Hosted(host) => host.process(frames, ctx),
        }
    }

    pub(crate) fn custom_faulted(&self) -> bool {
        matches!(self, Self::Custom(effect) if effect.faulted())
    }

    pub(crate) fn hosted_telemetry(&self) -> HostedTelemetry {
        match self {
            Self::Hosted(host) => host.telemetry(),
            _ => HostedTelemetry::default(),
        }
    }

    fn playing_latency(&self) -> usize {
        match self {
            Self::Effect(effect) => effect.playing_latency_frames(),
            _ => self.latency(),
        }
    }

    fn latency_limit(&self) -> usize {
        match self {
            Self::Effect(effect) => effect.latency_limit(),
            _ => self.latency(),
        }
    }

    pub(crate) fn latency(&self) -> usize {
        match self {
            Self::Bypassed | Self::UnavailableHosted => 0,
            Self::Custom(effect) => effect.latency_frames(),
            Self::Effect(effect) => effect.latency_frames(),
            Self::Hosted(host) => host.latency_frames(),
        }
    }

    /// The latency without the time that plug-in workers add.
    pub(crate) fn reported_latency(&self) -> usize {
        match self {
            Self::Hosted(host) => host.latency_frames() - host.pipeline_frames(),
            _ => self.latency(),
        }
    }

    pub(crate) fn tail(&self) -> u64 {
        match self {
            Self::Bypassed | Self::UnavailableHosted | Self::Hosted(_) => 0,
            Self::Custom(effect) => effect.tail_frames(),
            Self::Effect(effect) => effect.tail_frames(),
        }
    }

    pub(crate) fn control_name(&self, parameter: u32) -> Option<String> {
        match self {
            Self::Effect(effect) => Some(control_name(effect, parameter)),
            Self::Hosted(_) => Some(numbered(parameter)),
            _ => None,
        }
    }

    /// Whether automation, a macro, CV or a controller can move this control.
    pub(crate) fn supports_parameter(&self, parameter: u32) -> bool {
        match self {
            Self::Bypassed | Self::UnavailableHosted => true,
            Self::Hosted(_) => false,
            // A removed Custom knob leaves a dormant automation slot.
            Self::Custom(_) => parameter < 64,
            Self::Effect(effect) => effect.automates_parameter(parameter),
        }
    }

    pub(crate) fn cv_default(&self, parameter: u32) -> Option<f32> {
        match self {
            Self::Hosted(host) => host.cv_default(parameter),
            Self::Custom(effect) => effect.normalized_parameter(parameter),
            Self::Bypassed | Self::UnavailableHosted | Self::Effect(_) => None,
        }
    }

    pub(crate) fn set_parameter(&mut self, parameter: u32, value: f32) {
        match self {
            Self::Bypassed | Self::UnavailableHosted | Self::Hosted(_) => {}
            Self::Custom(effect) => effect.set_parameter(parameter, value),
            Self::Effect(effect) => effect.set_parameter(parameter, value),
        }
    }

    /// Effects keep the played value under a hold. Other devices receive what is heard now.
    pub(crate) fn write_macro(&mut self, parameter: u32, write: Write, heard: f32) {
        match self {
            Self::Bypassed | Self::UnavailableHosted => {}
            Self::Hosted(host) => host.set_macro_parameter(parameter, heard),
            Self::Custom(effect) => effect.set_parameter(parameter, heard),
            Self::Effect(effect) => write.send(
                effect,
                |effect, value| effect.set_parameter(parameter, value),
                |effect, value| effect.preview_parameter(parameter, value),
            ),
        }
    }

    /// Start over for a move of the playhead.
    pub(crate) fn seek(&mut self) {
        match self {
            Self::Bypassed | Self::UnavailableHosted => {}
            Self::Custom(effect) => effect.reset(),
            Self::Effect(effect) => effect.reset_for_seek(),
            Self::Hosted(host) => host.reset(),
        }
    }
}

/// Nota ignores a link whose device is gone or whose control does not move (RackState.cpp:405).
fn make_bindings(
    chains: &mut [PreparedChain],
    mappings: &[MacroMapping],
) -> Result<([Vec<Binding>; 8], Vec<SkippedMacro>), RackError> {
    let mut bindings: [Vec<Binding>; 8] = std::array::from_fn(|_| Vec::new());
    let mut skipped = Vec::new();
    for mapping in mappings {
        let index = mapping.macro_index as usize;
        let Some(bucket) = bindings.get_mut(index) else {
            continue;
        };
        if !(mapping.max - mapping.min).is_finite() {
            return Err(RackError::Invalid("audio rack macro range"));
        }
        let chain = mapping.chain as usize;
        let target = match (mapping.device, mapping.parameter) {
            (-3, 0) => Target::Selector,
            (-2, 0) if chain < chains.len() => Target::Gain(chain),
            (-2, 1) if chain < chains.len() => Target::Pan(chain),
            (d, p) if d >= 0 && p >= 0 => {
                let (slot, parameter) = (d as usize, p as u32);
                let Some(device) = chains.get_mut(chain).and_then(|c| c.devices.get_mut(slot))
                else {
                    continue;
                };
                let hosted = matches!(device, AudioChild::Hosted(_));
                let moves = match &mut *device {
                    AudioChild::Hosted(host) => host.bind_macro_parameter(parameter),
                    device => device.supports_parameter(parameter),
                };
                if !moves {
                    let control = device.control_name(parameter);
                    skipped.extend(control.map(|control| SkippedMacro { index, control }));
                    continue;
                }
                if hosted {
                    Target::HostedParameter {
                        chain,
                        slot,
                        parameter,
                    }
                } else {
                    Target::Parameter {
                        chain,
                        slot,
                        parameter,
                    }
                }
            }
            _ => continue,
        };
        bucket.push(Binding {
            target,
            mapping: *mapping,
        });
    }
    Ok((bindings, skipped))
}

fn level_selector(input: &[Frame]) -> f32 {
    let power = input
        .iter()
        .flatten()
        .map(|sample| f64::from(*sample).powi(2))
        .sum::<f64>();
    let rms = (power / (input.len() * 2) as f64).sqrt();
    let db = if rms > 1e-6 { 20. * rms.log10() } else { -60. };
    ((db + 48.) / 48.).clamp(0., 1.) as f32
}

impl Processor for AudioRack {
    fn has_pending_update(&self) -> bool {
        self.any_effect_heard_in_silence(Effect::has_pending_update)
    }

    fn sounds_without_input(&self) -> bool {
        self.any_effect_heard_in_silence(Effect::sounds_without_input)
    }

    fn prepare_offline_span(&mut self, span: &mut usize) {
        for chain in self.chains.iter_mut().filter(|chain| chain.active) {
            for child in &mut chain.devices {
                child.prepare_offline_span(span);
            }
        }
    }

    fn set_ramp_frames(&mut self, frames: usize) {
        self.ramp_frames = frames;
    }

    fn process(&mut self, frames: &mut [Frame], ctx: ProcessContext<'_>) {
        self.process_with_sidechains(frames, ctx, |_| None);
    }

    fn reset(&mut self) {
        if let Some(readback) = &self.readback {
            readback.clear();
        }
        self.dry_delay.invalidate();
        for chain in &mut self.chains {
            chain.delay.invalidate();
            chain.devices.iter_mut().for_each(AudioChild::seek);
        }
    }

    fn parameter_count(&self) -> u32 {
        MACRO_IDS.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        MACRO_IDS
            .iter()
            .position(|id| *id == key)
            .map(|index| index as u32)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if value.is_finite() {
            self.write_macro(index as usize, Write::Playback(value));
        }
    }

    fn latency_frames(&self) -> usize {
        self.latency
    }

    fn tail_frames(&self) -> u64 {
        self.tail
    }
}

#[cfg(test)]
mod tests;
