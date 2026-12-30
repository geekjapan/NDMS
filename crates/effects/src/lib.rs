// SPDX-License-Identifier: AGPL-3.0-only
// Device identities adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod action;
pub use action::{ActionQueue, ActionSender, DeviceAction};
mod builtin_actions;
pub use builtin_actions::{
    AutoShiftKey, LevelMeasurement, STRATA_LAYER_GAIN, STRATA_LAYER_GAIN_DB,
    accepts_builtin_action, accepts_live_action, builtin_actions,
};
mod auto_pan;
pub use auto_pan::orbit_lfo_preview;
mod color;
#[path = "dynamics/compressor/observer.rs"]
mod compressor_observer;
mod delay;
pub use delay::{ChamberIrPreview, encode_chamber_ir, encode_cut_chamber_ir};
mod device_text;
mod dynamics;
mod eq;
pub use eq::{EqAnnotations, EqBandResponse};
mod eq3;
pub use eq3::eq3_summary;
mod fast_math;
mod idle;
mod metadata;
mod modulation;
pub use modulation::{auto_filter_lfo_value, auto_filter_sample_hold};
mod observation;
mod recovery;
pub use recovery::recover_state;
mod rhythmic;
mod song_clock;
pub use rhythmic::{AutoShiftScale, auto_shift_followed_key, auto_shift_live_key};
mod spectral;
pub use spectral::{ShifterReadback, lens_trace, shifter_lfo_preview};
mod utility;
pub use utility::UtilityGain;

use serde_json::Value;
use thiserror::Error;

pub use compressor_observer::{COMPRESSOR_SCOPE_CAPACITY, CompressorObserver};
pub use delay::reverb_comb_wrap_selftest;
pub use dynamics::ceiling::{TruePeak as TruePeakMeter, TruePeakCoeffs, true_peak_coeffs};
pub use metadata::{
    MidiKeyMode, ParameterInfo, builtin_accepts_midi_key, builtin_accepts_sidechain,
    builtin_default_sidechain_tap_pre, builtin_midi_key_controls, builtin_midi_key_mode,
    builtin_parameters,
};
pub use observation::{
    CpuReadback, CpuTimer, DeviceTelemetryMode, DeviceTelemetryPolicy, EFFECT_SCOPE_CAPACITY,
    EffectObserver, HeldMeterClock, LayerWaves, LfoReadback, ScopeLayout, StrataStatus,
};

// MinGW can round the product separately, changing feedback and quantization.
trait Fused {
    fn fma(self, multiplier: Self, addend: Self) -> Self;
}

impl Fused for f32 {
    #[inline]
    fn fma(self, multiplier: Self, addend: Self) -> Self {
        #[cfg(all(target_os = "windows", target_env = "gnu"))]
        {
            libm::fmaf(self, multiplier, addend)
        }
        #[cfg(not(all(target_os = "windows", target_env = "gnu")))]
        {
            self.mul_add(multiplier, addend)
        }
    }
}

impl Fused for f64 {
    #[inline]
    fn fma(self, multiplier: Self, addend: Self) -> Self {
        #[cfg(all(target_os = "windows", target_env = "gnu"))]
        {
            libm::fma(self, multiplier, addend)
        }
        #[cfg(not(all(target_os = "windows", target_env = "gnu")))]
        {
            self.mul_add(multiplier, addend)
        }
    }
}

#[test]
fn fused_filters_keep_the_residual_after_cancellation() {
    let e = std::hint::black_box(f32::EPSILON);
    assert_eq!((1.0 + e).fma(1.0 - e, -1.0), -(e * e));
    let e = std::hint::black_box(f64::EPSILON);
    assert_eq!((1.0 + e).fma(1.0 - e, -1.0), -(e * e));
}

pub type Frame = [f32; 2];

fn quiet_audio(frames: &[Frame]) -> bool {
    // Magnitude bits retain the float ordering, with NaNs above the threshold.
    frames.as_flattened().chunks(64).all(|samples| {
        samples
            .iter()
            .fold(0, |max, sample| max.max(sample.to_bits() & 0x7fff_ffff))
            <= 1e-5_f32.to_bits()
    })
}

#[test]
fn quiet_audio_keeps_threshold_and_nonfinite_behavior() {
    let threshold = 1e-5_f32;
    let above = f32::from_bits(threshold.to_bits() + 1);
    let mut frames = [[-0.0, threshold]; 69];
    assert!(quiet_audio(&frames));
    for value in [above, -above, f32::INFINITY, -f32::INFINITY, f32::NAN] {
        frames[68][0] = value;
        assert!(!quiet_audio(&frames));
    }
}

/// Optional external key with the same frame span as the associated input.
#[derive(Clone, Copy, Debug)]
pub struct Sidechain<'a> {
    pub frames: &'a [Frame],
    pub gain_db: f32,
    pub mix: f32,
}

/// Transport position at the beginning of a processing span.
#[derive(Clone, Copy, Debug)]
pub struct ProcessContext<'a> {
    pub start_frame: u64,
    pub beat: f64,
    pub bpm: f64,
    pub playing: bool,
    pub beats_per_bar: f64,
    pub sidechain: Option<Sidechain<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct PrepareSpec<Rate = u32> {
    pub sample_rate: Rate,
    pub max_block: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct DeviceState<'a> {
    pub params: &'a [f32],
    pub bytes: Option<&'a [u8]>,
}

impl DeviceState<'_> {
    pub fn parameters<const N: usize>(
        &self,
        mut defaults: [f32; N],
    ) -> Result<[f32; N], EffectError> {
        let supplied = defaults.get_mut(..self.params.len()).ok_or_else(|| {
            EffectError::Unsupported(format!(
                "parameter layout with {} values",
                self.params.len()
            ))
        })?;
        supplied.copy_from_slice(self.params);
        Ok(defaults)
    }
}

