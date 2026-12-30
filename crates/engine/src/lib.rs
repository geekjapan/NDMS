// SPDX-License-Identifier: AGPL-3.0-only
// Audio mixing, pan gains and clip playback adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

pub mod custom;
mod effect_observation;
mod effects;
pub use effect_observation::{
    ActionSender, EffectId, EffectObserver, EffectReadback, EffectTarget, EffectTouch,
};
pub use effects::InsertContinuation;
mod device_actions;
pub use device_actions::{BuiltinDeviceAction, BuiltinDeviceOutcome};
pub use ndms_effects::DeviceAction;
mod external_midi;
mod host_call;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
mod hosted;
mod instrument;
mod instrument_automation;
pub use external_midi::{
    ExpressionDimension, ExternalMidiClock, ExternalMidiLive, ExternalMidiOutput,
    MidiEvent as ExternalMidiEvent, MidiEventKind, PedalRoutes,
};
mod live_midi;
pub use instrument::{RoutedMidiCapture, RoutedMidiEvent};
pub use live_midi::{
    ControllerReceipts, InstrumentReadback, LIVE_MIDI_CAPACITY, LiveMidiError, LiveMidiEvent,
    LiveMidiKind, MidiWireEvent, TwinInput,
};
mod midi_automation;
mod midi_effects;
mod midi_keys;
pub use midi_keys::{ScaleSource, auto_shift_scale_source};
mod midi_preview;
pub use midi_effects::MidiEffectReadback;
pub use midi_preview::MidiPreview;
pub use ndms_midi_effects::{DeviceWrites, MIDI_SCOPE_CAPACITY, MidiEffectObserver};
mod loop_fade;
mod metronome;
mod modulation;
pub use metronome::{ClickDestination, ClickSounds, ClickVoice, HostClick};
pub use modulation::CvParameterObserver;
pub use ndms_transport::ClickAccent;
pub mod system_usage;
mod thread_clock;
pub use thread_clock::thread_cpu_nanos;
mod parallel;
mod parallel_schedule;
pub mod workgroup;
pub use parallel::{
    AnticipativeControl, AnticipativeMissPolicy, AnticipativeRenderStatus, AnticipativeRenderer,
    AnticipativeStats, HybridCounters, HybridObserver, HybridStatistics, ParallelCancellation,
    ParallelOfflineRenderer, ParallelRenderError, ParallelWorkerStats, RenderWorkers,
};
mod mixer_meter;
pub use mixer_meter::{MixerLevel, MixerMeterReader};
pub mod freeze_blob;
mod prepare;
pub use prepare::{FrozenPlaybackSource, FrozenPlaybackSources};
mod rack;
mod rack_observation;
mod routing_activity;
pub use rack_observation::{RackAddress, RackObserver};
pub use routing_activity::{
    ActivityEndpoint, ActivityStripPlan, MixerPeaks, RoutingActivityPlan, RoutingActivityReadback,
    RoutingActivityRequest, RoutingEndpointSerials,
};
mod session_playback;
mod skipped;
mod stereo_measure;
pub use stereo_measure::{StereoMaster, StereoMeasure, StereoMeasureGate, StereoReadback};
mod streaming;
mod warp_store;
pub use warp_store::WarpStore;

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub mod release_diagnostics;
pub use streaming::{
    MAX_STREAMED_CLIPS, StreamingCancellation, StreamingObserver, StreamingPolicy, StreamingStats,
};

use std::{
    collections::{BTreeMap, TryReserveError},
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{custom::CustomPrograms, effects::Effects, modulation::Modulation};
use ndms_clip::Clip;
pub use ndms_mixer::{
    Automation as MixerAutomation, AutomationError, MixTarget, NodeId, PanLaw,
    compensation_delay_selftest,
    modulation::{
        Kind as CvModulatorKind, Modulator as CvModulator, SCOPE_CAPACITY, ScopeObserver,
        ScopeSample, ScopeTrace, ValueObserver, scope_trace,
    },
};
use ndms_mixer::{AuxInput, Mixer, MixerError};

/// Decode a fader curve without preparing audio or opening project assets.
pub fn prepare_mixer_automation(
    manifest: &serde_json::Value,
    target: MixTarget,
) -> Result<MixerAutomation, RenderError> {
    Ok(Mixer::prepare_track_automation(manifest, target)?)
}

/// Value of one saved lane at a beat, as playback reads it. None without points.
pub fn automation_value_at(lane: &serde_json::Value, beat: f64) -> Option<f32> {
    midi_preview::lane_curve(lane).map(|curve| curve.value_at(beat))
}

/// Upper bound for authored Master volume and transient Master fader touches.
pub const MAX_MASTER_VOLUME: f64 = 4.0;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub use ndms_racks::{HostedEffectAddress, HostedInstrumentAddress, RackControl};

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use hosted::HostedInserts;
#[cfg(not(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
)))]
type HostedInserts = ();
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub use hosted::{
    HostedContinuation, HostedInsertError, HostedNode, HostedOfflineRenderer, HostedTelemetry,
    PreparedHostedInsert, PreparedOfflineHostedInsert, PreparedOfflineRackEffect,
    PreparedOfflineRackInstrument,
};
use instrument::{MidiRender, PlayedInstrument, SessionClip};
use ndms_instruments::InstrumentError;
use ndms_media::{Audio, MediaError};
pub use ndms_midi::BendRoute;
use ndms_midi::MidiError;
use ndms_midi_effects::MidiEffectError;
use ndms_project::{ProjectDocument, ProjectError};
use ndms_transport::TimeError;
use streaming::StreamConfig;
use thiserror::Error;

