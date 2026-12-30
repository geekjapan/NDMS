// SPDX-License-Identifier: AGPL-3.0-only
// ABI signatures follow Nota's public nota_engine.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod preview;

use std::{
    collections::BTreeMap,
    ffi::{CStr, c_char},
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

use ndms_engine::{
    GraphMap, GraphSource, LiveMidiEvent, ModulatorObservers, NodeId, Renderer, ScopeObserver,
    StereoMaster, StereoReadback, StreamingObserver, StreamingPolicy, StreamingStats,
    ValueObserver,
};
use ndms_io::{Output, OutputConfig, OutputNegotiation, OutputProblem};
use ndms_project::ProjectDocument;
use ndms_realtime::{Control, GraphStamp, LiveMidiSubmitError};

use crate::{NotaEngine, NotaResult, access, change, state::Engine};

#[derive(Clone, Copy)]
pub(crate) enum GraphClock {
    /// Another project, which takes nothing over.
    Frame,
    Edit,
    /// An edit that also keeps the scopes of the modulators.
    ModulatorAdded,
    Beat,
}

pub(crate) struct GraphSources<'a> {
    pub(crate) document: &'a ProjectDocument,
    pub(crate) overrides: &'a BTreeMap<PathBuf, StreamingPolicy>,
    pub(crate) warp_build: &'a crate::warp_auto::build::WarpBuild,
    pub(crate) track_ids: &'a [i32],
    pub(crate) routing: &'a crate::tracks::identity::RoutingIdentities,
    pub(crate) custom: &'a ndms_engine::custom::CustomPrograms,
    pub(crate) freeze: &'a crate::freeze::FreezeState,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) hosted: Option<HostedSources<'a>>,
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(crate) struct HostedSources<'a> {
    pub(crate) runtime: &'a mut crate::plugin_host::Runtime,
    pub(crate) incompatible: bool,
}

impl GraphSources<'_> {
    pub(crate) fn prepare(
        &mut self,
        config: &OutputConfig,
    ) -> Result<(Renderer, crate::warp_auto::build::Provider), NotaResult> {
        let mut graph = self.prepare_renderer(config)?;
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(hosted) = &mut self.hosted {
            hosted.runtime.bind_instrument_sleep(
                &mut graph.0,
                self.routing,
                self.track_ids.iter().copied(),
            );
        }
        Ok(graph)
    }

    /// The document with the plug-ins that cannot run bypassed.
    fn rendered_document(&self) -> Result<ProjectDocument, NotaResult> {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(hosted) = &self.hosted
            && let Some(document) =
                hosted
                    .runtime
                    .bypass_unavailable(self.document, self.routing, self.track_ids)?
        {
            return Ok(document);
        }
        Ok(self.document.clone())
    }

    fn source(&self) -> Result<GraphSource, NotaResult> {
        Ok(self
            .routing
            .graph_source(self.rendered_document()?, self.track_ids))
    }

    fn prepare_renderer(
        &mut self,
        config: &OutputConfig,
    ) -> Result<(Renderer, crate::warp_auto::build::Provider), NotaResult> {
        let mut provider = self.warp_build.provider(config.sample_rate);
        let document = &self.rendered_document()?;
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(hosted) = self.hosted.as_mut()
            && hosted.runtime.has_current_nodes(
                document,
                self.routing,
                self.track_ids,
                Some(self.freeze),
            )
        {
            let usable =
                !hosted.incompatible && !self.warp_build.is_deferred() && self.overrides.is_empty();
            let renderer = hosted.runtime.prepare_live(
                document,
                self.routing,
                self.track_ids,
                self.custom,
                self.freeze,
                config.sample_rate,
                usable.then_some(config.buffer_frames).flatten(),
            )?;
            if let Some(renderer) = renderer {
                return Ok((renderer, provider));
            }
        }
        let frozen = self
            .freeze
            .for_mix(document, config.sample_rate, self.track_ids)?;
        let renderer = Renderer::prepare_with_warp(
            document,
            config.sample_rate,
            frozen,
            self.custom,
            StreamingPolicy::Memory,
            self.overrides,
            &mut provider,
        )
        .map_err(|_| NotaResult::InvalidArg)?;
        Ok((renderer, provider))
    }
}

#[derive(Default)]
pub(crate) struct Runtime {
    preview: preview::Preview,
    synthetic_preview: Option<(f64, preview::Mixer)>,
    output: Option<Output>,
    pub(crate) external_midi: crate::external_midi::Routes,
    master_stereo: StereoMaster,
    readback: GraphReadback,
    device_telemetry: ndms_effects::DeviceTelemetryPolicy,
    pub(crate) sleep_inhibited: Arc<AtomicBool>,
    hybrid: crate::hybrid::Configuration,
    simulated_hybrid: Option<ndms_engine::HybridObserver>,
    revision: u64,
    retired_xruns: u64,
}

#[derive(Default)]
struct GraphReadback {
    hybrid: Option<ndms_engine::HybridObserver>,
    streaming: Option<StreamingObserver>,
    stereo: Option<std::sync::Arc<StereoReadback>>,
    routing_activity: Option<std::sync::Arc<ndms_engine::RoutingActivityReadback>>,
    racks: Vec<ndms_engine::RackObserver>,
    effects: Vec<ndms_engine::EffectReadback>,
    midi_effects: Vec<ndms_engine::MidiEffectReadback>,
    modulators: Vec<ModulatorObservers>,
    scope_continuity: Option<GraphStamp>,
    strip_latencies: Vec<usize>,
    master_latency: Option<usize>,
    rhythm: Vec<ndms_engine::RhythmObserver>,
    instruments: Option<std::sync::Arc<ndms_engine::InstrumentReadback>>,
    hosted: bool,
    source: Option<GraphSource>,
}

impl GraphReadback {
    /// Read the devices that play on from the graph before.
    fn follow(&self, previous: &Self, map: &GraphMap) {
        for effect in &self.effects {
            if let Some(observer) = &effect.observer
                && let Some(id) = map.insert_before(effect.id)
                && let Some(before) = previous.effects.iter().find(|before| before.id == id)
                && let Some(before) = &before.observer
            {
                observer.follow(before);
            }
        }
        for rack in &self.racks {
            if let Some((node, address, map)) = map.rack_before(rack.node, rack.address)
                && let Some(before) = (previous.racks.iter())
                    .find(|before| before.node == node && before.address == address)
            {
                rack.readback.follow(&before.readback, map);
            }
        }
    }

