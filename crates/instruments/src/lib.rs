// SPDX-License-Identifier: AGPL-3.0-only

mod aurora;
mod bass;
mod consort;
pub mod diagnostics;
mod dsp;
pub mod factory_kits;
pub mod factory_mosaic;
mod flux;
mod grain;
mod helpers;
mod keys;
mod monolith;
mod mosaic;
mod names;
pub use names::{control_name, display_name, parameter_name};
mod operator;
pub use operator::{RATIOS as OPERATOR_RATIOS, preview_operator_modulation};
mod pedals;
mod pendulum;
mod pentad;
mod physical;
mod pitch_wheel;
mod recovery;
pub use physical::{PHYSICAL_SCOPE_VALUES, physical_partials};
pub use pitch_wheel::PitchWheel;
pub use recovery::{recover_state, state_is_damaged};
mod rhythm;
pub use rhythm::{render_rhythm_voice, rhythm_voice_row};
mod root_name;
pub use root_name::detect_root;
mod sample_edges;
pub use sample_edges::{snap_to_zero, snap_to_zero_with, trim_silence, trim_silence_with};
mod sampler;
mod sampler_program;
mod synth;
mod twin;
pub mod units;
pub use twin::authoring as twin_authoring;

mod scope;
pub mod soundfont;
mod twin_input;
mod volt;

pub use scope::{InstrumentScope, MOSAIC_SCOPE_VALUES, TWIN_SCOPE_VALUES};
use scope::{ScopeTiming, SynthScope};
pub use twin_input::TwinInput;

pub use aurora::{AURORA_BEND_FRAMES, aurora_table_hash, authoring as aurora_authoring};
pub use grain::GRAIN_SCOPE_VALUES;
pub use helpers::{Helpers, for_each};
pub use keys::authoring as keys_authoring;
pub use mosaic::sfz as mosaic_sfz;
pub use mosaic::{
    MAX_MOSAIC_PCM_FRAMES, MOSAIC_SAMPLE_PREFIX, MosaicActivity, MosaicAddress, MosaicFile,
    MosaicFontRange, MosaicGroupLayout, MosaicLayout, MosaicLoader, MosaicProgress, MosaicReadback,
    MosaicSoundFont, MosaicSourceKey, MosaicWaveformSource, MosaicZoneAsset, MosaicZoneLayout,
    MosaicZoneSample, map_mosaic_files, mosaic_bundle_sample_index, mosaic_escape_field,
    mosaic_program_lines, mosaic_program_summary, mosaic_program_text,
    mosaic_program_with_named_roots, mosaic_program_with_samples, mosaic_zone_layout,
    read_mosaic_program, read_mosaic_program_samples, read_mosaic_zone_sample, with_mosaic_program,
};
pub use pendulum::{
    PENDULUM_RESET_PHASE, PENDULUM_SCOPE_VALUES, PendulumBall, PendulumBar, PendulumSnapshot,
    PendulumSwing, PendulumWall,
};