#[derive(Debug, Error)]
pub enum EffectError {
    #[error("invalid effect configuration: {0}")]
    Invalid(String),
    #[error("unsupported effect configuration: {0}")]
    Unsupported(String),
    #[error("effect '{id}': {source}")]
    Device {
        id: &'static str,
        source: Box<EffectError>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MidiNoteKey {
    pub pitch: Option<u8>,
    /// Signed pitch-wheel value with zero at center.
    pub wheel: f32,
    /// The pitch that began a new held-note group on this sample, before glide.
    pub onset: Option<u8>,
}

/// Auto Shift tracks the held chord and the last onset separately for latch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MidiTuningInput {
    pub pitch: Option<u8>,
    pub mask: u16,
    pub held: u8,
    pub velocity: u8,
    pub last_pitch: Option<u8>,
    pub last_velocity: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MidiKey {
    PitchClasses(u16),
    Note(MidiNoteKey),
    Tuning { pitch: Option<u8>, mask: u16 },
    Trigger(bool),
    Scale(Option<AutoShiftScale>),
    TuningInput(MidiTuningInput),
}

/// The longest block gain ramp.
pub const RAMP_FRAMES: usize = 256;

fn take_ramp_frames(ramp: &mut usize, call: usize) -> usize {
    match std::mem::take(ramp) {
        0 => call,
        frames => frames,
    }
}

/// The longest look-ahead is the slow response of Level.
const LOOKAHEAD_SECONDS: f64 = 0.020;

/// Controls that move the look-ahead of a device while it plays.
const LOOKAHEAD: [(&str, &[usize]); 3] = [
    ("compressor", &[7]),
    ("ceiling", &[5, 7]),
    ("auto-gain", &[4, 7]),
];

/// Hand the meter that readers of `next` already follow to the processor that plays on.
pub(crate) fn swap_meter<'a, P: Processor, M>(
    next: &mut P,
    previous: &'a mut dyn Processor,
    meter: impl Fn(&mut P) -> &mut M,
) -> Option<&'a mut P> {
    let previous = (previous as &mut dyn std::any::Any).downcast_mut::<P>()?;
    std::mem::swap(meter(next), meter(previous));
    Some(previous)
}

pub trait Processor: Send + std::any::Any {
    /// Finish deferred changes or shorten the span to the next handoff.
    /// Offline only. May block and allocate.
    fn prepare_offline_span(&mut self, _span: &mut usize) {}

    /// Advance only the display when offline rendering skips a silent strip.
    fn advance_offline_history(&mut self, _frames: usize) {}

    /// Set how many frames from the next `process` Nota would end its device call.
    /// Its block gain ramps and its silence hold depend on that call, so a caller that
    /// divides calls differently reports it here. Without this, each `process` is a call.
    fn set_ramp_frames(&mut self, _frames: usize) {}

    /// Pass a silent span that the engine does not process because every insert is idle.
    /// [`Self::set_ramp_frames`] applies to it as to a processed span.
    fn skip_silence(&mut self, _frames: usize) {}

    /// Process prepared audio without allocating, dropping heap storage, locking or doing I/O.
    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>);
    fn reset(&mut self);
    /// A looper keeps its own clock, so transport jumps leave its takes and playback running.
    fn free_running(&self) -> bool {
        false
    }
    /// Start a call of the engine, once its lanes are set. Nota decides here whether the call
    /// hands notes to a device.
    fn begin_call(&mut self) {}

    /// Whether the processor makes sound while its input is silent.
    fn sounds_without_input(&self) -> bool {
        false
    }
    fn parameter_count(&self) -> u32;
    fn set_parameter(&mut self, index: u32, value: f32);

    /// Set the held pitch classes for the next processing span on the audio thread.
    /// None means no route; Some(0) means a routed but empty key.
    fn set_midi_key_mask(&mut self, _mask: Option<u16>) {}

    /// Tell which track keys the device. Only its texts mention it.
    fn set_key_source(&mut self, _track: Option<i64>) {}

    fn set_midi_key(&mut self, key: MidiKey) {
        if let MidiKey::PitchClasses(mask) = key {
            self.set_midi_key_mask(Some(mask));
        }
    }

    /// The key input was removed. Go on as without one.
    fn disconnect_midi_key(&mut self) {}

    /// The numerator of the signature at the next processing span. Nota's Strata and Auto
    /// Shift count a bar as that many quarter beats, whatever the denominator, and every
    /// other device by [`ProcessContext::beats_per_bar`]. Without it they use that too.
    fn set_bar_numerator(&mut self, _numerator: u32) {}

    /// Read-only CV value from the last completed processing span.
    fn cv_output(&self, _index: u32) -> Option<f32> {
        None
    }

    fn supports_parameter(&self, index: u32) -> bool {
        index < self.parameter_count()
    }

    fn parameter_index(&self, _key: &str) -> Option<u32> {
        None
    }

    fn device_action(&mut self, _id: u32, _index: i32, _value: f32) -> bool {
        false
    }

    /// Play a recorded layer at another gain. None returns to the layer's own.
    fn hold_layer_gain(&mut self, _layer: usize, _gain_db: Option<f32>) {}

    fn enable_compressor_observation(&mut self) -> Option<CompressorObserver> {
        None
    }

    fn compressor_observer(&self) -> Option<&CompressorObserver> {
        None
    }

    fn scope_layout(&self) -> Option<ScopeLayout> {
        None
    }

    fn enable_scope_sampling(&mut self) {}

    /// Exchange independently prepared observation state without touching DSP history.
    fn swap_prepared_observation(&mut self, _previous: &mut dyn Processor) -> bool {
        false
    }

    /// Carry live audio into a newly prepared edit of this insert.
    fn continue_morph_from(&mut self, _previous: &mut dyn Processor) -> bool {
        false
    }

    /// Move a running loop into a newly prepared device that opened the same saved loop.
    fn continue_loop_from(&mut self, _previous: &mut dyn Processor) -> bool {
        false
    }

    /// Whether an idle stopped instrument should keep running this insert.
    fn needs_stopped_idle_render(&self) -> bool {
        self.has_pending_update()
    }

    /// A finite update that must complete even on a silent audio or master strip.
    fn has_pending_update(&self) -> bool {
        false
    }

    /// Block until a background worker has something to hand over for a pending update.
    fn wait_for_update(&self) {}

    fn scope_cpu_index(&self) -> Option<usize> {
        None
    }

    fn read_layer_wave(&self, _layer: i32, _output: &mut [f32]) -> usize {
        0
    }

    fn device_text(&self, _id: i32) -> Option<String> {
        None
    }

    fn device_text_observed(&self, id: i32, _observer: Option<&EffectObserver>) -> Option<String> {
        self.device_text(id)
    }

    fn observed_layers(&self) -> Option<LayerWaves> {
        None
    }

    fn level_measurement(&self) -> Option<LevelMeasurement> {
        None
    }

    fn utility_gain_match(&self) -> Option<UtilityGain> {
        None
    }

    fn commit_auto_shift_learn(&mut self) -> Option<AutoShiftKey> {
        None
    }

    fn observed_gain(&self) -> f32 {
        0.0
    }

    fn observed_scope(&self, _output: &mut [f32]) {}

    fn observed_lfo(&self) -> Option<LfoReadback> {
        None
    }

    /// Capture device binary state off the audio thread.
    fn save_state(&self) -> Option<Vec<u8>> {
        None
    }

    fn latency_frames(&self) -> usize {
        0
    }

    /// Whether the processor can skip a silent render span without losing its tail.
    fn is_idle(&self) -> bool {
        false
    }

    /// Maximum ringing after input ends, excluding the reported intrinsic latency.
    fn tail_frames(&self) -> u64 {
        0
    }
}