    fn prepare(
        renderer: &mut Renderer,
        source: GraphSource,
        master_stereo: StereoMaster,
        policy: &ndms_effects::DeviceTelemetryPolicy,
        routing_activity: Option<ndms_engine::RoutingActivityPlan>,
    ) -> Result<Self, NotaResult> {
        let graph = Self {
            hybrid: None,
            source: Some(source),
            hosted: renderer_has_hosted(renderer),
            racks: renderer.observe_racks(),
            effects: renderer.observe_effects(),
            midi_effects: renderer.observe_midi_effects(),
            streaming: Some(renderer.streaming_observer()),
            stereo: Some(
                renderer
                    .observe_stereo(Some(master_stereo))
                    .map_err(|_| NotaResult::Unknown)?,
            ),
            modulators: renderer.modulator_observers(),
            scope_continuity: None,
            routing_activity: routing_activity.map(|plan| renderer.observe_routing_activity(plan)),
            strip_latencies: (0..)
                .map_while(|track| renderer.strip_latency(NodeId::Track(track)))
                .collect(),
            master_latency: renderer.strip_latency(NodeId::Master),
            rhythm: renderer.enable_rhythm_observers(),
            instruments: renderer
                .observe_instruments()
                .map_err(|_| NotaResult::Unknown)?,
        };
        if let Some(instruments) = &graph.instruments {
            instruments.bind_device_telemetry(policy);
        }
        for effect in &graph.effects {
            if let Some(observer) = &effect.observer {
                observer.bind_device_telemetry(policy);
            }
        }
        for rack in &graph.racks {
            rack.readback.bind_device_telemetry(policy);
        }
        for voice in &graph.rhythm {
            voice.observer.bind_device_telemetry(policy);
        }
        Ok(graph)
    }
}

impl Runtime {
    pub(crate) fn hybrid_mode(&self) -> crate::hybrid::Mode {
        self.hybrid.mode
    }

    pub(crate) fn set_hybrid_mode(&mut self, mode: crate::hybrid::Mode) {
        self.hybrid.mode = mode;
    }

    pub(crate) fn attach_simulated_hybrid(
        &self,
        renderer: &mut Renderer,
        document: &ProjectDocument,
        frame: u64,
    ) -> Result<Option<ndms_engine::HybridObserver>, NotaResult> {
        self.hybrid.attach_simulated(renderer, document, frame)
    }

    pub(crate) fn render_threads(&self) -> &ndms_engine::RenderThreads {
        &self.hybrid.threads
    }

    pub(crate) fn set_render_threads(&mut self, threads: ndms_engine::RenderThreads) {
        self.hybrid.threads = threads;
    }

    pub(crate) fn update_simulated_hybrid(
        &mut self,
        observer: Option<ndms_engine::HybridObserver>,
    ) {
        if self.simulated_hybrid.is_some() {
            self.hybrid.counters.invalidate();
        }
        self.simulated_hybrid = observer;
    }

    pub(crate) fn hybrid_stats(&self, playing: bool) -> ndms_engine::HybridStatistics {
        if let Some(output) = self.output.as_ref().filter(|output| output.is_available()) {
            let snapshot = output.snapshot();
            if !snapshot.closed && !snapshot.faulted && snapshot.stamp.revision == self.revision {
                if let Some(hybrid) = &self.readback.hybrid {
                    return hybrid.stats(snapshot.playing && !snapshot.render_faulted);
                }
                return ndms_engine::HybridStatistics {
                    live_tracks: self.readback.strip_latencies.len(),
                    ..self.hybrid.counters.stats()
                };
            }
        }
        self.simulated_hybrid.as_ref().map_or_else(
            || self.hybrid.counters.stats(),
            |observer| observer.stats(playing),
        )
    }

    pub(crate) fn device_telemetry_policy(&self) -> &ndms_effects::DeviceTelemetryPolicy {
        &self.device_telemetry
    }

    pub(crate) fn play_cached_audio(
        &mut self,
        source: std::sync::Arc<ndms_media::Audio>,
        start_seconds: f64,
    ) -> bool {
        self.preview.play_audio(source, start_seconds)
    }

    pub(crate) fn preview_scope(&self, out: &mut [f32]) -> usize {
        self.preview.scope(out)
    }

    pub(crate) fn stop_audition_preview(&mut self) {
        self.preview.stop();
    }