use std::fs::File;
use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ndms_effects::{ActionQueue, ActionSender, DeviceAction, EffectObserver};
use ndms_media::{Audio, MediaError};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::{ProjectDocument, ProjectError};
use ndms_transport::MeterMarker;
use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum InstrumentError {
    #[error("invalid instrument: {0}")]
    Invalid(&'static str),
    #[error("unsupported instrument kind {0}")]
    UnsupportedKind(i64),
    #[error("unsupported instrument feature: {0}")]
    Unsupported(&'static str),
    #[error("instrument asset: {0}")]
    Asset(#[from] ProjectError),
    #[error("instrument state: {0}")]
    StateIo(#[from] io::Error),
    #[error("sampler audio: {0}")]
    Media(#[from] MediaError),
}

#[derive(Clone, Copy, Debug)]
pub struct Registration {
    pub category: &'static str,
    pub kind: i32,
    pub slug: &'static str,
    pub parameters: &'static [Parameter],
}

#[derive(Clone, Copy, Debug)]
pub struct Parameter {
    /// Index is the parameter's position in the registration's slice.
    pub id: &'static str,
    pub default: f32,
    pub units: &'static str,
}

#[derive(Clone, Copy)]
pub struct LfoPlayback {
    pub phase: f32,
    pub value: f32,
    pub previous: f32,
    pub next: f32,
}

impl Default for LfoPlayback {
    fn default() -> Self {
        Self {
            phase: -1.0,
            value: 0.0,
            previous: 0.0,
            next: 0.0,
        }
    }
}

/// The card size is stored with the controls for the editor, and the voices never read it.
fn is_view_parameter(kind: i32, index: usize) -> bool {
    REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == kind)
        .and_then(|entry| entry.parameters.get(index))
        .is_some_and(|parameter| parameter.id == "view")
}

/// Built-in parameters that can change without resetting voices or render topology.
pub fn supports_live_parameter(kind: i32, index: usize) -> bool {
    match kind {
        1 => index < sampler::PARAMETERS.len(),
        _ => named_automation_parameter(kind, index).is_some(),
    }
}

/// The leaf parameters implemented by named timeline automation.
pub fn named_automation_parameter(kind: i32, index: usize) -> Option<&'static str> {
    let id = REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == kind)?
        .parameters
        .get(index)?
        .id;
    match (kind, id) {
        (0 | 16 | 17, _) if id != "view" => Some(id),
        (1 | 2 | 5 | 8..=15, _) => Some(id),
        (6, _) if volt::automatable(index) => Some(id),
        (7, _) if bass::automatable(index) => Some(id),
        (18, _) if twin_authoring::twin_automation_parameter_supported(index) => Some(id),
        _ => None,
    }
}

/// Inclusive normalized extrema by parameter index. Missing controls retain their prepared values.
pub type AutomationBounds = std::collections::BTreeMap<usize, [f32; 2]>;

/// Upper bound when only a single lane is known. For controls that interact,
/// use the prepared instrument's `tail_frames_with_automation` instead.
pub fn automation_release_frames(kind: i32, index: usize, peak: f32, sample_rate: f64) -> u64 {
    let (min, max) = match (kind, named_automation_parameter(kind, index)) {
        (0, Some("release")) => (0.002, 3.0),
        (1 | 17, Some("release")) => (0.002, 6.),
        // The lane peak cannot bound an inverted release time.
        (2, Some("noteoff")) => return physical::longest_release(sample_rate),
        (16, Some("damper")) => return keys::release_frames(false, 0., 0., 0., sample_rate),
        (16, Some("pedal")) if peak >= 0.5 => {
            return keys::release_frames(true, 1., 1., 0., sample_rate);
        }
        (5, Some(id)) => return aurora::automation_release(id, peak, sample_rate),
        // Flux's single envelope control shortens the release as its value rises.
        // Routing React to Space can open the reverb even on a dry preset.
        (11, Some("env" | "listen" | "space" | "target")) => {
            return dsp::release_frames((1. / (1.2 * sample_rate)) as f32)
                .saturating_add((3. * sample_rate).ceil() as u64);
        }
        (6 | 7, Some("release")) => (0.002, 5.0),
        (10, Some("release")) => (0.003, 6.0),
        (8, Some(id @ ("notelen" | "release"))) => {
            // Curves are bounded independently. Either part can outlive the other lane.
            let peak = peak.clamp(0., 1.);
            let (length, release) = if id == "notelen" {
                (peak, 1.)
            } else {
                (1., peak)
            };
            return pendulum::gate_frames(length, sample_rate).saturating_add(dsp::release_frames(
                dsp::rate(release, 0.02, 3., sample_rate),
            ));
        }
        // Decay can enable a long release from a saved patch without an adecay lane.
        (13, Some("decayon")) if peak > 0.5 => {
            return dsp::release_frames(dsp::rate(1., 0.004, 20., sample_rate));
        }
        (13, Some("adecay")) => (0.004, 20.),
        // These lanes can restore a patch's longer RC release without an arelease lane.
        (14, Some("releaseon" | "adcurve" | "arcurve" | "aenvexp")) if peak >= 0.5 => {
            return pentad::automation_release(1., sample_rate);
        }
        (14, Some("arelease")) => {
            return pentad::automation_release(peak.clamp(0., 1.), sample_rate);
        }
        (15, Some(_)) => {
            return consort::automation_release(index, peak.clamp(0., 1.), sample_rate);
        }
        (9, Some("arel" | "brel" | "crel" | "drel")) => (0.002, 8.0),
        _ => return 0,
    };
    dsp::release_frames(dsp::rate(peak.clamp(0.0, 1.0), min, max, sample_rate))
}

/// Normalized CV targets. EngineCvTopology.cpp accepts every control except the saved card size.
pub fn cv_parameter_id(kind: i32, index: usize) -> Option<&'static str> {
    named_automation_parameter(kind, index)
}

pub(crate) trait VoiceEngine: Send {
    fn pitch_preview(&mut self) -> Option<&mut Option<f32>> {
        None
    }

    fn sync_pitch_preview(&mut self, graph_wheel: Option<&PitchWheel>) {
        if let Some(preview) = self.pitch_preview() {
            *preview = graph_wheel.and_then(PitchWheel::read);
        }
    }

    fn sampler_mut(&mut self) -> Option<&mut sampler::Sampler> {
        None
    }
    fn grain_mut(&mut self) -> Option<&mut grain::Grain> {
        None
    }
    fn rhythm_mut(&mut self) -> Option<&mut rhythm::Rhythm> {
        None
    }
    fn mosaic_mut(&mut self) -> Option<&mut mosaic::Mosaic> {
        None
    }
    fn twin_mut(&mut self) -> Option<&mut twin::Twin> {
        None
    }
    fn rhythm(&self) -> Option<&rhythm::Rhythm> {
        None
    }
    fn can_continue_midi_routing(&self) -> bool {
        true
    }
    /// It hears the sustain pedal itself. For the others, note-offs wait while it is down.
    fn has_damper(&self) -> bool {
        false
    }
    fn set_live_parameter(&mut self, index: usize, value: f32) {
        self.set_automated_parameter(index, value);
    }

    fn set_automated_parameter(&mut self, _: usize, _: f32) {}
    fn reserve_automation_tail(&mut self, _: &dyn Fn(&str, f32) -> [f32; 2]) {}

    fn aurora_bend_block(&mut self, _: usize) -> Option<&mut [f32]> {
        None
    }

    fn event(&mut self, event: &MidiEvent);
    fn render(&mut self, output: &mut [[f32; 2]]);
    fn render_with_key(&mut self, output: &mut [[f32; 2]], _: Option<&[[f32; 2]]>) {
        self.render(output);
    }
    /// How many voice groups can sound side by side, or 0 for an instrument that stays whole.
    fn helper_tasks(&self) -> usize {
        0
    }
    fn render_with_helpers(
        &mut self,
        output: &mut [[f32; 2]],
        key: Option<&[[f32; 2]]>,
        _: &dyn Helpers,
    ) {
        self.render_with_key(output, key);
    }
    fn reset(&mut self);
    /// What Nota's `allNotesOff` ends. The device's own effects ring on.
    fn release_for_playback_seek(&mut self) {
        self.event(&MidiEvent {
            track: 0,
            role: 0,
            channel: 0,
            frame_offset: 0,
            kind: MidiEventKind::AllNotesOff,
        });
    }
    fn tail_frames(&self) -> u64;
    fn tail_frames_with_automation(&self, _: &AutomationBounds) -> u64 {
        self.tail_frames()
    }
    fn can_restart_release(&self, _: usize, _: &AutomationBounds) -> bool {
        false
    }
    fn action_filter(&self) -> Option<fn(u32, i32) -> bool> {
        None
    }
    fn apply_action(&mut self, _action: DeviceAction) {}
    fn editor_actions_survive_seek(&self) -> bool {
        false
    }
    fn audition_active(&self, _action_pending: bool) -> bool {
        false
    }
    fn needs_stopped_idle_render(&self) -> bool {
        false
    }
    fn wake_from_idle(&mut self) {}
    fn sample_playheads(&self) -> Option<[f32; SAMPLE_PLAYHEADS]> {
        None
    }
    fn mosaic_readback(&self) -> Option<&MosaicReadback> {
        None
    }
    fn synth_scope(&self) -> Option<SynthScope> {
        None
    }
    fn publish_operator_scope(&self, _: &operator::Readback) {}
    fn pendulum_scope(&self) -> [f32; PENDULUM_SCOPE_VALUES] {
        [0.0; PENDULUM_SCOPE_VALUES]
    }
    fn mosaic_scope(&self, _: &mut [f32; scope::MOSAIC_SCOPE_VALUES]) {}
    fn has_grain_scope(&self) -> bool {
        false
    }
    fn grain_scope(&self, _: &mut [f32]) -> usize {
        0
    }
    fn enable_part_tap(&mut self, _: usize, _: usize) -> Result<(), InstrumentError> {
        Err(InstrumentError::Unsupported("instrument part tap"))
    }
    fn begin_part_block(&mut self) {}
    fn part_output(&self, _: usize, _: bool) -> Option<&[[f32; 2]]> {
        None
    }
    fn is_twin(&self) -> bool {
        false
    }
    /// LFOs with a live position, three to a part.
    fn lfo_count(&self) -> usize {
        0
    }
    fn lfo_playback(&self, _: usize, _: usize) -> Option<LfoPlayback> {
        None
    }
    /// The pitch and mod wheels as the controller left them, for a card to follow.
    fn wheels(&self) -> Option<[f32; 2]> {
        None
    }
    fn active_voices(&self) -> Option<usize> {
        None
    }
    fn held_notes(&self, _: &mut [u8]) -> usize {
        0
    }
    fn enable_rhythm_observation(&mut self, _: &mut dyn FnMut(usize, usize, EffectObserver)) {}
    fn enable_rhythm_effects(
        &mut self,
        _: &mut dyn FnMut(usize, usize, EffectObserver, Option<ActionSender>),
    ) {
    }
    fn rhythm_effect_observer(&self, _: usize, _: usize) -> Option<&EffectObserver> {
        None
    }
    fn plays_one_shot(&self) -> bool {
        false
    }
    fn set_samples_per_beat(&mut self, _: f64) {}
    fn set_transport(&mut self, _: f64, samples_per_beat: f64, _: bool) {
        self.set_samples_per_beat(samples_per_beat);
    }
    /// The song loops back to `beat`. An engine that does nothing here takes the next
    /// `set_transport` as any other jump.
    fn loop_to(&mut self, _beat: f64) {}
    fn set_scene_meter(&mut self, _: Option<MeterMarker>) {}
}

pub const SAMPLE_PLAYHEADS: usize = 8;

pub(crate) fn copy_held(notes: &[u8], output: &mut [u8]) -> usize {
    let count = notes.len().min(output.len());
    output[..count].copy_from_slice(&notes[..count]);
    count
}

type PrepareInstrument = fn(
    &ProjectDocument,
    &Value,
    Option<&[u8]>,
    f64,
) -> Result<Box<dyn VoiceEngine>, InstrumentError>;

macro_rules! register_instruments {
    ($($module:ident::$instrument:ident),+ $(,)?) => {
        pub const REGISTRATIONS: &[Registration] = &[$($module::REGISTRATION),+];
        const PREPARE_INSTRUMENTS: &[PrepareInstrument] = &[$(
            |doc, instrument, state, rate| {
                Ok(Box::new($module::$instrument::prepare(doc, instrument, state, rate)?))
            }
        ),+];
    };
}

register_instruments! {
    synth::Synth,
    sampler::Sampler,
    physical::Physical,
    aurora::Aurora,
    volt::Volt,
    bass::Bass,
    pendulum::Pendulum,
    operator::Operator,
    grain::Grain,
    flux::Flux,
    rhythm::Rhythm,
    monolith::Monolith,
    pentad::Pentad,
    consort::Consort,
    keys::Keys,
    mosaic::Mosaic,
    twin::Twin,

}

pub struct Instrument {
    kind: Option<i32>,
    device: Option<Box<dyn VoiceEngine>>,
    // Initially authored values, then the last values applied by the timeline. A graph
    // arriving without a former lane must restore its authored value on the held voice.
    control_values: Box<[f32]>,
    // Some devices prepare their values only so that a released preview can return to them.
    follows_control_edits: bool,
    previewed: Vec<usize>,
    actions: Option<ActionQueue>,
    pitch_wheel: Option<PitchWheel>,
    sleep_inhibition: Option<Arc<AtomicBool>>,
    pedals: Box<pedals::Pedals>,
    scope: Option<ScopeTiming>,
    mosaic_readback: Option<MosaicReadback>,
    state_damaged: bool,
}

enum StateSource<'a> {
    Bundle,
    Inline(Option<&'a [u8]>),
}

fn validate_processing_rate(sample_rate: f64) -> Result<(), InstrumentError> {
    if sample_rate == 0.0 {
        return Err(InstrumentError::Invalid("zero sample rate"));
    }
    if !(f64::from(f32::MIN_POSITIVE)..=f64::from(u32::MAX)).contains(&sample_rate) {
        return Err(InstrumentError::Invalid(
            "sample rate is outside the supported DSP range",
        ));
    }
    Ok(())
}

impl Instrument {
    fn with_device(device: Option<Box<dyn VoiceEngine>>) -> Self {
        let mosaic_readback = device
            .as_deref()
            .and_then(VoiceEngine::mosaic_readback)
            .cloned();
        Self {
            kind: None,
            device,
            control_values: Box::default(),
            follows_control_edits: true,
            previewed: Vec::new(),
            actions: None,
            pitch_wheel: None,
            sleep_inhibition: None,
            pedals: Default::default(),
            scope: None,
            mosaic_readback,
            state_damaged: false,
        }
    }

    /// Whether the song's saved state was damaged and only its readable part plays.
    pub fn state_was_damaged(&self) -> bool {
        self.state_damaged
    }

    pub fn has_device(&self) -> bool {
        self.device.is_some()
    }

    pub fn prepare(
        doc: &ProjectDocument,
        track: &Value,
        sample_rate: impl Into<f64>,
    ) -> Result<Self, InstrumentError> {
        let instrument = track.get("instrument").unwrap_or(&Value::Null);
        let mut leaf = Self::prepare_device(
            doc,
            instrument,
            StateSource::Bundle,
            sample_rate.into(),
            None,
        )?;
        if matches!(instrument["kind"].as_i64(), Some(1 | 16 | 17)) {
            leaf.reserve_automation_tail(track, None);
        }
        Ok(leaf)
    }

    /// Reserve sample- and preset-dependent tails before rendering. A lane peak alone
    /// cannot bound the combined effect of tuning, pitch tracking and the loaded zones.
    pub fn reserve_automation_tail(&mut self, track: &Value, chain: Option<usize>) {
        let (Some(device), Some(lanes)) = (&mut self.device, track["automation"].as_array()) else {
            return;
        };
        device.reserve_automation_tail(&|id, saved| {
            let mut range = [saved; 2];
            for lane in lanes {
                if lane["target"] != 3
                    || lane["deviceIndex"].as_i64().unwrap_or(-1) != -1
                    || lane["slot"].as_i64().unwrap_or(-1) != -1
                    || lane["chain"].as_u64() != chain.map(|i| i as u64)
                    || lane["suppressRead"] == true
                    || lane["pluginParamId"] != id
                {
                    continue;
                }
                for value in lane["points"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|point| point["value"].as_f64())
                {
                    let value = value.clamp(0., 1.) as f32;
                    range = [range[0].min(value), range[1].max(value)];
                }
            }
            range
        });
    }

    /// Prepares an instrument from state bytes carried inside a rack state.
    /// Pass the nested instrument object and the original device state bytes.
    pub fn prepare_with_state(
        doc: &ProjectDocument,
        instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: impl Into<f64>,
    ) -> Result<Self, InstrumentError> {
        Self::prepare_device(
            doc,
            instrument,
            StateSource::Inline(state),
            sample_rate.into(),
            None,
        )
    }

    /// Loads the PCM payload carried by a native rack's Sampler slot.
    pub fn prepare_embedded_sampler(
        audio: Audio,
        root: u8,
        loop_enabled: bool,
        state: Option<&[u8]>,
        sample_rate: impl Into<f64>,
    ) -> Result<Self, InstrumentError> {
        let sample_rate = sample_rate.into();
        validate_processing_rate(sample_rate)?;
        if audio.sample_rate == 0 {
            return Err(MediaError::InvalidSampleRate(audio.sample_rate).into());
        }
        for (frame, samples) in audio.frames.iter().enumerate() {
            for (channel, sample) in samples.iter().enumerate() {
                if !sample.is_finite() {
                    return Err(MediaError::NonFiniteSample { frame, channel }.into());
                }
            }
        }
        let manifest = serde_json::json!({"rootNote": root, "loop": loop_enabled});
        let (_, values) = sampler::read_program(&manifest, state, true)?;
        let sampler =
            sampler::Sampler::with_sample(&manifest, Some(Arc::new(audio)), state, sample_rate)?;
        let mut instrument = Self::with_device(Some(Box::new(sampler)));
        instrument.prepare_previews(values.to_vec());
        Ok(instrument)
    }

    /// Prepares a Grain leaf against an owned sample sourced by the control thread.
    pub fn prepare_rack_grain(
        audio: Arc<Audio>,
        root: i32,
        state: Option<&[u8]>,
        sample_rate: impl Into<f64>,
    ) -> Result<Self, InstrumentError> {
        let sample_rate = sample_rate.into();
        validate_processing_rate(sample_rate)?;
        let grain = grain::Grain::prepare_sample(state, sample_rate, audio, root.clamp(0, 127))?;
        let controls = Box::new(grain.params);
        let mut instrument = Self::with_device(Some(Box::new(grain)));
        instrument.previewed = Vec::with_capacity(controls.len());
        instrument.control_values = controls;
        Ok(instrument)
    }

    /// Returns the Grain sample synthesized after creating a fresh instrument.
    pub fn default_grain_sample(sample_rate: impl Into<f64>) -> Result<Audio, InstrumentError> {
        grain::default_sample(sample_rate.into())
    }

    fn prepare_device(
        doc: &ProjectDocument,
        instrument: &Value,
        state_source: StateSource<'_>,
        sample_rate: f64,
        loading: Option<(&MosaicLoader, MosaicAddress)>,
    ) -> Result<Self, InstrumentError> {
        validate_processing_rate(sample_rate)?;
        let kind = read_kind(instrument)?;
        let bypassed = optional(instrument, "bypassed", Value::as_bool)?.unwrap_or(false);
        if bypassed || kind == -2 {
            return Ok(Self::with_device(None));
        }
        let index = REGISTRATIONS
            .iter()
            .position(|registration| i64::from(registration.kind) == kind)
            .ok_or(InstrumentError::UnsupportedKind(kind))?;
        let registration = &REGISTRATIONS[index];
        if let Some(slug) = optional(instrument, "slug", Value::as_str)?
            && slug != registration.slug
        {
            return Err(InstrumentError::Invalid(
                "instrument kind and slug disagree",
            ));
        }
        let loaded;
        let mut state_damaged = false;
        let state = match state_source {
            StateSource::Bundle => {
                (loaded, state_damaged) = load_saved(doc, instrument)?;
                loaded.as_deref()
            }
            StateSource::Inline(state) => state,
        };
        let device: Box<dyn VoiceEngine> = if let Some(loading) = loading
            && registration.kind == mosaic::REGISTRATION.kind
        {
            Box::new(mosaic::Mosaic::prepare_loading(
                doc,
                instrument,
                state,
                sample_rate,
                Some(loading),
            )?)
        } else {
            PREPARE_INSTRUMENTS[index](doc, instrument, state, sample_rate)?
        };
        let node = instrument;
        let mut instrument = Self::with_device(Some(device));
        instrument.kind = Some(registration.kind);
        instrument.state_damaged = state_damaged;
        if registration.kind == grain::REGISTRATION.kind {
            instrument
                .prepare_previews(grain::Grain::parameters(&node["sampler"], state)?.to_vec());
        } else if supports_control_edits(registration.kind)
            && registration.kind != rhythm::REGISTRATION.kind
        {
            instrument.prepare_previews(if registration.kind == sampler::REGISTRATION.kind {
                sampler::read_parameter_values(&node["sampler"], state)?
            } else {
                parameter_values(registration.kind, state)?
            });
        } else if matches!(state_source, StateSource::Inline(_))
            && registration.kind != rhythm::REGISTRATION.kind
        {
            instrument
                .prepare_previews(parameter_values(registration.kind, state).unwrap_or_default());
            instrument.follows_control_edits = false;
        }
        // Audio holds a control without allocating.
        instrument.previewed = Vec::with_capacity(instrument.control_values.len());
        Ok(instrument)
    }

    fn prepare_previews(&mut self, values: Vec<f32>) {
        self.previewed = Vec::with_capacity(values.len());
        self.control_values = values.into_boxed_slice();
    }

    /// Renders ordered events for a single track. An event at the end of the block
    /// takes effect on the next frame. The entire output buffer is overwritten.
    pub fn process(&mut self, output: &mut [[f32; 2]], events: &[MidiEvent]) {
        self.process_with_key(output, events, None);
    }

    pub fn process_with_key(
        &mut self,
        output: &mut [[f32; 2]],
        events: &[MidiEvent],
        key: Option<&[[f32; 2]]>,
    ) {
        self.process_with_helpers(output, events, key, None);
    }

    /// See `VoiceEngine::helper_tasks`.
    pub fn helper_tasks(&self) -> usize {
        self.device
            .as_ref()
            .map_or(0, |device| device.helper_tasks())
    }

    /// Renders with threads that the caller can spare for this instrument. The output does
    /// not depend on them.
    pub fn process_with_helpers(
        &mut self,
        output: &mut [[f32; 2]],
        events: &[MidiEvent],
        key: Option<&[[f32; 2]]>,
        helpers: Option<&dyn Helpers>,
    ) {
        output.fill([0.0; 2]);
        let render =
            |device: &mut dyn VoiceEngine, output: &mut [[f32; 2]], start: usize, end: usize| {
                let key = key.map(|frames| &frames[start.min(frames.len())..end.min(frames.len())]);
                if let Some(helpers) = helpers {
                    device.render_with_helpers(&mut output[start..end], key, helpers);
                } else {
                    device.render_with_key(&mut output[start..end], key);
                }
            };
        let force_awake = self.sleep_inhibited();
        let Some(device) = &mut self.device else {
            return;
        };
        if force_awake {
            device.wake_from_idle();
        }
        if let Some(scope) = &mut self.scope {
            scope.begin(output.len());
        }
        if let Some(actions) = &mut self.actions {
            actions.drain(|action| device.apply_action(action));
        }
        device.sync_pitch_preview(self.pitch_wheel.as_ref());
        let mut cursor = 0;
        for event in events {
            if matches!(event.kind, MidiEventKind::ArticulationAction { .. }) {
                continue;
            }
            let offset = event.frame_offset as usize;
            if offset > output.len() {
                break;
            }
            let Some(event) = self.pedals.message(*event) else {
                continue;
            };
            if offset > cursor {
                render(device.as_mut(), output, cursor, offset);
                cursor = offset;
            }
            let event = MidiEvent {
                frame_offset: 0,
                ..event
            };
            if device.has_damper() {
                device.event(&event);
            } else {
                self.pedals.hold(event, |event| device.event(event));
            }
        }
        if cursor < output.len() {
            let end = output.len();
            render(device.as_mut(), output, cursor, end);
        }
        if let Some(scope) = &self.scope
            && !output.is_empty()
        {
            scope.finish(device.as_ref(), output);
        }
    }

    /// Continue what a new program can take over from the running device: the voices of a
    /// Sampler, a Rhythm or a Twin, or only the pattern position of a Rhythm with a new sample.
    /// Returns whether the voices play on.
    pub fn continue_program_from(&mut self, previous: &mut Self) -> bool {
        self.continue_rhythm_from(previous)
            || self.continue_twin_from(previous)
            || self.continue_sampler_from(previous)
    }

    /// Let a running Rhythm play on through an edit of its steps, sources, effects or macros.
    /// A new sample only keeps a queued bank change.
    pub fn continue_rhythm_from(&mut self, previous: &mut Self) -> bool {
        let (Some(next), Some(old)) = (
            self.device.as_deref_mut().and_then(VoiceEngine::rhythm_mut),
            previous
                .device
                .as_deref_mut()
                .and_then(VoiceEngine::rhythm_mut),
        ) else {
            return false;
        };
        if let Some(actions) = &mut previous.actions {
            actions.drain(|action| old.apply_action(action));
        }
        next.continue_from(old)
    }

    /// Give the running Twin the edited patterns and controls. Nota publishes both to the
    /// playing device (TwinSeq.cpp:369-498, Twin.cpp:757-812).
    fn continue_twin_from(&mut self, previous: &mut Self) -> bool {
        let live = self.follows_control_edits
            && self.control_values.len() == previous.control_values.len()
            && (self.control_values.iter().zip(&previous.control_values))
                .enumerate()
                .all(|(index, (next, old))| {
                    next == old
                        || twin_authoring::twin_automation_parameter_supported(index)
                        || is_view_parameter(twin::REGISTRATION.kind, index)
                });
        let (Some(next), Some(old)) = (
            self.device.as_deref_mut().and_then(VoiceEngine::twin_mut),
            (previous.device.as_deref_mut()).and_then(VoiceEngine::twin_mut),
        ) else {
            return false;
        };
        if !live {
            return false;
        }
        next.exchange_patterns(old);
        self.continue_midi_routing_from(previous);
        true
    }

    /// Preserve the voices of a Sampler or Mosaic when replacing its prepared program.
    pub fn continue_sampler_from(&mut self, previous: &mut Self) -> bool {
        if let (Some(next), Some(old)) = (
            self.device.as_deref_mut().and_then(VoiceEngine::mosaic_mut),
            previous
                .device
                .as_deref_mut()
                .and_then(VoiceEngine::mosaic_mut),
        ) {
            if let Some(actions) = &mut previous.actions {
                actions.drain(|action| old.apply_action(action));
            }
            let continued = next.continue_from(old);
            if continued {
                std::mem::swap(&mut self.pedals, &mut previous.pedals);
            }
            return continued;
        }
        let (Some(next), Some(old)) = (
            self.device
                .as_deref_mut()
                .and_then(VoiceEngine::sampler_mut),
            previous
                .device
                .as_deref_mut()
                .and_then(VoiceEngine::sampler_mut),
        ) else {
            return false;
        };
        if !next.can_continue_from(old) {
            return false;
        }
        if let Some(actions) = &mut previous.actions {
            actions.drain(|action| old.apply_action(action));
        }
        next.continue_from(old);
        std::mem::swap(&mut self.pedals, &mut previous.pedals);
        true
    }

    /// Reuse the previous device's voice state after validating an edit against the same leaf.
    pub fn continue_parameter_from(
        &mut self,
        previous: &mut Self,
        index: usize,
        value: f32,
    ) -> bool {
        if self
            .device
            .as_deref_mut()
            .and_then(VoiceEngine::sampler_mut)
            .is_some()
        {
            return self.continue_sampler_from(previous);
        }
        let (Some(_), Some(old)) = (&self.device, &mut previous.device) else {
            return false;
        };
        if let Some(actions) = &mut previous.actions {
            actions.drain(|action| old.apply_action(action));
        }
        old.set_live_parameter(index, value);
        self.swap_voices(previous);
        true
    }

    fn swap_voices(&mut self, previous: &mut Self) {
        if let (Some(next), Some(old)) = (
            self.device.as_deref_mut().and_then(VoiceEngine::rhythm_mut),
            previous
                .device
                .as_deref_mut()
                .and_then(VoiceEngine::rhythm_mut),
        ) {
            next.exchange_insert_readback(old);
        }
        if let (Some(next), Some(old)) = (
            self.device.as_deref_mut().and_then(VoiceEngine::mosaic_mut),
            previous
                .device
                .as_deref_mut()
                .and_then(VoiceEngine::mosaic_mut),
        ) {
            old.release_orphans_to(next);
        }
        std::mem::swap(&mut self.device, &mut previous.device);
        std::mem::swap(&mut self.pedals, &mut previous.pedals);
    }

    /// Whether the device has no observer writers that would follow its voice state.
    pub fn can_continue_midi_routing(&self) -> bool {
        self.device
            .as_deref()
            .is_none_or(VoiceEngine::can_continue_midi_routing)
    }

    /// Move voices while leaving both graphs' readback and action readers attached.
    /// The caller must validate that only supported controls changed.
    pub fn continue_midi_routing_from(&mut self, previous: &mut Self) {
        if let (Some(device), Some(actions)) = (&mut previous.device, &mut previous.actions) {
            actions.drain(|action| device.apply_action(action));
        }
        // Repeated gestures may supersede a prepared graph before audio receives it.
        // Compare against the graph actually playing and leave MIDI-driven values alone.
        if let (Some(next), Some(old)) = (
            self.device.as_deref_mut().and_then(VoiceEngine::rhythm_mut),
            previous
                .device
                .as_deref_mut()
                .and_then(VoiceEngine::rhythm_mut),
        ) {
            old.restore_controls(next);
        } else if self.follows_control_edits
            && let Some(device) = &mut previous.device
        {
            for (index, (&next, &old)) in self
                .control_values
                .iter()
                .zip(&previous.control_values)
                .enumerate()
            {
                if next != old {
                    device.set_live_parameter(index, next);
                }
            }
        }
        if let (Some(next), Some(old)) = (
            self.device.as_deref_mut().and_then(VoiceEngine::grain_mut),
            (previous.device.as_deref_mut()).and_then(VoiceEngine::grain_mut),
        ) {
            old.root = next.root;
        }
        self.swap_voices(previous);
    }

    /// Fill the next Aurora block with normalized bend values, one per frame.
    /// Returns None for other devices or blocks longer than AURORA_BEND_FRAMES.
    pub fn aurora_bend_block(&mut self, frames: usize) -> Option<&mut [f32]> {
        self.device.as_mut()?.aurora_bend_block(frames)
    }

    /// Update a control that was validated for built-in instrument automation.
    pub fn set_automated_parameter(&mut self, index: usize, value: f32) {
        if value.is_finite()
            && let Some(device) = &mut self.device
        {
            let value = value.clamp(0., 1.);
            if let Some(current) = self.control_values.get_mut(index) {
                *current = value;
            }
            if !self.previewed.contains(&index) {
                device.set_automated_parameter(index, value);
            }
        }
    }

    /// Enumerate the normalized controls that a gesture can hold on playing voices.
    pub fn preview_controls(&self) -> impl Iterator<Item = usize> + '_ {
        let (kind, count) = match self.device.as_deref().and_then(VoiceEngine::rhythm) {
            Some(_) => (
                Some(rhythm::REGISTRATION.kind),
                rhythm::REGISTRATION.parameters.len(),
            ),
            None => (self.kind, self.control_values.len()),
        };
        (0..count)
            .filter(move |&index| kind.is_none_or(|kind| supports_live_parameter(kind, index)))
    }

    /// Hold a control over playback, or return it to the latest played value.
    pub fn preview_parameter(&mut self, index: usize, value: Option<f32>) {
        let Some(device) = &mut self.device else {
            return;
        };
        let value = value.map(|value| value.clamp(0., 1.));
        if let Some(rhythm) = device.rhythm_mut() {
            rhythm.preview_parameter(index, value);
            return;
        }
        let Some(&playing) = self.control_values.get(index) else {
            return;
        };
        let held = self.previewed.iter().position(|&held| held == index);
        match (value, held) {
            (Some(value), held) => {
                if held.is_none() {
                    self.previewed.push(index);
                }
                device.set_live_parameter(index, value);
            }
            (None, Some(held)) => {
                self.previewed.swap_remove(held);
                device.set_live_parameter(index, playing);
            }
            (None, None) => {}
        }
    }

    pub fn visit_rhythm_effects(&self, visit: impl FnMut(usize, usize, &ndms_effects::Effect)) {
        if let Some(rhythm) = self.device.as_deref().and_then(VoiceEngine::rhythm) {
            rhythm.visit_effects(visit);
        }
    }

    /// Hold a Rhythm voice insert parameter, or return it to the latest played value.
    pub fn preview_rhythm_effect(
        &mut self,
        voice: usize,
        slot: usize,
        parameter: u32,
        value: Option<f32>,
    ) {
        if let Some(rhythm) = self.device.as_deref_mut().and_then(VoiceEngine::rhythm_mut) {
            rhythm.preview_effect(voice, slot, parameter, value);
        }
    }

    pub fn set_samples_per_beat(&mut self, samples_per_beat: f64) {
        if let Some(device) = &mut self.device {
            device.set_samples_per_beat(samples_per_beat);
        }
    }

    pub fn set_transport(&mut self, beat: f64, samples_per_beat: f64, playing: bool) {
        if let Some(device) = &mut self.device {
            device.set_transport(beat, samples_per_beat, playing);
        }
    }

    /// The song loops back to `beat`: the next transport is there, and it is not a seek.
    pub fn loop_to(&mut self, beat: f64) {
        if let Some(device) = &mut self.device {
            device.loop_to(beat);
        }
    }

    /// The signature a launched scene set. It replaces the song's own until the song has
    /// signature markers, and holds from the next `set_transport` on.
    pub fn set_scene_meter(&mut self, meter: Option<MeterMarker>) {
        if let Some(device) = &mut self.device {
            device.set_scene_meter(meter);
        }
    }

    /// Bind a wheel to this instance before publishing the graph to audio.
    pub fn enable_pitch_wheel(&mut self) -> Option<PitchWheel> {
        self.device.as_deref_mut()?.pitch_preview()?;
        Some(self.pitch_wheel.get_or_insert_with(PitchWheel::new).clone())
    }

    /// Attaches an editor action sender before moving the graph to audio.
    pub fn enable_actions(&mut self) -> Option<ActionSender> {
        let filter = self.device.as_deref()?.action_filter()?;
        let actions = self.actions.get_or_insert_with(|| ActionQueue::new(filter));
        Some(actions.sender().clone())
    }

    /// Whether this track may need its voice engine primed before the first live note.
    pub fn track_uses_stopped_idle_render(track: &Value) -> bool {
        let instrument = &track["instrument"];
        track["type"].as_i64() == Some(1)
            && instrument["bypassed"].as_bool() != Some(true)
            && read_kind(instrument).is_ok_and(|kind| {
                kind == i64::from(flux::REGISTRATION.kind)
                    || kind == i64::from(monolith::REGISTRATION.kind)
                    || kind == i64::from(pendulum::REGISTRATION.kind)
            })
    }

    fn has_pending_action(&self) -> bool {
        self.actions.as_ref().is_some_and(ActionQueue::is_pending)
    }

    /// Whether an editor action for this instrument, or for an insert on one of its
    /// pads, waits for the next render.
    pub fn awaits_action(&self) -> bool {
        let rhythm = self.device.as_deref().and_then(VoiceEngine::rhythm);
        self.has_pending_action() || rhythm.is_some_and(rhythm::Rhythm::has_pending_insert_action)
    }

    pub fn bind_sleep_inhibition(&mut self, inhibited: Arc<AtomicBool>) {
        self.sleep_inhibition = self.device.as_ref().map(|_| inhibited);
    }

    fn sleep_inhibited(&self) -> bool {
        self.sleep_inhibition
            .as_ref()
            .is_some_and(|never| never.load(Ordering::Relaxed))
    }

    /// A stopped, silent graph still drains editor commands such as phase reset.
    pub fn needs_stopped_idle_render(&self) -> bool {
        self.has_pending_action()
            || self.sleep_inhibited()
            || self
                .device
                .as_deref()
                .is_some_and(VoiceEngine::needs_stopped_idle_render)
    }

    pub fn audition_active(&self) -> bool {
        self.device
            .as_deref()
            .is_some_and(|device| device.audition_active(self.has_pending_action()))
    }

    fn clear_seek_actions(&mut self) {
        if self
            .device
            .as_ref()
            .is_some_and(|device| device.editor_actions_survive_seek())
        {
            return;
        }
        if let Some(actions) = &mut self.actions {
            actions.drain(|_| {});
        }
    }

    pub fn reset(&mut self) {
        self.pedals.clear();
        self.clear_seek_actions();
        if let Some(device) = &mut self.device {
            device.reset();
            if let Some(scope) = &mut self.scope {
                scope.reset(device.as_ref());
            }
        }
    }

    /// Releases notes when playback jumps, keeping the device’s running state where supported.
    pub fn release_for_playback_seek(&mut self) {
        self.pedals.clear();
        self.clear_seek_actions();
        if let Some(device) = &mut self.device {
            device.release_for_playback_seek();
            if let Some(scope) = &mut self.scope {
                scope.reset(device.as_ref());
            }
        }
    }

    /// Normalized source cursors, with negative values for inactive voices.
    pub fn sample_playheads(&self) -> Option<[f32; SAMPLE_PLAYHEADS]> {
        self.device.as_ref()?.sample_playheads()
    }

    pub fn mosaic_readback(&self) -> Option<&MosaicReadback> {
        self.mosaic_readback.as_ref()
    }

    pub fn observe_synth_scope(&mut self) -> Option<InstrumentScope> {
        if self.scope.is_none() {
            let device = self.device.as_mut()?;
            let scope = device.synth_scope()?;
            self.scope = Some(ScopeTiming::new(self.kind, scope, device.as_ref()));
        }
        Some(self.scope.as_ref()?.readback())
    }

    pub fn has_grain_scope(&self) -> bool {
        self.device
            .as_ref()
            .is_some_and(|device| device.has_grain_scope())
    }

    pub fn grain_scope(&self, output: &mut [f32]) -> usize {
        self.device
            .as_ref()
            .map_or(0, |device| device.grain_scope(output))
    }

    pub fn enable_part_tap(&mut self, part: usize, block: usize) -> Result<(), InstrumentError> {
        self.device
            .as_mut()
            .ok_or(InstrumentError::Invalid("empty instrument"))?
            .enable_part_tap(part, block)
    }

    pub fn begin_part_block(&mut self) {
        if let Some(device) = &mut self.device {
            device.begin_part_block();
        }
    }

    pub fn part_output(&self, part: usize, pre: bool) -> Option<&[[f32; 2]]> {
        self.device.as_ref()?.part_output(part, pre)
    }

    fn is_twin(&self) -> bool {
        self.device.as_ref().is_some_and(|device| device.is_twin())
    }

    pub fn active_voices(&self) -> Option<usize> {
        self.device.as_ref()?.active_voices()
    }

    pub fn held_notes(&self, output: &mut [u8]) -> usize {
        self.device
            .as_ref()
            .map_or(0, |device| device.held_notes(output))
    }

    /// Opt in to telemetry for Rhythm voice inserts before processing.
    pub fn enable_rhythm_observation(
        &mut self,
        mut emit: impl FnMut(usize, usize, EffectObserver),
    ) {
        if let Some(device) = &mut self.device {
            device.enable_rhythm_observation(&mut emit);
        }
    }

    /// Like `enable_rhythm_observation`, with each insert's actions. The readback stays with
    /// this graph when an edited graph takes over the playing pads.
    pub fn enable_rhythm_effects(
        &mut self,
        mut emit: impl FnMut(usize, usize, EffectObserver, Option<ActionSender>),
    ) {
        if let Some(device) = &mut self.device {
            device.enable_rhythm_effects(&mut emit);
        }
    }

    pub fn rhythm_effect_observer(&self, voice: usize, slot: usize) -> Option<&EffectObserver> {
        self.device.as_ref()?.rhythm_effect_observer(voice, slot)
    }

    /// Route pad key-ups to Sampler even while playback is in one-shot mode.
    pub fn enable_sampler_pad(&mut self) {
        self.enable_sampler_pad_at(0);
    }

    /// Reserve a drum pad's playback time at its lowest routed MIDI note.
    pub fn enable_sampler_pad_at(&mut self, lowest_pitch: u8) {
        if let Some(sampler) = self
            .device
            .as_deref_mut()
            .and_then(VoiceEngine::sampler_mut)
        {
            sampler.enable_pad(lowest_pitch);
        }
    }

    /// Whether a drum pad can let this instrument finish after key-up.
    pub fn plays_one_shot(&self) -> bool {
        self.device
            .as_ref()
            .is_some_and(|device| device.plays_one_shot())
    }

    /// Whether this instrument hears the sustain pedal itself.
    pub fn has_damper(&self) -> bool {
        self.device
            .as_ref()
            .is_some_and(|device| device.has_damper())
    }

    /// Evaluate interacting controls together, without changing the prepared voice.
    pub fn tail_frames_with_automation(&self, bounds: &AutomationBounds) -> u64 {
        self.device
            .as_ref()
            .map_or(0, |device| device.tail_frames_with_automation(bounds))
    }

    pub fn can_restart_release(&self, parameter: usize, bounds: &AutomationBounds) -> bool {
        self.device
            .as_ref()
            .is_some_and(|device| device.can_restart_release(parameter, bounds))
    }

    /// Upper bound at the prepared sample rate for a released voice.
    pub fn tail_frames(&self) -> u64 {
        self.device
            .as_ref()
            .map_or(0, |device| device.tail_frames())
    }
}