const DEVICE_IDS: [&str; 31] = [
    "eq",
    "compressor",
    "reverb",
    "delay",
    "utility",
    "effect-rack",
    "amp",
    "auto-filter",
    "vintage",
    "auto-pan",
    "auto-shift",
    "beat-repeat",
    "crush",
    "dynamic-eq",
    "ceiling",
    "strata",
    "eq3",
    "forge",
    "auto-gain",
    "shutter",
    "chamber",
    "prism",
    "lens",
    "flanger",
    "phaser",
    "chorus",
    "vocoder",
    "color",
    "custom",
    "fusion",
    "shifter",
];

pub fn builtin_id(kind: u32) -> Option<&'static str> {
    DEVICE_IDS.get(kind as usize).copied()
}

/// A read-only parameter produced by the DSP, identified even on a bypassed insert.
#[derive(Clone, Copy)]
pub enum CvOutput {
    ShutterPattern,
}

impl CvOutput {
    pub fn from_parameter(kind: u32, parameter: usize) -> Option<Self> {
        match (builtin_id(kind)?, parameter) {
            ("shutter", rhythmic::PATTERN_OUT) => Some(Self::ShutterPattern),
            _ => None,
        }
    }

    pub fn depends_on(self, parameter: usize) -> bool {
        match self {
            Self::ShutterPattern => matches!(parameter, 6 | 16..=24 | 28..=59),
        }
    }
}

pub fn builtin_is_supported(kind: u32) -> bool {
    builtin_id(kind).and_then(factory).is_some()
}

/// Whether a built-in effect takes anything from its saved state. Nota drops the state of every
/// other effect without a check (Device.h:92-93 at ea4778c2). A project may still hold one.
pub fn builtin_reads_state(kind: u32) -> bool {
    builtin_id(kind).is_some_and(reads_state)
}

fn reads_state(id: &str) -> bool {
    matches!(
        id,
        "eq" | "dynamic-eq" | "strata" | "chamber" | "effect-rack" | "custom"
    )
}

/// Whether lanes, macros, CV links and controllers can move this raw control of a saved insert.
pub fn builtin_parameter_mappable(device: &Value, parameter: usize) -> bool {
    authored_builtin_parameters(device)
        .is_some_and(|(kind, _)| builtin_parameter_mappable_with(kind, parameter))
}

fn authored_builtin_parameters(device: &Value) -> Option<(u32, &[Value])> {
    if !device["pluginId"].is_null()
        || device
            .get("bypassed")
            .is_some_and(|flag| !flag.is_boolean())
    {
        return None;
    }
    let kind = u32::try_from(device["builtinKind"].as_u64()?).ok()?;
    let params = match device.get("params") {
        None => &[][..],
        Some(value) => value.as_array()?.as_slice(),
    };
    (params.len() <= builtin_parameters(kind)?.len()
        && params.iter().all(|value| finite_parameter(value).is_some()))
    .then_some((kind, params))
}

/// Whether lanes, macros, CV links and controllers can move this raw control. The effect's
/// other settings do not matter.
pub fn builtin_parameter_mappable_with(kind: u32, parameter: usize) -> bool {
    let (Some(id), Some(info)) = (
        builtin_id(kind).filter(|id| factory(id).is_some()),
        builtin_parameters(kind).and_then(|parameters| parameters.get(parameter)),
    ) else {
        return false;
    };
    info.flags & ParameterInfo::CONFIG == 0 && !metadata::configures_latency(id, parameter)
}

fn finite_parameter(value: &Value) -> Option<f32> {
    value
        .as_f64()
        .map(|value| value as f32)
        .filter(|value| value.is_finite())
}