    pub(crate) fn render_preview_block(&mut self, output: &mut [[f32; 2]], rate: f64) {
        if self.output.is_some() {
            return;
        }
        if self
            .synthetic_preview
            .as_ref()
            .is_none_or(|(old, _)| *old != rate)
        {
            self.synthetic_preview = Some((rate, self.preview.attach(rate)));
        }
        if let Some((_, mixer)) = &mut self.synthetic_preview {
            self.preview.reclaim();
            mixer.render(output);
            for sample in output.iter_mut().flatten() {
                *sample = if sample.is_finite() {
                    sample.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
            }
        }
    }

    fn start_io(
        &mut self,
        mut graph: GraphSources<'_>,
        negotiation: OutputNegotiation,
        frame: u64,
        playing: bool,
        routing_activity: ndms_engine::RoutingActivityPlan,
    ) -> Result<(), StartError> {
        let rate = negotiation.config().sample_rate;
        let (mut renderer, provider) = graph
            .prepare(negotiation.config())
            .map_err(StartError::Other)?;
        renderer.bind_sleep_inhibition(Arc::clone(&self.sleep_inhibited));
        renderer.seek(frame);
        self.external_midi
            .set_output_latency(negotiation.config().midi_latency());
        let external =
            self.external_midi
                .prepare(graph.document.manifest(), graph.track_ids, &mut renderer);
        let synthetic = self.external_midi.synthetic.prepare(
            graph.document.manifest(),
            graph.track_ids.iter().copied(),
            &mut renderer,
        );
        renderer
            .preload_streaming_at(frame)
            .map_err(|_| StartError::Other(NotaResult::Unknown))?;
        let master_stereo = StereoMaster::default();
        let hybrid = if renderer_has_hosted(&renderer) {
            None
        } else {
            self.hybrid
                .attach(&mut renderer, graph.document, frame)
                .map_err(StartError::Other)?
        };
        let mut readback = GraphReadback::prepare(
            &mut renderer,
            graph.source().map_err(StartError::Other)?,
            master_stereo.clone(),
            &self.device_telemetry,
            Some(routing_activity),
        )
        .map_err(StartError::Other)?;
        readback.hybrid = hybrid;
        let stamp = self.next_stamp().map_err(StartError::Other)?;
        self.stop();
        let mut mixer = self.preview.attach(rate);
        let master_output = master_stereo.clone();
        let opened = negotiation.open_prepared_with_mix(
            renderer,
            stamp,
            Some(Box::new(move |frames| {
                mixer.render(frames);
                master_output.observe(frames, rate);
            })),
        );
        let mut output = match opened {
            Ok(output) => output,
            Err(error) => {
                self.preview.detach();
                return Err(StartError::Io(error));
            }
        };
        self.external_midi.commit(external);
        self.external_midi.synthetic.commit(synthetic);
        if playing {
            output.control().play();
        }
        provider.commit();
        self.revision = stamp.revision;
        self.output = Some(output);
        self.master_stereo = master_stereo;
        if readback.hybrid.is_some() {
            self.hybrid.counters.invalidate();
        }
        self.readback = readback;
        Ok(())
    }

    fn next_stamp(&self) -> Result<GraphStamp, NotaResult> {
        Ok(GraphStamp {
            generation: 1,
            revision: self.revision.checked_add(1).ok_or(NotaResult::Unknown)?,
        })
    }

    pub(crate) fn stop(&mut self) -> Option<(u64, u32)> {
        let position = self.position();
        if self.readback.hybrid.is_some() {
            self.hybrid.counters.invalidate();
        }
        self.readback = GraphReadback::default();
        self.master_stereo = StereoMaster::default();
        if let Some(output) = self.output.take() {
            self.retired_xruns = self.retired_xruns.saturating_add(output.xrun_count());
            drop(output);
        }
        self.external_midi.stop();
        self.external_midi.synthetic.pump();
        self.synthetic_preview = None;
        self.preview.detach();
        position
    }

    pub(crate) fn has_output(&self) -> bool {
        self.output.is_some()
    }

    pub(crate) fn running(&self) -> bool {
        self.output.as_ref().is_some_and(Output::is_available)
    }

    fn graph_is_current(&self) -> bool {
        self.output
            .as_ref()
            .filter(|output| output.is_available())
            .is_some_and(|output| {
                let snapshot = output.snapshot();
                !snapshot.closed && !snapshot.faulted && snapshot.stamp.revision == self.revision
            })
    }

    pub(crate) fn strip_latency(&self, node: NodeId) -> Option<usize> {
        if !self.graph_is_current() {
            return None;
        }
        match node {
            NodeId::Master => self.readback.master_latency,
            NodeId::Track(track) => self.readback.strip_latencies.get(track).copied(),
        }
    }

    pub(crate) fn streaming_stats(&self) -> Option<StreamingStats> {
        self.graph_is_current().then_some(())?;
        self.readback
            .streaming
            .as_ref()
            .map(StreamingObserver::stats)
    }

    pub(crate) fn stereo_readback(&self) -> Option<&StereoReadback> {
        self.graph_is_current().then_some(())?;
        self.readback.stereo.as_deref()
    }

    pub(crate) fn routing_activity_readback(
        &self,
    ) -> Option<&ndms_engine::RoutingActivityReadback> {
        self.graph_is_current().then_some(())?;
        self.readback.routing_activity.as_deref()
    }

    pub(crate) fn instrument_readback(&self) -> Option<&ndms_engine::InstrumentReadback> {
        if !self.graph_is_current() {
            return None;
        }
        self.readback.instruments.as_deref()
    }

    fn effect_readback(&self, id: ndms_engine::EffectId) -> Option<&ndms_engine::EffectReadback> {
        if !self.graph_is_current() {
            return None;
        }
        self.readback.effects.iter().find(|entry| entry.id == id)
    }

    pub(crate) fn effect_observer(
        &self,
        id: ndms_engine::EffectId,
    ) -> Option<&ndms_engine::EffectObserver> {
        self.effect_readback(id)?.observer.as_ref()
    }

    pub(crate) fn effect_action_sender(
        &self,
        id: ndms_engine::EffectId,
    ) -> Option<&ndms_engine::ActionSender> {
        self.effect_readback(id)?.actions.as_ref()
    }

    pub(crate) fn midi_effect_observer(
        &self,
        track: usize,
        slot: usize,
    ) -> Option<&ndms_engine::MidiEffectObserver> {
        if !self.graph_is_current() {
            return None;
        }
        self.readback
            .midi_effects
            .iter()
            .find(|effect| (effect.track, effect.slot) == (track, slot))
            .map(|effect| &effect.observer)
    }

    pub(crate) fn rhythm_effect_observer(
        &self,
        track: usize,
        voice: usize,
        slot: usize,
    ) -> Option<&ndms_effects::EffectObserver> {
        if !self.graph_is_current() {
            return None;
        }
        self.readback
            .rhythm
            .iter()
            .find(|observer| {
                (observer.track, observer.voice, observer.slot) == (track, voice, slot)
            })
            .map(|observer| &observer.observer)
    }

    pub(crate) fn rack_readback(
        &self,
        node: NodeId,
        address: ndms_engine::RackAddress,
    ) -> Option<&ndms_racks::RackReadback> {
        if !self.graph_is_current() {
            return None;
        }
        self.readback
            .racks
            .iter()
            .find(|entry| entry.node == node && entry.address == address)
            .map(|entry| &entry.readback)
    }

    pub(crate) fn modulator_observer(
        &self,
        node: NodeId,
        id: i32,
    ) -> Option<(&ValueObserver, Option<&ScopeObserver>)> {
        if !self.graph_is_current() {
            return None;
        }
        self.readback
            .modulators
            .iter()
            .find(|observer| observer.node == node && observer.id == id)
            .map(|observer| (&observer.value, observer.scope.as_ref()))
    }

    pub(crate) fn scope_observer(&self, node: NodeId, id: i32) -> Option<&ScopeObserver> {
        let output = self
            .output
            .as_ref()
            .filter(|output| output.is_available())?;
        let snapshot = output.snapshot();
        let continuous = self.readback.scope_continuity.is_some_and(|stamp| {
            stamp.generation == snapshot.stamp.generation
                && snapshot.stamp.revision < stamp.revision
        });
        if snapshot.closed
            || snapshot.faulted
            || (snapshot.stamp.revision != self.revision && !continuous)
        {
            return None;
        }
        self.readback
            .modulators
            .iter()
            .find(|observer| observer.node == node && observer.id == id)?
            .scope
            .as_ref()
    }

    /// Preserve the distinction between offline mode and an output that became unavailable.
    pub(crate) fn route_live_midi(
        &mut self,
        events: &[LiveMidiEvent],
    ) -> Option<Result<(), NotaResult>> {
        let output = self.output.as_mut()?;
        if !output.is_available() {
            return Some(Err(NotaResult::AudioDevice));
        }
        let stamp = GraphStamp {
            generation: 1,
            revision: self.revision,
        };
        Some(submit_live_midi(output.control(), stamp, events))
    }

    pub(crate) fn live_midi_controller(
        &mut self,
        track: usize,
        controller: u8,
    ) -> Option<Option<f32>> {
        let output = self.output.as_mut()?;
        Some(if output.is_available() {
            output.control().delivered_controller(track, controller)
        } else {
            None
        })
    }

    #[cfg(all(windows, target_pointer_width = "64"))]
    pub(crate) fn owns_windows_endpoint(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|output| output.is_wasapi_exclusive() || output.asio().is_some())
    }