pub use sampler::validate_geometry as validate_sampler_geometry;
pub use sampler_program::{
    LoopMode as SamplerLoopMode, Playback as SamplerPlayback, Policy as SamplerSlicePolicy,
    Program as SamplerProgram,
};

/// Read only the sample-relative program. The supplied bytes have already been resolved.
pub fn sampler_editor_program(
    sampler: &Value,
    state: Option<&[u8]>,
) -> Result<SamplerProgram, InstrumentError> {
    sampler::read_program(sampler, state, sampler["sample"].is_string()).map(|(program, _)| program)
}

/// Change program data while preserving all effective controls, including legacy inline defaults.
pub fn sampler_program_state(
    sampler: &Value,
    state: Option<&[u8]>,
    program: &SamplerProgram,
) -> Result<Vec<u8>, InstrumentError> {
    if program.cuts().len() > 63
        || program.warp_markers().len() > 64
        || program.warp_mode > 4
        || program.voice_limit > dsp::VOICES
        || program
            .warp_markers()
            .iter()
            .any(|[frame, _]| !frame.is_finite() || frame.fract() != 0.0)
    {
        return Err(InstrumentError::Invalid("sampler editor program bounds"));
    }
    let bytes = program.encode();
    sampler::parameter_state(sampler, state, Some(&bytes), None)
}