pub use session_playback::{
    SceneClockChange, SceneError, SessionClock, SessionMeter, SessionObserver, SessionTransition,
    SlotCapture,
};

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("sample rate must be nonzero")]
    InvalidSampleRate,
    #[error(transparent)]
    Parallel(#[from] ParallelRenderError),
    #[error("render block size must be nonzero")]
    InvalidBlockSize,
    #[error("cannot allocate the offline output")]
    OutputAllocation(#[source] TryReserveError),
    #[error("invalid render setting: {0}")]
    InvalidSetting(String),
    #[error("{location} uses unsupported processing: {feature}")]
    Unsupported { location: String, feature: String },
    #[error("cannot resolve sample {reference:?}: {source}")]
    SampleReference {
        reference: String,
        #[source]
        source: ProjectError,
    },
    #[error("cannot decode sample {reference:?}: {source}")]
    SampleDecode {
        reference: String,
        #[source]
        source: MediaError,
    },
    #[error("{location} cannot be stretched: {reason}")]
    WarpStorage { location: String, reason: String },
    #[error("cannot start WAV streaming worker: {0}")]
    StreamWorker(#[source] std::io::Error),
    #[error("{0}")]
    Streaming(&'static str),
    #[error(transparent)]
    Tempo(#[from] TimeError),
    #[error(transparent)]
    Mixer(#[from] MixerError),
    #[error("cannot prepare frozen track audio: {0}")]
    FrozenAudio(#[source] MediaError),
    #[error(transparent)]
    Midi(#[from] MidiError),
    #[error("{location} cannot prepare MIDI effects: {source}")]
    MidiEffects {
        location: String,
        #[source]
        source: MidiEffectError,
    },
    #[error("{location} cannot prepare instrument: {source}")]
    Instrument {
        location: String,
        #[source]
        source: InstrumentError,
    },
    #[error("cannot allocate MIDI event buffers")]
    MidiAllocation(#[source] TryReserveError),
    #[error("MIDI processing exceeded its prepared event capacity")]
    MidiCapacity,
    #[error("{location} cannot prepare custom device: {source}")]
    Custom {
        location: String,
        #[source]
        source: custom::CustomError,
    },
    #[error("custom device fault during processing")]
    CustomFault,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    #[error(transparent)]
    Hosted(#[from] HostedInsertError),
    #[error("{location} cannot prepare rack: {source}")]
    Rack {
        location: String,
        #[source]
        source: ndms_racks::RackError,
    },
}

type Frame = [f32; 2];
pub type MonitorSource<'a> = dyn FnMut(usize, u64, &mut [Frame]) -> bool + 'a;
/// Maximum frames prepared for each device in a renderer mix block.
pub const MIX_FRAMES: usize = 256;

/// Readback handles that can be retained after the prepared renderer moves to audio.
pub struct ModulatorObservers {
    pub node: NodeId,
    pub id: i32,
    pub value: ValueObserver,
    pub scope: Option<ScopeObserver>,
}

/// Readback from an insert in a Rhythm voice effect slot.
pub struct RhythmObserver {
    pub track: usize,
    pub voice: usize,
    pub slot: usize,
    pub observer: ndms_effects::EffectObserver,
    pub actions: Option<ndms_effects::ActionSender>,
}

/// An in-place control change to a leaf in a sample-aligned graph.
#[derive(Clone, Copy)]
pub struct InstrumentParameterEdit {
    pub track: usize,
    pub index: usize,
    pub value: f32,
}

/// Connects one authorized hardware channel pick to a stable track in a live graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct HardwareMonitorRoute {
    pub track_id: u64,
    pub first_channel: u16,
    pub width: u8,
}

/// What sets the tempo of a graph.
#[derive(Clone, Copy, PartialEq)]
enum TempoLead {
    Project,
    /// A manual tempo over the Tempo lane.
    Hand,
    /// The lane again, from the graph that ends a manual tempo.
    Released,
}

/// A prepared arrangement renderer. Build and drop it on the control thread.
pub struct Renderer {
    sample_rate: f64,
    position: u64,
    /// Frames of the host callback not yet rendered, when it arrives in shorter spans.
    callback_left: usize,
    preview_frame: Option<u64>,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    hosted_clock: Option<Arc<hosted::HostedClock>>,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    tap_pipeline: Vec<usize>,
    #[cfg(unix)]
    audio_units: Vec<ndms_plugins::AudioUnitTarget>,
    bypass_fade_track: Option<usize>,
    duration: u64,
    insert_tail: u64,
    external_midi_clock: Option<(Arc<ExternalMidiClock>, bool)>,
    tracks: Vec<TrackSource>,
    silent_monitor_inputs: Vec<usize>,
    hardware_monitor_routes: Vec<(HardwareMonitorRoute, usize)>,
    hybrid: Option<parallel::HybridLease>,
    insert_waves: Option<effects::waves::Waves>,
    mixer: Mixer,
    effects: Effects,
    midi_cc: Vec<Vec<midi_effects::CcRoute>>,
    modulation: Option<Modulation>,
    metronome: Option<Box<metronome::Metronome>>,
    click_sounds: ClickSounds,
    stopped_click: metronome::StoppedClick,
    tempo: ndms_transport::TempoMap,
    tempo_lead: TempoLead,
    midi: Option<MidiRender>,
    midi_preview: bool,
    faulted: bool,
    custom_fault: bool,
    loop_window: Option<prepare::LoopWindow>,
    loop_armed: bool,
    loop_fade: loop_fade::LoopFade,
    arrangement_running: bool,
    offline_pool: Option<Box<instrument::offline::OfflinePool>>,
    session_audio: Option<Vec<Vec<SessionClip>>>,
    session_clock_conflict: bool,
    streams: Option<streaming::Streams>,
    streaming_observer: StreamingObserver,
    silent_clips: Vec<String>,
    stereo: Option<Arc<StereoReadback>>,
    track_peaks: Option<Arc<MixerPeaks>>,
    mixer_meter: Option<mixer_meter::MixerMeterTap>,
    routing_activity: Option<routing_activity::RoutingRenderActivity>,
    skipped: Vec<String>,
}

impl fmt::Debug for Renderer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Renderer")
            .field("sample_rate", &self.sample_rate)
            .field("position", &self.position)
            .field("duration", &self.duration)
            .field("faulted", &self.faulted)
            .finish_non_exhaustive()
    }
}

/// Keep the start of a long warped loop, where its reads jump back to.
fn prime_loop_head(streams: &streaming::Streams, clip: &Clip) -> Result<(), RenderError> {
    if let Some((pages, window)) = clip.loop_head_window(MIX_FRAMES) {
        let window = pages.preroll_window(window);
        pages.keep_head(window);
        streams.prefill(pages, window)?;
    }
    Ok(())
}

/// Control-side preparation primitives used by the deferred warp coordinator.
pub mod warp_preparation {
    pub use ndms_clip::has_warp_geometry;
    pub use ndms_clip::{
        Clip, ClipError, ClipTempo, WarpActivation, WarpCache, WarpPcm, WarpRequest, WarpWork,
    };
}

/// What a seek leaves sounding.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Keep {
    Nothing,
    Effects,
    Voices,
}

/// Address of an arrangement clip or a Session cell in the document being prepared.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum WarpClipId {
    Arrangement { track: usize, clip: usize },
    Session { track: usize, scene: usize },
}

/// Supply a cache during control-side graph construction.
pub trait WarpCacheProvider {
    fn cache(
        &mut self,
        id: WarpClipId,
        path: &std::path::Path,
        request: ndms_clip::WarpRequest,
    ) -> Result<Option<ndms_clip::WarpCache>, ndms_clip::ClipError>;
}

/// What a host keeps between the live graphs that it prepares.
#[derive(Clone, Copy, Default)]
pub struct LiveSources<'a> {
    pub mosaic: Option<&'a ndms_instruments::MosaicLoader>,
    pub warps: Option<&'a WarpStore>,
}

impl<'a> From<Option<&'a ndms_instruments::MosaicLoader>> for LiveSources<'a> {
    fn from(mosaic: Option<&'a ndms_instruments::MosaicLoader>) -> Self {
        Self {
            mosaic,
            warps: None,
        }
    }
}

impl Renderer {
    /// Clips left silent because there was no room for their stretched audio, with the reason.
    pub fn silent_clips(&self) -> &[String] {
        &self.silent_clips
    }

    /// Returns the last automation value written to an addressed audio rack child.
    pub fn applied_rack_parameter(
        &self,
        id: ndms_mixer::EffectId,
        child: (usize, usize),
        parameter: u32,
    ) -> Option<f32> {
        self.effects.applied_rack_parameter(id, child, parameter)
    }

    /// Resolve assets, decode PCM and validate the arrangement before processing starts.
    pub fn prepare(
        doc: &ProjectDocument,
        sample_rate: impl Into<f64>,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_custom(doc, sample_rate, &CustomPrograms::default())
    }

    /// Resolve custom device identities against programs independently approved by the host.
    pub fn prepare_with_custom(
        doc: &ProjectDocument,
        sample_rate: impl Into<f64>,
        custom: &CustomPrograms,
    ) -> Result<Self, RenderError> {
        prepare::renderer(
            doc,
            sample_rate,
            BTreeMap::new(),
            HostedInserts::default(),
            custom,
            StreamConfig::default(),
            prepare::RenderMode::Song(None),
        )
    }

    /// Prepare a graph that the caller renders in blocks and stops itself, so a latched MIDI
    /// effect needs no known end. Unless `rolling`, built-in instruments hear a stopped transport
    /// and add no pattern of their own; MIDI effects and devices always run (Audition.cpp 270-300).
    pub fn prepare_audition(
        doc: &ProjectDocument,
        sample_rate: u32,
        rolling: bool,
    ) -> Result<Self, RenderError> {
        let mut renderer = prepare::renderer(
            doc,
            sample_rate,
            BTreeMap::new(),
            HostedInserts::default(),
            &CustomPrograms::default(),
            StreamConfig::default(),
            prepare::RenderMode::BoundedAudition,
        )?;
        if let Some(midi) = &mut renderer.midi {
            midi.instruments_idle = !rolling;
        }
        Ok(renderer)
    }

    /// Fill a fixed preview buffer without waiting for a latched MIDI effect to end.
    /// Returns false on cancellation. Discard the partial buffer in that case.
    pub fn render_audition(
        doc: &ProjectDocument,
        sample_rate: u32,
        output: &mut [Frame],
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<bool, RenderError> {
        if cancelled() {
            return Ok(false);
        }
        let mut renderer = Self::prepare_audition(doc, sample_rate, true)?;
        for block in output.chunks_mut(128) {
            if cancelled() {
                return Ok(false);
            }
            renderer.process_offline(block)?;
        }
        Ok(true)
    }

    /// Prepare an arrangement graph with an explicit sample storage policy.
    pub fn prepare_with_streaming(
        doc: &ProjectDocument,
        sample_rate: impl Into<f64>,
        policy: StreamingPolicy,
    ) -> Result<Self, RenderError> {
        prepare::renderer(
            doc,
            sample_rate,
            BTreeMap::new(),
            HostedInserts::default(),
            &CustomPrograms::default(),
            StreamConfig {
                default: policy,
                overrides: None,
            },
            prepare::RenderMode::Song(None),
        )
    }

    /// Resolve individual storage choices before applying the fallback policy.
    /// Keys are paths returned by `ProjectDocument::resolve_sample`.
    pub fn prepare_with_streaming_overrides(
        doc: &ProjectDocument,
        sample_rate: u32,
        fallback: StreamingPolicy,
        overrides: &BTreeMap<PathBuf, StreamingPolicy>,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_sources(
            doc,
            sample_rate,
            [],
            &CustomPrograms::default(),
            fallback,
            overrides,
        )
    }

    /// Compose per-path storage, frozen PCM and independently authorized custom programs.
    /// Frozen captures are anchored at zero with cumulative latency in render-rate frames.
    pub fn prepare_with_sources(
        doc: &ProjectDocument,
        sample_rate: u32,
        frozen: impl IntoIterator<Item = (usize, Arc<Audio>, usize)>,
        custom: &CustomPrograms,
        fallback: StreamingPolicy,
        overrides: &BTreeMap<PathBuf, StreamingPolicy>,
    ) -> Result<Self, RenderError> {
        Self::prepare_sources(doc, sample_rate, frozen, custom, fallback, overrides, None)
    }

    /// Prepare graph topology and clip geometry with externally managed warp caches.
    /// Pass (track, PCM, latency in frames) tuples or saved [FrozenPlaybackSources].
    pub fn prepare_with_warp(
        doc: &ProjectDocument,
        sample_rate: impl Into<f64>,
        frozen: impl Into<FrozenPlaybackSources>,
        custom: &CustomPrograms,
        fallback: StreamingPolicy,
        overrides: &BTreeMap<PathBuf, StreamingPolicy>,
        provider: &mut dyn WarpCacheProvider,
    ) -> Result<Self, RenderError> {
        Self::prepare_sources(
            doc,
            sample_rate,
            frozen.into().0,
            custom,
            fallback,
            overrides,
            Some(provider),
        )
    }

    fn prepare_sources<L: Into<Option<usize>>>(
        doc: &ProjectDocument,
        sample_rate: impl Into<f64>,
        frozen: impl IntoIterator<Item = (usize, impl Into<prepare::FrozenAudio>, L)>,
        custom: &CustomPrograms,
        fallback: StreamingPolicy,
        overrides: &BTreeMap<PathBuf, StreamingPolicy>,
        warp: Option<&mut dyn WarpCacheProvider>,
    ) -> Result<Self, RenderError> {
        prepare::renderer(
            doc,
            sample_rate,
            prepare::frozen_tracks(frozen)?,
            HostedInserts::default(),
            custom,
            StreamConfig {
                default: fallback,
                overrides: Some(overrides),
            },
            prepare::RenderMode::Song(warp),
        )
    }

    /// Build a live graph using only the explicitly supplied, already-opened endpoints.
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub fn prepare_with_hosted_inserts(
        doc: &ProjectDocument,
        rate: u32,
        inserts: Vec<PreparedHostedInsert>,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_hosted_inserts_and_custom(doc, rate, inserts, &CustomPrograms::default())
    }

    /// Assemble a realtime graph from already-opened hosts and independently approved programs.
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub fn prepare_with_hosted_inserts_and_custom(
        doc: &ProjectDocument,
        rate: u32,
        inserts: Vec<PreparedHostedInsert>,
        custom: &CustomPrograms,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_hosted_sources(doc, rate, inserts, custom, StreamingPolicy::Memory)
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub fn prepare_with_hosted_sources(
        doc: &ProjectDocument,
        rate: u32,
        inserts: Vec<PreparedHostedInsert>,
        custom: &CustomPrograms,
        policy: StreamingPolicy,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_hosted_and_frozen(doc, rate, inserts, custom, policy, [])
    }

    /// Build a live graph while approved rack children are still loading.
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub fn prepare_with_loading_hosted_sources(
        doc: &ProjectDocument,
        rate: u32,
        inserts: Vec<PreparedHostedInsert>,
        custom: &CustomPrograms,
        policy: StreamingPolicy,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_mosaic_loading(doc, rate, inserts, custom, policy, None)
    }

    /// Build a live or validation graph on the host's preparation thread.
    /// The renderer only becomes available once all its Mosaic jobs have finished.
    pub fn prepare_with_mosaic_loading<'a>(
        doc: &ProjectDocument,
        rate: u32,
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        inserts: Vec<PreparedHostedInsert>,
        custom: &CustomPrograms,
        policy: StreamingPolicy,
        sources: impl Into<LiveSources<'a>>,
    ) -> Result<Self, RenderError> {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        let hosted = {
            let mut hosted = HostedInserts::bind(doc, f64::from(rate), inserts)?;
            hosted.allow_unavailable_rack_children = true;
            hosted
        };
        prepare::renderer(
            doc,
            rate,
            BTreeMap::new(),
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            hosted,
            #[cfg(not(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            )))]
            (),
            custom,
            StreamConfig {
                default: policy,
                overrides: None,
            },
            prepare::RenderMode::Live(sources.into()),
        )
    }

    /// Frozen tracks already contain their inserts. Supply live bindings only for the other tracks.
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub fn prepare_with_hosted_and_frozen(
        doc: &ProjectDocument,
        rate: u32,
        inserts: Vec<PreparedHostedInsert>,
        custom: &CustomPrograms,
        policy: StreamingPolicy,
        frozen: impl Into<FrozenPlaybackSources>,
    ) -> Result<Self, RenderError> {
        let hosted = HostedInserts::bind(doc, f64::from(rate), inserts)?;
        Self::prepare_hosted(doc, rate, hosted, custom, policy, frozen)
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn prepare_hosted(
        doc: &ProjectDocument,
        rate: impl Into<f64>,
        hosted: HostedInserts,
        custom: &CustomPrograms,
        policy: StreamingPolicy,
        frozen: impl Into<FrozenPlaybackSources>,
    ) -> Result<Self, RenderError> {
        prepare::renderer(
            doc,
            rate,
            prepare::frozen_tracks(frozen.into().0)?,
            hosted,
            custom,
            StreamConfig {
                default: policy,
                overrides: None,
            },
            prepare::RenderMode::Song(None),
        )
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub fn hosted_telemetry(&self) -> HostedTelemetry {
        let mut telemetry = self.effects.hosted_telemetry();
        for source in &self.tracks {
            if let TrackSource::Instrument(source) = source {
                match &source.instrument {
                    rack::TrackInstrument::Hosted(hosted) => telemetry.merge(hosted.telemetry()),
                    rack::TrackInstrument::Rack(rack, _) => {
                        telemetry.merge(rack.hosted_telemetry())
                    }
                    _ => {}
                }
            }
        }
        telemetry
    }

    /// Simulated callbacks have no device deadline. Let each one wait for the replies of its
    /// hosted plug-ins, for `limit` at most, instead of a share of the callback period.
    #[doc(hidden)]
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub fn wait_for_hosted_replies(&mut self, limit: std::time::Duration) {
        if let Some(clock) = &self.hosted_clock {
            clock.wait_for_replies(limit);
        }
    }

    /// Wait for direct hosted effects between whole-tile simulated callbacks.
    #[doc(hidden)]
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub fn wait_for_pending_hosted_insert_wet(
        &mut self,
        deadline: std::time::Instant,
    ) -> Result<(), String> {
        self.effects.wait_for_pending_hosted_insert_wet(deadline)
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn take_hosted_error(&mut self) -> Option<ndms_plugins::PluginError> {
        self.effects.take_hosted_error().or_else(|| {
            self.tracks.iter_mut().find_map(|source| match source {
                TrackSource::Instrument(source) => match &mut source.instrument {
                    rack::TrackInstrument::Hosted(hosted) => hosted.take_error(),
                    _ => None,
                },
                _ => None,
            })
        })
    }

    /// Replace a track's pre-fader signal with frozen PCM beginning at frame zero.
    pub fn prepare_frozen(
        doc: &ProjectDocument,
        sample_rate: u32,
        track: usize,
        audio: Arc<Audio>,
    ) -> Result<Self, RenderError> {
        Self::prepare_frozen_tracks(doc, sample_rate, [(track, audio)])
    }

    /// Replace the selected tracks' post-insert, pre-fader signals with PCM from frame zero.
    pub fn prepare_frozen_tracks(
        doc: &ProjectDocument,
        sample_rate: u32,
        frozen: impl IntoIterator<Item = (usize, Arc<Audio>)>,
    ) -> Result<Self, RenderError> {
        Self::prepare_sources(
            doc,
            sample_rate,
            frozen
                .into_iter()
                .map(|(track, audio)| (track, audio, None)),
            &CustomPrograms::default(),
            StreamingPolicy::Memory,
            &BTreeMap::new(),
            None,
        )
    }

    /// Replay PCM whose cumulative latency is already baked into the capture.
    /// Supply latency in frames at the renderer sample rate.
    pub fn prepare_frozen_tracks_with_latency(
        doc: &ProjectDocument,
        sample_rate: u32,
        frozen: impl IntoIterator<Item = (usize, Arc<Audio>, usize)>,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_sources(
            doc,
            sample_rate,
            frozen,
            &CustomPrograms::default(),
            StreamingPolicy::Memory,
            &BTreeMap::new(),
        )
    }

    /// Silence these raw sources in this live graph to prevent Master feedback.
    pub fn silence_master_monitor_inputs(&mut self, mut tracks: Vec<usize>) {
        tracks.sort_unstable();
        self.silent_monitor_inputs = tracks;
    }

    pub fn set_hardware_monitor_routes(&mut self, mut routes: Vec<(HardwareMonitorRoute, usize)>) {
        routes.sort_unstable();
        self.hardware_monitor_routes = routes;
    }

    pub fn hardware_monitor_track(&self, route: HardwareMonitorRoute) -> Option<usize> {
        self.hardware_monitor_routes
            .binary_search_by_key(&route, |&(route, _)| route)
            .ok()
            .map(|index| self.hardware_monitor_routes[index].1)
    }

    /// Overwrite the output and advance the playhead without allocating or performing I/O.
    pub fn process(&mut self, output: &mut [[f32; 2]]) {
        self.process_outputs(output, None, (|_, _, _| {}, |_, _, _| {}), |_| {});
    }

    pub fn process_with_cue(
        &mut self,
        main: &mut [[f32; 2]],
        cue: &mut [[f32; 2]],
    ) -> Result<(), RenderError> {
        if main.len() != cue.len() {
            return Err(RenderError::InvalidSetting(
                "Main and Cue lengths must match".into(),
            ));
        }
        self.process_outputs(main, Some(cue), (|_, _, _| {}, |_, _, _| {}), |_| {});
        self.check_fault()
    }

    /// Advance the same renderer and capture a track after its inserts, before its volume/pan.
    pub fn process_track_tap(
        &mut self,
        output: &mut [[f32; 2]],
        track: usize,
        tap: &mut [[f32; 2]],
    ) -> Result<(), RenderError> {
        if track >= self.tracks.len() || output.len() != tap.len() {
            return Err(RenderError::InvalidSetting(
                "invalid track or tap buffer length".into(),
            ));
        }
        let mut written = 0;
        self.process_outputs(
            output,
            None,
            (
                |node, _, block: &[Frame]| {
                    if node == NodeId::Track(track) {
                        tap[written..][..block.len()].copy_from_slice(block);
                        written += block.len();
                    }
                },
                |_, _, _| {},
            ),
            |_| {},
        );
        if self.faulted() {
            tap.fill([0.0; 2]);
        }
        self.check_fault()
    }

    /// A capacity fault silences output until the next seek or prepared graph.
    pub fn faulted(&self) -> bool {
        self.faulted
    }

    fn check_fault(&self) -> Result<(), RenderError> {
        if self.custom_fault {
            Err(RenderError::CustomFault)
        } else if self.faulted {
            Err(RenderError::MidiCapacity)
        } else {
            Ok(())
        }
    }

    /// Render Main and report playhead-absolute Session slot changes.
    pub fn process_with_session_changes(
        &mut self,
        output: &mut [[f32; 2]],
        emit: impl FnMut(SessionTransition),
    ) {
        self.process_with_session_observer(output, emit);
    }

    /// Report applied Scene tempo and slot changes while retaining Main's dry bypass.
    pub fn process_with_session_observer(
        &mut self,
        output: &mut [Frame],
        emit: impl SessionObserver,
    ) {
        self.process_outputs(output, None, (|_, _, _| {}, |_, _, _| {}), emit);
    }

    fn process_outputs(
        &mut self,
        output: &mut [Frame],
        cue: Option<&mut [Frame]>,
        observers: (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
        ),
        emit: impl SessionObserver,
    ) {
        self.process_segments(output, cue, observers, emit, None, (None, false));
    }

    fn process_segments(
        &mut self,
        output: &mut [Frame],
        mut cue: Option<&mut [Frame]>,
        (mut tap, mut meter): (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
        ),
        mut emit: impl SessionObserver,
        preview_position: Option<u64>,
        (mut monitor, offline): (Option<&mut MonitorSource<'_>>, bool),
    ) {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        let _hosted_span = self
            .hosted_clock
            .as_ref()
            .filter(|_| !offline && !output.is_empty())
            .and_then(|clock| clock.begin_span(output.len()));
        if let Some(waves) = &mut self.insert_waves {
            waves.span(output.len(), self.sample_rate);
        }
        if self.callback_left == 0 {
            self.begin_call(output.len());
        }
        let callback = std::mem::take(&mut self.callback_left).max(output.len());
        self.callback_left = callback - output.len();
        let preview = preview_position.is_some();
        if let Some(midi) = &mut self.midi {
            midi.begin_live_block(self.position, preview_position, &self.tracks);
        }
        if !preview {
            self.preview_frame = None;
            self.mixer.hold_automation_at(None);
        }
        self.custom_fault = false;
        self.effects
            .set_render_mode(self.position, preview_position, offline);
        if !output.is_empty()
            && let Some(track) = self.bypass_fade_track.take()
            && let TrackSource::Instrument(source) = &mut self.tracks[track]
        {
            source.begin_bypass_fade(output.len());
        }
        if let Some(activity) = &mut self.routing_activity {
            let stamp = activity.begin(output.len(), self.sample_rate);
            if let Some(block) = stamp {
                self.measure_racks(block);
            }
        }
        let player = !preview && self.midi.as_ref().is_some_and(MidiRender::uses_player);
        // Post-FX MIDI wires are produced once per span, before the mixer pulls sources.
        // Instrument parts keep one span for the keys that read their previous block.
        let split_spans = output.len() > MIX_FRAMES
            && (self.mixer.loops_part_keys()
                || self.midi.as_ref().is_some_and(MidiRender::has_routes));
        if self.modulation.is_none()
            && !split_spans
            && (self.hybrid.is_none() || output.len() <= MIX_FRAMES)
            && (preview
                || (self.metronome.is_none()
                    && !self.loop_armed
                    && !self.loop_fade.is_active()
                    && !player))
        {
            self.begin_segment(callback, callback);
            self.render_span(output, cue, (tap, meter), preview, monitor);
            if let Some(activity) = &self.routing_activity {
                activity.block().finish(output);
            }
            if let Some(stereo) = &self.stereo {
                stereo.observe_internal_master(output, self.sample_rate);
            }
            return;
        }
        self.mixer.begin_callback(output.len());
        let mut cursor = 0;
        while cursor < output.len() {
            let mut segment = callback - cursor;
            if !preview
                && let Some(window) = &self.loop_window
                && self.loop_armed
            {
                segment = segment.min(
                    (window.end_frame(self.tempo.sample_phase()) - self.position)
                        .min(usize::MAX as u64) as usize,
                );
            }
            let mut frames = segment.min(output.len() - cursor).min(MIX_FRAMES);
            let mut control = segment;
            if let Some(modulation) = &mut self.modulation {
                frames = modulation.begin(
                    self.position,
                    (segment, frames),
                    (&self.tempo, !preview),
                    self.sample_rate,
                    &mut self.effects,
                    &mut self.tracks,
                );
                control = control.min(modulation.interval_left().unwrap_or(usize::MAX));
            }
            self.begin_segment(segment, control);
            if !preview
                && !self.faulted()
                && let Some(midi) = &mut self.midi
            {
                midi.update_articulation_gates(&self.mixer);
                self.faulted |= !midi.schedule(
                    (self.position, frames as u32),
                    &self.tempo,
                    self.sample_rate,
                    &mut emit,
                );
                if offline
                    && let (Some(streams), Some(slots)) = (&self.streams, &self.session_audio)
                {
                    self.faulted |= midi.preload_slot_audio(streams, slots).is_err();
                }
            }
            let end = cursor + frames;
            self.render_span(
                &mut output[cursor..end],
                cue.as_deref_mut().map(|cue| &mut cue[cursor..end]),
                (&mut tap, &mut meter),
                preview,
                monitor.as_deref_mut(),
            );
            if let Some(midi) = &mut self.midi {
                if !preview {
                    midi.finish_block();
                }
                midi.routed_capture.frames =
                    midi.routed_capture.frames.saturating_add(frames as u32);
            }
            if !preview
                && let Some(window) = &self.loop_window
                && self.loop_armed
                && self.position == window.end_frame(self.tempo.sample_phase())
            {
                if let Some(midi) = &mut self.midi
                    && midi.routed_capture.enabled()
                {
                    midi.routed_capture.wraps += 1;
                }
                let end_frame = self.position;
                self.wrap_to_loop_start();
                emit.wrapped(end_frame, self.position);
            }
            cursor = end;
        }
        if let Some(modulation) = &mut self.modulation
            && let Some(level) = modulation.level[self.tracks.len()].as_mut()
            && !output.is_empty()
        {
            *level = modulation::rms(output);
        }
        if let Some(activity) = &self.routing_activity {
            activity.block().finish(output);
        }
        if let Some(stereo) = &self.stereo {
            stereo.observe_internal_master(output, self.sample_rate);
        }
    }

    /// The host asks for this many frames, perhaps in shorter spans.
    fn begin_call(&mut self, frames: usize) {
        self.callback_left = frames;
        if let Some(midi) = &mut self.midi {
            midi.restart_segments();
        }
        if let Some(modulation) = &mut self.modulation {
            modulation.restart_segments();
        }
    }

    fn begin_segment(&mut self, frames: usize, control: usize) {
        self.effects.begin_segment(self.position, frames, control);
        let segment = self.effects.track_segment();
        if let Some(midi) = &mut self.midi {
            midi.begin_segment(self.position, segment.end);
        }
        for track in &mut self.tracks {
            if let TrackSource::Instrument(instrument) = track {
                instrument.segment = segment;
            }
        }
    }

    /// Complete a loop seam without releasing live-held notes or effect tails.
    pub fn wrap_to_loop_start(&mut self) {
        let Some(window) = &self.loop_window else {
            return;
        };
        self.loop_armed = true;
        let start = window.frames.start;
        let start_beat = window.beats[0];
        let old_beat = self
            .tempo
            .beat_at_sample(self.position as f64, self.sample_rate);
        let phase = window.start_phase;
        if self.midi.as_mut().is_some_and(|midi| {
            midi.wrap_session(start, phase) || midi.retain_midi_on_wrap(start, phase, self.position)
        }) {
            self.time_jump(start_beat - old_beat);
        } else {
            for track in &mut self.tracks {
                if let TrackSource::Instrument(source) = track {
                    source.reset_at_loop_boundary();
                }
            }
            if let Some(midi) = &mut self.midi {
                midi.seek(start, phase, false, false);
            }
        }
        if let Some(modulation) = &mut self.modulation {
            modulation.chase();
        }
        if let Some(metronome) = &mut self.metronome {
            metronome.reset_pulse(start_beat, None);
        }
        self.loop_fade.wrap();
        self.position = start;
        self.set_sample_phase(phase);
        if let Some(midi) = &mut self.midi {
            midi.restart_segments();
        }
    }

    /// Move the beats that MIDI devices are waiting for along with the playhead's.
    fn time_jump(&mut self, beats: f64) {
        for track in &mut self.tracks {
            if let TrackSource::Instrument(source) = track {
                source.chain.time_jump(beats);
                source.instrument.midi_time_jump(beats);
            }
        }
    }

    /// Playback that resumes after a hold starts at full level, even inside a seam's fade.
    pub fn end_loop_fade(&mut self) {
        self.loop_fade.cancel();
    }

    fn render_span(
        &mut self,
        output: &mut [Frame],
        mut cue: Option<&mut [Frame]>,
        (tap, mut meter): (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
        ),
        preview: bool,
        mut monitor: Option<&mut MonitorSource<'_>>,
    ) {
        let start = self.position;
        let hybrid = &self.hybrid;
        let _request = hybrid
            .as_ref()
            .and_then(|cache| cache.begin_span(self, output.len(), preview));
        self.position = start.saturating_add(output.len() as u64);
        if let Some((clock, realtime)) = &self.external_midi_clock {
            clock.begin_span(start, output.len(), self.sample_rate, *realtime);
        }
        if !self.faulted() {
            let Self {
                mixer,
                effects,
                midi_cc,
                modulation,
                metronome,
                loop_window,
                loop_armed,
                loop_fade,
                click_sounds,
                stopped_click,
                stereo,
                track_peaks,
                mixer_meter,
                tracks,
                tempo,
                midi,
                sample_rate,
                faulted,
                custom_fault,
                arrangement_running,
                offline_pool,
                session_audio,
                silent_monitor_inputs,
                routing_activity,
                #[cfg(any(
                    unix,
                    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                ))]
                hosted_clock,
                ..
            } = self;
            let activity = routing_activity.as_ref().map(|activity| activity.block());
            let peaks = track_peaks
                .as_deref()
                .filter(|peaks| peaks.begin(output.len(), *sample_rate));
            if let Some(mixer_meter) = mixer_meter.as_mut() {
                mixer_meter.begin(output.len(), *sample_rate);
            }
            let mut insert_fault = false;
            let waves = &mut self.insert_waves;
            if let Some(waves) = waves {
                waves.reclaim(effects);
            }
            if let Some(pool) = offline_pool.as_mut() {
                let eligible =
                    !preview && monitor.is_none() && hybrid.is_none() && modulation.is_none();
                pool.begin(
                    mixer.independent_sources(),
                    tracks,
                    midi_cc,
                    midi.as_ref().filter(|_| eligible),
                );
            }
            let (mut levels, mut midi_signals) =
                modulation.as_mut().map_or((None, None), |modulation| {
                    (Some(&mut modulation.level), Some(&mut modulation.midi))
                });
            let clocks = if preview {
                &[][..]
            } else {
                midi.as_ref().map_or(&[][..], MidiRender::clocks)
            };
            let session_meter = midi.as_ref().and_then(|midi| midi.player.scene_meter());
            effects.set_session_meter(start, session_meter, clocks);
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            if let Some(clock) = hosted_clock {
                clock.set_scene_meter(session_meter);
            }
            let click = if preview {
                stopped_click.take(output.len())
            } else {
                metronome.as_mut().map(|metronome| {
                    metronome.render(
                        start,
                        output.len(),
                        tempo,
                        clocks,
                        session_meter,
                        click_sounds,
                    )
                })
            };
            let until_wrap = loop_window
                .as_ref()
                .filter(|_| *loop_armed)
                .map(|window| window.end_frame(tempo.sample_phase()).saturating_sub(start));
            let fade = (!preview)
                .then(|| loop_fade.gains(output.len(), until_wrap))
                .flatten();
            let aux = (click.is_some() || fade.is_some()).then(|| AuxInput {
                main_gain: fade,
                ..click.unwrap_or_default()
            });
            if let Some(midi) = midi.as_mut() {
                *faulted |= !midi.prepare_routed_events(
                    tracks,
                    tempo,
                    *sample_rate,
                    start,
                    (output.len(), activity),
                    &mut effects.midi_keys,
                );
            }
            let offline = effects.offline;
            mixer.process_insert_waves(
                start,
                output,
                (cue.as_deref_mut(), aux),
                (
                    tracks.as_mut_slice(),
                    |tracks, index, start, frames, instrument_key, rack_keys| {
                        if let (Some(pool), Some(midi)) = (offline_pool.as_mut(), midi.as_mut()) {
                            *faulted |= !pool.stage(
                                tracks,
                                midi,
                                tempo,
                                *sample_rate,
                                start,
                                (frames.len(), activity),
                            );
                        }
                        let (track, mut keys) =
                            keyed_source(tracks, index, instrument_key, rack_keys, start);
                        keys.offline = offline;
                        if keys.direct.is_none()
                            && rack_keys.is_empty()
                            && let Some(pool) = offline_pool.as_ref()
                        {
                            keys.pool = Some(&pool.threads);
                            keys.prepared = pool.prepared(index, start);
                        }
                        if !matches!(track, TrackSource::Frozen { .. })
                            && (silent_monitor_inputs.binary_search(&index).is_ok()
                                || monitor
                                    .as_deref_mut()
                                    .is_some_and(|replace| replace(index, start, frames)))
                        {
                            return;
                        }
                        match track {
                            TrackSource::Instrument(instrument) => {
                                if let Some(midi) = midi.as_mut() {
                                    let events = midi.process(
                                        instrument,
                                        tempo,
                                        *sample_rate,
                                        index,
                                        (start, *arrangement_running),
                                        (frames, keys, activity, &midi_cc[index]),
                                    );
                                    *faulted |= events.is_none();
                                    *custom_fault |= instrument.custom_faulted();
                                    if let Some(hybrid) = hybrid {
                                        hybrid.read_instrument(index, start, frames);
                                    }
                                    if let Some(events) = events
                                        && let Some(signals) = midi_signals.as_deref_mut()
                                        && let Some(signal) = signals[index].as_mut()
                                    {
                                        signal.update(events);
                                    }
                                }
                            }
                            TrackSource::Clips(clips) if !preview => {
                                let origin = start as f64 + tempo.sample_phase();
                                let arrangement = |offset: usize, output: &mut [Frame]| {
                                    let frame = start.saturating_add(offset as u64);
                                    if !hybrid
                                        .as_ref()
                                        .is_some_and(|cache| cache.read_clips(index, frame, output))
                                    {
                                        for clip in clips.iter() {
                                            clip.mix_at(output, origin + offset as f64);
                                        }
                                    }
                                };
                                if let Some(midi) = midi.as_ref().filter(|midi| midi.uses_player())
                                    && let Some(slots) = session_audio.as_ref()
                                {
                                    midi.render_audio(index, frames, &slots[index], arrangement);
                                } else if *arrangement_running {
                                    arrangement(0, frames);
                                }
                            }
                            source if !preview && *arrangement_running => {
                                source.process_audio(start, frames)
                            }
                            _ => {}
                        }
                    },
                ),
                |tracks, start, mut batch| {
                    if let Some(waves) = waves {
                        let active =
                            !preview && !offline && hybrid.as_ref().is_some_and(|h| h.running());
                        insert_fault |=
                            waves.process(effects, start, &mut batch, (tracks, midi_cc), active);
                    } else {
                        for index in 0..batch.len() {
                            let (id, frames, key, params) = batch.get(index);
                            let routes = match id.node {
                                NodeId::Track(track) => midi_cc[track].as_slice(),
                                NodeId::Master => &[],
                            };
                            insert_fault |=
                                effects.process(id, start, frames, key, params, (tracks, routes));
                        }
                    }
                    if let Some(activity) = activity {
                        for index in 0..batch.len() {
                            let (id, frames, key, _) = batch.get(index);
                            if let Some(slot) = id.slot {
                                activity.audio_effect(
                                    id.node,
                                    slot,
                                    frames,
                                    key.connected.then_some(key.frames),
                                );
                                effects.report_midi_keys(id, activity);
                            }
                        }
                    }
                },
                (
                    tap,
                    |node, start, frames| {
                        if let NodeId::Track(index) = node {
                            if let Some(stereo) = stereo {
                                stereo.observe_track(index, frames, *sample_rate);
                            }
                            if let Some(peaks) = peaks {
                                peaks.observe(index, frames);
                            }
                            if let Some(levels) = levels.as_deref_mut()
                                && let Some(level) = levels[index].as_mut()
                            {
                                *level = modulation::rms(frames);
                            }
                        }
                        if let Some(mixer_meter) = mixer_meter.as_mut() {
                            mixer_meter.observe(node, frames);
                        }
                        meter(node, start, frames);
                    },
                    |node, frames| {
                        if let Some(activity) = activity
                            && node != NodeId::Master
                        {
                            activity.audio_boundary(node, frames);
                        }
                    },
                ),
            );
            mixer.publish_part_keys(|part| part_output(tracks, &[], tracks.len(), part));
            if let Some(waves) = waves {
                waves.finish(output.len());
            }
            *custom_fault |= insert_fault;
        }
        if let Some(midi) = &mut self.midi {
            midi.live.finish_block(output.len());
            if !preview && !output.is_empty() {
                midi.player.clear_note_edit();
            }
            midi.finish_segments(self.position, &self.tempo, self.sample_rate);
        }
        if self.faulted() {
            output.fill([0.0; 2]);
            if let Some(cue) = cue {
                cue.fill([0.0; 2]);
            }
        }
        if let Some((clock, true)) = &self.external_midi_clock {
            clock.finish_realtime_span();
        }
    }

    /// Enable stereo readback before rendering. Live output may provide its final Master tap.
    pub fn observe_stereo(
        &mut self,
        external_master: Option<StereoMaster>,
    ) -> Result<Arc<StereoReadback>, RenderError> {
        self.observe_stereo_with_gate(external_master, None)
    }

    /// Attach optional live visibility control before rendering.
    pub fn observe_stereo_with_gate(
        &mut self,
        external_master: Option<StereoMaster>,
        gate: Option<StereoMeasureGate>,
    ) -> Result<Arc<StereoReadback>, RenderError> {
        let readback = StereoReadback::new(self.tracks.len(), external_master, gate)
            .map_err(RenderError::OutputAllocation)?;
        let readback = Arc::new(readback);
        self.stereo = Some(Arc::clone(&readback));
        Ok(readback)
    }

    pub fn stereo_readback(&self) -> Option<&StereoReadback> {
        self.stereo.as_deref()
    }

    /// Render stereo Main/Cue and report post-fader Main and track PCM.
    pub fn process_with_meters(
        &mut self,
        output: &mut [[f32; 2]],
        cue: &mut [[f32; 2]],
        emit: impl FnMut(NodeId, u64, &[[f32; 2]]),
    ) -> Result<(), RenderError> {
        self.process_with_meters_and_session_changes(output, cue, emit, |_| {})
    }

    /// Report post-fader PCM and sample-positioned Session transitions from one pass.
    pub fn process_with_meters_and_session_changes(
        &mut self,
        output: &mut [[f32; 2]],
        cue: &mut [[f32; 2]],
        emit_meter: impl FnMut(NodeId, u64, &[[f32; 2]]),
        emit_session: impl FnMut(SessionTransition),
    ) -> Result<(), RenderError> {
        if output.len() != cue.len() {
            return Err(RenderError::InvalidSetting(
                "Main and Cue lengths must match".into(),
            ));
        }
        self.process_outputs(output, Some(cue), (|_, _, _| {}, emit_meter), emit_session);
        self.check_fault()
    }

    /// Collect readback handles on the control thread, before running this graph.
    pub fn modulator_observers(&self) -> Vec<ModulatorObservers> {
        self.modulation
            .as_ref()
            .map_or_else(Vec::new, |modulation| {
                modulation.observers(self.tracks.len())
            })
    }

    pub fn cv_parameter_observers(&self) -> impl Iterator<Item = &CvParameterObserver> {
        self.modulation
            .iter()
            .flat_map(|modulation| modulation.targets.iter().map(|(_, target)| target))
    }

    /// Rebind a Scope before graph installation. The previous graph must stop writing before
    /// this graph renders. The caller must match stable identities across any track reordering.
    pub fn bind_scope_history(&mut self, node: NodeId, id: i32, history: ScopeObserver) -> bool {
        let strip = match node {
            NodeId::Track(track) if track < self.tracks.len() => track,
            NodeId::Master => self.tracks.len(),
            NodeId::Track(_) => return false,
        };
        self.modulation
            .as_mut()
            .is_some_and(|modulation| modulation.bind_scope_history(strip, id, history))
    }

    /// Opt in to Rhythm telemetry on the control thread before moving this graph to audio.
    pub fn enable_rhythm_observers(&mut self) -> Vec<RhythmObserver> {
        let mut observers = Vec::new();
        for (track, source) in self.tracks.iter_mut().enumerate() {
            if let TrackSource::Instrument(source) = source
                && let rack::TrackInstrument::Leaf(instrument) = &mut source.instrument
            {
                instrument.enable_rhythm_effects(|voice, slot, observer, actions| {
                    observers.push(RhythmObserver {
                        track,
                        voice,
                        slot,
                        observer,
                        actions,
                    });
                });
            }
        }
        observers
    }

    pub fn rhythm_effect_observer(
        &self,
        track: usize,
        voice: usize,
        slot: usize,
    ) -> Option<&ndms_effects::EffectObserver> {
        let TrackSource::Instrument(source) = self.tracks.get(track)? else {
            return None;
        };
        let rack::TrackInstrument::Leaf(instrument) = &source.instrument else {
            return None;
        };
        instrument.rhythm_effect_observer(voice, slot)
    }

    pub fn instrument_automation_value(&self, track: usize, parameter: usize) -> Option<f32> {
        let TrackSource::Instrument(source) = self.tracks.get(track)? else {
            return None;
        };
        source.automation.applied(parameter)
    }

    pub fn cv_audio_parameter(
        &self,
        insert: EffectId,
        child: Option<(usize, usize)>,
        parameter: u32,
    ) -> Option<f32> {
        let output = match (insert.node, insert.slot, child) {
            (NodeId::Track(track), None, Some((chain, slot))) => self
                .tracks
                .get(track)?
                .rack_cv_output(None, chain, slot, parameter),
            _ => self.effects.cv_output(insert, child, parameter),
        };
        output.or_else(|| {
            self.modulation
                .as_ref()?
                .audio_parameter(insert, child, parameter)
        })
    }

    pub fn cv_instrument_audio_parameter(
        &self,
        track: usize,
        outer: usize,
        chain: usize,
        slot: usize,
        parameter: u32,
    ) -> Option<f32> {
        self.tracks
            .get(track)?
            .rack_cv_output(Some(outer), chain, slot, parameter)
            .or_else(|| {
                self.modulation
                    .as_ref()?
                    .instrument_audio_parameter(track, outer, chain, slot, parameter)
            })
    }

    pub fn modulator_value(&self, node: NodeId, id: i32) -> Option<f32> {
        let index = match node {
            NodeId::Track(index) if index < self.tracks.len() => index,
            NodeId::Master => self.tracks.len(),
            _ => return None,
        };
        self.modulation.as_ref()?.value(index, id)
    }

    pub fn read_modulator_scope(&self, node: NodeId, id: i32, out: &mut [ScopeSample]) -> usize {
        let index = match node {
            NodeId::Track(index) if index < self.tracks.len() => index,
            NodeId::Master => self.tracks.len(),
            _ => return 0,
        };
        self.modulation
            .as_ref()
            .map_or(0, |modulation| modulation.scope(index, id, out))
    }

    /// Take ownership of prepared sounds and return the old allocation to the caller.
    pub fn swap_click_sounds(&mut self, sounds: &mut ClickSounds) {
        std::mem::swap(&mut self.click_sounds, sounds);
    }

    /// Keep endpoint-owned click samples with the new graph.
    pub fn continue_click_sounds_from(&mut self, previous: &mut Self) {
        self.swap_click_sounds(&mut previous.click_sounds);
    }

    /// Lend the host's click to this graph, or take it back after the block. The click then runs
    /// ahead of the loop fade and the Main devices like Nota's (RenderBlockLoop.cpp 645-661).
    pub fn swap_host_click(&mut self, click: &mut HostClick) {
        click.swap(
            &mut self.metronome,
            &mut self.click_sounds,
            &mut self.stopped_click,
        );
    }

    /// Hand over the click of the next stopped frames, for a device that counts in or previews a
    /// meter. It runs ahead of the Main devices and fader like Nota's (RenderBlockLoop.cpp
    /// 644-649). Up to [`MIX_FRAMES`] frames take no allocation.
    pub fn queue_stopped_click(&mut self, destination: ClickDestination, click: &[Frame]) {
        match destination {
            ClickDestination::Main => self.queue_stopped_buses(click, &[]),
            ClickDestination::Cue => self.queue_stopped_buses(&[], click),
            ClickDestination::Both => self.queue_stopped_buses(click, click),
        }
    }

    /// Like [`Self::queue_stopped_click`], with the Main and Cue parts apart. The Cue part comes
    /// before the Cue level.
    pub fn queue_stopped_buses(&mut self, main: &[Frame], cue: &[Frame]) {
        self.stopped_click.fill(main, cue);
    }

    pub fn click_sounds(&self) -> &ClickSounds {
        &self.click_sounds
    }

    pub fn click_output(&self) -> (ClickDestination, f32) {
        self.metronome
            .as_deref()
            .map_or((ClickDestination::Main, 1.0), metronome::Metronome::output)
    }

    /// Apply runtime click preferences to the prepared metronome.
    pub fn set_click_output(&mut self, destination: ClickDestination, gain: f32) -> bool {
        if !gain.is_finite() {
            return false;
        }
        if let Some(metronome) = &mut self.metronome {
            metronome.set_output(destination, gain);
            true
        } else {
            false
        }
    }

    pub fn set_pan_law(&mut self, law: PanLaw, checkpoint: bool) {
        self.mixer.set_pan_law(law, checkpoint);
    }

    pub fn pan_law(&self) -> PanLaw {
        self.mixer.pan_law()
    }

    /// Preserve a single Master pan-law ramp across device conversion spans.
    pub fn begin_master_pan_callback(&mut self, frames: usize) {
        self.mixer.begin_master_pan_callback(frames);
    }

    /// Keep pan-law and insert gain ramps and one worker budget across device conversion spans.
    pub fn begin_device_output_callback(&mut self, frames: usize) {
        self.begin_call(frames);
        self.begin_master_pan_callback(frames);
        if let Some(waves) = &mut self.insert_waves {
            waves.begin(frames, self.sample_rate);
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(clock) = &self.hosted_clock {
            clock.begin_callback(frames);
        }
    }

    /// Continue pan-law interpolation across an uninterrupted graph handoff.
    pub fn continue_pan_law_from(&mut self, previous: &Self) {
        if self.sample_rate == previous.sample_rate && self.position == previous.position {
            self.mixer.continue_pan_law_from(&previous.mixer);
        }
    }

    /// Pan and volume most recently applied to Main.
    pub fn master_controls(&self) -> [f32; 2] {
        self.mixer.master_controls()
    }

    pub fn has_mixer_automation(&self) -> bool {
        self.mixer.has_automation()
    }

    pub fn track_controls(&self, track: usize) -> Option<[f32; 2]> {
        self.mixer.track_controls(track)
    }

    pub fn automated_effect_parameter(&self, effect: EffectId, parameter: usize) -> Option<f32> {
        self.mixer.automated_effect_parameter(effect, parameter)
    }

    pub fn main_latency(&self) -> usize {
        self.mixer.main_latency()
    }

    pub fn cue_latency(&self) -> usize {
        self.mixer.cue_latency()
    }

    pub fn set_mix_override(
        &mut self,
        target: MixTarget,
        value: f32,
    ) -> Result<(), AutomationError> {
        self.mixer.set_override(target, value)
    }

    pub fn resume_mix_automation(&mut self, target: MixTarget) -> Result<(), AutomationError> {
        self.mixer.resume_automation(target)
    }

    pub fn preview_mix(
        &mut self,
        target: MixTarget,
        value: Option<f32>,
    ) -> Result<(), AutomationError> {
        self.mixer.preview_mix(target, value)
    }

    pub fn seek(&mut self, frame: u64) {
        self.preview_frame = None;
        self.seek_with_session_changes(frame, |_| {});
    }

    /// Position a newly installed graph without clearing Scope rings carried forward.
    pub fn seek_for_graph_install(&mut self, frame: u64) {
        self.seek_for_graph_install_with_phase((frame, 0.0));
    }

    fn seek_for_graph_install_with_phase(&mut self, position: (u64, f64)) {
        self.preview_frame = None;
        self.seek_inner(position, false, Keep::Nothing, false, |_| {});
    }

    pub fn seek_with_session_changes(&mut self, frame: u64, emit: impl FnMut(SessionTransition)) {
        self.seek_inner((frame, 0.0), false, Keep::Nothing, true, emit);
    }

    pub fn seek_while_playing(&mut self, frame: u64, emit: impl FnMut(SessionTransition)) {
        self.seek_inner((frame, 0.0), true, Keep::Nothing, true, emit);
    }

    /// Move a transport at rest. Its only voices are the ones that a player holds, and Nota
    /// releases voices only when a rolling transport stops or jumps (RenderBlockLoop.cpp:441-445).
    pub fn seek_under_live_input(&mut self, frame: u64, emit: impl FnMut(SessionTransition)) {
        self.seek_inner((frame, 0.0), false, Keep::Voices, true, emit);
    }

    /// Rewind the transport and release instruments while leaving audio inserts ringing.
    pub fn stop_with_session_changes(&mut self, frame: u64, emit: impl FnMut(SessionTransition)) {
        self.stop_with_phase(frame, 0.0, emit);
    }

    pub fn stop_with_phase(&mut self, frame: u64, phase: f64, emit: impl FnMut(SessionTransition)) {
        let tail_frame = self.preview_frame.unwrap_or(self.position);
        self.seek_inner((frame, phase), false, Keep::Effects, true, emit);
        self.preview_frame = Some(tail_frame);
    }

    /// Seek to the nearest output frame and its signed distance from the song position.
    pub fn seek_with_phase(&mut self, frame: u64, phase: f64, rolling: bool) {
        self.seek_inner((frame, phase), rolling, Keep::Nothing, true, |_| {});
    }

    fn seek_inner(
        &mut self,
        (frame, phase): (u64, f64),
        rolling: bool,
        keep: Keep,
        clear_scope_history: bool,
        emit: impl FnMut(SessionTransition),
    ) {
        self.set_sample_phase(phase);
        let session_seek = rolling
            && self
                .midi
                .as_mut()
                .is_some_and(|midi| midi.seek_session(frame, phase));
        if !session_seek && let Some(midi) = &mut self.midi {
            midi.routed_capture.restarted = true;
            midi.emit_stops(self.position, self.tracks.len(), emit);
        }
        if keep == Keep::Voices {
            if let Some(midi) = &mut self.midi {
                midi.seek_schedule(frame, phase);
            }
        } else {
            self.release_for_seek((frame, phase), rolling, session_seek, keep == Keep::Effects);
            if let Some(modulation) = &mut self.modulation {
                modulation.reset(clear_scope_history);
            }
        }
        if let Some(metronome) = &mut self.metronome {
            metronome.seek(
                self.tempo.beat_at_sample(frame as f64, self.sample_rate),
                self.midi
                    .as_ref()
                    .and_then(|midi| midi.player.scene_meter()),
            );
        }
        self.loop_armed = self
            .loop_window
            .as_ref()
            .is_some_and(|window| frame < window.end_frame(phase));
        self.loop_fade.cancel();
        self.faulted = false;
        self.custom_fault = false;
        self.arrangement_running |= !session_seek;
        self.position = frame;
        if let Some(hybrid) = &self.hybrid {
            hybrid.seek(frame);
        }
        if self.streams.is_some() {
            for clip in self.arrangement_audio_clips() {
                if let Some((pages, window)) =
                    clip.stream_window(frame..frame.saturating_add(MIX_FRAMES as u64))
                {
                    pages.request(window, false);
                }
            }
        }
    }

    /// Release the voices of the position that a seek leaves.
    fn release_for_seek(
        &mut self,
        (frame, phase): (u64, f64),
        rolling: bool,
        session_seek: bool,
        keep_effects: bool,
    ) {
        if self.preview_frame.is_some() {
            self.forget_roll();
        }
        self.mixer.reset();
        self.bypass_fade_track = None;
        if keep_effects {
            self.effects.midi_keys.reset();
        } else {
            self.preview_frame = None;
            self.effects.reset();
            if let Some(waves) = &mut self.insert_waves {
                waves.reset();
            }
        }
        for (index, track) in self.tracks.iter_mut().enumerate() {
            if session_seek
                && self
                    .midi
                    .as_ref()
                    .and_then(|midi| midi.active_slot(index))
                    .is_some()
            {
                continue;
            }
            if let TrackSource::Instrument(source) = track {
                if session_seek
                    && source.wire.is_some()
                    && let Some(midi) = &mut self.midi
                {
                    midi.end_source(frame, index);
                }
                if rolling {
                    source.release_for_playback_seek();
                } else if keep_effects {
                    source.stop_keeping_effects();
                } else {
                    source.reset();
                }
            }
        }
        if !session_seek && let Some(midi) = &mut self.midi {
            midi.seek(frame, phase, rolling, keep_effects);
        }
    }

    fn reset_instruments(&mut self, frame: u64) {
        self.reset_instrument_sources();
        if let Some(midi) = &mut self.midi {
            midi.seek(frame, self.tempo.sample_phase(), false, false);
        }
    }

    fn reset_instrument_sources(&mut self) {
        for track in &mut self.tracks {
            if let TrackSource::Instrument(source) = track {
                source.reset();
            }
        }
    }

    /// The last blocks ran the MIDI effects on a stopped transport.
    fn forget_roll(&mut self) {
        for track in &mut self.tracks {
            if let TrackSource::Instrument(source) = track {
                source.chain.forget_roll();
                if let rack::TrackInstrument::Rack(rack, _) = &mut source.instrument {
                    rack.midi_forget_roll();
                }
            }
        }
    }

    /// Preserve the transport's sub-frame offset, including when a graph is rebuilt.
    fn set_sample_phase(&mut self, phase: f64) {
        if self.tempo.sample_phase() == phase {
            return;
        }
        self.tempo.set_sample_phase(phase);
        self.mixer.set_sample_phase(phase);
        self.effects.set_sample_phase(phase);
        for track in &mut self.tracks {
            if let TrackSource::Instrument(source) = track {
                source.chain.set_sample_phase(phase);
                if let rack::TrackInstrument::Rack(rack, _) = &mut source.instrument {
                    rack.midi_set_sample_phase(phase);
                }
            }
        }
        if let Some(window) = &self.loop_window {
            self.loop_armed = self.position < window.end_frame(phase);
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(clock) = &self.hosted_clock {
            clock.set_sample_phase(phase);
        }
    }

    pub fn position(&self) -> u64 {
        self.position
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// File encoders and negotiated device formats require an integer rate.
    pub fn whole_sample_rate(&self) -> Option<u32> {
        (self.sample_rate.fract() == 0.0).then_some(self.sample_rate as u32)
    }

    /// The arrangement end, including inactive clips and muted tracks.
    /// Cumulative latency already present in samples from `process_track_tap`.
    pub fn track_tap_latency(&self, track: usize) -> Option<usize> {
        self.mixer.track_latency(track)
    }

    pub fn bind_instrument_sleep_inhibition(
        &mut self,
        track: usize,
        inhibited: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        if let Some(TrackSource::Instrument(source)) = self.tracks.get_mut(track)
            && let rack::TrackInstrument::Leaf(instrument) = &mut source.instrument
        {
            instrument.bind_sleep_inhibition(inhibited);
        }
    }

    /// Keeps silent instrument inserts processing while a device requires it.
    pub fn bind_sleep_inhibition(
        &mut self,
        inhibited: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        self.effects.sleep_inhibited = Some(inhibited);
    }

    /// Own instrument and insert latency, excluding routing and compensation.
    pub fn strip_latency(&self, node: NodeId) -> Option<usize> {
        let source = match node {
            NodeId::Track(index) => match self.tracks.get(index)? {
                TrackSource::Instrument(source) => source.instrument.latency_frames(),
                TrackSource::Frozen { latency, .. } => return Some(latency.frames()),
                _ => 0,
            },
            NodeId::Master => 0,
        };
        Some(source.saturating_add(self.effects.strip_latency(node)))
    }

    /// Reserve a bounded capture buffer on the control thread before processing a block.
    pub fn reserve_routed_capture(&mut self, capacity: usize) -> Result<(), RenderError> {
        if let Some(midi) = &mut self.midi
            && midi.has_routed_inputs()
        {
            midi.routed_capture.reserve(capacity)?;
        }
        Ok(())
    }

    /// Capture what each source track sends, controllers included, and leave the merge to the
    /// reader. A full buffer drops events instead of stopping the renderer.
    pub fn reserve_routed_sources(&mut self, capacity: usize) -> Result<(), RenderError> {
        self.reserve_routed_capture(capacity)?;
        if let Some(midi) = &mut self.midi {
            midi.routed_capture.follow_source_wires();
        }
        Ok(())
    }

    pub fn take_routed_capture(&mut self) -> RoutedMidiCapture {
        self.midi
            .as_mut()
            .map_or_else(RoutedMidiCapture::default, |midi| {
                std::mem::take(&mut midi.routed_capture)
            })
    }

    /// Whether the clips started over since the last call.
    pub fn take_routed_restart(&mut self) -> bool {
        (self.midi.as_mut()).is_some_and(|midi| std::mem::take(&mut midi.routed_capture.restarted))
    }

    pub fn recycle_routed_capture(&mut self, capture: RoutedMidiCapture) {
        if let Some(midi) = &mut self.midi {
            midi.routed_capture = capture;
        }
    }

    fn continue_insert_audio(&mut self, previous: &mut Self) {
        if let Some(old) = &mut previous.insert_waves {
            old.reclaim(&mut previous.effects);
            if let Some(next) = &mut self.insert_waves {
                next.continue_from(old, &previous.effects);
            }
        }
        self.effects.continue_unchanged(&mut previous.effects);
    }

    /// Keep Strata loops playing through any edit that left their saved layers alone, wherever
    /// the device now sits. Loops already moved with their insert are not touched.
    pub fn continue_loops_from(&mut self, previous: &mut Self) {
        if let Some(old) = &mut previous.insert_waves {
            old.reclaim(&mut previous.effects);
        }
        self.visit_strata(&mut |next| {
            let mut continued = false;
            previous.visit_strata(&mut |old| {
                continued = continued || next.continue_loop_from(old);
            });
        });
    }

    fn visit_strata(&mut self, visit: &mut dyn FnMut(&mut ndms_effects::Effect)) {
        let mut strata = |effect: &mut ndms_effects::Effect| {
            if effect.id() == Some("strata") {
                visit(effect);
            }
        };
        self.effects.visit_effects_mut(&mut strata);
        for track in &mut self.tracks {
            if let TrackSource::Instrument(source) = track
                && let Some(rack) = source.instrument.rack_mut(None)
            {
                rack.visit_effects_mut(&mut strata);
            }
        }
    }

    /// Transfer audio state across a clip edit or a change to the instrument switch.
    /// Call only when the track layout and insert settings are unchanged.
    pub fn continue_sound_from(
        &mut self,
        previous: &mut Self,
        bypassed_track: Option<usize>,
        mut retained: impl FnMut(usize),
    ) {
        if self.sample_rate != previous.sample_rate || self.position != previous.position {
            return;
        }
        self.continue_insert_audio(previous);
        self.continue_live_preview(previous);
        if let Some(track) = bypassed_track
            && let (Some(TrackSource::Instrument(next)), Some(TrackSource::Instrument(old))) =
                (self.tracks.get_mut(track), previous.tracks.get_mut(track))
        {
            let changed = next.bypassed != old.bypassed;
            let mut continued_program = false;
            if !next.bypassed
                && !old.bypassed
                && let (
                    crate::rack::TrackInstrument::Leaf(next),
                    crate::rack::TrackInstrument::Leaf(old),
                ) = (&mut next.instrument, &mut old.instrument)
            {
                continued_program = next.continue_program_from(old);
            } else if next.bypassed && !old.bypassed {
                next.fade_from(old);
                self.bypass_fade_track = Some(track);
            }
            if !changed && !continued_program {
                return;
            }
            if changed
                && !next.bypassed
                && let Some(midi) = &mut self.midi
            {
                midi.live.discard_track_presses(track);
            }
            // The switch is downstream of the MIDI effects and sends. A receiver's voice
            // and its routed note owner have to move together to accept the later release.
            if let (Some(midi), Some(old)) = (&mut self.midi, &mut previous.midi) {
                midi.continue_unchanged_schedule(old);
            }
            for (index, (next, old)) in self.tracks.iter_mut().zip(&mut previous.tracks).enumerate()
            {
                if let (TrackSource::Instrument(next), TrackSource::Instrument(old)) = (next, old)
                    && next.chain.is_native()
                    && old.chain.is_native()
                {
                    next.chain.continue_grouped(&mut old.chain, 0, 0, 0, None);
                    if (index != track && next.instrument.continue_unchanged(&mut old.instrument))
                        || (index == track && continued_program)
                    {
                        if let (Some(midi), Some(old)) = (&mut self.midi, &mut previous.midi) {
                            midi.continue_track_notes(old, index);
                        }
                        retained(index);
                    }
                }
            }
        }
    }

    /// Continue an instrument across a parameter-only edit of the same track and device.
    pub fn continue_instrument_parameter_from(
        &mut self,
        previous: &mut Self,
        edit: InstrumentParameterEdit,
    ) -> bool {
        use crate::rack::TrackInstrument;

        if self.sample_rate != previous.sample_rate || self.position != previous.position {
            return false;
        }
        let (Some(TrackSource::Instrument(next)), Some(TrackSource::Instrument(old))) = (
            self.tracks.get_mut(edit.track),
            previous.tracks.get_mut(edit.track),
        ) else {
            return false;
        };
        let (TrackInstrument::Leaf(next_leaf), TrackInstrument::Leaf(old_leaf)) =
            (&mut next.instrument, &mut old.instrument)
        else {
            return false;
        };
        if !next_leaf.continue_parameter_from(old_leaf, edit.index, edit.value) {
            return false;
        }
        next.chain.continue_grouped(&mut old.chain, 0, 0, 0, None);
        self.continue_insert_audio(previous);
        if let (Some(midi), Some(old)) = (&mut self.midi, &mut previous.midi) {
            midi.continue_parameter_edit(old, edit.track);
        }
        self.arrangement_running = previous.arrangement_running;
        self.loop_armed = previous.loop_armed;
        self.loop_fade.continue_from(&previous.loop_fade);
        std::mem::swap(&mut self.metronome, &mut previous.metronome);
        self.continue_live_preview(previous);
        true
    }

    /// Continue native processors through a sample-aligned offline graph edit.
    /// Returns tracks whose instrument state already contains their held notes.
    pub fn continue_insert_from(
        &mut self,
        previous: &mut Self,
        id: EffectId,
        change: InsertContinuation,
    ) -> Vec<usize> {
        if self.sample_rate != previous.sample_rate || self.position != previous.position {
            return Vec::new();
        }
        let parameter_edit = if let InsertContinuation::Parameter { index, value } = change {
            if !self
                .effects
                .continue_parameter(&mut previous.effects, id, index, value)
            {
                return Vec::new();
            }
            true
        } else {
            false
        };
        let native = |source: &TrackSource| match source {
            TrackSource::Instrument(source) => {
                source.instrument.is_native() && source.chain.is_native()
            }
            _ => true,
        };
        if !parameter_edit
            && (!self.tracks.iter().all(native) || !previous.tracks.iter().all(native))
        {
            return Vec::new();
        }

        if let InsertContinuation::GroupAudio { count } = change {
            self.effects
                .continue_strip(&mut previous.effects, id, count, 1, |_, _| {});
        }
        let (edited, mut retained) = if parameter_edit {
            (None, Vec::new())
        } else {
            let edited = match id.node {
                NodeId::Track(track) => Some(track),
                NodeId::Master => None,
            };
            let retained: Vec<_> = self
                .continue_grouped_track(previous, id, change)
                .into_iter()
                .collect();
            if retained.is_empty() && !matches!(change, InsertContinuation::GroupAudio { .. }) {
                return retained;
            }
            self.effects
                .continue_other_strips(&mut previous.effects, id.node);
            (edited, retained)
        };

        for (track, (next, old)) in self.tracks.iter_mut().zip(&mut previous.tracks).enumerate() {
            if Some(track) != edited
                && let (TrackSource::Instrument(next), TrackSource::Instrument(old)) = (next, old)
                && next.chain.is_native()
                && old.chain.is_native()
                && next.instrument.continue_unchanged(&mut old.instrument)
            {
                next.chain.continue_grouped(&mut old.chain, 0, 0, 0, None);
                retained.push(track);
            }
        }
        if let (Some(midi), Some(old)) = (&mut self.midi, &mut previous.midi) {
            midi.continue_unchanged_schedule(old);
        }
        self.arrangement_running = previous.arrangement_running;
        self.loop_armed = previous.loop_armed;
        self.loop_fade.continue_from(&previous.loop_fade);
        std::mem::swap(&mut self.metronome, &mut previous.metronome);
        if parameter_edit || previous.has_live_preview() {
            self.continue_live_preview(previous);
        }
        retained
    }

    fn continue_grouped_track(
        &mut self,
        previous: &mut Self,
        id: EffectId,
        change: InsertContinuation,
    ) -> Option<usize> {
        use crate::rack::TrackInstrument;
        let NodeId::Track(track) = id.node else {
            return None;
        };
        let (Some(TrackSource::Instrument(next)), Some(TrackSource::Instrument(old))) =
            (self.tracks.get_mut(track), previous.tracks.get_mut(track))
        else {
            return None;
        };
        if let InsertContinuation::GroupMidi { first, count } = change {
            if !next.chain.seed_grouped_midi_rack(&old.chain, first, count) {
                return None;
            }
            next.chain
                .continue_grouped(&mut old.chain, first, count, 1, None);
        } else if !matches!(change, InsertContinuation::GroupInstrument { .. }) {
            next.chain.continue_grouped(&mut old.chain, 0, 0, 0, None);
        }
        let mut unaffected_inserts = true;
        let retained = match change {
            InsertContinuation::GroupInstrument {
                effects,
                midi_first,
                midi_count,
            } => {
                unaffected_inserts = false;
                let old_chain = &mut old.chain;
                match (&mut next.instrument, &mut old.instrument) {
                    (TrackInstrument::Rack(rack, _), TrackInstrument::Leaf(old)) => {
                        if midi_count != 0 {
                            let (chain, boundary) = old_chain.leaf_at(midi_first)?;
                            rack.seed_grouped_midi_pitches(chain.held_pitch_mask_at(boundary)?);
                        }
                        self.effects.continue_strip(
                            &mut previous.effects,
                            id,
                            effects,
                            0,
                            |slot, old| {
                                rack.continue_grouped_effect(slot, old);
                            },
                        );
                        next.chain.continue_grouped(
                            old_chain,
                            midi_first,
                            midi_count,
                            0,
                            rack.grouped_midi_chain_mut(),
                        );
                        rack.continue_grouped_instrument(old)
                    }
                    _ => false,
                }
            }
            InsertContinuation::AppendInstrumentChain { outer } => {
                match (
                    next.instrument.rack_mut(None),
                    old.instrument.rack_mut(None),
                ) {
                    (Some(next), Some(old)) => next.continue_appended_chain(old, outer),
                    _ => false,
                }
            }
            _ => next.instrument.continue_unchanged(&mut old.instrument),
        };
        if unaffected_inserts && !matches!(change, InsertContinuation::GroupAudio { .. }) {
            self.effects
                .continue_strip(&mut previous.effects, id, 0, 0, |_, _| {});
        }
        retained.then_some(track)
    }

    /// Enable control-side snapshots needed to move held MIDI devices into a new rack.
    pub fn capture_offline_midi_boundaries(&mut self) {
        for source in &mut self.tracks {
            if let TrackSource::Instrument(source) = source {
                source.chain.capture_held_boundaries();
            }
        }
    }

    pub fn duration_frames(&self) -> u64 {
        self.duration
    }

    /// How long the inserts and their delay compensation ring after the last source.
    pub fn insert_tail_frames(&self) -> u64 {
        self.insert_tail
    }

    fn arrangement_audio_clips(&self) -> impl Iterator<Item = &Clip> {
        self.tracks
            .iter()
            .filter_map(|track| match track {
                TrackSource::Clips(clips) => Some(clips.as_slice()),
                _ => None,
            })
            .flatten()
    }

    fn prime_streaming(&self) -> Result<(), RenderError> {
        if let Some(streams) = &self.streams {
            for clip in self
                .session_audio
                .iter()
                .flatten()
                .flatten()
                .map(|slot| &slot.clip)
            {
                if let Some((pages, window)) = clip.pinned_loop_window() {
                    pages.keep_head(window);
                    streams.prefill(pages, window)?;
                    continue;
                }
                prime_loop_head(streams, clip)?;
                if let Some((pages, window)) = clip.stream_window(0..MIX_FRAMES as u64) {
                    let window = pages.preroll_window(window);
                    pages.keep_head(window);
                    streams.prefill(pages, window)?;
                }
            }
            for clip in self.arrangement_audio_clips() {
                // Read-ahead near the loop end can evict the first block before the wrap.
                if let Some(region) = &self.loop_window
                    && let Some((pages, window)) = clip.stream_window_at(
                        region.frames.start as f64 + region.start_phase,
                        MIX_FRAMES,
                    )
                {
                    pages.keep_head(window);
                    streams.wait(pages, window)?;
                }
                let frame = clip.start_frame();
                if let Some((pages, window)) = clip.pinned_loop_window() {
                    pages.keep_head(window);
                    streams.prefill(pages, window)?;
                    continue;
                }
                prime_loop_head(streams, clip)?;
                if let Some((pages, window)) =
                    clip.stream_window(frame..frame.saturating_add(MIX_FRAMES as u64))
                {
                    streams.wait(pages, pages.preroll_window(window))?;
                    pages.request(window, false);
                }
            }
        }
        Ok(())
    }

    /// Say that a manual tempo leads over the Tempo lane of this graph.
    pub fn hold_tempo(&mut self, held: bool) {
        self.tempo_lead = if held {
            TempoLead::Hand
        } else {
            TempoLead::Project
        };
        if let Some(midi) = &mut self.midi {
            midi.player.hold_tempo(held);
        }
    }

    /// Say that this graph's Tempo lane takes over from a tempo that was held until now.
    pub fn release_tempo(&mut self) {
        self.tempo_lead = TempoLead::Released;
    }

    /// Where the outgoing playhead stands on this graph's tempo. A tempo edit keeps the sample
    /// position, so its beat moves. Taking, moving or releasing a held tempo keeps the beat.
    fn tempo_position(&self, previous: &Self) -> (u64, f64) {
        if self.tempo_lead == TempoLead::Project
            && previous.tempo_lead != TempoLead::Hand
            && self.sample_rate == previous.sample_rate
        {
            return (previous.position, previous.tempo.sample_phase());
        }
        let sample = self
            .tempo
            .sample_at(previous.session_beat(), self.sample_rate)
            + self.tempo.sample_phase();
        let frame = sample.round();
        (frame as u64, sample - frame)
    }

    /// Install this graph's tempo at the outgoing playhead and drop the outgoing launches.
    pub fn seek_for_tempo_install(&mut self, previous: &Self) {
        self.seek_for_graph_install_with_phase(self.tempo_position(previous));
    }

    /// Whether the playhead wraps at the loop end.
    pub fn loop_armed(&self) -> bool {
        self.loop_armed
    }

    /// Start from the loop start if a tempo change left the waiting playhead past the loop end.
    pub fn enter_loop(&mut self) {
        if !self.loop_armed {
            self.wrap_to_loop_start();
        }
    }

    /// A tempo change can put a rolling playhead past the loop end it was heading for. It wraps
    /// there, while one that already played on past the loop stays outside. A fade from the last
    /// seam goes on.
    pub fn wrap_passed_loop(&mut self, previous: &Self) {
        self.loop_fade.continue_from(&previous.loop_fade);
        if previous.loop_armed
            && !self.loop_armed
            && let (Some(window), Some(old)) = (&self.loop_window, &previous.loop_window)
            && window.beats == old.beats
        {
            self.wrap_to_loop_start();
        }
    }

    /// Request the active Session pages on the replacement's clock without waiting for disk.
    pub fn strata_tempo_session_pages_ready(&self, previous: &Self) -> bool {
        let (Some(streams), Some(next), Some(old)) = (&self.streams, &self.midi, &previous.midi)
        else {
            return true;
        };
        if streams.check_status().is_err() || !old.uses_player() {
            return true;
        }

        let position = self.tempo_position(previous);
        self.session_stream_pages_ready(MIX_FRAMES, |track| {
            old.player
                .active_audio_slot_at_tempo(&old.timeline, &next.player, position, track)
        })
    }

    /// Request the candidate's pages at the live playhead without performing disk I/O.
    pub fn hosted_attach_stream_pages_ready(
        &self,
        previous: &Self,
        frames: usize,
    ) -> Result<bool, RenderError> {
        let Some(streams) = &self.streams else {
            return Ok(true);
        };
        streams.check_status()?;
        // An empty command poll cannot tell us how many frames a resume needs.
        if frames == 0 {
            return Ok(false);
        }
        let phase = previous.tempo.sample_phase();
        let origin = previous.position as f64 + phase;
        let mut head = frames;
        let mut wrapped = None;
        if previous.loop_armed
            && let Some(window) = &previous.loop_window
        {
            let until_wrap = window.end_frame(phase).saturating_sub(previous.position);
            head = (head as u64).min(until_wrap) as usize;
            if head < frames {
                let start = window.frames.start;
                let loop_frames = window.end_frame(window.start_phase).saturating_sub(start);
                wrapped = Some((
                    start as f64 + window.start_phase,
                    ((frames - head) as u64).min(loop_frames) as usize,
                ));
            }
        }
        let mut ready = true;
        for clip in self.arrangement_audio_clips() {
            for (origin, span) in std::iter::once((origin, head)).chain(wrapped) {
                if let Some((pages, window)) = clip.stream_window_at(origin, span)
                    && !(window.first..=window.last).all(|page| pages.resident(page))
                {
                    if wrapped.is_some() {
                        pages.request_exact_async(window);
                    } else {
                        pages.request(window, false);
                    }
                    ready = false;
                    break;
                }
            }
        }
        if let Some(old) = &previous.midi
            && old.uses_player()
        {
            ready &= self.session_stream_pages_ready(frames, |track| {
                old.player.active_audio_slot_frame(&old.timeline, track)
            });
        }
        Ok(ready)
    }

    fn session_stream_pages_ready(
        &self,
        frames: usize,
        active_slot: impl Fn(usize) -> Option<(usize, u64)>,
    ) -> bool {
        let mut ready = true;
        for (track, slots) in self.session_audio.iter().flatten().enumerate() {
            if !slots.is_empty()
                && let Some((scene, local_frame)) = active_slot(track)
                && let Ok(index) = slots.binary_search_by_key(&scene, |slot| slot.scene)
                && let Some((pages, window)) = slots[index]
                    .clip
                    .stream_window(local_frame..local_frame.saturating_add(frames as u64))
            {
                pages.request(window, false);
                ready &= (window.first..=window.last).all(|page| pages.resident(page));
            }
        }
        ready
    }

    /// Block on the control thread until the next internal block's exact pages
    /// are resident. For a guaranteed warm seek call this before starting playback.
    pub fn preload_streaming_at(&self, frame: u64) -> Result<(), RenderError> {
        self.preload_streaming(frame, MIX_FRAMES)
    }

    fn preload_streaming(&self, frame: u64, frames: usize) -> Result<(), RenderError> {
        if let Some(streams) = &self.streams {
            streams.check_status()?;
            for clip in self.arrangement_audio_clips() {
                if let Some((pages, window)) =
                    clip.stream_window_at(frame as f64 + self.tempo.sample_phase(), frames)
                {
                    streams.wait(pages, window)?;
                }
            }
        }
        Ok(())
    }

    pub fn has_streamed_audio(&self) -> bool {
        self.streams.is_some()
    }

    /// Independent cancellation handle for the graph's WAV worker.
    pub fn stream_cancellation(&self) -> Option<StreamingCancellation> {
        self.streams.as_ref().map(streaming::Streams::cancellation)
    }

    /// Saved lanes and links that playback leaves out, one readable sentence each.
    pub fn skipped_controls(&self) -> &[String] {
        &self.skipped
    }

    pub fn is_sample_streaming(&self, resolved_path: &Path) -> bool {
        self.streaming_observer.contains(resolved_path)
    }

    pub fn streaming_stats(&self) -> StreamingStats {
        self.streaming_observer.stats()
    }

    /// Clone readback before moving the renderer to the audio thread.
    pub fn streaming_observer(&self) -> StreamingObserver {
        self.streaming_observer.clone()
    }

    fn check_offline_hosting(&self) -> Result<(), RenderError> {
        if self.hybrid.is_some() {
            return Err(RenderError::Unsupported {
                location: "Offline output".into(),
                feature: "an anticipative device graph".into(),
            });
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if self.hosted_telemetry().inserts != 0 {
            return Err(RenderError::Unsupported {
                location: "Offline output".into(),
                feature: "a live hosted insert; prepare an isolated offline instance".into(),
            });
        }
        Ok(())
    }

    /// Render synchronously with checked processor faults and WAV preloading.
    /// This control-thread method can wait for disk. Use `process` in realtime.
    pub fn process_offline(&mut self, output: &mut [Frame]) -> Result<(), RenderError> {
        self.process_offline_outputs(output, None, (|_, _, _| {}, |_, _, _| {}), |_| {}, None)
    }

    /// Prepare an offline print of the track and its upstream routes under Solo.
    pub fn prepare_track_capture(&mut self, track: usize) -> Result<(), RenderError> {
        self.mixer.prepare_track_capture(track)?;
        Ok(())
    }

    pub fn process_offline_freeze_tap(
        &mut self,
        output: &mut [Frame],
        track: usize,
        tap: &mut [Frame],
    ) -> Result<(), RenderError> {
        self.mixer.activate_track_capture(track)?;
        let result = self.process_offline_track_tap(output, track, tap);
        self.mixer.deactivate_track_capture();
        result
    }

    pub fn process_offline_track_tap(
        &mut self,
        output: &mut [Frame],
        track: usize,
        tap: &mut [Frame],
    ) -> Result<(), RenderError> {
        if track >= self.tracks.len() || output.len() != tap.len() {
            return Err(RenderError::InvalidSetting(
                "invalid track or tap buffer length".into(),
            ));
        }
        let mut written = 0;
        let result = self.process_offline_outputs(
            output,
            None,
            (
                |node, _, block: &[Frame]| {
                    if node == NodeId::Track(track) {
                        tap[written..][..block.len()].copy_from_slice(block);
                        written += block.len();
                    }
                },
                |_, _, _| {},
            ),
            |_| {},
            None,
        );
        if result.is_err() {
            tap.fill([0.0; 2]);
        }
        result
    }

    /// Report the same meters and transitions as realtime processing while
    /// synchronously ensuring the exact WAV pages are ready for every span.
    pub fn process_offline_with_meters_and_session_changes(
        &mut self,
        output: &mut [Frame],
        cue: &mut [Frame],
        emit_meter: impl FnMut(NodeId, u64, &[Frame]),
        emit_session: impl FnMut(SessionTransition),
    ) -> Result<(), RenderError> {
        self.process_offline_observed(output, Some(cue), emit_meter, emit_session)
    }

    /// An offline render can omit Cue audio while retaining Main, meter and Session observers.
    pub fn process_offline_observed(
        &mut self,
        output: &mut [Frame],
        cue: Option<&mut [Frame]>,
        emit_meter: impl FnMut(NodeId, u64, &[Frame]),
        emit_session: impl FnMut(SessionTransition),
    ) -> Result<(), RenderError> {
        if cue.as_ref().is_some_and(|cue| cue.len() != output.len()) {
            return Err(RenderError::InvalidSetting(
                "Main and Cue lengths must match".into(),
            ));
        }
        self.process_offline_outputs(output, cue, (|_, _, _| {}, emit_meter), emit_session, None)
    }

    /// Reports whether the prepared graph can produce Cue samples without a caller-supplied input.
    pub fn has_cue_audio(&self) -> bool {
        self.mixer.has_cue_input() || self.metronome.is_some() || !self.stopped_click.is_empty()
    }

    /// Replace selected raw track sources for an offline render. Return true from
    /// the callback after writing the full track span to keep its normal insert and mixer path.
    pub fn process_offline_with_monitor(
        &mut self,
        output: &mut [Frame],
        cue: &mut [Frame],
        emit_meter: impl FnMut(NodeId, u64, &[Frame]),
        emit_session: impl FnMut(SessionTransition),
        mut monitor: impl FnMut(usize, u64, &mut [Frame]) -> bool,
        playing: bool,
    ) -> Result<(), RenderError> {
        if output.len() != cue.len() {
            return Err(RenderError::InvalidSetting(
                "Main and Cue lengths must match".into(),
            ));
        }
        if playing {
            return self.process_offline_outputs(
                output,
                Some(cue),
                (|_, _, _| {}, emit_meter),
                emit_session,
                Some(&mut monitor),
            );
        }
        self.check_offline_hosting()?;
        let position = self.position;
        self.process_segments(
            output,
            Some(cue),
            (|_, _, _| {}, emit_meter),
            emit_session,
            Some(position),
            (Some(&mut monitor), true),
        );
        self.position = position;
        self.check_fault()
    }

    fn process_offline_outputs(
        &mut self,
        mut output: &mut [Frame],
        mut cue: Option<&mut [Frame]>,
        (mut tap, mut emit_meter): (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
        ),
        mut emit_session: impl FnMut(SessionTransition),
        mut monitor: Option<&mut MonitorSource<'_>>,
    ) -> Result<(), RenderError> {
        self.check_offline_hosting()?;
        if self.streams.is_none() {
            self.process_segments(
                output,
                cue,
                (tap, emit_meter),
                emit_session,
                None,
                (monitor, true),
            );
            return self.check_fault();
        }
        let underruns = self.streaming_stats().rt_underruns;
        if self.callback_left == 0 {
            self.begin_call(output.len());
        }
        self.callback_left = self.callback_left.max(output.len());
        while !output.is_empty() {
            let mut frames = output.len().min(MIX_FRAMES);
            if self.loop_armed
                && let Some(window) = &self.loop_window
            {
                frames = frames
                    .min((window.end_frame(self.tempo.sample_phase()) - self.position) as usize);
            }
            self.preload_streaming(self.position, frames)?;
            let (block, rest) = output.split_at_mut(frames);
            let (block_cue, rest_cue) = match cue {
                Some(cue) => {
                    let (block, rest) = cue.split_at_mut(frames);
                    (Some(block), Some(rest))
                }
                None => (None, None),
            };
            self.process_segments(
                block,
                block_cue,
                (&mut tap, &mut emit_meter),
                &mut emit_session,
                None,
                (monitor.as_deref_mut(), true),
            );
            self.check_fault()?;
            if self.streaming_stats().rt_underruns != underruns {
                return Err(RenderError::Streaming("offline WAV page unavailable"));
            }
            output = rest;
            cue = rest_cue;
        }
        Ok(())
    }

    /// Render a fixed number of frames from the current playhead position.
    pub fn render(&mut self, frames: usize, block_size: usize) -> Result<Audio, RenderError> {
        let file_rate = self
            .whole_sample_rate()
            .ok_or(RenderError::InvalidSampleRate)?;
        self.check_offline_hosting()?;
        if block_size == 0 {
            return Err(RenderError::InvalidBlockSize);
        }
        let mut output = Vec::new();
        output
            .try_reserve_exact(frames)
            .map_err(RenderError::OutputAllocation)?;
        output.resize(frames, [0.0; 2]);
        for block in output.chunks_mut(block_size) {
            self.process_offline(block)?;
        }
        Ok(Audio {
            sample_rate: file_rate,
            frames: output,
        })
    }
}

enum TrackSource {
    Clips(Vec<Clip>),
    ParallelAudio(parallel::Block),
    Frozen {
        audio: prepare::FrozenAudio,
        latency: ndms_mixer::SourceTiming,
    },
    Instrument(Box<PlayedInstrument>),
    Silent,
}

impl TrackSource {
    fn process_audio(&self, start: u64, frames: &mut [Frame]) {
        match self {
            Self::Clips(clips) => parallel::mix_clips(clips, start, frames),
            Self::ParallelAudio(block) => block.copy_to(start, frames),
            Self::Frozen { audio, .. } => {
                if let Ok(start) = usize::try_from(start)
                    && let Some(source) = audio.frames().get(start..)
                {
                    let len = source.len().min(frames.len());
                    frames[..len].copy_from_slice(&source[..len]);
                }
            }
            Self::Instrument(_) | Self::Silent => {}
        }
    }
}

/// The signature that devices hear at a beat. A scene sets the base signature, and authored
/// markers lead it (Transport.cpp 73-83 at ea4778c2).
pub(crate) fn meter_at(
    meter: &ndms_transport::MeterMap,
    beat: f64,
    scene: Option<SessionMeter>,
) -> ndms_transport::MeterMarker {
    match scene {
        Some(scene) if !meter.has_markers() => {
            ndms_transport::MeterMarker::new(0, scene.numerator.into(), scene.denominator.into())
        }
        _ => meter.at_beat(beat).marker,
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct InstrumentKeys<'a> {
    pub notes: ndms_racks::NoteTimelines<'a>,
    pub pool: Option<&'a rayon_core::ThreadPool>,
    pub prepared: Option<(&'a [Frame], &'a [ndms_midi::MidiEvent])>,
    /// The beat automation reads while the transport is stopped.
    pub parked: Option<f64>,
    pub stopped: bool,
    pub offline: bool,
    pub rack_replays: &'a [LiveMidiEvent],
    pub external_replays: &'a [LiveMidiEvent],
    pub direct: Option<&'a [Frame]>,
    /// The signature of the applied scene, which leads the base signature.
    pub scene_meter: Option<SessionMeter>,
    rack: ndms_mixer::RackKeyBlock<'a>,
    target: usize,
    before: &'a [TrackSource],
    after: &'a [TrackSource],
    start: u64,
}

impl<'a> InstrumentKeys<'a> {
    pub fn span(self, offset: usize, end: usize) -> Self {
        Self {
            direct: self.direct.map(|key| key_span(key, offset..end)),
            ..self
        }
    }

    pub fn rack(
        self,
        path: &[(usize, usize)],
        start: u64,
        len: usize,
    ) -> Option<ndms_effects::Sidechain<'a>> {
        let address = match *path {
            [(chain, slot)] => (None, chain, slot),
            [(outer, _), (chain, slot)] => (Some(outer), chain, slot),
            _ => return None,
        };
        let (key, part) = self.rack.get(address)?;
        let offset = usize::try_from(start.checked_sub(self.start)?).ok()?;
        let source = part.map_or(key.frames, |part| {
            part_output(self.before, self.after, self.target, part).unwrap_or_default()
        });
        Some(ndms_effects::Sidechain {
            frames: key_span(source, offset..offset + len),
            gain_db: key.gain_db,
            mix: key.mix,
        })
    }
}

/// One span of a key. A part that is gone, bypassed or muted has none and reads silence,
/// because a detector without a full span listens to its own input instead
/// (Nota RenderSessionAndMonitor.cpp:452-470).
fn key_span(key: &[Frame], span: std::ops::Range<usize>) -> &[Frame] {
    static SILENCE: [Frame; MIX_FRAMES] = [[0.0; 2]; MIX_FRAMES];
    let len = span.len().min(MIX_FRAMES);
    key.get(span).unwrap_or(&SILENCE[..len])
}

fn part_output<'a>(
    before: &'a [TrackSource],
    after: &'a [TrackSource],
    target: usize,
    part: ndms_mixer::RackKeyPart,
) -> Option<&'a [Frame]> {
    let source = if part.track < target {
        before.get(part.track)
    } else if part.track > target {
        after.get(part.track - target - 1)
    } else {
        None
    };
    match (part.audible, source) {
        (true, Some(TrackSource::Instrument(source))) => {
            source.key_part_output(part.part, part.pre)
        }
        _ => None,
    }
}

fn keyed_source<'a>(
    tracks: &'a mut [TrackSource],
    target: usize,
    key: Option<ndms_mixer::InstrumentKey<'a>>,
    rack: ndms_mixer::RackKeyBlock<'a>,
    start: u64,
) -> (&'a mut TrackSource, InstrumentKeys<'a>) {
    use ndms_mixer::InstrumentKey;

    let (before, from_target) = tracks.split_at_mut(target);
    let (target_track, after) = from_target.split_first_mut().expect("prepared source");
    let direct = match key {
        Some(InstrumentKey::Track(frames)) => Some(frames),
        Some(InstrumentKey::Part {
            track,
            part,
            audible,
        }) => Some(
            part_output(
                before,
                after,
                target,
                ndms_mixer::RackKeyPart {
                    track,
                    part,
                    audible,
                    pre: false,
                },
            )
            .unwrap_or_default(),
        ),
        None => None,
    };
    (
        target_track,
        InstrumentKeys {
            notes: ndms_racks::NoteTimelines::default(),
            pool: None,
            prepared: None,
            parked: None,
            stopped: false,
            offline: false,
            rack_replays: &[],
            external_replays: &[],
            direct,
            scene_meter: None,
            rack,
            target,
            before,
            after,
            start,
        },
    )
}