    #[cfg(all(windows, target_pointer_width = "64"))]
    pub(crate) fn asio(&self) -> Option<&ndms_io::asio::Active> {
        self.output.as_ref()?.asio()
    }

    pub(crate) fn device_event(&self) -> i32 {
        match self
            .output
            .as_ref()
            .and_then(|output| output.status().problem)
        {
            Some(OutputProblem::DeviceChanged | OutputProblem::StreamInvalidated) => 1,
            Some(OutputProblem::DeviceUnavailable | OutputProblem::Backend) => 2,
            _ => 0,
        }
    }

    fn sample_rate(&self) -> u32 {
        self.output
            .as_ref()
            .filter(|output| output.is_available())
            .map_or(0, Output::sample_rate)
    }

    pub(crate) fn running_config(&self) -> Option<&OutputConfig> {
        self.output
            .as_ref()
            .filter(|output| output.is_available())
            .map(Output::config)
    }

    pub(crate) fn output_config(&self) -> Option<OutputConfig> {
        self.running_config().cloned()
    }

    pub(crate) fn transport_beat(&self) -> Option<f64> {
        let output = self.output.as_ref()?;
        let snapshot = output.snapshot();
        (!snapshot.closed && !snapshot.faulted && !snapshot.render_faulted)
            .then_some(snapshot.session_beat)
    }

    fn position(&self) -> Option<(u64, u32)> {
        let output = self.output.as_ref()?;
        let snapshot = output.snapshot();
        // The endpoint can close before a device-change restart reads its last playhead.
        let keep_position = !snapshot.closed;
        #[cfg(all(windows, target_pointer_width = "64"))]
        let keep_position = keep_position || output.is_wasapi_exclusive();
        (keep_position && !snapshot.faulted).then_some((snapshot.position, snapshot.device_rate()?))
    }

    pub(crate) fn start_count_in(
        &mut self,
        frames: u64,
        mixer: Box<ndms_realtime::CountInMixer>,
    ) -> Result<(), NotaResult> {
        self.output
            .as_mut()
            .filter(|output| output.is_available())
            .ok_or(NotaResult::AudioDevice)?
            .control()
            .play_after_count_in(frames, mixer)
            .map_err(|_| NotaResult::AudioDevice)
    }

    pub(crate) fn count_in_remaining(&self) -> Option<u64> {
        self.output.as_ref().map(Output::count_in_remaining)
    }

    pub(crate) fn capture_bus(
        &mut self,
        source: NodeId,
    ) -> Result<Option<ndms_realtime::BusCapture>, NotaResult> {
        let Some(output) = &mut self.output else {
            return Ok(None);
        };
        if !output.is_available() {
            return Err(NotaResult::AudioDevice);
        }
        let stamp = GraphStamp {
            generation: 1,
            revision: self.revision,
        };
        output
            .control()
            .start_bus_capture(stamp, source, 32_768)
            .map(Some)
            .map_err(|_| NotaResult::AudioDevice)
    }

    pub(crate) fn set_playing(&mut self, playing: bool, stop_beat: Option<f64>) {
        let Some(output) = &mut self.output else {
            return;
        };
        if playing {
            output.control().play();
        } else {
            self.external_midi.flush();
            if let Some(beat) = stop_beat {
                output.control().stop_at_beat(beat);
            } else {
                let frame = output.snapshot().position;
                output.control().stop_at(frame);
            }
        }
    }

    pub(crate) fn seek(&mut self, beat: f64) {
        if let Some(output) = &mut self.output {
            output.control().seek_beat(beat);
        }
    }

    pub(crate) fn publish_graph(
        &mut self,
        graph: GraphSources<'_>,
        routing_activity: Option<ndms_engine::RoutingActivityPlan>,
        clock: GraphClock,
    ) -> Result<(), NotaResult> {
        self.publish_graph_with(graph, routing_activity, clock, false)
    }

    pub(crate) fn refresh_hybrid_graph(
        &mut self,
        graph: GraphSources<'_>,
        routing_activity: ndms_engine::RoutingActivityPlan,
    ) -> Result<(), NotaResult> {
        if self.readback.hosted
            || (self.hybrid.mode == crate::hybrid::Mode::Off && self.readback.hybrid.is_none())
        {
            return Ok(());
        }
        self.publish_graph_with(graph, Some(routing_activity), GraphClock::Edit, true)
    }

    fn publish_graph_with(
        &mut self,
        mut graph: GraphSources<'_>,
        routing_activity: Option<ndms_engine::RoutingActivityPlan>,
        clock: GraphClock,
        keep_existing_serial: bool,
    ) -> Result<(), NotaResult> {
        let stamp = self.next_stamp()?;
        let Some(output) = &mut self.output else {
            return Ok(());
        };
        output.control().reclaim();
        self.preview.reclaim();
        let mut config = output.config().clone();
        config.buffer_frames = config.buffer_frames.max(output.status().callback_frames);
        let (mut renderer, provider) = graph.prepare(&config)?;
        let hosted = renderer_has_hosted(&renderer);
        renderer.bind_sleep_inhibition(Arc::clone(&self.sleep_inhibited));
        if matches!(clock, GraphClock::Beat) {
            renderer.release_tempo();
        }
        let external =
            self.external_midi
                .prepare(graph.document.manifest(), graph.track_ids, &mut renderer);
        let synthetic = self.external_midi.synthetic.prepare(
            graph.document.manifest(),
            graph.track_ids.iter().copied(),
            &mut renderer,
        );
        let outgoing = output.snapshot();
        let preload = if matches!(clock, GraphClock::Beat) {
            renderer.arrangement_frame_at(outgoing.session_beat)
        } else {
            outgoing.position
        };
        renderer
            .preload_streaming_at(preload)
            .map_err(|_| NotaResult::Unknown)?;
        let hybrid = if hosted {
            None
        } else {
            self.hybrid.attach(&mut renderer, graph.document, preload)?
        };
        if keep_existing_serial && hybrid.is_none() && self.readback.hybrid.is_none() {
            return Ok(());
        }
        if matches!(clock, GraphClock::ModulatorAdded) {
            for observer in &self.readback.modulators {
                if let Some(scope) = &observer.scope {
                    renderer.bind_scope_history(observer.node, observer.id, scope.clone());
                }
            }
        }
        let mut readback = GraphReadback::prepare(
            &mut renderer,
            graph.source()?,
            self.master_stereo.clone(),
            &self.device_telemetry,
            routing_activity,
        )?;
        readback.hybrid = hybrid;
        // The last published graph is the one that the callback hands over from.
        let map = match (&readback.source, &self.readback.source) {
            (Some(next), Some(previous)) if !matches!(clock, GraphClock::Frame) => {
                Some(next.after(previous))
            }
            _ => None,
        };
        if let Some(map) = &map {
            readback.follow(&self.readback, map);
        }
        let control = output.control();
        match (clock, map) {
            (GraphClock::Beat, None) => control.publish_preserving_beat(stamp, renderer),
            (_, Some(map)) => control.publish_edit(stamp, renderer, map),
            (_, None) => control.publish(stamp, renderer),
        }
        .map_err(|_| NotaResult::Unknown)?;
        if matches!(clock, GraphClock::ModulatorAdded) {
            readback.scope_continuity = Some(stamp);
        }
        self.external_midi.commit(external);
        self.external_midi.synthetic.commit(synthetic);
        provider.commit();
        self.revision = stamp.revision;
        if self.readback.hybrid.is_some() || readback.hybrid.is_some() {
            self.hybrid.counters.invalidate();
        }
        self.readback = readback;
        Ok(())
    }