/// Read a preset's Sampler state over its named controls. A state without parameter words keeps them.
pub fn sampler_preset_state(values: &[f32], incoming: &[u8]) -> Result<Vec<u8>, InstrumentError> {
    let mut current = SamplerProgram::default().encode();
    current.extend(values.iter().flat_map(|value| value.to_le_bytes()));
    sampler::parameter_state(&Value::Null, Some(&current), Some(incoming), None)
}

/// Read or edit effective Sampler controls without resolving the source PCM.
pub fn sampler_controls(
    sampler: &Value,
    state: Option<&[u8]>,
) -> Result<Vec<f32>, InstrumentError> {
    sampler::read_parameter_values(sampler, state)
}

pub fn sampler_control_state(
    sampler: &Value,
    state: &[u8],
    index: usize,
    value: f32,
) -> Result<Vec<u8>, InstrumentError> {
    sampler::parameter_state(sampler, Some(state), None, Some((index, value)))
}

/// Reads the effective controls from a Sampler DTO that has no binary state.
/// The caller passes the nested `sampler` object. Asset resolution is independent.
pub fn sampler_parameter_values(sampler: &Value) -> Result<Vec<f32>, InstrumentError> {
    sampler::read_parameter_values(sampler, None)
}

/// Resolve legacy inline Grain controls over the binary state, as in playback.
pub fn grain_controls(sampler: &Value, state: Option<&[u8]>) -> Result<Vec<f32>, InstrumentError> {
    Ok(grain::Grain::parameters(sampler, state)?.to_vec())
}

