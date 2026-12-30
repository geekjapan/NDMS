// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{HashMap, TryReserveError, hash_map::Entry};
use std::sync::{Arc, Mutex};

pub(crate) mod automation;
mod budget;
mod midi;
mod rack;
pub use ndms_racks::HostedTelemetry;
pub use rack::{PreparedOfflineRackEffect, PreparedOfflineRackInstrument};

use ndms_effects::Sidechain;
use ndms_media::Audio;
use ndms_midi::MidiEvent;
use ndms_mixer::{EffectId, Frame, NodeId};
use ndms_plugins::{
    AudioBlock, BLOCK_FRAMES, ParameterEvent, PluginControl, PluginEffect, PluginError, PluginHost,
    PluginId, PluginInfo, wire::MAX_EVENTS,
};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use thiserror::Error;

use crate::{RenderError, Renderer, SessionMeter, StreamingPolicy, custom::CustomPrograms};

pub(crate) mod diagnostics;

#[cfg(test)]
mod cv_tests;

const MAX_HOSTED_LATENCY: usize = 1_048_576;

pub type HostedNode = NodeId;

#[derive(Debug, Error)]
pub enum HostedInsertError {
    #[error("the hosted effect has not completed loading")]
    NotReady,
    #[error("the hosted effect and control belong to different workers")]
    WrongControl,
    #[error("the hosted effect control is busy or unavailable")]
    ControlUnavailable,
    #[error("invalid hosted insert binding at {0:?}")]
    InvalidBinding(EffectId),
    #[error("more than one prepared instance was supplied for {0:?}")]
    Duplicate(EffectId),
    #[error("the approved plugin at {0:?} does not match the project plugin")]
    PluginMismatch(EffectId),
    #[error("the approved plugin at {insert:?} uses {actual} Hz, expected {expected} Hz")]
    SampleRate {
        insert: EffectId,
        actual: f64,
        expected: f64,
    },
    #[error("hosted insert {0:?} has an unsupported sidechain or automation lane")]
    UnsupportedRouting(EffectId),
    #[error("hosted insert latency exceeds the supported range")]
    Latency,
    #[error("cannot allocate the latency-aligned hosted insert buffers")]
    Allocation(#[source] TryReserveError),
    #[error(transparent)]
    Plugin(#[from] PluginError),
}

#[derive(Clone, Copy)]
struct Binding {
    insert: EffectId,
    plugin: PluginId,
    rate: f64,
    latency: usize,
}

/// A single explicitly opened playback instance bound to one document insert.
pub struct PreparedHostedInsert {
    binding: Binding,
    rack: Option<rack::Target>,
    host: Host,
    identity: Option<Arc<()>>,
}

/// An installed host's metadata for preparing an additive graph.
#[derive(Clone)]
pub struct HostedContinuation {
    binding: Binding,
    rack: Option<rack::Target>,
    info: Arc<PluginInfo>,
    identity: Arc<()>,
}

impl HostedContinuation {
    /// Reserve the installed host's graph position without opening another worker.
    pub fn prepare(&self) -> PreparedHostedInsert {
        PreparedHostedInsert {
            binding: self.binding,
            rack: self.rack,
            host: Host::Pending(self.info.clone()),
            identity: Some(self.identity.clone()),
        }
    }
}

impl PreparedHostedInsert {
    /// Call on the control thread after the worker reports Ready.
    pub fn new(
        node: HostedNode,
        slot: usize,
        endpoint: PluginEffect,
        control: Arc<Mutex<PluginControl>>,
    ) -> Result<Self, HostedInsertError> {
        Self::bind(
            EffectId {
                node,
                slot: Some(slot),
            },
            None,
            endpoint,
            control,
        )
    }

    /// Bind a MIDI-producing track to an already approved instrument worker.
    pub fn new_instrument(
        track: usize,
        endpoint: PluginEffect,
        control: Arc<Mutex<PluginControl>>,
    ) -> Result<Self, HostedInsertError> {
        Self::bind(
            EffectId {
                node: NodeId::Track(track),
                slot: None,
            },
            None,
            endpoint,
            control,
        )
    }

    /// Bind an approved effect worker to a child of a track or master rack.
    pub fn new_rack_effect(
        node: HostedNode,
        rack_slot: Option<usize>,
        address: ndms_racks::HostedEffectAddress,
        endpoint: PluginEffect,
        control: Arc<Mutex<PluginControl>>,
    ) -> Result<Self, HostedInsertError> {
        Self::bind(
            EffectId {
                node,
                slot: rack_slot,
            },
            Some(rack::Target::Effect(address)),
            endpoint,
            control,
        )
    }

    /// Bind an approved instrument worker to an instrument chain or drum pad.
    pub fn new_rack_instrument(
        track: usize,
        address: ndms_racks::HostedInstrumentAddress,
        endpoint: PluginEffect,
        control: Arc<Mutex<PluginControl>>,
    ) -> Result<Self, HostedInsertError> {
        Self::bind(
            EffectId {
                node: NodeId::Track(track),
                slot: None,
            },
            Some(rack::Target::Instrument(address)),
            endpoint,
            control,
        )
    }

    fn bind(
        insert: EffectId,
        rack: Option<rack::Target>,
        endpoint: PluginEffect,
        control: Arc<Mutex<PluginControl>>,
    ) -> Result<Self, HostedInsertError> {
        if !endpoint.is_ready() {
            return Err(HostedInsertError::NotReady);
        }
        let instrument = rack.map_or(insert.slot.is_none(), rack::Target::is_instrument);
        if endpoint
            .info()
            .is_none_or(|info| info.instrument != instrument)
        {
            return Err(HostedInsertError::InvalidBinding(insert));
        }
        let guard = control
            .try_lock()
            .map_err(|_| HostedInsertError::ControlUnavailable)?;
        if !endpoint.belongs_to(&guard) {
            return Err(HostedInsertError::WrongControl);
        }
        drop(guard);
        let binding = Binding {
            insert,
            plugin: endpoint.plugin_id(),
            rate: f64::from(endpoint.sample_rate()),
            latency: endpoint.latency_frames() as usize,
        };
        Ok(Self {
            binding,
            rack,
            host: Host::Realtime(Box::new(RealtimeHost {
                endpoint,
                _control: control,
            })),
            identity: Some(Arc::new(())),
        })
    }

    pub fn continuation(&self) -> Option<HostedContinuation> {
        Some(HostedContinuation {
            binding: self.binding,
            rack: self.rack,
            info: Arc::new(self.host.info()?.clone()),
            identity: self.identity.clone()?,
        })
    }
}

/// A separate, explicitly opened host for blocking offline use.
pub struct PreparedOfflineHostedInsert {
    binding: Binding,
    host: PluginHost,
}

impl PreparedOfflineHostedInsert {
    pub fn new(node: HostedNode, slot: usize, host: PluginHost) -> Result<Self, HostedInsertError> {
        Self::bind(
            EffectId {
                node,
                slot: Some(slot),
            },
            host,
        )
    }

    /// Bind a MIDI-producing track to a separate approved synchronous host.
    pub fn new_instrument(track: usize, host: PluginHost) -> Result<Self, HostedInsertError> {
        Self::bind(
            EffectId {
                node: NodeId::Track(track),
                slot: None,
            },
            host,
        )
    }

    fn bind(insert: EffectId, host: PluginHost) -> Result<Self, HostedInsertError> {
        let info = host.info();
        if info.instrument != insert.slot.is_none() {
            return Err(HostedInsertError::InvalidBinding(insert));
        }
        let binding = Binding {
            insert,
            plugin: info.descriptor.id,
            rate: info.sample_rate,
            latency: (info.latency_frames as usize)
                .checked_add(BLOCK_FRAMES)
                .ok_or(HostedInsertError::Latency)?,
        };
        Ok(Self { binding, host })
    }
}

/// Keeps the blocking host inaccessible to the realtime renderer and output endpoint.
pub struct HostedOfflineRenderer {
    renderer: Renderer,
    rack_faults: Option<rack::RackFault>,
    failed: bool,
}

impl HostedOfflineRenderer {
    pub fn prepare(
        document: &ProjectDocument,
        rate: impl Into<f64>,
        inserts: Vec<PreparedOfflineHostedInsert>,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_custom(document, rate, inserts, &CustomPrograms::default())
    }

    /// Assemble an offline graph from independent synchronous hosts and approved programs.
    pub fn prepare_with_custom(
        document: &ProjectDocument,
        rate: impl Into<f64>,
        inserts: Vec<PreparedOfflineHostedInsert>,
        custom: &CustomPrograms,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_sources(document, rate, inserts, custom, StreamingPolicy::Memory)
    }

    pub fn prepare_with_sources(
        document: &ProjectDocument,
        rate: impl Into<f64>,
        inserts: Vec<PreparedOfflineHostedInsert>,
        custom: &CustomPrograms,
        policy: StreamingPolicy,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_rack_effects(document, rate, inserts, Vec::new(), custom, policy)
    }

    pub fn prepare_with_rack_effects(
        document: &ProjectDocument,
        rate: impl Into<f64>,
        inserts: Vec<PreparedOfflineHostedInsert>,
        rack_effects: Vec<PreparedOfflineRackEffect>,
        custom: &CustomPrograms,
        policy: StreamingPolicy,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_rack_plugins(
            document,
            rate,
            inserts,
            rack_effects,
            Vec::new(),
            custom,
            policy,
        )
    }

    pub fn prepare_with_rack_plugins(
        document: &ProjectDocument,
        rate: impl Into<f64>,
        inserts: Vec<PreparedOfflineHostedInsert>,
        rack_effects: Vec<PreparedOfflineRackEffect>,
        rack_instruments: Vec<PreparedOfflineRackInstrument>,
        custom: &CustomPrograms,
        policy: StreamingPolicy,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_frozen(
            document,
            rate,
            inserts,
            (rack_effects, rack_instruments),
            custom,
            policy,
            [],
        )
    }

    /// An offline mix can play printed tracks alongside independently hosted inserts.
    pub fn prepare_with_frozen(
        document: &ProjectDocument,
        rate: impl Into<f64>,
        inserts: Vec<PreparedOfflineHostedInsert>,
        racks: (
            Vec<PreparedOfflineRackEffect>,
            Vec<PreparedOfflineRackInstrument>,
        ),
        custom: &CustomPrograms,
        policy: StreamingPolicy,
        frozen: impl Into<crate::FrozenPlaybackSources>,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_frozen_in_mode(
            document, rate, inserts, racks, custom, policy, frozen, true,
        )
    }

    /// Prepare a blocking graph with the requested plug-in processing mode.
    #[expect(
        clippy::too_many_arguments,
        reason = "takes the offline mix inputs and the requested plug-in processing mode"
    )]
    pub fn prepare_with_frozen_in_mode(
        document: &ProjectDocument,
        rate: impl Into<f64>,
        inserts: Vec<PreparedOfflineHostedInsert>,
        racks: (
            Vec<PreparedOfflineRackEffect>,
            Vec<PreparedOfflineRackInstrument>,
        ),
        custom: &CustomPrograms,
        policy: StreamingPolicy,
        frozen: impl Into<crate::FrozenPlaybackSources>,
        offline_mode: bool,
    ) -> Result<Self, RenderError> {
        let (rack_effects, rack_instruments) = racks;
        let rate = rate.into();
        let mut hosted = HostedInserts::bind_offline(document, rate, inserts, offline_mode)?;
        let rack_faults = rack::bind(
            &mut hosted,
            document,
            rate,
            rack_effects,
            rack_instruments,
            offline_mode,
        )?;
        hosted.synchronous = hosted.clock.is_some();
        Ok(Self {
            renderer: Renderer::prepare_hosted(
                document,
                rate,
                hosted,
                &custom.for_offline(),
                policy,
                frozen,
            )?,
            rack_faults,
            failed: false,
        })
    }