    pub(crate) fn reset(
        &mut self,
        document: &ProjectDocument,
        warp_build: &crate::warp_auto::build::WarpBuild,
        routing_activity: Option<ndms_engine::RoutingActivityPlan>,
    ) {
        self.preview.stop();
        self.preview.set_tone(false);
        if !self.has_output() {
            self.external_midi.clear();
        }
        if self
            .publish_graph(
                GraphSources {
                    document,
                    overrides: &BTreeMap::new(),
                    warp_build,
                    track_ids: &[],
                    routing: &Default::default(),
                    custom: &Default::default(),
                    freeze: &Default::default(),
                    #[cfg(any(
                        unix,
                        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                    ))]
                    hosted: None,
                },
                routing_activity,
                GraphClock::Frame,
            )
            .is_err()
        {
            self.stop();
        }
        if let Some(output) = &mut self.output {
            output.control().stop();
        }
    }

    pub(crate) fn record_input_gaps(&mut self, events: u64) {
        self.retired_xruns = self.retired_xruns.saturating_add(events);
    }

    pub(crate) fn xrun_count(&self) -> u64 {
        self.retired_xruns
            .saturating_add(self.output.as_ref().map_or(0, Output::xrun_count))
    }

    fn xrun_selftest(&mut self) -> bool {
        if let Some(output) = &self.output {
            output.xrun_selftest()
        } else if ndms_io::xrun_counter_selftest() {
            self.retired_xruns = self.retired_xruns.saturating_add(1);
            true
        } else {
            false
        }
    }

    fn graph_retire_selftest(&self, document: &ProjectDocument) -> bool {
        if self.running() {
            return false;
        }
        let rate = 48_000;
        let Ok(initial) = Renderer::prepare(document, rate) else {
            return false;
        };
        let Ok(replacement) = Renderer::prepare(document, rate) else {
            return false;
        };
        let first = GraphStamp {
            generation: 1,
            revision: 0,
        };
        let next = GraphStamp {
            generation: 1,
            revision: 1,
        };
        let (mut control, mut endpoint) = ndms_realtime::connect(initial, first);
        if control.publish(next, replacement).is_err() || control.reclaim() != 0 {
            return false;
        }
        let mut block = [[0.0; 2]; 64];
        endpoint.process(&mut block);
        endpoint.process(&mut block);
        control.snapshot().stamp == next && control.reclaim() == 1 && control.reclaim() == 0
    }

    fn cpu_load(&self) -> f32 {
        self.output
            .as_ref()
            .filter(|output| output.is_available())
            .map_or(0.0, Output::cpu_load)
    }

    pub(crate) fn audio_thread_cpu_seconds(&self) -> Option<f64> {
        self.output
            .as_ref()
            .filter(|output| output.is_available())
            .and_then(Output::audio_thread_cpu_seconds)
    }
}

fn submit_live_midi(
    control: &mut Control,
    stamp: GraphStamp,
    events: &[LiveMidiEvent],
) -> Result<(), NotaResult> {
    control
        .enqueue_live_midi(stamp, events)
        .map_err(|error| match error {
            LiveMidiSubmitError::Closed => NotaResult::AudioDevice,
            LiveMidiSubmitError::Stale | LiveMidiSubmitError::Full => NotaResult::Unknown,
        })
}

fn renderer_has_hosted(renderer: &Renderer) -> bool {
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    return renderer.hosted_telemetry().inserts != 0;
    #[cfg(not(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    )))]
    {
        let _ = renderer;
        false
    }
}