pub fn grain_parameter_state(sampler: &Value, state: &[u8]) -> Result<Vec<u8>, InstrumentError> {
    let values = grain::Grain::parameters(sampler, Some(state))?;
    Ok(values.into_iter().flat_map(f32::to_le_bytes).collect())
}

/// Capture the effective Sampler program and normalized controls.
pub fn capture_sampler_state(
    doc: &ProjectDocument,
    instrument: &Value,
) -> Result<Vec<u8>, InstrumentError> {
    let state = load_state(doc, instrument)?;
    sampler::parameter_state(&instrument["sampler"], state.as_deref(), None, None)
}

/// Restore a Sampler program. An edit-state blob without parameter words keeps current controls.
pub fn restored_sampler_state(
    doc: &ProjectDocument,
    instrument: &Value,
    incoming: &[u8],
) -> Result<Vec<u8>, InstrumentError> {
    let state = load_state(doc, instrument)?;
    sampler::parameter_state(
        &instrument["sampler"],
        state.as_deref(),
        Some(incoming),
        None,
    )
}

/// Reads the normalized controls of a supported native instrument.
pub fn parameter_values(kind: i32, state: Option<&[u8]>) -> Result<Vec<f32>, InstrumentError> {
    if kind == sampler::REGISTRATION.kind {
        return sampler::read_parameter_values(&Value::Null, state);
    }
    if kind == twin::REGISTRATION.kind {
        return twin::authoring::parameter_values(state);
    }
    if kind == rhythm::REGISTRATION.kind {
        return rhythm::parameter_values(state);
    }
    let registration = float_state_registration(kind)?;
    let (state, _) = parameter_state(kind, state)?;
    let mut values = registration
        .parameters
        .iter()
        .map(|parameter| parameter.default)
        .collect::<Vec<_>>();
    decode_params(state, &mut values, true)?;
    Ok(values)
}