type DspPrepareSpec = PrepareSpec<f64>;
type Factory =
    fn(&str, &DeviceState<'_>, DspPrepareSpec) -> Result<Box<dyn Processor>, EffectError>;

fn factory(id: &str) -> Option<Factory> {
    Some(match id {
        "amp" | "color" | "crush" | "forge" | "vintage" => color::prepare,
        "chamber" | "delay" | "reverb" => delay::prepare,
        "auto-pan" => auto_pan::prepare,
        "auto-filter" | "phaser" | "chorus" | "flanger" => modulation::prepare,
        "auto-gain" | "ceiling" | "compressor" | "dynamic-eq" => dynamics::prepare,
        "auto-shift" | "beat-repeat" | "shutter" => rhythmic::prepare,
        "eq" => eq::prepare,
        "eq3" => eq3::prepare,
        "fusion" | "lens" | "prism" | "shifter" | "strata" | "vocoder" => spectral::prepare,
        "utility" => utility::prepare,
        _ => return None,
    })
}

/// How the device of a new graph takes over from the same device in the graph before.
/// Build it on the control thread.
#[derive(Clone, Debug)]
pub enum EffectEdit {
    /// The running device plays on with these controls set, as in Nota's
    /// devices/EngineDeviceParams.cpp 116, `deviceSetParam`.
    Controls(Box<[(u32, f32)]>),
    /// The new device carries on the audio of the running one.
    Morph,
}

impl Default for EffectEdit {
    fn default() -> Self {
        Self::Controls(Box::default())
    }
}

/// The value of a control that an old song did not save.
pub fn missing_parameter(kind: u32, index: usize, default: f32) -> f32 {
    if (kind, index) == (16, 10) {
        0.0
    } else {
        default
    }
}

impl EffectEdit {
    /// Compare the saved controls of one built-in device. Returns None when the new device has
    /// to start again, because a control that sets it up or its binary state changed.
    pub fn between(
        kind: u32,
        old: impl Fn(usize) -> Option<f32>,
        next: impl Fn(usize) -> Option<f32>,
        same_state: bool,
    ) -> Option<Self> {
        let parameters = builtin_parameters(kind)?;
        let value = |row: &dyn Fn(usize) -> Option<f32>, index: usize| {
            row(index).unwrap_or_else(|| missing_parameter(kind, index, parameters[index].default))
        };
        let changed: Vec<_> = (0..parameters.len())
            .filter(|&index| value(&old, index) != value(&next, index))
            .collect();
        if changed.is_empty() && same_state {
            return Some(Self::default());
        }
        if matches!(builtin_id(kind), Some("chamber" | "fusion")) {
            return Some(Self::Morph);
        }
        let live = |index| builtin_parameter_mappable_with(kind, index);
        (same_state && changed.iter().all(|&index| live(index))).then(|| {
            Self::Controls(
                (changed.into_iter())
                    .map(|index| (index as u32, value(&next, index)))
                    .collect(),
            )
        })
    }

    pub fn controls(&self) -> &[(u32, f32)] {
        match self {
            Self::Controls(controls) => controls,
            Self::Morph => &[],
        }
    }

    /// Whether the device sounds different from before, so that an idle tail has to wake.
    pub fn is_unchanged(&self) -> bool {
        matches!(self, Self::Controls(controls) if controls.is_empty())
    }
}

struct ParameterState {
    value: f32,
    touched: bool,
}

pub struct Effect {
    parameters: Box<[ParameterState]>,
    id: Option<&'static str>,
    processor: Option<Box<dyn Processor>>,
    sample_rate: f64,
    observation: Option<observation::Observation>,
    /// Frames that the meters still need to fall to rest.
    meters_fall: usize,
    actions: Option<ActionQueue>,
    /// Latency that the graph compensates while a control moves the look-ahead of the device.
    lookahead: Option<usize>,
    damaged_kind: Option<u32>,
}

impl std::fmt::Debug for Effect {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Effect")
            .field("id", &self.id)
            .field("bypassed", &self.processor.is_none())
            .finish()
    }
}

impl Effect {
    pub fn prepare(
        device: &Value,
        sample_rate: impl Into<f64>,
        max_block: usize,
    ) -> Result<Self, EffectError> {
        Self::prepare_with_state(device, None, sample_rate, max_block)
    }

    /// Prepares an effect from the state that a song holds. A damaged recording loses only the
    /// part that cannot be read.
    pub fn prepare_saved(
        device: &Value,
        bytes: Option<&[u8]>,
        sample_rate: impl Into<f64>,
        max_block: usize,
    ) -> Result<Self, EffectError> {
        let kind = device["builtinKind"].as_u64();
        let kind = kind.and_then(|kind| u32::try_from(kind).ok());
        let recovered = kind
            .zip(bytes)
            .and_then(|(kind, bytes)| recover_state(kind, bytes));
        let state = recovered.as_deref().or(bytes);
        let mut effect = Self::prepare_with_state(device, state, sample_rate, max_block)?;
        effect.damaged_kind = kind.filter(|_| recovered.is_some());
        Ok(effect)
    }

    /// The kind of an effect whose saved state was damaged, so that only its readable part is used.
    pub fn damaged_kind(&self) -> Option<u32> {
        self.damaged_kind
    }