    pub fn duration_frames(&self) -> u64 {
        self.renderer.duration_frames()
    }

    pub fn position(&self) -> u64 {
        self.renderer.position()
    }

    pub fn sample_rate(&self) -> f64 {
        self.renderer.sample_rate()
    }

    pub fn sample_phase(&self) -> f64 {
        self.renderer.tempo.sample_phase()
    }

    pub fn seek(&mut self, frame: u64) -> Result<(), RenderError> {
        self.seek_with_phase(frame, 0.0)
    }

    pub fn seek_with_phase(&mut self, frame: u64, phase: f64) -> Result<(), RenderError> {
        self.check_host()?;
        self.renderer.seek_with_phase(frame, phase, false);
        self.check_host()
    }

    pub fn process(&mut self, output: &mut [Frame]) -> Result<(), RenderError> {
        self.process_observed(output, None, |_, _, _| {})
    }

    pub fn session_track_count(&self) -> usize {
        self.renderer.session_track_count()
    }

    pub fn has_cue_audio(&self) -> bool {
        self.renderer.has_cue_audio()
    }

    /// See [`Renderer::swap_host_click`].
    pub fn swap_host_click(&mut self, click: &mut crate::HostClick) {
        self.renderer.swap_host_click(click);
    }

    pub fn process_observed(
        &mut self,
        output: &mut [Frame],
        cue: Option<&mut [Frame]>,
        meter: impl FnMut(NodeId, u64, &[Frame]),
    ) -> Result<(), RenderError> {
        self.check_host()?;
        let result = self
            .renderer
            .process_offline_observed(output, cue, meter, |_| {});
        self.check_host()?;
        result
    }