/// Preview authored modulation without changing the renderer's playhead or parameter state.
pub fn instrument_lfo_preview(
    doc: &ProjectDocument,
    instrument: &Value,
    state: Option<&[u8]>,
    address: [usize; 3],
    live: Option<LfoPlayback>,
    output: &mut [f32],
) -> Result<(usize, LfoPlayback), InstrumentError> {
    let kind = read_kind(instrument)?;
    if kind == i64::from(keys::REGISTRATION.kind) {
        return Ok(keys::lfo_preview(address, live, output));
    }
    let loaded;
    let state = if let Some(state) = state {
        Some(state)
    } else {
        loaded = load_state(doc, instrument)?;
        loaded.as_deref()
    };
    let count = match kind {
        1 if address == [0, 0, 0] => {
            return sampler::lfo_preview(&instrument["sampler"], state, live, output);
        }
        kind if kind == i64::from(twin::REGISTRATION.kind) => {
            twin::lfo_preview(state, address, live, output)
        }
        kind if kind == i64::from(aurora::REGISTRATION.kind) => {
            aurora::lfo_preview(state, address, output)
        }
        _ => Ok(0),
    }?;
    Ok((count, live.unwrap_or_default()))
}

/// Draw the selected Twin modulation effect using its saved type, rate and depth.
pub fn instrument_mod_fx_preview(
    doc: &ProjectDocument,
    instrument: &Value,
    state: Option<&[u8]>,
    part: usize,
    side: usize,
    output: &mut [[f32; 3]],
) -> Result<usize, InstrumentError> {
    if read_kind(instrument)? != i64::from(twin::REGISTRATION.kind) {
        return Ok(0);
    }
    let loaded;
    let state = if let Some(state) = state {
        Some(state)
    } else {
        loaded = load_state(doc, instrument)?;
        loaded.as_deref()
    };
    twin::mod_fx_preview(state, part, side, output)
}