    pub fn prepare_with_state(
        device: &Value,
        bytes: Option<&[u8]>,
        sample_rate: impl Into<f64>,
        max_block: usize,
    ) -> Result<Self, EffectError> {
        let sample_rate = sample_rate.into();
        if !(f64::from(f32::MIN_POSITIVE)..=f64::from(u32::MAX)).contains(&sample_rate)
            || max_block == 0
        {
            return Err(EffectError::Invalid(
                "sample rate is outside the supported DSP range or maximum block is zero".into(),
            ));
        }
        if !device.is_object() {
            return Err(EffectError::Invalid("device must be an object".into()));
        }
        let kind = device
            .get("builtinKind")
            .map_or(Some(0), Value::as_i64)
            .ok_or_else(|| EffectError::Invalid("builtinKind must be an integer".into()))?;
        let id = u32::try_from(kind).ok().and_then(builtin_id);
        let bypassed = device
            .get("bypassed")
            .map_or(Some(false), Value::as_bool)
            .ok_or_else(|| EffectError::Invalid("bypassed must be a boolean".into()))?;
        if bypassed {
            return Ok(Self {
                id,
                processor: None,
                parameters: Box::default(),
                sample_rate,
                observation: None,
                meters_fall: 0,
                actions: None,
                lookahead: None,
                damaged_kind: None,
            });
        }
        let id = id.ok_or_else(|| EffectError::Unsupported(format!("builtinKind {kind}")))?;
        let mut processor = Self::prepare_active(
            id,
            device,
            bytes,
            PrepareSpec {
                sample_rate,
                max_block,
            },
        )
        .map_err(|source| EffectError::Device {
            id,
            source: Box::new(source),
        })?;
        if kind == 10 && device["sidechainSource"].as_u64().is_some() {
            // Control-thread snapshots also need the routing status before first render.
            processor.set_midi_key(MidiKey::TuningInput(MidiTuningInput::default()));
        }
        let parameters = builtin_parameters(kind as u32)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(|(index, info)| ParameterState {
                value: device["params"][index].as_f64().map_or_else(
                    || {
                        if kind == 16 && index == 10 {
                            0.0
                        } else {
                            info.default
                        }
                    },
                    |value| value as f32,
                ),
                touched: false,
            })
            .collect();
        let lookahead = LOOKAHEAD
            .iter()
            .any(|&(moving, _)| moving == id)
            .then(|| processor.latency_frames());
        Ok(Self {
            parameters,
            id: Some(id),
            processor: Some(processor),
            sample_rate,
            observation: None,
            meters_fall: 0,
            actions: None,
            lookahead,
            damaged_kind: None,
        })
    }