    pub fn prepare_track_capture(&mut self, track: usize) -> Result<usize, RenderError> {
        self.check_host()?;
        self.renderer.prepare_track_capture(track)?;
        self.renderer
            .track_tap_latency(track)
            .ok_or_else(|| RenderError::InvalidSetting("invalid capture track".into()))
    }

    /// Frames that the plug-in workers add to a track capture beyond its reported latency.
    pub fn track_tap_pipeline(&self, track: usize) -> usize {
        self.renderer.tap_pipeline.get(track).copied().unwrap_or(0)
    }

    pub fn process_freeze_tap(
        &mut self,
        output: &mut [Frame],
        track: usize,
        tap: &mut [Frame],
    ) -> Result<(), RenderError> {
        self.check_host()?;
        let result = self.renderer.process_offline_freeze_tap(output, track, tap);
        self.check_host()?;
        result
    }

    pub fn process_track_tap(
        &mut self,
        output: &mut [Frame],
        track: usize,
        tap: &mut [Frame],
    ) -> Result<(), RenderError> {
        self.check_host()?;
        let result = self.renderer.process_offline_track_tap(output, track, tap);
        self.check_host()?;
        result
    }

    pub fn render(&mut self, frames: usize, block_size: usize) -> Result<Audio, RenderError> {
        let file_rate = self
            .renderer
            .whole_sample_rate()
            .ok_or(RenderError::InvalidSampleRate)?;
        self.check_host()?;
        if block_size == 0 {
            return Err(RenderError::InvalidBlockSize);
        }
        let mut output = Vec::new();
        output
            .try_reserve_exact(frames)
            .map_err(RenderError::OutputAllocation)?;
        output.resize(frames, [0.0; 2]);
        for block in output.chunks_mut(block_size) {
            self.process(block)?;
        }
        Ok(Audio {
            sample_rate: file_rate,
            frames: output,
        })
    }

    fn check_host(&mut self) -> Result<(), RenderError> {
        let rack_error = self
            .rack_faults
            .as_ref()
            .and_then(|fault| fault.lock().ok()?.take());
        if let Some(error) = rack_error.or_else(|| self.renderer.take_hosted_error()) {
            self.failed = true;
            return Err(HostedInsertError::Plugin(error).into());
        }
        if self.failed {
            return Err(HostedInsertError::Plugin(PluginError::Protocol(
                "offline renderer stopped after a plugin error",
            ))
            .into());
        }
        Ok(())
    }
}

pub(crate) struct HostedClock {
    tempo: TempoMap,
    meter: ndms_transport::MeterMap,
    rate: f64,
    loop_region: Option<ndms_plugins::PluginLoop>,
    budget: budget::WorkerBudget,
    stopped_at: std::sync::atomic::AtomicU64,
    sample_phase: std::sync::atomic::AtomicU64,
    /// The signature a launched scene set, numerator first, or zero.
    scene_meter: std::sync::atomic::AtomicU64,
}

impl HostedClock {
    fn prepare(document: &ProjectDocument, rate: f64) -> Result<Self, RenderError> {
        let manifest = document.manifest();
        let tempo = TempoMap::from_manifest(manifest)?;
        let loop_region =
            crate::prepare::loop_window(&manifest["transport"], &tempo, rate)?.map(|window| {
                ndms_plugins::PluginLoop {
                    beats: window.beats,
                    samples: [window.frames.start as i64, window.frames.end as i64],
                }
            });
        Ok(Self {
            tempo,
            meter: ndms_transport::MeterMap::from_manifest(manifest)?,
            rate,
            loop_region,
            budget: budget::WorkerBudget::new(),
            stopped_at: u64::MAX.into(),
            sample_phase: 0.into(),
            scene_meter: 0.into(),
        })
    }

    pub(crate) fn set_scene_meter(&self, meter: Option<SessionMeter>) {
        let packed = meter.map_or(0, |meter| {
            u64::from(meter.numerator) << 32 | u64::from(meter.denominator)
        });
        self.scene_meter
            .store(packed, std::sync::atomic::Ordering::Relaxed);
    }

    /// A scene sets the base signature and markers lead it (Transport.cpp:73-83).
    fn meter_at(&self, beat: f64) -> [u32; 2] {
        let scene = self.scene_meter.load(std::sync::atomic::Ordering::Relaxed);
        if scene != 0 && !self.meter.has_markers() {
            return [(scene >> 32) as u32, scene as u32];
        }
        let marker = self.meter.at_beat(beat + 1e-10).marker;
        [marker.numerator, marker.denominator]
    }