/// True if prepared graphs can transfer held voices for compatible control edits.
pub fn supports_control_edits(kind: i32) -> bool {
    matches!(kind, 0..=2 | 5..=18)
}

/// Validate the state portion of an otherwise identical track instrument on the control thread.
pub fn compatible_control_edit(
    kind: i32,
    before: (&ProjectDocument, &Value),
    after: (&ProjectDocument, &Value),
) -> Result<bool, InstrumentError> {
    if !supports_control_edits(kind) {
        return Ok(false);
    }
    let old = load_state(before.0, before.1)?;
    let next = load_state(after.0, after.1)?;
    compatible_state_edit(kind, (before.1, old.as_deref()), (after.1, next.as_deref()))
}

/// The same check for state bytes that the caller has read, such as those of a rack chain.
pub fn compatible_state_edit(
    kind: i32,
    before: (&Value, Option<&[u8]>),
    after: (&Value, Option<&[u8]>),
) -> Result<bool, InstrumentError> {
    if !supports_control_edits(kind) {
        return Ok(false);
    }
    let (old, next) = (before.1, after.1);
    if kind == twin::REGISTRATION.kind {
        return twin_authoring::same_patterns(old, next);
    }
    if kind == rhythm::REGISTRATION.kind {
        if before.0["voiceSamples"] != after.0["voiceSamples"] {
            return Ok(false);
        }
        return rhythm::compatible_control_edit(old, next);
    }
    let (old, next) = if kind == sampler::REGISTRATION.kind {
        let sampler = |node: &Value, bytes: Option<&[u8]>| {
            let data = &node["sampler"];
            sampler::read_program(
                data,
                bytes,
                data["sample"].as_str().is_some_and(|path| !path.is_empty()),
            )
        };
        let (program, values) = sampler(before.0, old)?;
        let (new_program, new_values) = sampler(after.0, next)?;
        if program != new_program {
            return Ok(false);
        }
        (values.to_vec(), new_values.to_vec())
    } else if kind == grain::REGISTRATION.kind {
        (
            grain_controls(&before.0["sampler"], old)?,
            grain_controls(&after.0["sampler"], next)?,
        )
    } else {
        if parameter_state(kind, old)?.1 != parameter_state(kind, next)?.1 {
            return Ok(false);
        }
        (parameter_values(kind, old)?, parameter_values(kind, next)?)
    };
    Ok(old.iter().zip(next).enumerate().all(|(index, (&a, b))| {
        a == b
            || named_automation_parameter(kind, index).is_some()
            || is_view_parameter(kind, index)
    }))
}

