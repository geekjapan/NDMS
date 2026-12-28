// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_custom::{Instance, Kind, Program, ProgramDigest, SavedState};
use ndms_effects::{ProcessContext as AudioContext, Processor};
use ndms_midi::MidiEvent;
use ndms_project::ProjectDocument;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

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
pub struct CustomPrograms(HashMap<u64, Entry>);

#[derive(Clone)]
struct Entry {
    program: Program,
    samples: [Option<CustomSample>; 8],
    verified_samples: bool,
    telemetry: Arc<CustomTelemetry>,
}

impl CustomPrograms {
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
        if instance == 0 || (self.0.len() == MAX_INSTANCES && !self.0.contains_key(&instance)) {
            return Err(CustomError::Invalid("instance identifier or capacity"));
        }
        self.0.insert(
            instance,
            Entry {
                program,
                samples,
                verified_samples,
                telemetry,
            },
        );
        Ok(())
    }

    pub fn remove(&mut self, instance: u64) {
        self.0.remove(&instance);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Retain the exact approval tokens and source assets while giving an offline
    /// graph independent diagnostics and a separate Clear request.
    pub fn for_offline(&self) -> Self {
        Self(
            self.0
                .iter()
                .map(|(&id, entry)| {
                    (
                        id,
                        Entry {
                            program: entry.program.clone(),
                            samples: entry.samples.clone(),
                            verified_samples: entry.verified_samples,
                            telemetry: Arc::new(CustomTelemetry::default()),
                        },
                    )
                })
                .collect(),
        )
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
        let Some(entry) = self.0.get(&id) else {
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
        let wanted = runtime.saved_state();
        for (i, sample) in entry.samples.iter().enumerate() {
            if let Some(sample) = sample {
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
            } else if wanted
                .sample_fingerprints()
                .is_some_and(|slots| slots[i] != [0; 32])
            {
                return Err(CustomError::Invalid("unresolved sample slot"));
            }
        }

        Ok(Some(CustomDevice {
            runtime,
            rate,
            telemetry: entry.telemetry.clone(),
            seen_reset: 0,
            tap_cursors: [0; TAPS],
            last_error: false,
        }))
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
    beat: AtomicU64,
    code: AtomicI32,
    load: AtomicU32,
    voices: AtomicU32,
    reset: AtomicU64,
    taps: [Tap; TAPS],
}

impl Default for CustomTelemetry {
    fn default() -> Self {
        Self {
            fault: AtomicI32::new(4),
            beat: AtomicU64::new(0),
            code: AtomicI32::new(-1),
            load: AtomicU32::new(0),
            voices: AtomicU32::new(0),
            reset: AtomicU64::new(0),
            taps: std::array::from_fn(|_| Tap::default()),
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

    pub fn load(&self) -> f32 {
        f32::from_bits(self.load.load(Ordering::Relaxed))
    }

    pub fn active_voices(&self) -> u32 {
        self.voices.load(Ordering::Relaxed)
    }

    pub fn request_clear(&self) {
        self.reset.fetch_add(1, Ordering::Relaxed);
    }

    fn record(&self, result: Result<(), &ndms_custom::Error>, beat: f64, load: f32) {
        let (code, location) = match result {
            Ok(()) => (0, -1),
            Err(ndms_custom::Error::Unapproved) => (3, -1),
            Err(ndms_custom::Error::Instruction { instruction, .. }) => (5, *instruction as i32),
            Err(ndms_custom::Error::Fault("non-finite DSP output")) => (1, -1),
            Err(_) => (5, -1),
        };
        self.load.store(load.to_bits(), Ordering::Relaxed);
        let old = self.fault.load(Ordering::Relaxed);
        if code != old {
            self.beat.store(beat.to_bits(), Ordering::Relaxed);
            self.code.store(location, Ordering::Relaxed);
            self.fault.store(code, Ordering::Release);
        }
    }
}

pub struct CustomDevice {
    runtime: Instance,
    rate: f64,
    telemetry: Arc<CustomTelemetry>,
    seen_reset: u64,
    tap_cursors: [u64; TAPS],
    last_error: bool,
}

impl CustomDevice {
    pub(crate) fn has_same_grant(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.telemetry, &other.telemetry)
            && self.runtime.has_same_approval(&other.runtime)
    }

    pub(crate) fn fade_in_after_approval(&mut self) {
        self.runtime.fade_in_after_approval();
    }

    pub(crate) fn normalized_parameter(&self, slot: u32) -> Option<f32> {
        let id = self
            .runtime
            .parameters()
            .iter()
            .find(|param| u32::from(param.slot) == slot)?
            .id;
        self.runtime
            .saved_state()
            .values()
            .iter()
            .find_map(|&(key, value)| (key == id).then_some(value))
    }

    pub fn faulted(&self) -> bool {
        self.last_error || self.runtime.is_faulted()
    }

    pub fn latency_frames(&self) -> usize {
        self.runtime.latency_frames() as usize
    }

    pub fn tail_frames(&self) -> u64 {
        self.runtime.tail_frames()
    }

    pub fn reset(&mut self) {
        self.last_error = false;
        self.runtime.reset();
        self.telemetry.voices.store(0, Ordering::Relaxed);
    }

    fn before(&mut self) -> Instant {
        let requested = self.telemetry.reset.load(Ordering::Relaxed);
        if requested != self.seen_reset {
            self.seen_reset = requested;
            self.runtime.reset();
        }
        Instant::now()
    }

    fn after(
        &mut self,
        started: Instant,
        result: &Result<(), ndms_custom::Error>,
        frames: usize,
        beat: f64,
    ) {
        self.last_error = result.is_err();
        let ratio = if frames > 0 && result.is_ok() {
            (started.elapsed().as_secs_f64() * self.rate / frames as f64) as f32
        } else {
            0.0
        };
        for (i, cursor) in self.tap_cursors.iter_mut().enumerate() {
            *cursor = self
                .runtime
                .visit_tap(i, *cursor, |value| self.telemetry.taps[i].write(value));
        }
        let old = self.telemetry.load();
        self.telemetry
            .record(result.as_ref().copied(), beat, old + (ratio - old) * 0.05);
    }

    pub fn process_instrument(
        &mut self,
        frames: &mut [[f32; 2]],
        events: &[MidiEvent],
        context: ProcessContext,
    ) -> Result<(), CustomError> {
        let started = self.before();
        let result = self.runtime.process_instrument(frames, events, context);
        let voices = if result.is_ok() {
            self.runtime.active_voices() as u32
        } else {
            0
        };
        self.telemetry.voices.store(voices, Ordering::Relaxed);
        self.after(started, &result, frames.len(), context.beat);
        result.map_err(Into::into)
    }

    pub fn process_midi(
        &mut self,
        frames: usize,
        events: &[MidiEvent],
        context: ProcessContext,
        emit: impl FnMut(MidiEvent),
    ) -> Result<(), CustomError> {
        let started = self.before();
        let result = self.runtime.process_midi(frames, events, context, emit);
        self.after(started, &result, frames, context.beat);
        result.map_err(Into::into)
    }
}

impl Processor for CustomDevice {
    fn process(&mut self, frames: &mut [[f32; 2]], context: AudioContext<'_>) {
        let started = self.before();
        let result = self.runtime.process_audio(
            frames,
            None,
            ProcessContext {
                start_frame: context.start_frame,
                beat: context.beat,
                bpm: context.bpm,
                playing: true,
            },
        );
        self.after(started, &result, frames.len(), context.beat);
    }

    fn reset(&mut self) {
        self.reset();
    }

    fn parameter_count(&self) -> u32 {
        self.runtime
            .parameters()
            .iter()
            .map(|p| u32::from(p.slot) + 1)
            .max()
            .unwrap_or(0)
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        self.runtime
            .parameters()
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(key))
            .map(|p| u32::from(p.slot))
    }

    fn supports_parameter(&self, index: u32) -> bool {
        self.runtime
            .parameters()
            .iter()
            .any(|p| u32::from(p.slot) == index)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if let Ok(index) = u8::try_from(index) {
            let _ = self.runtime.set_parameter(index, value);
        }
    }

    fn latency_frames(&self) -> usize {
        self.latency_frames()
    }

    fn tail_frames(&self) -> u64 {
        self.tail_frames()
    }
}