    pub(crate) fn set_sample_phase(&self, phase: f64) {
        self.sample_phase
            .store(phase.to_bits(), std::sync::atomic::Ordering::Relaxed);
    }

    fn phase(&self) -> f64 {
        f64::from_bits(self.sample_phase.load(std::sync::atomic::Ordering::Relaxed))
    }

    pub(crate) fn hold(&self, position: Option<u64>) {
        self.stopped_at.store(
            position.unwrap_or(u64::MAX),
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    fn parked(&self) -> Option<u64> {
        let frame = self.stopped_at.load(std::sync::atomic::Ordering::Relaxed);
        (frame != u64::MAX).then_some(frame)
    }

    fn snapshot(&self, frame: u64) -> ndms_plugins::PluginTransport {
        let parked = self.parked();
        let playing = parked.is_none();
        let frame = parked.unwrap_or(frame);
        let beat = self
            .tempo
            .beat_at_sample(frame as f64 + self.phase(), self.rate);
        let [numerator, denominator] = self.meter_at(beat);
        let sample_position = i64::try_from(frame).unwrap_or(i64::MAX);
        ndms_plugins::PluginTransport {
            sample_position,
            beat_position: beat,
            tempo: self.tempo.clock_bpm(beat),
            numerator,
            denominator,
            playing,
            loop_region: self
                .loop_region
                .filter(|region| sample_position < region.samples[1]),
        }
    }
}

#[derive(Default)]
pub(crate) struct HostedInserts {
    #[cfg(unix)]
    pub(crate) audio_units: Vec<ndms_plugins::AudioUnitTarget>,
    processors: HashMap<EffectId, HostedProcessor>,
    racks: HashMap<EffectId, ndms_racks::RackHosts>,
    pub(crate) clock: Option<Arc<HostedClock>>,
    pub(crate) allow_unavailable_rack_children: bool,
    /// The graph waits for its hosts, so a track can be printed from it.
    pub(crate) synchronous: bool,
}

impl HostedInserts {
    fn clock(
        &mut self,
        document: &ProjectDocument,
        rate: f64,
    ) -> Result<Arc<HostedClock>, RenderError> {
        if let Some(clock) = &self.clock {
            return Ok(clock.clone());
        }
        let clock = Arc::new(HostedClock::prepare(document, rate)?);
        self.clock = Some(clock.clone());
        Ok(clock)
    }

    pub(crate) fn take_rack(&mut self, owner: EffectId) -> ndms_racks::RackHosts {
        let mut rack = self.racks.remove(&owner).unwrap_or_default();
        rack.allow_unavailable = self.allow_unavailable_rack_children;
        rack
    }

    pub(crate) fn reject_unused_racks(&self) -> Result<(), HostedInsertError> {
        match self.racks.keys().next() {
            Some(owner) => Err(HostedInsertError::InvalidBinding(*owner)),
            None => Ok(()),
        }
    }

    pub(crate) fn bind(
        document: &ProjectDocument,
        rate: f64,
        mut inserts: Vec<PreparedHostedInsert>,
    ) -> Result<Self, RenderError> {
        inserts.retain(|insert| !is_saved_frozen(document, insert.binding.insert.node));
        let mut bindings = Self::default();
        if inserts.is_empty() {
            return Ok(bindings);
        }
        let clock = bindings.clock(document, rate)?;
        for PreparedHostedInsert {
            binding,
            rack,
            host,
            identity,
        } in inserts
        {
            #[cfg(unix)]
            let mut host = host;
            if matches!(&host, Host::Realtime(host) if !host.endpoint.is_ready()) {
                return Err(HostedInsertError::NotReady.into());
            }
            #[cfg(unix)]
            if let Host::Realtime(live) = &mut host
                && let Some(unit) = live.endpoint.take_audio_unit()
            {
                bindings.audio_units.push(unit);
            }
            if let Some(target) = rack {
                rack::bind_realtime(
                    &mut bindings,
                    document,
                    &clock,
                    binding,
                    target,
                    host,
                    identity,
                )?;
            } else {
                bindings.insert(document, rate, &clock, binding, host, false)?;
                bindings
                    .processors
                    .get_mut(&binding.insert)
                    .expect("inserted hosted processor")
                    .identity = identity;
            }
        }
        Ok(bindings)
    }

    fn bind_offline(
        document: &ProjectDocument,
        rate: f64,
        mut inserts: Vec<PreparedOfflineHostedInsert>,
        offline_mode: bool,
    ) -> Result<Self, RenderError> {
        inserts.retain(|insert| !is_saved_frozen(document, insert.binding.insert.node));
        let mut bindings = Self::default();
        if inserts.is_empty() {
            return Ok(bindings);
        }
        let clock = bindings.clock(document, rate)?;
        for PreparedOfflineHostedInsert { binding, host } in inserts {
            bindings.insert(
                document,
                rate,
                &clock,
                binding,
                Host::Offline(Box::new(OfflineHost {
                    host,
                    output: None,
                    error: None,
                    failed: false,
                })),
                offline_mode,
            )?;
        }
        Ok(bindings)
    }

    fn insert(
        &mut self,
        document: &ProjectDocument,
        rate: f64,
        clock: &Arc<HostedClock>,
        binding: Binding,
        mut host: Host,
        offline_mode: bool,
    ) -> Result<(), HostedInsertError> {
        let insert = binding.insert;
        if binding.rate != rate {
            return Err(HostedInsertError::SampleRate {
                insert,
                actual: binding.rate,
                expected: rate,
            });
        }
        let manifest = document.manifest();
        let owner = rack::owner_row(manifest, insert.node);
        let (device, kind) = if let Some(slot) = insert.slot {
            (&owner["devices"][slot], "builtinKind")
        } else {
            if owner["type"].as_i64() != Some(1) {
                return Err(HostedInsertError::InvalidBinding(insert));
            }
            (&owner["instrument"], "kind")
        };
        if !device.is_object()
            || device["bypassed"].as_bool() == Some(true)
            || device[kind].as_i64() != Some(-1)
        {
            return Err(HostedInsertError::InvalidBinding(insert));
        }
        if device["pluginId"].as_str().and_then(|id| id.parse().ok()) != Some(binding.plugin) {
            return Err(HostedInsertError::PluginMismatch(insert));
        }
        let info = host.info().ok_or(HostedInsertError::NotReady)?;
        let automation = automation::AutomationLanes::bind(owner, insert.slot, info, &clock.tempo)
            .ok_or(HostedInsertError::UnsupportedRouting(insert))?;
        let Entry::Vacant(entry) = self.processors.entry(insert) else {
            return Err(HostedInsertError::Duplicate(insert));
        };
        let latency = match &mut host {
            Host::Offline(offline) => synchronous_latency(&mut offline.host, offline_mode)?,
            _ => binding.latency,
        };
        let mut processor = HostedProcessor::new(host, latency, clock.clone(), automation)?;
        if processor.accepts_sidechain() {
            processor.mix = device["sidechainMix"].as_f64().unwrap_or(1.).clamp(0., 1.) as f32;
        }
        entry.insert(processor);
        Ok(())
    }

    pub(crate) fn take(&mut self, insert: EffectId) -> Option<HostedProcessor> {
        self.processors.remove(&insert)
    }

    /// Keep disconnected routes and hosted automation in the saved document only.
    pub(crate) fn mixer_document(
        &self,
        document: &ProjectDocument,
    ) -> Result<Option<ProjectDocument>, RenderError> {
        let mut projection = None;
        for (insert, processor) in &self.processors {
            if let Some(slot) = insert.slot {
                let owner = rack::owner_row(document.manifest(), insert.node);
                let device = &owner["devices"][slot];
                if let Some(source) = device["sidechainSource"].as_u64()
                    && (!processor.accepts_sidechain()
                        || document.manifest()["tracks"].get(source as usize).is_none())
                {
                    let manifest = projection.get_or_insert_with(|| document.manifest().clone());
                    let owner = match insert.node {
                        NodeId::Track(track) => &mut manifest["tracks"][track],
                        NodeId::Master => &mut manifest["master"],
                    };
                    owner["devices"][slot]["sidechainSource"] = (-1).into();
                }
                continue;
            }
            let NodeId::Track(track) = insert.node else {
                continue;
            };
            if document.manifest()["tracks"][track]["automation"]
                .as_array()
                .is_some_and(|lanes| lanes.iter().any(automation::instrument_lane))
            {
                let manifest = projection.get_or_insert_with(|| document.manifest().clone());
                if let Some(lanes) = manifest["tracks"][track]["automation"].as_array_mut() {
                    lanes.retain(|lane| !automation::instrument_lane(lane));
                }
            }
        }
        rack::strip_automation(document, &mut projection)?;
        projection
            .map(|manifest| document.with_manifest(manifest))
            .transpose()
            .map_err(|error| RenderError::InvalidSetting(error.to_string()))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.processors.is_empty()
    }
}

fn is_saved_frozen(document: &ProjectDocument, owner: NodeId) -> bool {
    matches!(owner, NodeId::Track(track) if !document.manifest()["tracks"][track]["frozenState"].is_null())
}

fn synchronous_latency(
    host: &mut PluginHost,
    offline_mode: bool,
) -> Result<usize, HostedInsertError> {
    match host.set_offline(offline_mode) {
        Ok(()) => {}
        // The offline hint is optional for Audio Units.
        Err(PluginError::Rejected(message))
            if message == "Audio Unit does not expose an offline-mode switch" => {}
        Err(error) => return Err(error.into()),
    }
    (host.info().latency_frames as usize)
        .checked_add(BLOCK_FRAMES)
        .ok_or(HostedInsertError::Latency)
}

struct RealtimeHost {
    endpoint: PluginEffect,
    // The graph returns this handle with the endpoint to the control thread.
    _control: Arc<Mutex<PluginControl>>,
}

struct OfflineHost {
    host: PluginHost,
    output: Option<AudioBlock>,
    error: Option<PluginError>,
    failed: bool,
}

impl OfflineHost {
    fn fail(&mut self, error: PluginError) {
        self.failed = true;
        self.error = Some(error);
    }
}

enum Host {
    Pending(Arc<PluginInfo>),
    Realtime(Box<RealtimeHost>),
    Offline(Box<OfflineHost>),
    Trace(diagnostics::TraceSink),
}

impl Host {
    fn info(&self) -> Option<&PluginInfo> {
        match self {
            Self::Pending(info) => Some(info),
            Self::Realtime(host) => host.endpoint.info(),
            Self::Offline(host) => Some(host.host.info()),
            #[cfg(test)]
            Self::Trace(sink) => sink.plugin_info.as_ref(),
            #[cfg(not(test))]
            Self::Trace(_) => None,
        }
    }
}

struct MappedParameter {
    id: u32,
    min: f32,
    max: f32,
    value: Option<f32>,
    dirty: bool,
    /// Where the control was before a cable moved it, in the plug-in's own units.
    base: Option<f32>,
}

pub(crate) struct HostedProcessor {
    host: Host,
    identity: Option<Arc<()>>,
    input: AudioBlock,
    sidechain: Option<AudioBlock>,
    mix: f32,
    wet: Option<AudioBlock>,
    tile_offset: usize,
    dry: DryDelay,
    clock: Arc<HostedClock>,
    transport: Option<ndms_plugins::PluginTransport>,
    automation: automation::AutomationLanes,
    parameters: [ParameterEvent; MAX_EVENTS],
    parameter_count: usize,
    mapped_parameters: Vec<MappedParameter>,
    mapped_room: usize,
    midi: Option<Box<midi::MidiBlock>>,
    invalid_tile: bool,
    dropped_events: bool,
}

impl HostedProcessor {
    fn new(
        host: Host,
        latency: usize,
        clock: Arc<HostedClock>,
        automation: automation::AutomationLanes,
    ) -> Result<Self, HostedInsertError> {
        let instrument = match &host {
            Host::Trace(_) => host.info().is_none_or(|info| info.instrument),
            _ => host.info().is_some_and(|info| info.instrument),
        };
        Ok(Self {
            host,
            identity: None,
            input: [[0.0; 2]; BLOCK_FRAMES],
            sidechain: None,
            mix: 1.,
            wet: None,
            tile_offset: 0,
            dry: DryDelay::new(latency)?,
            clock,
            transport: None,
            automation,
            parameters: [ParameterEvent::default(); MAX_EVENTS],
            parameter_count: 0,
            // Room for the controls of the previous graph that this one may have to restore.
            mapped_parameters: Vec::with_capacity(MAX_EVENTS),
            mapped_room: 0,
            midi: instrument.then(|| Box::new(midi::MidiBlock::new())),
            invalid_tile: false,
            dropped_events: false,
        })
    }

    pub(crate) fn swap_curve(&mut self, id: u32, next: &mut automation::TimedCurve) -> bool {
        self.automation.swap_curve(id, next)
    }

    fn accepts_sidechain(&self) -> bool {
        self.host
            .info()
            .is_some_and(|info| info.descriptor.sidechain.is_some())
    }

    pub(crate) fn latency_frames(&self) -> usize {
        self.dry.samples.len()
    }

    /// The latency of the plug-in itself, without the block that its worker holds.
    pub(crate) fn reported_latency(&self) -> usize {
        self.latency_frames() - BLOCK_FRAMES
    }

    pub(crate) fn is_prepared_live(&self) -> bool {
        !matches!(self.host, Host::Pending(_))
    }

    pub(crate) fn can_continue_live_from(&self, old: &Self) -> bool {
        matches!(self.host, Host::Pending(_))
            && old.is_prepared_live()
            && self.latency_frames() == old.latency_frames()
            && self
                .identity
                .as_ref()
                .zip(old.identity.as_ref())
                .is_some_and(|(next, old)| Arc::ptr_eq(next, old))
    }

    pub(crate) fn move_live_from(next: &mut Box<Self>, old: &mut Box<Self>) {
        debug_assert!(next.can_continue_live_from(old));
        std::mem::swap(next, old);
        // Keep the open tile and worker state while adopting the incoming graph's clock.
        std::mem::swap(&mut next.clock, &mut old.clock);
        std::mem::swap(&mut next.mix, &mut old.mix);
        std::mem::swap(&mut next.automation, &mut old.automation);
        std::mem::swap(&mut next.mapped_parameters, &mut old.mapped_parameters);
        next.restore_released(&old.mapped_parameters);
    }

    /// EngineModulation.cpp:608-617 returns a control to its base when its cable goes away.
    fn restore_released(&mut self, previous: &[MappedParameter]) {
        for parameter in previous {
            let Some(base) = parameter.base else {
                continue;
            };
            let kept = self
                .mapped_parameters
                .iter()
                .any(|next| next.id == parameter.id);
            if kept
                || self.automation.controls(parameter.id)
                || (parameter.value == Some(base) && !parameter.dirty)
                || parameter.value.is_none()
                // The audio thread runs this, so it must not allocate.
                || self.mapped_parameters.len() == self.mapped_parameters.capacity()
            {
                continue;
            }
            self.mapped_parameters.push(MappedParameter {
                value: Some(base),
                dirty: true,
                ..*parameter
            });
        }
    }

    /// The saved position of a control, with the range the plug-in itself uses.
    fn ranged_parameter(&self, index: u32) -> Option<(u32, f32, f32, f32)> {
        let parameter = self.host.info()?.parameters.get(index as usize)?;
        (parameter.min.is_finite() && parameter.max.is_finite() && parameter.min <= parameter.max)
            .then_some((
                parameter.id,
                parameter.min,
                parameter.max,
                parameter.default,
            ))
    }

    fn map_parameter(&mut self, (id, min, max): (u32, f32, f32)) -> &mut MappedParameter {
        let mapped = &mut self.mapped_parameters;
        let index = mapped
            .iter()
            .position(|mapped| mapped.id == id)
            .unwrap_or_else(|| {
                mapped.push(MappedParameter {
                    id,
                    min,
                    max,
                    value: None,
                    dirty: false,
                    base: None,
                });
                mapped.len() - 1
            });
        &mut mapped[index]
    }

    fn set_mapped_parameter(&mut self, index: u32, value: f32) {
        if value.is_finite()
            && let Some((id, ..)) = self.ranged_parameter(index)
            && let Some(parameter) = self
                .mapped_parameters
                .iter_mut()
                .find(|parameter| parameter.id == id)
        {
            let value = value.clamp(parameter.min, parameter.max);
            if parameter.value != Some(value) {
                parameter.value = Some(value);
                parameter.dirty = true;
            }
        }
    }

    /// The normalized value a control has in a fresh instance. `None` means it has no such control.
    pub(crate) fn cv_default(&self, index: u32) -> Option<f32> {
        let (_, min, max, default) = self.ranged_parameter(index)?;
        let value = (default - min) / (max - min);
        Some(if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        })
    }

    /// Reserves a control for a cable. Its normalized base is restored with the cable's removal.
    pub(crate) fn bind_cv(&mut self, index: u32, base: f32) {
        let Some((id, min, max, _)) = self.ranged_parameter(index) else {
            return;
        };
        self.automation.release(id);
        let parameter = self.map_parameter((id, min, max));
        parameter
            .base
            .get_or_insert(min + base.clamp(0.0, 1.0) * (max - min));
        self.mapped_parameters.reserve(MAX_EVENTS);
    }

    pub(crate) fn set_cv(&mut self, index: u32, value: f32) {
        if let Some((_, min, max, _)) = self.ranged_parameter(index) {
            self.set_mapped_parameter(index, min + value * (max - min));
        }
    }

    pub(crate) fn reset(&mut self) {
        self.wet = None;
        self.sidechain = None;
        self.tile_offset = 0;
        self.dry.reset();
        self.parameter_count = 0;
        self.resend_mapped_parameters();
        self.invalid_tile = false;
        self.dropped_events = false;
        if let Some(midi) = &mut self.midi {
            midi.reset();
        }
        match &mut self.host {
            Host::Realtime(host) => host.endpoint.reset_audio(),
            Host::Offline(host) => {
                host.output = None;
                if !host.failed
                    && let Err(error) = host.host.reset()
                {
                    host.fail(error);
                }
            }
            Host::Trace(_) | Host::Pending(_) => {}
        }
    }

    pub(crate) fn process(&mut self, frames: &mut [Frame], start: u64, events: &[MidiEvent]) {
        self.process_with_sidechain(frames, start, events, None);
    }

    pub(crate) fn process_with_sidechain(
        &mut self,
        frames: &mut [Frame],
        start: u64,
        events: &[MidiEvent],
        sidechain: Option<Sidechain<'_>>,
    ) {
        self.process_block(frames, start, events, sidechain, None);
    }

    pub(crate) fn process_instrument(
        &mut self,
        frames: &mut [Frame],
        start: u64,
        events: &[MidiEvent],
        timeline: Option<&ndms_midi::MidiTimeline>,
    ) {
        self.process_block(frames, start, events, None, timeline);
    }

    fn process_block(
        &mut self,
        frames: &mut [Frame],
        start: u64,
        mut events: &[MidiEvent],
        sidechain: Option<Sidechain<'_>>,
        timeline: Option<&ndms_midi::MidiTimeline>,
    ) {
        let key = sidechain.filter(|_| self.accepts_sidechain());
        let gain = key.map_or(1., |key| 10_f32.powf(key.gain_db.clamp(-24., 24.) * 0.05));
        let mix = key.map_or(self.mix, |key| key.mix);
        let parked = self.clock.parked();
        if self.tile_offset != 0 && self.automation.takes_offsets() {
            self.append_mapped_parameters();
        }
        for (index, frame) in frames.iter_mut().enumerate() {
            let absolute = start.saturating_add(index as u64);
            if self.tile_offset == 0 {
                self.transport = Some(self.clock.snapshot(absolute));
                self.mapped_room = self.automation.room(self.clock.phase(), absolute);
                self.append_mapped_parameters();
                self.wet = match &mut self.host {
                    Host::Realtime(host) => self.clock.take_wet(&mut host.endpoint),
                    Host::Offline(host) => host.output.take(),
                    Host::Trace(_) | Host::Pending(_) => None,
                };
            }
            let offset = self.tile_offset;
            if !self.invalid_tile && (offset == 0 || parked.is_none()) {
                self.invalid_tile = !self.automation.append(
                    &self.clock.tempo,
                    self.clock.phase(),
                    parked.unwrap_or(absolute),
                    offset,
                    &mut self.parameters,
                    &mut self.parameter_count,
                );
            }
            if let Some(midi) = &mut self.midi {
                while let [event, rest @ ..] = events {
                    if event.frame_offset as usize > index {
                        break;
                    }
                    self.invalid_tile |= event.frame_offset as usize != index
                        || (!self.invalid_tile && !midi.push(event, offset, timeline));
                    events = rest;
                }
            }

            let input = if self.midi.is_some() {
                [0.0; 2]
            } else {
                frame.map(|value| if value.is_finite() { value } else { 0.0 })
            };
            self.input[offset] = input;
            if let Some(sample) = key.and_then(|key| key.frames.get(index)) {
                self.sidechain.get_or_insert([[0.; 2]; BLOCK_FRAMES])[offset] = sample.map(|v| {
                    let scaled = v * gain;
                    if scaled.is_finite() { scaled } else { 0. }
                });
            }
            let (dry, amount) = self.dry.tick(input, mix);
            *frame = match &self.wet {
                Some(wet) if amount == 1. => wet[offset],
                Some(wet) => {
                    std::array::from_fn(|i| dry[i] * (1. - amount) + wet[offset][i] * amount)
                }
                None => dry,
            };
            self.tile_offset += 1;
            if self.tile_offset == BLOCK_FRAMES {
                self.render_tile();
            }
        }
        if let Some(midi) = &mut self.midi {
            for event in events {
                if event.frame_offset as usize != frames.len() {
                    break;
                }
                self.invalid_tile |=
                    !self.invalid_tile && !midi.push(event, self.tile_offset, timeline);
            }
        }
        self.check_offline_events();
    }

    fn append_mapped_parameters(&mut self) {
        let mut waiting = None;
        for (index, parameter) in self.mapped_parameters.iter_mut().enumerate() {
            if parameter.dirty
                && let Some(value) = parameter.value
            {
                if self.mapped_room == 0 {
                    waiting = Some(index);
                    break;
                }
                self.mapped_room -= 1;
                self.parameters[self.parameter_count] = ParameterEvent {
                    id: parameter.id,
                    frame_offset: self.tile_offset as u32,
                    value,
                };
                self.parameter_count += 1;
                parameter.dirty = false;
            }
        }
        // A tile holds a limited number of events. The next one starts with those left over.
        if let Some(index) = waiting {
            self.mapped_parameters.rotate_left(index);
        }
    }

    fn resend_mapped_parameters(&mut self) {
        for parameter in &mut self.mapped_parameters {
            parameter.dirty = parameter.value.is_some();
        }
    }

    fn check_offline_events(&mut self) {
        // Offline output must never silently omit a press or move a release to the next tile.
        if let Host::Offline(host) = &mut self.host
            && !host.failed
            && (self.invalid_tile
                || self
                    .midi
                    .as_deref()
                    .is_some_and(midi::MidiBlock::incomplete))
        {
            host.fail(PluginError::InvalidRequest(
                "hosted events exceed a render tile's bounds",
            ));
        }
    }

    fn render_tile(&mut self) {
        self.check_offline_events();
        self.tile_offset = 0;
        let parameters = &self.parameters[..self.parameter_count];
        let midi = self
            .midi
            .as_deref()
            .map_or(&[][..], midi::MidiBlock::messages);
        let mut resend = false;
        match &mut self.host {
            Host::Realtime(host) => {
                if self.invalid_tile {
                    host.endpoint.reset_audio();
                    self.dropped_events = true;
                    resend = true;
                } else if !host.endpoint.submit_block_with_sidechain(
                    &self.input,
                    self.sidechain.as_ref(),
                    parameters,
                    midi,
                    self.transport,
                ) {
                    resend = true;
                    if self.midi.is_some() {
                        host.endpoint.reset_audio();
                        self.invalid_tile = true;
                        self.dropped_events = true;
                    }
                }
            }
            Host::Offline(host) if !host.failed => {
                match host.host.process_block_with_sidechain(
                    &self.input,
                    self.sidechain.as_ref(),
                    parameters,
                    midi,
                    self.transport,
                ) {
                    Ok(wet) => host.output = Some(wet),
                    Err(error) => host.fail(error),
                }
            }
            Host::Offline(_) | Host::Pending(_) => {}
            Host::Trace(sink) if !self.invalid_tile => {
                sink.submit(midi);
                #[cfg(test)]
                if sink.plugin_info.is_some() {
                    sink.parameters.lock().unwrap().push(parameters.to_vec());
                }
            }
            Host::Trace(_) => self.dropped_events = true,
        }
        if let Some(midi) = &mut self.midi {
            self.dropped_events |= midi.take_dropped();
            if self.invalid_tile {
                midi.reset();
            } else {
                midi.finish();
            }
        }
        self.sidechain = None;
        if resend {
            self.resend_mapped_parameters();
        }
        self.parameter_count = 0;
        self.invalid_tile = false;
    }

    pub(crate) fn wait_for_pending_wet(
        &mut self,
        deadline: std::time::Instant,
    ) -> Result<(), String> {
        if let Host::Realtime(host) = &mut self.host {
            if self.tile_offset != 0 {
                return Err(format!(
                    "hosted insert has a partial tile at frame {}",
                    self.tile_offset
                ));
            }
            host.endpoint.wait_for_pending_wet(deadline)?;
        }
        Ok(())
    }

    pub(crate) fn telemetry(&self) -> HostedTelemetry {
        match &self.host {
            Host::Realtime(host) => HostedTelemetry {
                inserts: 1,
                unavailable: u64::from(self.dropped_events || !host.endpoint.is_ready()),
                underruns: host.endpoint.underruns(),
                late_blocks: host.endpoint.late_blocks(),
                // The device compares this limit with the entire hardware callback.
                minimum_pipeline_frames: u64::from(host.endpoint.max_callback_frames()),
            },
            Host::Pending(_) => HostedTelemetry {
                inserts: 1,
                unavailable: 1,
                ..HostedTelemetry::default()
            },
            _ => HostedTelemetry::default(),
        }
    }

    pub(crate) fn take_error(&mut self) -> Option<PluginError> {
        match &mut self.host {
            Host::Offline(host) => host.error.take(),
            _ => None,
        }
    }
}

struct DryDelay {
    samples: Vec<(Frame, f32)>,
    position: usize,
    filled: usize,
}

impl DryDelay {
    fn new(frames: usize) -> Result<Self, HostedInsertError> {
        if !(BLOCK_FRAMES..=MAX_HOSTED_LATENCY).contains(&frames) {
            return Err(HostedInsertError::Latency);
        }
        let mut samples = Vec::new();
        samples
            .try_reserve_exact(frames)
            .map_err(HostedInsertError::Allocation)?;
        samples.resize(frames, ([0.0; 2], 1.));
        Ok(Self {
            samples,
            position: 0,
            filled: 0,
        })
    }