    fn prepare_active(
        id: &str,
        device: &Value,
        bytes: Option<&[u8]>,
        spec: DspPrepareSpec,
    ) -> Result<Box<dyn Processor>, EffectError> {
        if spec.sample_rate > 384_000.0
            && matches!(
                id,
                "auto-gain"
                    | "beat-repeat"
                    | "ceiling"
                    | "chamber"
                    | "color"
                    | "compressor"
                    | "delay"
                    | "prism"
                    | "reverb"
                    | "shutter"
                    | "utility"
            )
        {
            return Err(EffectError::Unsupported(
                "sample rate above 384 kHz exceeds prepared buffer limits".into(),
            ));
        }
        let bytes = bytes.filter(|_| reads_state(id));
        if reads_state(id)
            && let Some(reference) = device.get("state").filter(|state| !state.is_null())
        {
            if reference.as_str().is_none_or(str::is_empty) {
                return Err(EffectError::Invalid(
                    "state must be a nonempty file reference".into(),
                ));
            }
            if bytes.is_none() {
                return Err(EffectError::Unsupported(
                    "unresolved binary device state".into(),
                ));
            }
        }
        let params = match device.get("params") {
            None => Vec::new(),
            Some(params) => params
                .as_array()
                .ok_or_else(|| EffectError::Invalid("params must be an array".into()))?
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    finite_parameter(value).ok_or_else(|| {
                        EffectError::Invalid(format!("parameter {index} must be finite"))
                    })
                })
                .collect::<Result<Vec<_>, _>>()?,
        };
        let state = DeviceState {
            params: &params,
            bytes,
        };
        let factory = factory(id).ok_or_else(|| EffectError::Unsupported("processor".into()))?;
        factory(id, &state, spec)
    }

    pub fn id(&self) -> Option<&'static str> {
        self.id
    }

    /// Latency for the graph to compensate. A lane, macro or cable can move the look-ahead of a
    /// device while it plays. The compensation stays, as Nota recomputes it only for an edit
    /// (EngineDeviceParams.cpp 116-131).
    pub fn latency_frames(&self) -> usize {
        self.lookahead
            .unwrap_or_else(|| self.playing_latency_frames())
    }

    /// Latency at the look-ahead that the device plays with now.
    pub fn playing_latency_frames(&self) -> usize {
        self.processor
            .as_deref()
            .map_or(0, Processor::latency_frames)
    }

    /// Whether the control moves a look-ahead. The device follows it without a restart.
    pub fn moves_look_ahead(&self, index: u32) -> bool {
        LOOKAHEAD
            .iter()
            .any(|&(id, moving)| self.id == Some(id) && moving.contains(&(index as usize)))
    }

    /// Adopt the latency that the graph of `next` compensates after an edit of a look-ahead.
    pub fn adopt_latency_of(&mut self, next: &Self) {
        self.lookahead = next.lookahead;
    }

    /// What [`Self::playing_latency_frames`] reports once the control holds `value`.
    pub fn latency_frames_with(&mut self, index: u32, value: f32) -> usize {
        let moves = self.moves_look_ahead(index);
        let held = self
            .parameters
            .get(index as usize)
            .filter(|state| moves && !state.touched)
            .map(|state| state.value);
        let Some(held) = held else {
            return self.playing_latency_frames();
        };
        self.set_parameter(index, value);
        let latency = self.playing_latency_frames();
        self.set_parameter(index, held);
        latency
    }

    /// The most that [`Self::playing_latency_frames`] can report.
    pub fn latency_limit(&self) -> usize {
        self.lookahead.map_or_else(
            || self.latency_frames(),
            |prepared| prepared.max((LOOKAHEAD_SECONDS * self.sample_rate) as usize + 2),
        )
    }

    pub fn is_idle(&self) -> bool {
        !self.has_pending_action() && self.processor.as_deref().is_none_or(Processor::is_idle)
    }

    pub fn tail_frames(&self) -> u64 {
        self.processor.as_deref().map_or(0, Processor::tail_frames)
    }

    pub fn needs_stopped_idle_render(&self) -> bool {
        self.meters_fall > 0
            || self.has_pending_action()
            || self
                .processor
                .as_deref()
                .is_some_and(Processor::needs_stopped_idle_render)
    }

    pub fn has_pending_update(&self) -> bool {
        self.meters_fall > 0
            || self.has_pending_action()
            || self
                .processor
                .as_deref()
                .is_some_and(Processor::has_pending_update)
    }

    /// Nota runs the devices of a stopped song on, so these meters fall to rest there
    /// (RenderGraphExecutor.cpp:151). The slowest is the short-term loudness of Ceiling, and
    /// the peaks of Dynamic EQ need four seconds to reach -120 dB.
    fn follow_meters(&mut self, frames: &[Frame], context: &ProcessContext<'_>) {
        if self.observation.is_none()
            || !matches!(
                self.id,
                Some("auto-filter" | "ceiling" | "dynamic-eq" | "shutter")
            )
        {
            return;
        }
        let key = context.sidechain.map_or(&[][..], |key| key.frames);
        self.meters_fall = if quiet_audio(frames) && quiet_audio(key) {
            self.meters_fall.saturating_sub(frames.len())
        } else {
            (self.sample_rate * 5.0) as usize
        };
    }

    /// Whether an editor action waits for the next render.
    pub fn has_pending_action(&self) -> bool {
        self.actions.as_ref().is_some_and(ActionQueue::is_pending)
    }

    pub fn sounds_without_input(&self) -> bool {
        self.processor
            .as_deref()
            .is_some_and(Processor::sounds_without_input)
    }

    /// Let a test wait for a background worker instead of a clock. May block.
    #[doc(hidden)]
    pub fn wait_for_update(&self) {
        if let Some(processor) = &self.processor {
            processor.wait_for_update();
        }
    }

    pub fn cv_output(&self, index: u32) -> Option<f32> {
        self.processor.as_deref()?.cv_output(index)
    }

    pub fn supports_parameter(&self, index: u32) -> bool {
        self.processor
            .as_deref()
            .is_some_and(|processor| processor.supports_parameter(index))
    }

    /// Whether lanes, macros, CV links and controllers move this control while audio runs.
    pub fn automates_parameter(&self, index: u32) -> bool {
        self.supports_parameter(index)
            && self
                .id
                .is_some_and(|id| !metadata::configures_latency(id, index as usize))
    }

    pub fn parameter_name(&self, index: u32) -> Option<&'static str> {
        let kind = DEVICE_IDS.iter().position(|id| self.id == Some(id))?;
        let info = builtin_parameters(kind as u32)?.get(index as usize)?;
        Some(info.name)
    }

    pub fn parameter_index(&self, key: &str) -> Option<u32> {
        self.processor.as_deref()?.parameter_index(key)
    }

    pub fn set_parameter(&mut self, index: u32, value: f32) {
        if value.is_finite()
            && let Some(processor) = self.processor.as_deref_mut()
            && processor.supports_parameter(index)
        {
            if let Some(state) = self.parameters.get_mut(index as usize) {
                state.value = value;
                if state.touched {
                    return;
                }
            }
            processor.set_parameter(index, value);
        }
    }

    /// Enumerate controls that can change without rebuilding the playing graph.
    pub fn preview_controls(
        &self,
    ) -> impl Iterator<Item = (u32, std::ops::RangeInclusive<f32>)> + '_ {
        self.id
            .and_then(|id| DEVICE_IDS.iter().position(|&name| name == id))
            .and_then(|kind| builtin_parameters(kind as u32))
            .unwrap_or_default()
            .iter()
            .enumerate()
            .filter(|(i, info)| {
                info.flags
                    & (ParameterInfo::CONFIG
                        | ParameterInfo::EDITOR_VIEW
                        | ParameterInfo::DISPLAY_STATE)
                    == 0
                    && info.minimum < info.maximum
                    && self.supports_parameter(*i as u32)
            })
            .map(|(i, info)| (i as u32, info.minimum..=info.maximum))
            .chain(
                (0..builtin_actions::STRATA_LAYERS)
                    .filter(|_| self.id == Some("strata"))
                    .map(|layer| (STRATA_LAYER_GAIN + layer, STRATA_LAYER_GAIN_DB)),
            )
    }

    /// Override a prepared control until release, then resume the latest underlying value.
    pub fn preview_parameter(&mut self, index: u32, value: Option<f32>) {
        if let Some(layer) = index.checked_sub(STRATA_LAYER_GAIN) {
            if let Some(processor) = self.processor.as_deref_mut()
                && value.is_none_or(f32::is_finite)
            {
                processor.hold_layer_gain(layer as usize, value);
            }
        } else if let Some(state) = self.parameters.get_mut(index as usize)
            && let Some(processor) = self.processor.as_deref_mut()
            && processor.supports_parameter(index)
            && value.is_none_or(f32::is_finite)
        {
            state.touched = value.is_some();
            processor.set_parameter(index, value.unwrap_or(state.value));
        }
    }

    /// Set a 12-bit MIDI pitch-class mask before rendering the corresponding span.
    /// None restores the device's unrouted behavior.
    pub fn set_midi_key_mask(&mut self, mask: Option<u16>) {
        if let Some(processor) = self.processor.as_deref_mut() {
            processor.set_midi_key_mask(mask);
        }
    }

    /// Set the routed MIDI input for the next processing span.
    pub fn set_midi_key(&mut self, key: MidiKey) {
        if let Some(processor) = self.processor.as_deref_mut() {
            processor.set_midi_key(key);
        }
    }

    /// Nota gives a device without a key source an empty key in every block
    /// (render/RenderSessionAndMonitor.cpp 481-485).
    pub fn disconnect_midi_key(&mut self) {
        if let Some(processor) = self.processor.as_deref_mut() {
            processor.disconnect_midi_key();
        }
    }

    /// Set the signature's numerator for the next processing span.
    pub fn set_bar_numerator(&mut self, numerator: u32) {
        if let Some(processor) = self.processor.as_deref_mut() {
            processor.set_bar_numerator(numerator);
        }
    }

    /// Start a call of the engine, once its lanes are set.
    pub fn begin_call(&mut self) {
        if let Some(processor) = self.processor.as_deref_mut() {
            processor.begin_call();
        }
    }

    pub fn set_ramp_frames(&mut self, frames: usize) {
        if let Some(processor) = self.processor.as_deref_mut() {
            processor.set_ramp_frames(frames);
        }
    }

    pub fn skip_silence(&mut self, frames: usize) {
        self.meters_fall = self.meters_fall.saturating_sub(frames);
        if let Some(processor) = self.processor.as_deref_mut() {
            processor.skip_silence(frames);
        }
    }

    /// Call after applying automation and only on an offline renderer.
    pub fn prepare_offline_span(&mut self, span: &mut usize) {
        if let Some(processor) = self.processor.as_deref_mut() {
            processor.prepare_offline_span(span);
        }
    }

    pub fn advance_offline_history(&mut self, frames: usize) {
        if self.observation.is_some()
            && let Some(processor) = self.processor.as_deref_mut()
        {
            processor.advance_offline_history(frames);
        }
    }

    pub fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        self.follow_meters(frames, &context);
        if let Some(processor) = self.processor.as_deref_mut() {
            if let Some(actions) = &mut self.actions {
                actions.drain(|action| {
                    processor.device_action(action.id, action.index, action.value);
                });
            }
            if let Some(observation) = &mut self.observation {
                observation.begin(frames.len());
            }
            processor.process(frames, context);
            if let Some(observation) = &mut self.observation {
                observation.update(processor);
            }
        }
    }

    pub fn level_measurement(&self) -> Option<LevelMeasurement> {
        self.processor.as_deref()?.level_measurement()
    }

    pub fn utility_gain_match(&self) -> Option<UtilityGain> {
        self.processor.as_deref()?.utility_gain_match()
    }

    pub fn commit_auto_shift_learn(&mut self) -> Option<AutoShiftKey> {
        let processor = self.processor.as_deref_mut()?;
        let learned = processor.commit_auto_shift_learn();
        if let Some(observation) = &mut self.observation {
            observation.update(processor);
        }
        learned
    }

    pub fn device_action(&mut self, id: u32, index: i32, value: f32) -> bool {
        value.is_finite()
            && self
                .processor
                .as_deref_mut()
                .is_some_and(|processor| processor.device_action(id, index, value))
    }

    /// Enables the existing realtime-safe device actions before graph publication.
    pub fn enable_actions(&mut self) -> Option<ActionSender> {
        self.queue_actions(action::effect_filter)
    }

    /// Like `enable_actions`, with every card action. Track inserts take their remaining
    /// actions as graph commands instead.
    pub fn enable_nested_actions(&mut self) -> Option<ActionSender> {
        self.queue_actions(action::nested_filter)
    }

    fn queue_actions(
        &mut self,
        filter: fn(&str) -> Option<action::ActionFilter>,
    ) -> Option<ActionSender> {
        self.processor.as_ref()?;
        let filter = filter(self.id?)?;
        let queue = self.actions.get_or_insert_with(|| ActionQueue::new(filter));
        Some(queue.sender().clone())
    }

    pub fn action_sender(&self) -> Option<&ActionSender> {
        self.actions.as_ref().map(ActionQueue::sender)
    }

    /// Continue a Chamber or Fusion edit at the same position in an unchanged strip.
    pub fn continue_morph_from(&mut self, previous: &mut Self) -> bool {
        if self.id != previous.id || self.sample_rate != previous.sample_rate {
            return false;
        }
        match (&mut self.processor, &mut previous.processor) {
            (Some(next), Some(old)) => next.continue_morph_from(old.as_mut()),
            _ => false,
        }
    }

    /// Keep a loop playing across an edit that left its saved layers alone.
    /// Observers of this effect read the running loop from now on.
    pub fn continue_loop_from(&mut self, previous: &mut Self) -> bool {
        if self.id != previous.id {
            return false;
        }
        let (Some(next), Some(old)) = (&mut self.processor, &mut previous.processor) else {
            return false;
        };
        if !next.continue_loop_from(old.as_mut()) {
            return false;
        }
        if let Some(actions) = &mut previous.actions {
            actions.drain(|action| {
                next.device_action(action.id, action.index, action.value);
            });
        }
        true
    }

    /// Preserve DSP state for an unchanged effect when its observations can stay attached.
    /// Returns whether the DSP moved.
    pub fn continue_observed_runtime_from(&mut self, previous: &mut Self) -> bool {
        if self.id != previous.id
            || self.latency_frames() != previous.latency_frames()
            || self.observation.is_some() && previous.observation.is_none()
        {
            return false;
        }
        if let (Some(processor), Some(actions)) = (&mut previous.processor, &mut previous.actions) {
            actions.drain(|action| {
                processor.device_action(action.id, action.index, action.value);
            });
        }
        if self
            .observation
            .iter()
            .chain(&previous.observation)
            .any(observation::Observation::tracks_processor)
        {
            let (Some(next), Some(old)) = (&mut self.observation, &mut previous.observation) else {
                return false;
            };
            if !old.readback().is_strata() {
                next.take_over(old);
            } else {
                let (Some(next), Some(old)) = (&mut self.processor, &mut previous.processor) else {
                    return false;
                };
                if !next.swap_prepared_observation(old.as_mut()) {
                    return false;
                }
            }
        }
        std::mem::swap(&mut self.processor, &mut previous.processor);
        std::mem::swap(&mut self.meters_fall, &mut previous.meters_fall);
        true
    }

    /// Take over the state of the same device after an edit. Call it on the audio thread.
    /// Returns false when this device starts again.
    pub fn continue_edit_from(&mut self, previous: &mut Self, edit: &EffectEdit) -> bool {
        self.continue_edit_with_change(previous, edit, |_| false)
            .is_some()
    }

    /// Like [`Self::continue_edit_from`], skipping base restoration for parameters that `driven`
    /// will write before processing, and returning `Some(changed)` when the device continued.
    pub fn continue_edit_with_change(
        &mut self,
        previous: &mut Self,
        edit: &EffectEdit,
        driven: impl Fn(u32) -> bool,
    ) -> Option<bool> {
        match edit {
            EffectEdit::Morph => self.continue_morph_from(previous).then_some(true),
            EffectEdit::Controls(controls) => {
                if self.id != previous.id
                    || self.sample_rate != previous.sample_rate
                    || self.processor.is_none()
                    || previous.processor.is_none()
                {
                    return None;
                }
                let mut changed = false;
                for &(index, value) in controls {
                    if (index as usize) >= self.parameters.len() && !driven(index) {
                        previous.set_parameter(index, value);
                        changed = true;
                    }
                }
                for (index, (next, old)) in self
                    .parameters
                    .iter_mut()
                    .zip(&previous.parameters)
                    .enumerate()
                {
                    if next.value == old.value {
                        continue;
                    }
                    let index = index as u32;
                    if driven(index) {
                        next.value = old.value;
                    } else if let Some(processor) = previous.processor.as_deref_mut()
                        && processor.supports_parameter(index)
                    {
                        processor.set_parameter(index, next.value);
                        changed = true;
                    }
                }
                self.continue_with_prepared_observation_from(previous);
                Some(changed)
            }
        }
    }

    /// Continue DSP while keeping the replacement's pre-published observation when possible.
    pub fn continue_with_prepared_observation_from(&mut self, previous: &mut Self) {
        if self.id != previous.id || self.sample_rate != previous.sample_rate {
            return;
        }
        let (Some(next), Some(old)) = (&mut self.processor, &mut previous.processor) else {
            return;
        };
        if let Some(observation) = &self.observation
            && (previous.observation.is_some() || observation.tracks_processor())
            && !next.swap_prepared_observation(old.as_mut())
        {
            observation.disconnect();
            std::mem::swap(&mut self.observation, &mut previous.observation);
        }
        if let Some(actions) = &mut previous.actions {
            actions.drain(|action| {
                old.device_action(action.id, action.index, action.value);
            });
        }
        std::mem::swap(next, old);
        std::mem::swap(&mut self.meters_fall, &mut previous.meters_fall);
    }

    /// Attach an observer on the control thread before this effect runs.
    pub fn enable_observation(&mut self) -> Option<EffectObserver> {
        if self.observation.is_none() {
            self.observation =
                observation::Observation::attach(self.processor.as_deref_mut()?, self.sample_rate);
        }
        self.observer().cloned()
    }

    pub fn observer(&self) -> Option<&EffectObserver> {
        self.observation
            .as_ref()
            .map(observation::Observation::readback)
    }

    /// Enable compressor meter collection on the control thread.
    pub fn enable_compressor_observation(&mut self) -> Option<CompressorObserver> {
        self.processor
            .as_deref_mut()?
            .enable_compressor_observation()
    }

    pub fn compressor_observer(&self) -> Option<&CompressorObserver> {
        self.processor.as_deref()?.compressor_observer()
    }

    /// Read device-controlled waveform data off the audio thread.
    pub fn read_layer_wave(&self, layer: i32, output: &mut [f32]) -> usize {
        self.processor
            .as_deref()
            .map_or(0, |processor| processor.read_layer_wave(layer, output))
    }

    /// Tell the texts of this device which track keys it.
    pub fn set_key_source(&mut self, track: Option<i64>) {
        if let Some(processor) = self.processor.as_deref_mut() {
            processor.set_key_source(track);
        }
    }

    /// Format a device-specific label or status on the control thread.
    pub fn device_text(&self, id: i32) -> Option<String> {
        self.device_text_observed(
            id,
            self.observation
                .as_ref()
                .map(observation::Observation::readback),
        )
    }

    /// Format device text with a published observer from the matching live effect.
    pub fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&EffectObserver>,
    ) -> Option<String> {
        self.processor
            .as_deref()?
            .device_text_observed(id, observer)
            .or_else(|| device_text::reference(self.id?, id).map(str::to_owned))
    }

    pub fn save_state(&self) -> Option<Vec<u8>> {
        self.processor.as_deref()?.save_state()
    }

    /// Clear signal history for a transport jump.
    pub fn reset_for_seek(&mut self) {
        if !self
            .processor
            .as_deref()
            .is_some_and(Processor::free_running)
        {
            self.reset();
        }
    }

    pub fn reset(&mut self) {
        if let Some(actions) = &mut self.actions {
            actions.drain(|_| {});
        }
        if let Some(processor) = self.processor.as_deref_mut() {
            processor.reset();
            if let Some(observation) = &mut self.observation {
                observation.reset();
                observation.update(processor);
            }
        }
    }
}

pub(crate) fn db_gain(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}