/// Resolves a project's instrument state and reads its normalized controls.
/// Pass the nested instrument object from the manifest.
pub fn read_parameter_values(
    doc: &ProjectDocument,
    instrument: &Value,
) -> Result<Vec<f32>, InstrumentError> {
    let kind = read_kind(instrument)?;
    let kind = i32::try_from(kind).map_err(|_| InstrumentError::UnsupportedKind(kind))?;
    let state = load_state(doc, instrument)?;
    if kind == sampler::REGISTRATION.kind {
        return sampler::read_parameter_values(&instrument["sampler"], state.as_deref());
    }
    if kind == grain::REGISTRATION.kind {
        return grain_controls(&instrument["sampler"], state.as_deref());
    }
    parameter_values(kind, state.as_deref())
}

/// Edits one normalized control in Nota's native state. The original prefix is
/// preserved byte for byte around the edit. Missing prefix entries use defaults.
pub fn with_parameter_value(
    kind: i32,
    state: Option<&[u8]>,
    index: usize,
    value: f32,
) -> Result<Vec<u8>, InstrumentError> {
    if !(0.0..=1.0).contains(&value) {
        return Err(InstrumentError::Invalid("parameter out of range"));
    }
    if kind == sampler::REGISTRATION.kind {
        return sampler::parameter_state(&Value::Null, state, None, Some((index, value)));
    }
    if kind == twin::REGISTRATION.kind {
        return twin::authoring::TwinProgram::read(state)?.with_parameter_value(index, value);
    }
    if kind == rhythm::REGISTRATION.kind {
        return rhythm::with_parameter_value(state, index, value);
    }
    let values = parameter_values(kind, state)?;
    if index >= values.len() {
        return Err(InstrumentError::Invalid("parameter index"));
    }
    let (prefix, suffix) = parameter_state(kind, state)?;
    let mut output = prefix.to_vec();
    for default in values.iter().take(index + 1).skip(output.len() / 4) {
        output.extend(default.to_le_bytes());
    }
    output[index * 4..(index + 1) * 4].copy_from_slice(&value.to_le_bytes());
    if kind == mosaic::REGISTRATION.kind {
        let mut container = b"MOSC\x01\x00\x00\x00".to_vec();
        container.extend((output.len() as u32 / 4).to_le_bytes());
        container.extend(output);
        container.extend((suffix.len() as u32).to_le_bytes());
        container.extend_from_slice(suffix);
        Ok(container)
    } else {
        output.extend_from_slice(suffix);
        Ok(output)
    }
}

fn parameter_state(kind: i32, state: Option<&[u8]>) -> Result<(&[u8], &[u8]), InstrumentError> {
    let state = state.unwrap_or_default();
    if kind == aurora::REGISTRATION.kind {
        aurora::split_parameter_state(state)
    } else if kind == mosaic::REGISTRATION.kind && !state.is_empty() {
        mosaic::read_state(state).map(|(params, text)| (params, text.as_bytes()))
    } else {
        Ok((state, &[]))
    }
}

fn float_state_registration(kind: i32) -> Result<Registration, InstrumentError> {
    match kind {
        0 => Ok(synth::REGISTRATION),
        2 => Ok(physical::REGISTRATION),
        5 => Ok(aurora::REGISTRATION),
        6 => Ok(volt::REGISTRATION),
        7 => Ok(bass::REGISTRATION),
        8 => Ok(pendulum::REGISTRATION),
        9 => Ok(operator::REGISTRATION),
        10 => Ok(grain::REGISTRATION),
        11 => Ok(flux::REGISTRATION),
        13 => Ok(monolith::REGISTRATION),
        14 => Ok(pentad::REGISTRATION),
        15 => Ok(consort::REGISTRATION),
        16 => Ok(keys::REGISTRATION),
        17 => Ok(mosaic::REGISTRATION),
        _ => Err(InstrumentError::Unsupported(
            "editing this instrument state",
        )),
    }
}

fn read_kind(instrument: &Value) -> Result<i64, InstrumentError> {
    if !instrument.is_null() && !instrument.is_object() {
        return Err(InstrumentError::Invalid("expected instrument object"));
    }
    Ok(optional(instrument, "kind", Value::as_i64)?.unwrap_or(0))
}

fn load_state(
    doc: &ProjectDocument,
    instrument: &Value,
) -> Result<Option<Vec<u8>>, InstrumentError> {
    load_saved(doc, instrument).map(|(state, _)| state)
}

/// The readable part of a song's saved state, and whether some of it is damaged.
fn load_saved(
    doc: &ProjectDocument,
    instrument: &Value,
) -> Result<(Option<Vec<u8>>, bool), InstrumentError> {
    let Some(path) =
        optional(instrument, "state", Value::as_str)?.filter(|value| !value.is_empty())
    else {
        return Ok((None, false));
    };
    if path.replace('\\', "/").starts_with("plugin-states/") && doc.lacks_state_file(path) {
        // Nota reads a missing file as no state (ProjectService.cs 1642-1646).
        return Ok((None, true));
    }
    let bytes = read_state(doc, path)?;
    let kind = i32::try_from(read_kind(instrument)?).unwrap_or(-1);
    let (bytes, damaged) = recovery::recovered(kind, bytes);
    Ok((Some(bytes).filter(|bytes| !bytes.is_empty()), damaged))
}

fn read_state(doc: &ProjectDocument, reference: &str) -> Result<Vec<u8>, InstrumentError> {
    let normalized = reference.replace('\\', "/");
    if !normalized.starts_with("plugin-states/") {
        return Err(InstrumentError::Invalid(
            "expected a bundle-relative plugin-states path",
        ));
    }
    if let Some(bytes) = doc.staged_plugin_bytes(reference) {
        return Ok(bytes.to_vec());
    }
    let path = doc.resolve_bundle_file(reference)?;
    const LIMIT: u64 = 128 * 1024 * 1024;
    let mut bytes = Vec::new();
    File::open(path)?.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(InstrumentError::Invalid(
            "instrument state exceeds maximum size",
        ));
    }
    Ok(bytes)
}

fn sample_audio(doc: &ProjectDocument, reference: &str) -> Result<Arc<Audio>, InstrumentError> {
    if let Some((audio, _)) = doc.resident_sample(std::path::Path::new(reference)) {
        return Ok(Arc::clone(audio));
    }
    Ok(Arc::new(Audio::read(&doc.resolve_sample(reference)?)?))
}

fn optional<'a, T>(
    value: &'a Value,
    key: &'static str,
    read: impl FnOnce(&'a Value) -> Option<T>,
) -> Result<Option<T>, InstrumentError> {
    match value.get(key).filter(|value| !value.is_null()) {
        Some(value) => read(value).map(Some).ok_or(InstrumentError::Invalid(key)),
        None => Ok(None),
    }
}

fn normalized(value: f64) -> Result<f32, InstrumentError> {
    if !value.is_finite() {
        return Err(InstrumentError::Invalid("non-finite parameter"));
    }
    Ok(value.clamp(0.0, 1.0) as f32)
}

/// The old state holds an append-only prefix of normalized little-endian floats.
fn decode_params(bytes: &[u8], values: &mut [f32], clamp: bool) -> Result<usize, InstrumentError> {
    if !bytes.len().is_multiple_of(4) || bytes.len() / 4 > values.len() {
        return Err(InstrumentError::Invalid("parameter state size"));
    }
    for (slot, bytes) in values.iter_mut().zip(bytes.chunks_exact(4)) {
        let value = f32::from_le_bytes(bytes.try_into().unwrap());
        if !clamp && !(0.0..=1.0).contains(&value) {
            return Err(InstrumentError::Invalid("parameter out of range"));
        }
        *slot = normalized(value.into())?;
    }
    Ok(bytes.len() / 4)
}