impl Engine {
    pub(crate) fn graph_sources<'a>(
        &'a mut self,
        document: &'a ProjectDocument,
        overrides: &'a BTreeMap<PathBuf, StreamingPolicy>,
        track_ids: &'a [i32],
    ) -> (&'a mut Runtime, GraphSources<'a>) {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        let incompatible = self.hosted_live_incompatible();
        (
            &mut self.runtime,
            GraphSources {
                document,
                overrides,
                warp_build: &self.warp_build,
                track_ids,
                routing: &self.routing_identities,
                custom: &self.custom.programs,
                freeze: &self.freeze,
                #[cfg(any(
                    unix,
                    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                ))]
                hosted: Some(HostedSources {
                    runtime: &mut self.hosted,
                    incompatible,
                }),
            },
        )
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn hosted_live_incompatible(&self) -> bool {
        self.freeze.capture_track().is_some()
            || self.recording.active()
            || self.recording.monitor.enabled()
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn stop_failed_hosted_output(&mut self) {
        let Some(output) = self.runtime.output.as_mut() else {
            return;
        };
        output.control().reclaim();
        let snapshot = output.snapshot();
        if snapshot.stamp.revision == self.runtime.revision
            && (snapshot.hosted_unavailable > 0 || snapshot.hosted_callback_exceeds_pipeline)
        {
            self.stop_transport();
            self.stop_runtime();
            let reason = if snapshot.hosted_callback_exceeds_pipeline {
                "Audio output callback exceeded the plug-in buffer"
            } else {
                "A hosted plug-in stopped responding"
            };
            self.audio
                .set_output_state(None, reason.into(), false, false);
        }
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn stop_hosted_output(&mut self) {
        if self.hosted.has_approved_hosts() && self.runtime.has_output() {
            self.stop_transport();
            self.stop_runtime();
        }
    }

    pub(crate) fn start_runtime(&mut self, restart: bool) -> Result<(), NotaResult> {
        if self.automation_write.tempo_written() {
            return Err(NotaResult::AlreadyRunning);
        }
        if self.runtime.running() && !restart {
            #[cfg(not(all(windows, target_pointer_width = "64")))]
            if !self.recording.active()
                && self
                    .runtime
                    .running_config()
                    .is_some_and(OutputConfig::is_silent)
                && let Ok(settings) = self.audio.output_settings()
            {
                return self.try_leave_silent_output(&settings);
            }
            return Ok(());
        }
        #[cfg(all(windows, target_pointer_width = "64"))]
        if self.recording.active()
            || self
                .runtime
                .asio()
                .is_some_and(ndms_io::asio::Active::panel_open)
        {
            return Err(NotaResult::AudioDevice);
        }
        if self.runtime.has_output() && !self.runtime.running() {
            self.stop_runtime();
        }
        if !self.recording.active() && self.freeze.capture_track().is_none() {
            self.close_midi_inputs()?;
        }
        let settings = self.audio.output_settings()?;
        #[cfg(all(windows, target_pointer_width = "64"))]
        let started = self.start_windows_output(settings);
        #[cfg(not(all(windows, target_pointer_width = "64")))]
        let started = self.start_shared_output(&settings);
        if started.is_err() && self.audio.output_error_empty() {
            self.audio.set_output_state(
                self.runtime.output_config(),
                "Audio output could not be started".into(),
                false,
                false,
            );
        }
        started
    }

    #[cfg(not(all(windows, target_pointer_width = "64")))]
    fn start_shared_output(
        &mut self,
        settings: &ndms_io::OutputSettings,
    ) -> Result<(), NotaResult> {
        let outcome = open_shared_output_with(
            settings,
            Output::negotiate_saved,
            |negotiation| self.start_negotiated_io(negotiation),
            Output::negotiate_silent,
        )?;
        self.audio.set_output_state(
            self.runtime.output_config(),
            outcome.reason,
            false,
            outcome.silent,
        );
        Ok(())
    }

    #[cfg(not(all(windows, target_pointer_width = "64")))]
    fn try_leave_silent_output(
        &mut self,
        settings: &ndms_io::OutputSettings,
    ) -> Result<(), NotaResult> {
        if let Some(outcome) = leave_silent_output_with(
            settings,
            Output::negotiate_saved,
            |negotiation| self.start_negotiated_io(negotiation),
            Output::negotiate_silent,
        )? {
            self.audio.set_output_state(
                self.runtime.output_config(),
                outcome.reason,
                false,
                outcome.silent,
            );
        }
        Ok(())
    }

    #[cfg(any(all(windows, target_pointer_width = "64"), test))]
    pub(crate) fn start_negotiated(
        &mut self,
        negotiation: OutputNegotiation,
    ) -> Result<(), NotaResult> {
        self.start_negotiated_io(negotiation)
            .map_err(StartError::into_result)
    }

    fn start_negotiated_io(&mut self, negotiation: OutputNegotiation) -> Result<(), StartError> {
        if self.automation_write.tempo_written() {
            return Err(StartError::Other(NotaResult::AlreadyRunning));
        }
        self.check_capture_format(false, Some(f64::from(negotiation.config().sample_rate)))
            .map_err(StartError::Other)?;
        let document = self.playback_document().map_err(StartError::Other)?;
        let overrides = self
            .streaming_overrides(&document, None)
            .map_err(StartError::Other)?;
        let frame = match self.runtime.position() {
            Some((frame, _)) => frame,
            None => self
                .device_start_frame(negotiation.config().sample_rate)
                .map_err(StartError::Other)?,
        };
        let playing = self.playing();
        let routing_activity = self.routing_activity_plan();
        let track_ids = self.ordered_track_ids();
        self.close_midi_inputs().map_err(StartError::Other)?;
        let (runtime, graph) = self.graph_sources(&document, &overrides, &track_ids);
        runtime.start_io(graph, negotiation, frame, playing, routing_activity)?;
        let config = self
            .runtime
            .output_config()
            .ok_or(StartError::Other(NotaResult::AudioDevice))?;
        self.set_mode(false, Some(f64::from(config.sample_rate)))
            .map_err(StartError::Other)?;
        #[cfg(not(all(windows, target_pointer_width = "64")))]
        let (reason, silent) = if config.is_silent() {
            ("No default audio output device", true)
        } else {
            ("", false)
        };
        #[cfg(all(windows, target_pointer_width = "64"))]
        let (reason, silent) = ("", false);
        self.audio
            .set_output_state(Some(config), reason.into(), false, silent);
        let _ = self.open_midi_inputs();
        Ok(())
    }

    pub(crate) fn stop_runtime(&mut self) {
        crate::transport::cancel_device_count_in(self);
        let _ = self.close_midi_inputs();
        if let Some((frame, rate)) = self.runtime.stop() {
            self.restore_device_position(frame, rate);
        }
        self.audio
            .set_output_state(None, String::new(), false, false);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_start(handle: *mut NotaEngine) -> NotaResult {
    change(handle, |engine| engine.start_runtime(false))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_stop(handle: *mut NotaEngine) -> NotaResult {
    change(handle, |engine| {
        engine.stop_runtime();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_test_tone(handle: *mut NotaEngine, enabled: i32) -> NotaResult {
    change(handle, |engine| {
        engine.runtime.preview.set_tone(enabled != 0);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_frequency(handle: *mut NotaEngine, hz: f32) -> NotaResult {
    change(handle, |engine| {
        if !(hz > 0.0 && hz <= 20_000.0) {
            return Err(NotaResult::InvalidArg);
        }
        engine.runtime.preview.set_frequency(hz);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_sample_rate(handle: *const NotaEngine) -> f64 {
    access(handle, 0.0, 0.0, |engine| {
        f64::from(engine.runtime.sample_rate())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_is_running(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| i32::from(engine.runtime.running()))
}

/// # Safety
/// A non-null path points to a readable, NUL-terminated UTF-8 string during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_preview_file(
    handle: *mut NotaEngine,
    path: *const c_char,
) -> NotaResult {
    // This entry point has the same path contract as the offset form.
    unsafe { nota_engine_preview_file_at(handle, path, 0.0) }
}

/// # Safety
/// A non-null path points to a readable, NUL-terminated UTF-8 string during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_preview_file_at(
    handle: *mut NotaEngine,
    path: *const c_char,
    start_seconds: f64,
) -> NotaResult {
    change(handle, |engine| {
        if path.is_null() {
            return Err(NotaResult::InvalidArg);
        }
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|_| NotaResult::InvalidArg)?;
        if engine.runtime.preview.file(Path::new(path), start_seconds) {
            Ok(())
        } else {
            Err(NotaResult::Unknown)
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_stop_preview(handle: *mut NotaEngine) -> NotaResult {
    change(handle, |engine| {
        engine.runtime.preview.stop();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_preview_active(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(engine.runtime.preview.active())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_preview_loop(
    handle: *mut NotaEngine,
    enabled: i32,
) -> NotaResult {
    change(handle, |engine| {
        engine.runtime.preview.set_loop(enabled != 0);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_preview_gain(handle: *mut NotaEngine, gain: f32) -> NotaResult {
    change(handle, |engine| {
        if !gain.is_finite() {
            return Err(NotaResult::InvalidArg);
        }
        engine.runtime.preview.set_gain(gain);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_preview_position(handle: *const NotaEngine) -> f64 {
    access(handle, 0.0, 0.0, |engine| engine.runtime.preview.position())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_xrun_count(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        engine.runtime.xrun_count().min(i32::MAX as u64) as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_xrun_selftest(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(engine.runtime.xrun_selftest())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_graph_retire_selftest(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(engine.runtime.graph_retire_selftest(engine.document()))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_cpu_load(handle: *const NotaEngine) -> f32 {
    access(handle, 0.0, 0.0, |engine| engine.runtime.cpu_load())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_preview_selftest(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |_| i32::from(preview::selftest()))
}

#[cfg(test)]
mod live_midi_tests {
    use super::*;
    use ndms_engine::{LIVE_MIDI_CAPACITY, LiveMidiKind, MidiWireEvent};

    #[test]
    fn routes_through_stamped_control_without_opening_an_audio_device() {
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39,
                "tracks":[{"type":1,"instrument":{"kind":0}}],
            }))
            .unwrap();
        let renderer = Renderer::prepare(&document, 48_000).unwrap();
        let stamp = GraphStamp {
            generation: 1,
            revision: 1,
        };
        let (mut control, mut endpoint) = ndms_realtime::connect(renderer, stamp);
        let event = |track| {
            LiveMidiEvent::new(MidiWireEvent {
                frame_offset: 0,
                track,
                role: 0,
                channel: 0,
                kind: LiveMidiKind::ControlChange {
                    controller: 1,
                    value: 64,
                },
            })
        };

        assert_eq!(
            submit_live_midi(
                &mut control,
                GraphStamp {
                    generation: 1,
                    revision: 0
                },
                &[event(0)]
            ),
            Err(NotaResult::Unknown)
        );
        assert_eq!(
            submit_live_midi(&mut control, stamp, &[event(0); LIVE_MIDI_CAPACITY + 1]),
            Err(NotaResult::Unknown)
        );
        submit_live_midi(&mut control, stamp, &[event(99)]).unwrap();
        endpoint.process(&mut [[0.0; 2]; 128]);
        assert_eq!(control.live_midi_stats().rejected_batches, 1);
        assert_eq!(control.delivered_controller(0, 1), None);
        submit_live_midi(&mut control, stamp, &[event(0)]).unwrap();
        endpoint.process(&mut [[0.0; 2]; 128]);
        assert_eq!(control.delivered_controller(0, 1), Some(64.0 / 127.0));

        drop(endpoint);
        assert_eq!(
            submit_live_midi(&mut control, stamp, &[event(0)]),
            Err(NotaResult::AudioDevice)
        );
        assert!(Runtime::default().route_live_midi(&[event(0)]).is_none());
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn silent_clock_reports_its_abi_status_without_an_output_device() {
    let engine = crate::nota_engine_create();
    assert_eq!(
        change(engine, |engine| engine
            .start_negotiated(Output::negotiate_silent())),
        NotaResult::Ok
    );
    assert_eq!(crate::audio::nota_audio_silent_fallback(engine), 1);
    assert!(crate::audio::nota_audio_negotiated_sample_rate(engine) > 0.0);
    assert_eq!(
        unsafe { CStr::from_ptr(crate::audio::nota_audio_fallback_reason(engine)) }.to_bytes(),
        b"No default audio output device"
    );
    assert_eq!(crate::audio::nota_audio_output_latency_frames(engine), 0);
    assert_eq!(nota_engine_stop(engine), NotaResult::Ok);
    assert_eq!(crate::audio::nota_audio_silent_fallback(engine), 0);
    assert_eq!(crate::audio::nota_audio_negotiated_sample_rate(engine), 0.0);
    assert_eq!(crate::audio::nota_audio_negotiated_buffer_frames(engine), 0);
    crate::nota_engine_destroy(engine);
}

#[derive(Debug)]
enum StartError {
    Io(ndms_io::IoError),
    Other(NotaResult),
}

impl StartError {
    fn into_result(self) -> NotaResult {
        match self {
            Self::Io(_) => NotaResult::AudioDevice,
            Self::Other(result) => result,
        }
    }
}

#[cfg(not(all(windows, target_pointer_width = "64")))]
#[derive(Debug, PartialEq, Eq)]
struct SharedOutcome {
    reason: String,
    silent: bool,
}

#[cfg(not(all(windows, target_pointer_width = "64")))]
fn open_shared_output_with<N, F, S, Z>(
    settings: &ndms_io::OutputSettings,
    mut negotiate: F,
    mut start: S,
    silent: Z,
) -> Result<SharedOutcome, NotaResult>
where
    F: FnMut(&ndms_io::OutputSettings) -> Result<N, ndms_io::IoError>,
    S: FnMut(N) -> Result<(), StartError>,
    Z: FnOnce() -> N,
{
    let mut attempt = settings.clone();
    let mut reason = String::new();
    loop {
        let error = match negotiate(&attempt) {
            Ok(negotiation) => match start(negotiation) {
                Ok(()) => {
                    return Ok(SharedOutcome {
                        reason,
                        silent: false,
                    });
                }
                Err(StartError::Io(error)) => error,
                Err(StartError::Other(result)) => return Err(result),
            },
            Err(error) => error,
        };
        if reason.is_empty() {
            reason = error.to_string();
        }
        if let Some(next) = attempt.after_failure(&error) {
            attempt = next;
            continue;
        }
        if !error.is_output_failure() {
            return Err(NotaResult::AudioDevice);
        }
        start(silent()).map_err(StartError::into_result)?;
        if reason.is_empty() {
            reason = "No default audio output device".into();
        }
        return Ok(SharedOutcome {
            reason,
            silent: true,
        });
    }
}

#[cfg(not(all(windows, target_pointer_width = "64")))]
fn leave_silent_output_with<N, F, S, Z>(
    settings: &ndms_io::OutputSettings,
    mut negotiate: F,
    mut start: S,
    silent: Z,
) -> Result<Option<SharedOutcome>, NotaResult>
where
    F: FnMut(&ndms_io::OutputSettings) -> Result<N, ndms_io::IoError>,
    S: FnMut(N) -> Result<(), StartError>,
    Z: FnOnce() -> N,
{
    let mut attempt = settings.clone();
    let mut reason = String::new();
    let first = loop {
        match negotiate(&attempt) {
            Ok(negotiation) => break (attempt, negotiation),
            Err(error) => {
                if reason.is_empty() {
                    reason = error.to_string();
                }
                let Some(next) = attempt.after_failure(&error) else {
                    return Ok(None);
                };
                attempt = next;
            }
        }
    };
    let (mut attempt, mut current) = first;
    loop {
        let error = match start(current) {
            Ok(()) => {
                return Ok(Some(SharedOutcome {
                    reason,
                    silent: false,
                }));
            }
            Err(StartError::Io(error)) => error,
            Err(StartError::Other(result)) => return Err(result),
        };
        if reason.is_empty() {
            reason = error.to_string();
        }
        let mut step_error = error;
        let next = loop {
            let Some(candidate) = attempt.after_failure(&step_error) else {
                break None;
            };
            attempt = candidate;
            match negotiate(&attempt) {
                Ok(negotiation) => break Some(negotiation),
                Err(err) => {
                    if !err.is_output_failure() {
                        return Err(NotaResult::AudioDevice);
                    }
                    step_error = err;
                }
            }
        };
        match next {
            Some(negotiation) => current = negotiation,
            None => {
                if !step_error.is_output_failure() {
                    return Err(NotaResult::AudioDevice);
                }
                start(silent()).map_err(StartError::into_result)?;
                return Ok(Some(SharedOutcome {
                    reason,
                    silent: true,
                }));
            }
        }
    }
}

#[cfg(test)]
mod frozen_graph;

#[cfg(all(test, not(all(windows, target_pointer_width = "64"))))]
#[test]
fn shared_output_start_failure_tries_default_before_silence_and_leaving_silence_retries_saved() {
    use ndms_io::{IoError, OutputSettings};

    let saved = OutputSettings {
        device_id: Some("usb-dac".into()),
        sample_rate: Some(96_000),
        buffer_frames: Some(128),
        ..OutputSettings::default()
    };

    let backend = |detail: &str| IoError::AudioBackend {
        operation: "start",
        detail: detail.into(),
    };

    // 1. Saved device negotiates but fails to start: tries system default before silence.
    let mut negotiated = Vec::new();
    let mut started = Vec::new();
    let outcome = open_shared_output_with(
        &saved,
        |s| {
            negotiated.push((s.device_id.clone(), s.sample_rate, s.buffer_frames));
            Ok(s.device_id.clone().unwrap_or_else(|| "default".into()))
        },
        |id| {
            started.push(id.clone());
            if id == "usb-dac" {
                Err(StartError::Io(backend("device busy")))
            } else {
                Ok(())
            }
        },
        || "silent".into(),
    )
    .unwrap();
    assert_eq!(
        negotiated,
        [
            (Some("usb-dac".into()), Some(96_000), Some(128)),
            (None, None, None),
        ]
    );
    assert_eq!(started, ["usb-dac", "default"]);
    assert!(!outcome.silent);
    assert!(outcome.reason.contains("device busy"), "{outcome:?}");

    // 2. Both saved and default fail to start: falls back to silent after trying default.
    let mut started = Vec::new();
    let outcome = open_shared_output_with(
        &saved,
        |s| Ok(s.device_id.clone().unwrap_or_else(|| "default".into())),
        |id| {
            started.push(id.clone());
            if id == "silent" {
                Ok(())
            } else {
                Err(StartError::Io(backend(&format!("{id} busy"))))
            }
        },
        || "silent".into(),
    )
    .unwrap();
    assert_eq!(started, ["usb-dac", "default", "silent"]);
    assert!(outcome.silent);
    assert!(outcome.reason.contains("usb-dac busy"), "{outcome:?}");

    // 3. Unsupported rate on saved retries saved at native rate, then default, then silent.
    let mut negotiated = Vec::new();
    let outcome = open_shared_output_with(
        &saved,
        |s| {
            negotiated.push((s.device_id.clone(), s.sample_rate, s.buffer_frames));
            if s.device_id.is_some() && s.sample_rate.is_some() {
                Err(IoError::UnsupportedOutputConfig)
            } else {
                Ok(s.device_id.clone().unwrap_or_else(|| "default".into()))
            }
        },
        |id| {
            if id == "usb-dac" {
                Err(StartError::Io(backend("native rate busy")))
            } else {
                Ok(())
            }
        },
        || "silent".into(),
    )
    .unwrap();
    assert_eq!(
        negotiated,
        [
            (Some("usb-dac".into()), Some(96_000), Some(128)),
            (Some("usb-dac".into()), None, Some(128)),
            (None, None, None),
        ]
    );
    assert!(!outcome.silent);

    // Non-output configuration errors fail immediately without falling back to default or silent.
    assert_eq!(
        open_shared_output_with(
            &saved,
            |_| Err::<String, _>(IoError::OverlappingCue),
            |_| panic!("must not start after non-output error"),
            || panic!("must not open silent after non-output error"),
        ),
        Err(NotaResult::AudioDevice)
    );

    // 4. Leaving silence tries the saved device first, then default, and stays silent if none.
    let mut tried = Vec::new();
    let stayed = leave_silent_output_with(
        &saved,
        |s| {
            tried.push(s.device_id.clone());
            Err::<String, _>(IoError::NoDefaultOutput)
        },
        |_| panic!("must not stop silent output when nothing negotiates"),
        || "silent".into(),
    )
    .unwrap();
    assert_eq!(tried, [Some("usb-dac".into()), None]);
    assert_eq!(stayed, None);

    let mut started = Vec::new();
    let left = leave_silent_output_with(
        &saved,
        |s| {
            if s.device_id.is_some() {
                Err(IoError::AudioDeviceUnavailable("usb-dac".into()))
            } else {
                Ok("default".to_owned())
            }
        },
        |id| {
            started.push(id);
            Ok(())
        },
        || "silent".into(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(started, ["default"]);
    assert!(!left.silent);
    assert!(!left.reason.is_empty());

    let mut started = Vec::new();
    let back_to_saved = leave_silent_output_with(
        &saved,
        |s| Ok(s.device_id.clone().unwrap_or_else(|| "default".into())),
        |id| {
            started.push(id);
            Ok(())
        },
        || "silent".into(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(started, ["usb-dac"]);
    assert!(!back_to_saved.silent);
    assert!(back_to_saved.reason.is_empty());
}