    fn reset(&mut self) {
        self.position = 0;
        self.filled = 0;
    }

    fn tick(&mut self, input: Frame, mix: f32) -> (Frame, f32) {
        let old = std::mem::replace(&mut self.samples[self.position], (input, mix));
        self.position += 1;
        if self.position == self.samples.len() {
            self.position = 0;
        }
        if self.filled == self.samples.len() {
            return old;
        }
        self.filled += 1;
        ([0.0; 2], 1.)
    }
}

#[cfg(test)]
mod clock_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stopped_preview_holds_the_song_clock_and_seek_past_loop_disarms_it() {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[],
                "transport":{"bpm":120,"timeSigNumerator":7,"timeSigDenominator":8,
                    "loopOn":true,"loopStart":3.5,"loopEnd":5.25}
            }))
            .unwrap();
        let clock = HostedClock::prepare(&document, 48_000.0).unwrap();
        let first = clock.snapshot(84_000);
        let next = clock.snapshot(84_064);
        assert_eq!(first.beat_position, 3.5);
        assert_eq!(first.bar_start(), 3.5);
        assert_eq!(first.loop_region.unwrap().samples, [84_000, 126_000]);
        assert!(first.playing && !next.changed_since(Some(first)));
        clock.hold(Some(84_000));
        let held = clock.snapshot(91_000);
        assert!(!held.playing && held.changed_since(Some(first)));
        assert_eq!(held, clock.snapshot(102_000));
        assert_eq!(held.sample_position, first.sample_position);
        assert!(!held.changed_since(Some(held)));
        clock.hold(None);
        let past = clock.snapshot(126_000);
        assert!(past.playing && past.loop_region.is_none());
        assert!(first.changed_since(Some(past)));
    }

    #[test]
    fn plugins_hear_the_signature_of_the_scene_unless_the_song_has_markers() {
        let scene = Some(SessionMeter {
            numerator: 5,
            denominator: 8,
        });
        for (markers, expected) in [
            (json!([]), [5, 8]),
            (json!([{"bar":0,"numerator":3,"denominator":4}]), [3, 4]),
        ] {
            let document = ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "tracks":[],
                    "transport":{"bpm":120,"meterMarkers":markers}
                }))
                .unwrap();
            let clock = HostedClock::prepare(&document, 48_000.0).unwrap();
            let heard = || {
                let transport = clock.snapshot(48_000);
                [transport.numerator, transport.denominator]
            };
            let song = heard();
            clock.set_scene_meter(scene);
            assert_eq!(heard(), expected);
            clock.set_scene_meter(None);
            assert_eq!(heard(), song);
        }
    }
}
