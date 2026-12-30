// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::EffectId;
use ndms_custom::{
    Approval, Instance, Kind, Parameter, PassedNotes, Program, ProgramDigest, SavedState,
};
use ndms_effects::{ProcessContext as AudioContext, Processor};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_racks::{HostedEffectAddress, RackHosts, RackState};
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub use ndms_custom::ProcessContext;

pub const INSTANCE_FIELD: &str = "ndmsCustomInstance";
pub const DIGEST_FIELD: &str = "ndmsCustomProgram";
const MAX_STATE: usize = 1024;
const MAX_INSTANCES: usize = 512;
const TAP_LENGTH: usize = 512;
const TAPS: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum CustomError {
    #[error(transparent)]
    Runtime(#[from] ndms_custom::Error),
    #[error("invalid custom device configuration: {0}")]
    Invalid(&'static str),
    #[error("custom state asset: {0}")]
    Asset(String),
}

#[derive(Clone)]
pub struct CustomSample {
    pub rate: u32,
    pub channels: usize,
    pub data: Arc<[f32]>,
    pub fingerprint: [u8; 32],
}

/// Authoritative grants supplied by the trusted host. A manifest reference only selects
/// a supplied instance and cannot construct a grant.
#[derive(Clone, Default)]
pub struct CustomPrograms {
    realtime_deadlines: bool,
    entries: HashMap<u64, Entry>,
    predecessor: Option<(u64, Approval)>,
}

#[derive(Clone)]
struct Entry {
    rack: Option<(EffectId, HostedEffectAddress)>,
    program: Program,
    samples: [Option<CustomSample>; 8],
    verified_samples: bool,
    telemetry: Arc<CustomTelemetry>,
}

impl CustomPrograms {
    /// Enable wall-clock dropout detection for a live host. Offline graphs
    /// always use the same instruction budget without a wall-clock deadline.
    pub fn enable_realtime_deadlines(&mut self) {
        self.realtime_deadlines = true;
    }

    pub fn register(
        &mut self,
        instance: u64,
        program: Program,
        samples: [Option<CustomSample>; 8],
        telemetry: Arc<CustomTelemetry>,
    ) -> Result<(), CustomError> {
        self.insert(instance, program, samples, telemetry, false)
    }

    /// Registers host-verified PCM matching the fingerprints in the instrument's state.
    pub fn register_verified(
        &mut self,
        instance: u64,
        program: Program,
        samples: [Option<CustomSample>; 8],
        telemetry: Arc<CustomTelemetry>,
    ) -> Result<(), CustomError> {
        self.insert(instance, program, samples, telemetry, true)
    }

    fn insert(
        &mut self,
        instance: u64,
        program: Program,
        samples: [Option<CustomSample>; 8],
        telemetry: Arc<CustomTelemetry>,
        verified_samples: bool,
    ) -> Result<(), CustomError> {
        if self
            .predecessor
            .as_ref()
            .is_some_and(|(id, _)| *id == instance)
        {
            return Err(CustomError::Invalid("replacement is already staged"));
        }
        if instance == 0
            || (self.entries.len() == MAX_INSTANCES && !self.entries.contains_key(&instance))
        {
            return Err(CustomError::Invalid("instance identifier or capacity"));
        }
        self.entries.insert(
            instance,
            Entry {
                rack: None,
                program,
                samples,
                verified_samples,
                telemetry,
            },
        );
        Ok(())
    }

    /// Child grants never participate in manifest-based top-level lookups.
    pub fn register_rack_effect(
        &mut self,
        instance: u64,
        owner: EffectId,
        child: HostedEffectAddress,
        program: Program,
        telemetry: Arc<CustomTelemetry>,
    ) -> Result<(), CustomError> {
        if program.kind() != Kind::Audio
            || self.entries.contains_key(&instance)
            || self
                .entries
                .values()
                .any(|entry| entry.rack == Some((owner, child)))
        {
            return Err(CustomError::Invalid(
                "invalid or duplicate rack effect binding",
            ));
        }
        self.register(instance, program, Default::default(), telemetry)?;
        self.entries.get_mut(&instance).unwrap().rack = Some((owner, child));
        Ok(())
    }

    pub(crate) fn prepare_rack(
        &self,
        owner: EffectId,
        rack: &RackState,
        hosts: &mut RackHosts,
        rate: f64,
        location: &str,
    ) -> Result<(), crate::RenderError> {
        for (&id, entry) in &self.entries {
            let Some((target, address)) = entry.rack else {
                continue;
            };
            if target != owner {
                continue;
            }
            let rack = match address.drum {
                Some(outer) => rack
                    .chains
                    .get(outer)
                    .and_then(|c| c.instrument.payload.rack()),
                None => Some(rack),
            };
            let Some(child) = rack
                .and_then(|r| r.chains.get(address.chain))
                .and_then(|c| c.effects.get(address.slot))
                .filter(|child| child.kind == 28 && child.plugin_id.is_empty() && !child.bypassed)
            else {
                continue;
            };
            let Some(saved) = child
                .payload
                .bytes()
                .and_then(|bytes| SavedState::from_bytes(bytes).ok())
                .filter(|state| {
                    state.source_fingerprint() == entry.program.source_fingerprint()
                        && state.sample_fingerprints().is_none()
                })
            else {
                continue;
            };
            let prepare = || -> Result<_, CustomError> {
                let mut runtime = entry.program.prepare(rate, crate::MIX_FRAMES)?;
                runtime.restore_state(&saved)?;
                for (slot, value) in child
                    .params
                    .iter()
                    .take(ndms_custom::MAX_PARAMETERS)
                    .enumerate()
                {
                    if runtime.parameters().iter().any(|p| p.slot as usize == slot) {
                        runtime.set_parameter(slot as u8, *value)?;
                    }
                }
                Ok(self.device(id, entry, runtime, rate, crate::MIX_FRAMES))
            };
            let effect = prepare().map_err(|source| crate::RenderError::Custom {
                location: location.into(),
                source,
            })?;
            hosts.custom.insert(address, Box::new(effect));
        }
        Ok(())
    }

    pub fn remove(&mut self, instance: u64) {
        self.entries.remove(&instance);
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Pin the outgoing grant for one staged live edit. Identical program bytes alone
    /// do not authorize a swap against a later approval of the same device.
    pub fn expect_predecessor(&mut self, instance: u64, old: &Approval) -> Result<(), CustomError> {
        if self.predecessor.is_some() || !self.entries.contains_key(&instance) {
            return Err(CustomError::Invalid("invalid replacement target"));
        }
        self.predecessor = Some((instance, old.clone()));
        Ok(())
    }

    pub(crate) fn expects_replacement(&self) -> bool {
        self.predecessor.is_some()
    }

    /// Retain the exact approval tokens and source assets while giving an offline
    /// graph independent diagnostics and a separate Clear request.
    pub fn for_offline(&self) -> Self {
        Self {
            realtime_deadlines: false,
            predecessor: None,
            entries: self
                .entries
                .iter()
                .map(|(&id, entry)| {
                    (
                        id,
                        Entry {
                            rack: entry.rack,
                            program: entry.program.clone(),
                            samples: entry.samples.clone(),
                            verified_samples: entry.verified_samples,
                            telemetry: Arc::new(CustomTelemetry::default()),
                        },
                    )
                })
                .collect(),
        }
    }

    pub fn prepare(
        &self,
        doc: &ProjectDocument,
        row: &Value,
        kind: Kind,
        rate: f64,
        max_block: usize,
    ) -> Result<Option<CustomDevice>, CustomError> {
        let Some(id) = row[INSTANCE_FIELD].as_u64() else {
            return Ok(None);
        };
        let Some(entry) = self.entries.get(&id).filter(|entry| entry.rack.is_none()) else {
            return Ok(None);
        };
        let Some(digest) = row[DIGEST_FIELD].as_str().and_then(parse_digest) else {
            return Err(CustomError::Invalid("missing exact program digest"));
        };
        if digest != entry.program.digest() || entry.program.kind() != kind {
            return Err(CustomError::Invalid(
                "approved program identity or kind mismatch",
            ));
        }

        let mut runtime = entry.program.prepare(rate, max_block)?;
        if let Some(reference) = row["state"].as_str() {
            let path = doc
                .resolve_bundle_file(reference)
                .map_err(|error| CustomError::Asset(error.to_string()))?;
            let mut data = Vec::new();
            std::fs::File::open(path)
                .and_then(|file| file.take(MAX_STATE as u64 + 1).read_to_end(&mut data))
                .map_err(|error| CustomError::Asset(error.to_string()))?;
            if data.len() > MAX_STATE {
                return Err(CustomError::Invalid("saved state size"));
            }
            runtime.restore_state(&SavedState::from_bytes(&data)?)?;
        }

        if let Some(params) = row["params"].as_array() {
            let slots: Vec<_> = runtime.parameters().iter().map(|p| p.slot).collect();
            for slot in slots {
                if let Some(value) = params.get(usize::from(slot)) {
                    let value = value
                        .as_f64()
                        .filter(|value| (*value as f32).is_finite())
                        .ok_or(CustomError::Invalid("non-finite normalized parameter"))?;
                    runtime.set_parameter(slot, value as f32)?;
                }
            }
        }
        // Missing slots keep their saved fingerprints. Their empty sample views
        // yield silence while the other slots and voices continue playing.
        for (i, sample) in entry.samples.iter().enumerate() {
            let Some(sample) = sample else { continue };
            if entry.verified_samples {
                runtime.set_verified_sample_arc(
                    i,
                    sample.rate,
                    sample.channels,
                    sample.data.clone(),
                    sample.fingerprint,
                )?;
            } else {
                runtime.set_verified_sample(
                    i,
                    sample.rate,
                    sample.channels,
                    &sample.data,
                    sample.fingerprint,
                )?;
            }
        }

        Ok(Some(self.device(id, entry, runtime, rate, max_block)))
    }

    fn device(
        &self,
        id: u64,
        entry: &Entry,
        runtime: Instance,
        rate: f64,
        max_block: usize,
    ) -> CustomDevice {
        let kind = entry.program.kind();
        let scratch_len = if kind == Kind::Midi { 0 } else { max_block };
        CustomDevice {
            id,
            realtime_deadlines: self.realtime_deadlines && kind != Kind::Midi,
            predecessor: self
                .predecessor
                .as_ref()
                .filter(|(target, _)| *target == id)
                .map(|(_, old)| old.clone()),
            runtime: Some(Box::new(runtime)),
            fading: None,
            current_scratch: vec![[0.0; 2]; scratch_len],
            fade_scratch: vec![[0.0; 2]; scratch_len],
            rate,
            telemetry: entry.telemetry.clone(),
            seen_reset: 0,
            tap_cursors: [0; TAPS],
            last_error: false,
        }
    }
}

pub fn parse_digest(value: &str) -> Option<ProgramDigest> {
    if value.len() != 64 {
        return None;
    }
    let mut digest = [0; 32];
    for (i, output) in digest.iter_mut().enumerate() {
        let bytes = value.as_bytes();
        let hi = char::from(bytes[2 * i]).to_digit(16)?;
        let lo = char::from(bytes[2 * i + 1]).to_digit(16)?;
        *output = (16 * hi + lo) as u8;
    }
    Some(ProgramDigest::from_bytes(digest))
}

pub struct CustomTelemetry {
    fault: AtomicI32,
    overrun_ms: AtomicU32,
    beat: AtomicU64,
    code: AtomicI32,
    load: AtomicU32,
    voices: AtomicU32,
    reset: AtomicU64,
    touched: AtomicU64,
    touches: [AtomicU32; ndms_custom::MAX_PARAMETERS],
    automated: [AtomicU32; ndms_custom::MAX_PARAMETERS],
    taps: [Tap; TAPS],
    silent_samples: u8,
}

impl Default for CustomTelemetry {
    fn default() -> Self {
        Self {
            fault: AtomicI32::new(4),
            overrun_ms: AtomicU32::new(0),
            beat: AtomicU64::new(0),
            code: AtomicI32::new(-1),
            load: AtomicU32::new(0),
            voices: AtomicU32::new(0),
            reset: AtomicU64::new(0),
            touched: AtomicU64::new(0),
            touches: std::array::from_fn(|_| AtomicU32::new(0)),
            automated: std::array::from_fn(|_| AtomicU32::new(f32::NAN.to_bits())),
            taps: std::array::from_fn(|_| Tap::default()),
            silent_samples: 0,
        }
    }
}

struct Tap {
    data: [AtomicU32; TAP_LENGTH],
    written: AtomicU64,
}

impl Default for Tap {
    fn default() -> Self {
        Self {
            data: std::array::from_fn(|_| AtomicU32::new(0)),
            written: AtomicU64::new(0),
        }
    }
}

impl Tap {
    fn write(&self, value: f32) {
        let at = self.written.load(Ordering::Relaxed);
        self.data[at as usize % TAP_LENGTH].store(value.to_bits(), Ordering::Relaxed);
        self.written.store(at + 1, Ordering::Release);
    }

    fn read(&self, output: &mut [f32]) -> usize {
        let end = self.written.load(Ordering::Acquire);
        let count = (end as usize).min(TAP_LENGTH).min(output.len());
        for (i, value) in output[..count].iter_mut().enumerate() {
            *value = f32::from_bits(
                self.data[(end as usize - count + i) % TAP_LENGTH].load(Ordering::Relaxed),
            );
        }
        count
    }
}

impl CustomTelemetry {
    /// `slots` has one bit for each sample slot whose WAV could not be loaded.
    pub fn with_silent_samples(slots: u8) -> Self {
        Self {
            silent_samples: slots,
            ..Self::default()
        }
    }

    pub fn silent_samples(&self) -> impl Iterator<Item = usize> {
        let slots = self.silent_samples;
        (0..8).filter(move |slot| slots & (1 << slot) != 0)
    }

    /// Replace the live touches on this grant. Offline graphs have private telemetry.
    pub fn preview_parameters(&self, values: impl Iterator<Item = (u8, f32)>) {
        let mut touched = 0;
        for (slot, value) in values {
            if let Some(target) = self.touches.get(usize::from(slot))
                && (0.0..=1.0).contains(&value)
            {
                target.store(value.to_bits(), Ordering::Relaxed);
                touched |= 1_u64 << slot;
            }
        }
        self.touched.store(touched, Ordering::Release);
    }

    pub fn touched_parameter(&self, slot: u8) -> Option<f32> {
        let value = self.touches.get(usize::from(slot))?;
        (self.touched.load(Ordering::Acquire) & (1_u64 << slot) != 0)
            .then(|| f32::from_bits(value.load(Ordering::Relaxed)))
    }

    pub fn automated_parameter(&self, slot: u8) -> Option<f32> {
        let value = f32::from_bits(
            self.automated
                .get(usize::from(slot))?
                .load(Ordering::Relaxed),
        );
        value.is_finite().then_some(value)
    }

    fn apply_touches(&self, runtime: &mut Instance, mut mask: u64, active: bool) {
        while mask != 0 {
            let slot = mask.trailing_zeros() as u8;
            let value = active
                .then(|| f32::from_bits(self.touches[usize::from(slot)].load(Ordering::Relaxed)));
            let _ = runtime.preview_parameter(slot, value);
            mask &= mask - 1;
        }
    }

    pub fn read_tap(&self, tap: usize, output: &mut [f32]) -> usize {
        self.taps.get(tap).map_or(0, |tap| tap.read(output))
    }

    pub fn fault(&self) -> (i32, f64, i32) {
        let fault = self.fault.load(Ordering::Acquire);
        (
            fault,
            f64::from_bits(self.beat.load(Ordering::Relaxed)),
            self.code.load(Ordering::Relaxed),
        )
    }

    pub fn overrun_ms(&self) -> f32 {
        f32::from_bits(self.overrun_ms.load(Ordering::Relaxed))
    }

    pub fn load(&self) -> f32 {
        f32::from_bits(self.load.load(Ordering::Relaxed))
    }

    pub fn active_voices(&self) -> u32 {
        self.voices.load(Ordering::Relaxed)
    }

    /// The reason goes at once, before the next block restarts the program, as
    /// `CustomDeviceCore::clearFault` in Nota DAW does.
    pub fn request_clear(&self) {
        self.reset.fetch_add(1, Ordering::Relaxed);
        self.overrun_ms.store(0, Ordering::Relaxed);
        let _ = self
            .fault
            .fetch_update(Ordering::Release, Ordering::Relaxed, |code| {
                matches!(code, 1 | 2 | 5 | 6).then_some(0)
            });
    }

    fn record(
        &self,
        result: Result<(), &ndms_custom::Error>,
        beat: f64,
        load: f32,
        dropout: Option<f32>,
    ) {
        let (code, location) = match result {
            Ok(()) if dropout.is_some() => (2, -1),
            Ok(()) => (0, -1),
            Err(ndms_custom::Error::Unapproved) => (3, -1),
            Err(ndms_custom::Error::Instruction { instruction, .. }) => (5, *instruction as i32),
            // Following blocks report the latched state, not a new cause or beat.
            Err(ndms_custom::Error::Fault("instance stopped after a fault")) => return,
            Err(ndms_custom::Error::Fault("non-finite DSP output" | "non-finite MIDI event")) => {
                (1, -1)
            }
            Err(ndms_custom::Error::Limit(_)) => (5, -1),
            Err(_) => (6, -1),
        };
        self.load.store(load.to_bits(), Ordering::Relaxed);
        let old = self.fault.load(Ordering::Relaxed);
        if code != old || matches!(code, 1 | 2 | 5 | 6) {
            self.overrun_ms
                .store(dropout.unwrap_or_default().to_bits(), Ordering::Relaxed);
            self.beat.store(beat.to_bits(), Ordering::Relaxed);
            self.code.store(location, Ordering::Relaxed);
            self.fault.store(code, Ordering::Release);
        }
    }
}

// The fading program owns its own DSP state and approval until callback retirement.
struct Fade {
    runtime: Box<Instance>,
    remaining: usize,
}

pub struct CustomDevice {
    id: u64,
    realtime_deadlines: bool,
    predecessor: Option<Approval>,
    runtime: Option<Box<Instance>>,
    fading: Option<Fade>,
    current_scratch: Vec<[f32; 2]>,
    fade_scratch: Vec<[f32; 2]>,
    rate: f64,
    telemetry: Arc<CustomTelemetry>,
    seen_reset: u64,
    tap_cursors: [u64; TAPS],
    last_error: bool,
}

impl CustomDevice {
    pub(crate) fn has_same_grant(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.telemetry, &other.telemetry)
            && matches!((&self.runtime, &other.runtime), (Some(next), Some(old))
                if next.has_same_approval(old))
    }

    pub(crate) fn restore_parameters_from(
        &mut self,
        authored: &Self,
        driven: impl Fn(u32) -> bool,
    ) -> bool {
        let (Some(runtime), Some(next)) = (&mut self.runtime, &authored.runtime) else {
            return false;
        };
        let changed = runtime.restore_parameters_from(next, driven);
        if changed {
            for parameter in runtime.parameters() {
                let slot = usize::from(parameter.slot);
                let value = next.parameter_value(parameter.slot);
                self.telemetry.automated[slot].store(value.to_bits(), Ordering::Relaxed);
            }
        }
        changed
    }

    pub(crate) fn is_approved(&self) -> bool {
        self.runtime.as_deref().is_some_and(Instance::is_approved)
    }

    pub(crate) fn replacing(&self) -> bool {
        self.predecessor.is_some()
    }

    pub(crate) fn can_attach_from(&self, old: &Self) -> bool {
        if let Some(expected) = &self.predecessor
            && (!old
                .runtime
                .as_ref()
                .is_some_and(|instance| instance.uses_approval(expected))
                || self
                    .runtime
                    .as_ref()
                    .is_some_and(|instance| instance.uses_approval(expected)))
        {
            return false;
        }
        self.is_approved()
            && (self.has_same_grant(old)
                || (old.is_approved()
                    && self.id == old.id
                    && self.latency_frames() == old.latency_frames()))
    }

    /// Start after the MIDI effect that `old` ran, or after notes that passed without one.
    pub(crate) fn end_midi_notes_of(&mut self, old: &mut Self) {
        if let (Some(next), Some(old)) = (&mut self.runtime, &mut old.runtime) {
            next.end_midi_notes_of(old);
        }
    }

    pub(crate) fn end_passed_midi_notes(&mut self, passed: &mut PassedNotes) {
        if let Some(next) = &mut self.runtime {
            next.end_passed_midi_notes(passed);
        }
    }

    pub(crate) fn fade_in_after_approval(&mut self) {
        if let Some(runtime) = &mut self.runtime {
            runtime.fade_in_after_approval();
        }
    }

    pub(crate) fn fade_from(&mut self, old: &mut Self) {
        if self.fading.is_none()
            && !old.faulted()
            && self.can_attach_from(old)
            && old.runtime.as_mut().is_some_and(|runtime| {
                (runtime.kind() == Kind::Audio || runtime.active_voices() != 0)
                    && runtime.begin_output_fade()
            })
        {
            self.fading = old.runtime.take().map(|runtime| Fade {
                runtime,
                remaining: self.fade_length(),
            });
        }
    }

    pub(crate) fn continue_channel_expression_from(&mut self, old: &Self) {
        if let (Some(next), Some(old)) = (&mut self.runtime, &old.runtime) {
            next.continue_channel_expression_from(old);
        }
    }

    fn fade_length(&self) -> usize {
        ((self.rate * 0.010) as usize).max(1)
    }

    fn cancel_fade(&mut self) {
        if let Some(fade) = &mut self.fading {
            fade.remaining = 0;
        }
    }

    pub(crate) fn take_retired_fade(
        &mut self,
        playing: bool,
        pending: &mut bool,
    ) -> Option<Box<dyn Send>> {
        let fade = self.fading.as_ref()?;
        if !playing || fade.remaining == 0 || !fade.runtime.is_approved() || !self.is_approved() {
            return self.fading.take().map(|fade| fade.runtime as Box<dyn Send>);
        }
        *pending = true;
        None
    }

    pub(crate) fn parameters(&self) -> &[Parameter] {
        self.runtime.as_deref().map_or(&[], Instance::parameters)
    }

    pub(crate) fn normalized_parameter(&self, slot: u32) -> Option<f32> {
        let id = self
            .parameters()
            .iter()
            .find(|param| u32::from(param.slot) == slot)?
            .id;
        self.runtime
            .as_ref()?
            .saved_state()
            .values()
            .iter()
            .find_map(|&(key, value)| (key == id).then_some(value))
    }

    pub fn faulted(&self) -> bool {
        self.last_error || self.runtime.as_deref().is_some_and(Instance::is_faulted)
    }

    pub fn latency_frames(&self) -> usize {
        self.runtime.as_deref().map_or(0, Instance::latency_frames) as usize
    }

    pub fn tail_frames(&self) -> u64 {
        self.runtime.as_deref().map_or(0, Instance::tail_frames)
    }

    pub fn reset(&mut self) {
        self.last_error = false;
        self.cancel_fade();
        if let Some(runtime) = &mut self.runtime {
            runtime.reset();
        }
        self.telemetry.voices.store(0, Ordering::Relaxed);
    }

    fn before(&mut self) -> (Instant, u64) {
        let requested = self.telemetry.reset.load(Ordering::Relaxed);
        if requested != self.seen_reset {
            self.seen_reset = requested;
            if let Some(runtime) = &mut self.runtime {
                runtime.reset();
            }
        }
        let touched = self.telemetry.touched.load(Ordering::Acquire);
        if touched != 0
            && let Some(runtime) = &mut self.runtime
        {
            self.telemetry.apply_touches(runtime, touched, true);
        }
        (Instant::now(), touched)
    }

    fn finish_block(
        &mut self,
        (started, touched): (Instant, u64),
        result: &Result<(), ndms_custom::Error>,
        frames: usize,
        beat: f64,
    ) {
        let elapsed = started.elapsed();
        if touched != 0
            && let Some(runtime) = &mut self.runtime
        {
            self.telemetry.apply_touches(runtime, touched, false);
        }
        self.after(elapsed, result, frames, beat);
    }

    fn after(
        &mut self,
        elapsed: Duration,
        result: &Result<(), ndms_custom::Error>,
        frames: usize,
        beat: f64,
    ) {
        self.last_error = result.is_err();
        let seconds = elapsed.as_secs_f64();
        let budget = frames as f64 / self.rate;
        let measured = frames > 0 && result.is_ok();
        let ratio = if measured {
            (seconds / budget) as f32
        } else {
            0.0
        };
        let dropout = (self.realtime_deadlines && measured && seconds >= budget)
            .then_some(((seconds - budget) * 1000.0) as f32);
        if dropout.is_some() {
            self.cancel_fade();
            if let Some(runtime) = &mut self.runtime {
                runtime.stop_after_dropout();
            }
            self.telemetry.voices.store(0, Ordering::Relaxed);
        }
        if let Some(runtime) = &self.runtime {
            for (i, cursor) in self.tap_cursors.iter_mut().enumerate() {
                *cursor =
                    runtime.visit_tap(i, *cursor, |value| self.telemetry.taps[i].write(value));
            }
        }
        let old = self.telemetry.load();
        self.telemetry.record(
            result.as_ref().copied(),
            beat,
            old + (ratio - old) * 0.05,
            dropout,
        );
    }

    pub fn process_instrument(
        &mut self,
        frames: &mut [[f32; 2]],
        events: &[MidiEvent],
        context: ProcessContext,
    ) -> Result<(), CustomError> {
        let started = self.before();
        let result = self.render_with_fade(frames, Kind::Instrument, |runtime, output, fading| {
            // A single in-range panic silences all old voices, which receive no new notes.
            let events = if fading {
                events
                    .iter()
                    .find(|event| {
                        (event.frame_offset as usize) < output.len()
                            && event.kind == MidiEventKind::AllNotesOff
                    })
                    .map_or(&[][..], std::slice::from_ref)
            } else {
                events
            };
            runtime.process_instrument(output, events, context)
        });
        let voices = if result.is_ok() {
            self.runtime.as_deref().map_or(0, Instance::active_voices) as u32
        } else {
            0
        };
        self.telemetry.voices.store(voices, Ordering::Relaxed);
        self.finish_block(started, &result, frames.len(), context.beat);
        result.map_err(Into::into)
    }

    pub fn process_midi(
        &mut self,
        frames: usize,
        events: &[MidiEvent],
        context: ProcessContext,
        emit: impl FnMut(MidiEvent),
    ) -> Result<(), CustomError> {
        self.process_midi_limited(
            frames,
            events,
            context,
            (ndms_custom::MAX_MIDI_NOTES_PER_BLOCK, false),
            emit,
        )
    }

    pub(crate) fn process_midi_limited(
        &mut self,
        frames: usize,
        events: &[MidiEvent],
        context: ProcessContext,
        limits: (usize, bool),
        emit: impl FnMut(MidiEvent),
    ) -> Result<(), CustomError> {
        let started = self.before();
        let result = self
            .runtime
            .as_mut()
            .ok_or(ndms_custom::Error::Unapproved)?
            .process_midi_limited(frames, events, context, limits, emit);
        self.finish_block(started, &result, frames, context.beat);
        result.map_err(Into::into)
    }

    pub(crate) fn continue_midi_at(&mut self, start: u64) {
        if let Some(runtime) = &mut self.runtime {
            runtime.continue_midi_at(start);
        }
    }

    fn render_with_fade(
        &mut self,
        frames: &mut [[f32; 2]],
        kind: Kind,
        mut render: impl FnMut(&mut Instance, &mut [[f32; 2]], bool) -> Result<(), ndms_custom::Error>,
    ) -> Result<(), ndms_custom::Error> {
        let length = self.fade_length() as f64;
        let Some(runtime) = &mut self.runtime else {
            if kind == Kind::Instrument {
                frames.fill([0.0; 2]);
            }
            return Err(ndms_custom::Error::Unapproved);
        };
        let Some(fade) = &mut self.fading else {
            return render(runtime, frames, false);
        };
        let count = frames.len().min(fade.remaining);
        if count == 0 || frames.len() > self.current_scratch.len() {
            fade.remaining = 0;
            return render(runtime, frames, false);
        }

        // Keep the dry input or silence unpublished until both renders have completed.
        let current = &mut self.current_scratch[..frames.len()];
        let previous = &mut self.fade_scratch[..count];
        if kind == Kind::Audio {
            current.copy_from_slice(frames);
            previous.copy_from_slice(&frames[..count]);
        } else {
            frames.fill([0.0; 2]);
        }

        let result = render(runtime, current, false);
        let mixed = result.is_ok()
            && runtime.is_approved()
            && render(&mut fade.runtime, previous, true).is_ok()
            && Self::mix_fade(current, previous, kind, fade.remaining, length);
        let publish_fade = mixed && fade.runtime.is_approved();
        if !runtime.is_approved() {
            fade.remaining = 0;
            return Err(ndms_custom::Error::Unapproved);
        }
        if publish_fade {
            frames[..count].copy_from_slice(previous);
            frames[count..].copy_from_slice(&current[count..]);
            fade.remaining -= count;
        } else {
            fade.remaining = 0;
            if result.is_ok() {
                frames.copy_from_slice(current);
            }
        }
        result
    }

    fn mix_fade(
        current: &[[f32; 2]],
        previous: &mut [[f32; 2]],
        kind: Kind,
        remaining: usize,
        length: f64,
    ) -> bool {
        for (index, (current, previous)) in current.iter().zip(previous).enumerate() {
            let old_gain = (remaining - index) as f64 / length;
            let new_gain = if kind == Kind::Audio {
                1.0 - old_gain
            } else {
                1.0
            };
            for (current, previous) in current.iter().zip(previous) {
                *previous =
                    (f64::from(*current) * new_gain + f64::from(*previous) * old_gain) as f32;
                if !previous.is_finite() {
                    return false;
                }
            }
        }
        true
    }
}

impl ndms_racks::CustomEffect for CustomDevice {
    fn same_grant(&self, previous: &dyn ndms_racks::CustomEffect) -> bool {
        (previous as &dyn std::any::Any)
            .downcast_ref::<Self>()
            .is_some_and(|old| self.has_same_grant(old))
    }

    fn faulted(&self) -> bool {
        self.faulted()
    }

    fn normalized_parameter(&self, slot: u32) -> Option<f32> {
        self.normalized_parameter(slot)
    }

    fn restore_parameters_from(
        &mut self,
        authored: &dyn ndms_racks::CustomEffect,
        driven: &dyn Fn(u32) -> bool,
    ) -> bool {
        (authored as &dyn std::any::Any)
            .downcast_ref::<Self>()
            .is_some_and(|next| Self::restore_parameters_from(self, next, driven))
    }
}

impl Processor for CustomDevice {
    fn process(&mut self, frames: &mut [[f32; 2]], context: AudioContext<'_>) {
        let started = self.before();
        let context = ProcessContext {
            start_frame: context.start_frame,
            beat: context.beat,
            bpm: context.bpm,
            playing: true,
        };
        let result = self.render_with_fade(frames, Kind::Audio, |runtime, output, _| {
            runtime.process_audio(output, None, context)
        });
        self.finish_block(started, &result, frames.len(), context.beat);
    }

    fn reset(&mut self) {
        self.reset();
    }

    fn parameter_count(&self) -> u32 {
        self.parameters()
            .iter()
            .map(|p| u32::from(p.slot) + 1)
            .max()
            .unwrap_or(0)
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        self.parameters()
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(key))
            .map(|p| u32::from(p.slot))
    }

    fn supports_parameter(&self, index: u32) -> bool {
        self.parameters().iter().any(|p| u32::from(p.slot) == index)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if let Ok(index) = u8::try_from(index)
            && let Some(runtime) = &mut self.runtime
            && runtime.set_parameter(index, value).is_ok()
        {
            self.telemetry.automated[usize::from(index)]
                .store(value.clamp(0., 1.).to_bits(), Ordering::Relaxed);
        }
    }

    fn latency_frames(&self) -> usize {
        self.latency_frames()
    }

    fn tail_frames(&self) -> u64 {
        self.tail_frames()
    }
}

#[cfg(test)]
#[path = "custom/revocation_tests.rs"]
mod revocation_tests;
