// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(any(all(windows, target_pointer_width = "64"), test))]
mod asio;
mod automation;
pub(crate) use automation::HostedAutomation;
mod custom_replacement;
pub(crate) mod cv_monitors;
mod device_actions;
mod device_settings;
mod diagnostics;
mod dsp_monitor;
#[cfg(test)]
mod edit_tests;
pub(crate) mod external_midi;
mod followed_key;
mod graph_source;
mod held_keys;
#[cfg(not(test))]
mod host;
#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
mod hosted_live;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(crate) mod hosted_loading;
#[cfg(test)]
use asio::startup_tests::host;
#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(crate) use hosted_live::{PlayingDevice, SavedState};
mod listener;
pub(crate) use listener::ListenerGraph;
mod mapped_session;
mod mcp;
mod output_routing;
mod quiet;
pub(crate) use output_routing::{ClickOutput, CueMonitor, MainOutput, OutputPairs, channel_label};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod midi_input;
pub(crate) mod piano_preview;
mod played_parameters;
pub(crate) use mapped_session::Source as MappedSource;
mod recording;
pub(crate) use recording::{ArrangementCountIn, ArrangementRolling, SlotCountIn};
mod remote;
#[cfg(test)]
pub(crate) use remote::preview_mix;
mod mod_wheels;
pub(crate) mod routed_midi;
mod routing_edit;
#[cfg(all(test, target_os = "linux"))]
mod sample_rate_tests;
mod scene_capture;
mod scene_clock;
mod shared_output;
#[cfg(test)]
mod song_end_tests;
mod status_audio;
pub(crate) use scene_capture::{LaunchSnapshot, SceneSnapshotOwner};
mod typing;
pub(crate) use typing::TypingInput;
#[cfg(any(all(windows, target_pointer_width = "64"), test))]
mod wasapi;

use crate::settings::loc;
use std::collections::{BTreeMap, HashMap};
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use std::time::Instant;

use eframe::egui::{self, Context, RichText, Ui};
use ndms_engine::{
    GraphMap, HybridCounters, HybridObserver, LiveSources, MixerLevel, MixerMeterReader, Renderer,
    StereoMaster, StereoMeasureGate, StereoReadback, StreamingObserver, StreamingPolicy, WarpStore,
};
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use ndms_engine::{
    HostedContinuation, HostedNode, HostedOfflineRenderer, PreparedHostedInsert,
    PreparedOfflineHostedInsert, PreparedOfflineRackEffect, PreparedOfflineRackInstrument,
};
use ndms_io::{
    AudioDeviceInfo, ChannelPair, DeviceInventory, Output, OutputNegotiation, OutputSettings,
};
use ndms_plugins::PluginId;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use ndms_plugins::{
    ApprovedBinary, PlaybackConfig, PluginCommand, PluginControl, PluginEvent, PluginHost,
    PluginInfo, PluginState,
};
use ndms_project::ProjectDocument;
use ndms_realtime::{
    GraphStamp, SessionEvent, SessionEventKind, SessionOutcome, SessionRequestId, Snapshot,
};
use ndms_session::{DeviceId, HostedEffect, ProjectSession, TrackId};
use ndms_transport::TempoMap;

use self::graph_source::{GraphSource, LiveGraph};
use crate::custom_devices;
use crate::song::array;
use crate::studio::{StudioLaunch, StudioPlayback, StudioRuntime, StudioSlots};
use crate::theme::*;

#[cfg(any(all(windows, target_pointer_width = "64"), test))]
pub(crate) use asio::Selection as AsioSelection;
#[cfg(test)]
pub(crate) use graph_source::Follower;
pub(crate) use routing_edit::RoutingEdit;

pub(crate) type RhythmPreview =
    mpsc::Receiver<Result<ndms_media::Audio, ndms_instruments::InstrumentError>>;

pub(crate) fn render_rhythm_preview(
    ctx: &Context,
    session: &ProjectSession,
    action: ndms_mcp::RhythmAudition,
) -> Result<RhythmPreview, String> {
    let index = action
        .track_index(session)
        .ok_or("The Rhythm voice is unavailable.")?;
    let document = session.document().clone();
    let (sender, pcm) = mpsc::channel();
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("ndms-rhythm-preview".into())
        .spawn(move || {
            let track = &document.manifest()["tracks"][index];
            let result = ndms_instruments::render_rhythm_voice(
                &document,
                track,
                action.voice,
                action.velocity,
            );
            let _ = sender.send(result);
            ctx.request_repaint();
        })
        .map_err(|_| "Could not start the Rhythm preview.")?;
    Ok(pcm)
}

#[derive(Clone, Copy)]
pub(crate) struct AsioInput<'a> {
    pub(crate) config: &'a ndms_io::InputConfig,
    pub(crate) active_channels: &'a [bool],
    pub(crate) names: &'a [String],
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
const HOST_WAIT: Duration = Duration::from_secs(3);

type GraphResult = (
    GraphStamp,
    Result<(PreparedGraph, Option<HybridObserver>), String>,
);

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum GraphReadiness {
    Preparing,
    Ready,
    Disconnected,
    Failed,
}

struct PreparedGraph {
    renderer: Renderer,
    workers: Vec<HostedWorker>,
}

struct GraphBindings {
    target: GraphStamp,
    change: GraphChange,
    duration: u64,
    silent_clips: Vec<String>,
    workers: Vec<HostedWorker>,
    disk_observer: Option<StreamingObserver>,
    hybrid_observer: Option<(GraphStamp, HybridObserver)>,
    track_peaks: Option<(GraphStamp, crate::studio::RoutingMeters)>,
    mixer_reader: Option<(GraphStamp, MixerMeterReader)>,
    device_meters: Option<DeviceMeters>,
    cv_monitors: Option<cv_monitors::CvMonitors>,
    stereo: Option<(GraphStamp, Arc<StereoReadback>)>,
    source: Arc<GraphSource>,
}

struct GraphRequest {
    result: mpsc::Receiver<GraphResult>,
    mosaic: crate::song::MosaicPreparation,
    target: GraphStamp,
    destination: GraphDestination,
    source: Arc<GraphSource>,
    hosted_attach: Option<ndms_realtime::HostedAttachRequest>,
    _cancel: CancelPreparation,
}

struct CancelPreparation(Arc<AtomicBool>);

impl Drop for CancelPreparation {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

enum GraphDestination {
    Listener {
        beat: f64,
        change: GraphChange,
        preview: ListenerGraph,
    },
    Publish {
        beat: f64,
        change: GraphChange,
    },
    Open {
        negotiation: Box<OutputNegotiation>,
        route: OutputRoute,
        start_at: Option<f64>,
    },
}

#[derive(Default)]
pub(crate) struct RecordingActivity {
    pub transport: bool,
    pub strata: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum GraphChange {
    /// Everything that the edit leaves alone plays on.
    Edit,
    Tempo,
    ListenerTempo,
    /// A listener tempo that the running take continues through.
    TakeTempo,
    StrataTempo {
        source: GraphStamp,
        effect: ndms_engine::EffectId,
    },
    Presentation,
    PreserveRender,
    CustomAudioApproval,
    CustomReplacement,
}

impl GraphChange {
    fn changes_tempo(self) -> bool {
        matches!(
            self,
            Self::Tempo | Self::ListenerTempo | Self::TakeTempo | Self::StrataTempo { .. }
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HostedOwner {
    Track {
        track: TrackId,
        device: DeviceId,
    },
    Master(DeviceId),
    Rack {
        track: TrackId,
        rack: DeviceId,
        device: DeviceId,
    },
}

struct Consent {
    owner: HostedOwner,
    id: PluginId,
    generation: u64,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    binary: Option<ApprovedBinary>,
}

#[derive(Clone)]
#[cfg_attr(not(unix), allow(dead_code))]
struct HostedBinding {
    track: Option<usize>,
    slot: Option<usize>,
    owner: HostedOwner,
    id: PluginId,
    state: Option<String>,
    rack: Option<ndms_session::RackHostedPosition>,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    binary: Option<ApprovedBinary>,
}

#[derive(Clone)]
pub struct HostedPlan {
    inserts: Vec<HostedBinding>,
    custom: custom_devices::Plan,
    policy: StreamingPolicy,
    warps: WarpStore,
    lookahead: Option<HybridCounters>,
    render_threads: ndms_engine::RenderThreads,
}

struct LiveHostedPlan {
    plan: HostedPlan,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    ready: Vec<hosted_loading::Ready>,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    attach: bool,
}

impl From<HostedPlan> for LiveHostedPlan {
    fn from(plan: HostedPlan) -> Self {
        Self {
            plan,
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            ready: Vec::new(),
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            attach: false,
        }
    }
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[derive(Clone)]
struct HostedWorker {
    binding: HostedBinding,
    facts: hosted_loading::CardFacts,
    parameters: Arc<[ndms_plugins::ParameterInfo]>,
    automation: Option<HostedAutomation>,
    info: Arc<PluginInfo>,
    touches: ndms_plugins::ParameterTouches,
    cv_ports: Arc<[crate::studio::CvPort]>,
    control: Arc<Mutex<PluginControl>>,
    continuation: HostedContinuation,
}
#[cfg(not(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
)))]
#[derive(Clone)]
struct HostedWorker;

/// Session actions that wait for the graph of an edit. Nota acts on the running tracks at once
/// (session/EngineSession.cpp 187-228).
struct WaitingActions {
    target: GraphStamp,
    actions: Vec<StudioPlayback>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct OutputRoute {
    settings: OutputSettings,
    mode: OutputMode,
    /// The output being opened, or the one in use when the settings above could not open.
    attempt: Option<shared_output::Attempt>,
}

impl From<OutputSettings> for OutputRoute {
    fn from(settings: OutputSettings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NativeConnection {
    Select,
    ChangeBuffer,
}

#[derive(Clone, Default, PartialEq, Eq)]
enum OutputMode {
    #[default]
    Default,
    #[cfg(any(all(windows, target_pointer_width = "64"), test))]
    WasapiExclusive,
    #[cfg(any(all(windows, target_pointer_width = "64"), test))]
    WasapiSharedFallback(String),
}

impl OutputMode {
    fn open_error(&self, error: impl std::fmt::Display) -> String {
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        if let Self::WasapiSharedFallback(reason) = self {
            return format!("{reason} WASAPI shared output also failed. {error}");
        }
        error.to_string()
    }

    fn is_exclusive(&self) -> bool {
        match self {
            #[cfg(any(all(windows, target_pointer_width = "64"), test))]
            Self::WasapiExclusive => true,
            _ => false,
        }
    }
}

#[derive(Clone)]
pub(crate) struct DeviceMeters {
    graph: GraphStamp,
    rate: f64,
    reader: Option<Arc<ndms_engine::InstrumentReadback>>,
    /// The running graph whose voices this one takes over when the callback installs it.
    outgoing: Option<Arc<ndms_engine::InstrumentReadback>>,
    effects: Arc<HashMap<ndms_engine::EffectId, ndms_engine::EffectObserver>>,
    racks: Arc<Vec<ndms_engine::RackObserver>>,
    midi_effects: Arc<HashMap<(usize, usize), ndms_engine::MidiEffectObserver>>,
    rhythm: Arc<Vec<ndms_engine::RhythmObserver>>,
}

/// Readback and actions of one prepared effect inside a rack or a Rhythm voice.
#[derive(Clone, Copy)]
pub(crate) struct NestedEffect<'a> {
    pub(crate) rate: f64,
    pub(crate) observer: &'a ndms_engine::EffectObserver,
    pub(crate) actions: Option<&'a ndms_effects::ActionSender>,
}

impl DeviceMeters {
    pub(crate) fn same_processors(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.effects, &other.effects)
    }

    /// Read the devices that play on from the graph before.
    fn follow(&self, previous: &Self, map: &GraphMap) {
        for (&id, observer) in self.effects.iter() {
            if let Some(before) = map.insert_before(id)
                && let Some(before) = previous.effects.get(&before)
            {
                observer.follow(before);
            }
        }
        for rack in self.racks.iter() {
            if let Some((node, address, map)) = map.rack_before(rack.node, rack.address)
                && let Some(before) = (previous.racks.iter())
                    .find(|before| before.node == node && before.address == address)
            {
                rack.readback.follow(&before.readback, map);
            }
        }
        for insert in self.rhythm.iter() {
            let before = previous.rhythm.iter().find(|before| {
                (before.voice, before.slot) == (insert.voice, insert.slot)
                    && map.tracks().next(before.track) == Some(insert.track)
            });
            if let Some(before) = before {
                insert.observer.follow(&before.observer);
            }
        }
    }

    /// Choose each rack's readback when live processors move without a graph map.
    fn follow_racks(
        &mut self,
        previous: &Self,
        choose: impl Fn(
            &ndms_engine::RackObserver,
            &ndms_racks::RackReadback,
        ) -> ndms_racks::RackReadback,
    ) {
        let readback = |rack: &ndms_engine::RackObserver| {
            let prior = previous
                .racks
                .iter()
                .find(|prior| (prior.node, prior.address) == (rack.node, rack.address));
            prior.map_or_else(
                || rack.readback.clone(),
                |prior| choose(rack, &prior.readback),
            )
        };
        self.racks = Arc::new(
            self.racks
                .iter()
                .map(|rack| ndms_engine::RackObserver {
                    node: rack.node,
                    address: rack.address,
                    readback: readback(rack),
                })
                .collect(),
        );
    }

    pub(super) fn observe(
        renderer: &mut Renderer,
        graph: GraphStamp,
    ) -> Result<Option<Self>, ndms_engine::RenderError> {
        let reader = renderer.observe_instruments()?;
        let effects: HashMap<_, _> = renderer
            .observe_effects()
            .into_iter()
            .filter_map(|effect| Some((effect.id, effect.observer?)))
            .collect();
        let racks = renderer.observe_racks();
        let midi_effects: HashMap<_, _> = renderer
            .observe_midi_effects()
            .into_iter()
            .map(|effect| ((effect.track, effect.slot), effect.observer))
            .collect();
        // Rhythm itself has an instrument reader, so its voices need no check below.
        let rhythm = renderer.enable_rhythm_observers();
        Ok((reader.is_some()
            || !effects.is_empty()
            || !racks.is_empty()
            || !midi_effects.is_empty())
        .then(|| Self {
            graph,
            rate: renderer.sample_rate(),
            reader,
            outgoing: None,
            effects: Arc::new(effects),
            racks: Arc::new(racks),
            midi_effects: Arc::new(midi_effects),
            rhythm: Arc::new(rhythm),
        }))
    }

    pub(crate) fn effect(
        &self,
        session: &ProjectSession,
        track: TrackId,
        slot: usize,
    ) -> Option<(f64, &ndms_engine::EffectObserver)> {
        if self.graph != stamp(session) {
            return None;
        }
        let id = ndms_engine::EffectId {
            node: crate::devices_editor::node_id(session, track)?,
            slot: Some(slot),
        };
        Some((self.rate, self.effects.get(&id)?))
    }

    pub(crate) fn midi_effect(
        &self,
        session: &ProjectSession,
        track: TrackId,
        slot: usize,
    ) -> Option<&ndms_engine::MidiEffectObserver> {
        if self.graph != stamp(session) {
            return None;
        }
        self.midi_effects.get(&(session.track_index(track)?, slot))
    }

    pub(crate) fn instrument_scope(
        &self,
        session: &ProjectSession,
        track: TrackId,
    ) -> Option<&ndms_instruments::InstrumentScope> {
        let (index, reader) = self.instrument_reader(session, track)?;
        let next = reader.instrument_scope(index)?;
        // A published graph holds no voices until the callback has rendered it.
        self.outgoing
            .as_ref()
            .filter(|_| !next.has_rendered())
            .and_then(|graph| graph.instrument_scope(index))
            .or(Some(next))
    }

    pub(crate) fn grain<'a>(
        &self,
        session: &ProjectSession,
        track: TrackId,
        scope: &'a mut [f32; ndms_instruments::GRAIN_SCOPE_VALUES],
    ) -> Option<(&'a [f32], [f32; ndms_instruments::SAMPLE_PLAYHEADS], f64)> {
        let (index, reader) = self.instrument_reader(session, track)?;
        let count = reader.scope(index, scope);
        (count >= 2).then_some((&scope[..count], reader.sample_playheads(index)?, self.rate))
    }

    pub(crate) fn sampler_lfo(
        &self,
        session: &ProjectSession,
        track: TrackId,
    ) -> Option<ndms_instruments::LfoPlayback> {
        let (index, reader) = self.instrument_reader(session, track)?;
        reader.lfo_playback(index, 0, 0)
    }

    pub(crate) fn wheels(&self, session: &ProjectSession, track: TrackId) -> Option<[f32; 2]> {
        self.instrument_scope(session, track)?.wheels()
    }

    /// The sample rate of the observed graph.
    pub(crate) fn rate(&self) -> f64 {
        self.rate
    }

    pub(crate) fn instrument_actions(
        &self,
        session: &ProjectSession,
        track: TrackId,
    ) -> Option<&ndms_effects::ActionSender> {
        let (index, reader) = self.instrument_reader(session, track)?;
        reader.instrument_actions(index)
    }

    /// The queue of a track's instrument, or of the one in a chain of its rack.
    pub(crate) fn actions(
        &self,
        session: &ProjectSession,
        track: TrackId,
        chain: Option<usize>,
    ) -> Option<&ndms_effects::ActionSender> {
        let Some(chain) = chain else {
            return self.instrument_actions(session, track);
        };
        let rack = self.rack(session, track, ndms_engine::RackAddress::Instrument)?;
        rack.instrument_actions(chain)
    }

    pub(crate) fn pitch_wheel(
        &self,
        session: &ProjectSession,
        track: TrackId,
    ) -> Option<&ndms_instruments::PitchWheel> {
        let (index, reader) = self.instrument_reader(session, track)?;
        reader.pitch_wheel(index)
    }

    pub(crate) fn pendulum(
        &self,
        session: &ProjectSession,
        track: TrackId,
    ) -> (
        Option<ndms_instruments::PendulumSnapshot>,
        Option<&ndms_effects::ActionSender>,
    ) {
        let Some((index, reader)) = self.instrument_reader(session, track) else {
            return (None, None);
        };
        let mut values = [0.0; ndms_instruments::PENDULUM_SCOPE_VALUES];
        let count = reader.scope(index, &mut values);
        let snapshot = ndms_instruments::PendulumSnapshot::read(&values[..count]);
        let actions = snapshot
            .as_ref()
            .and_then(|_| reader.instrument_actions(index));
        (snapshot, actions)
    }

    pub(crate) fn instrument_reader(
        &self,
        session: &ProjectSession,
        track: TrackId,
    ) -> Option<(usize, &ndms_engine::InstrumentReadback)> {
        if self.graph != stamp(session) {
            return None;
        }
        Some((session.track_index(track)?, self.reader.as_deref()?))
    }

    pub(crate) fn active_voices(&self, session: &ProjectSession, track: TrackId) -> Option<u32> {
        let (index, reader) = self.instrument_reader(session, track)?;
        u32::try_from(reader.active_voices(index)?).ok()
    }

    pub(crate) fn rack_voices(
        &self,
        session: &ProjectSession,
        track: TrackId,
        address: ndms_engine::RackAddress,
        chain: usize,
    ) -> Option<u32> {
        u32::try_from(self.rack(session, track, address)?.voice_count(chain)?).ok()
    }

    pub(crate) fn rack_effect(
        &self,
        session: &ProjectSession,
        track: TrackId,
        address: ndms_engine::RackAddress,
        chain: usize,
        slot: usize,
    ) -> Option<NestedEffect<'_>> {
        let rack = self.rack(session, track, address)?;
        Some(NestedEffect {
            rate: self.rate,
            observer: rack.effect(chain, slot)?,
            actions: rack.effect_actions(chain, slot),
        })
    }

    pub(crate) fn rhythm_effect(
        &self,
        session: &ProjectSession,
        track: TrackId,
        voice: u8,
        slot: u8,
    ) -> Option<NestedEffect<'_>> {
        if self.graph != stamp(session) {
            return None;
        }
        let track = session.track_index(track)?;
        let effect = self.rhythm.iter().find(|effect| {
            (effect.track, effect.voice, effect.slot) == (track, voice.into(), slot.into())
        })?;
        Some(NestedEffect {
            rate: self.rate,
            observer: &effect.observer,
            actions: effect.actions.as_ref(),
        })
    }

    pub(crate) fn rack(
        &self,
        session: &ProjectSession,
        track: TrackId,
        address: ndms_engine::RackAddress,
    ) -> Option<&ndms_racks::RackReadback> {
        if self.graph != stamp(session) {
            return None;
        }
        let node = crate::devices_editor::node_id(session, track)?;
        self.racks
            .iter()
            .find(|rack| rack.node == node && rack.address == address)
            .map(|rack| &rack.readback)
    }

    pub(crate) fn read<'a>(
        &self,
        session: &ProjectSession,
        track: TrackId,
        scope: &'a mut [f32],
        audio: &'a mut [f32],
    ) -> Option<(&'a [f32], f64, &'a [f32])> {
        let (index, reader) = self.instrument_reader(session, track)?;
        let values = reader.scope(index, scope);
        let frames = reader.output(index, audio);
        Some((&scope[..values], self.rate, &audio[..frames]))
    }
}

#[test]
fn detached_rack_voice_count_tracks_the_rendered_chain_only() {
    let mut rack = ndms_racks::RackState::empty(ndms_racks::RackKind::Instrument);
    rack.chains.extend([
        ndms_racks::Chain {
            instrument: ndms_racks::Child {
                kind: 6,
                ..Default::default()
            },
            ..Default::default()
        },
        ndms_racks::Chain {
            instrument: ndms_racks::Child {
                kind: 0,
                ..Default::default()
            },
            ..Default::default()
        },
    ]);
    let (doc, reference) = ndms_project::ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let doc = doc
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "tracks": [{
                "type": 1, "instrument": {"kind": 3, "state": reference},
                "midiClips": [{"startBeat": 0, "lengthBeats": 4, "active": true,
                    "notes": [{"pitch": 60, "start": 0, "length": 2, "velocity": 0.8}]}]
            }]
        }))
        .unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let mut renderer = Renderer::prepare(session.document(), 48000).unwrap();
    let meters = DeviceMeters::observe(&mut renderer, stamp(&session))
        .unwrap()
        .unwrap();
    let address = ndms_engine::RackAddress::Instrument;
    assert_eq!(meters.rack_voices(&session, track, address, 0), Some(0));
    assert_eq!(meters.rack_voices(&session, track, address, 1), None);
    let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp(&session));
    control.play();
    for _ in 0..24 {
        audio.process(&mut [[0.0; 2]; 128]);
    }
    assert_eq!(meters.rack_voices(&session, track, address, 0), Some(1));
    assert_eq!(meters.rack_voices(&session, track, address, 1), None);
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::RenameTrack {
                track,
                name: "New graph".into(),
            }],
        )
        .unwrap();
    assert_eq!(meters.rack_voices(&session, track, address, 0), None);
}

#[test]
fn effect_card_reads_the_active_document_slot_only_until_the_graph_changes() {
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39,"tracks":[
                {"type":0},
                {"type":1,"instrument":{"kind":18},"devices":[
                    {"builtinKind":1,"bypassed":true},
                    {"builtinKind":1,"params":[-60.0,8.0,0.1]}
                ],"midiClips":[{"startBeat":0,"lengthBeats":4,"active":true,
                    "notes":[{"pitch":60,"start":0,"length":2,"velocity":0.8}]}]}
            ]
        }))
        .unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(1).unwrap();
    let mut renderer = Renderer::prepare(session.document(), 44100).unwrap();
    let meters = DeviceMeters::observe(&mut renderer, stamp(&session))
        .unwrap()
        .unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp(&session));
    control.play();
    for _ in 0..24 {
        audio.process(&mut [[0.0; 2]; 128]);
    }
    assert!(
        meters
            .effect(&session, session.track_id(0).unwrap(), 1)
            .is_none()
    );
    assert!(meters.effect(&session, track, 0).is_none());
    let (rate, observer) = meters.effect(&session, track, 1).unwrap();
    assert_eq!(rate, 44100.0);
    let mut scope = [0.0; ndms_effects::EFFECT_SCOPE_CAPACITY];
    let n = observer.read_scope(&mut scope);
    assert_eq!(n, 14 + 3 * 2048);
    assert!(scope[4] > 0.0 && scope[5] > 0.0);
    assert!(scope[14 + 2 * 2048..n].iter().any(|v| v.abs() > 1e-4));
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::RenameTrack {
                track,
                name: "B".into(),
            }],
        )
        .unwrap();
    assert!(meters.effect(&session, track, 1).is_none());
}

#[test]
fn pendulum_card_readback_tracks_generated_notes_and_resets_phase() {
    use ndms_instruments::{PENDULUM_RESET_PHASE, PendulumWall};

    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39,"tracks":[
                {"type":1,"instrument":{"kind":8},"midiClips":[
                    {"startBeat":0,"lengthBeats":4,"active":true,"notes":[
                        {"pitch":60,"start":0,"length":3,"velocity":0.8},
                        {"pitch":67,"start":0,"length":3,"velocity":0.8}
                    ]}
                ]},
                {"type":1,"instrument":{"kind":16}}
            ]
        }))
        .unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let mut renderer = Renderer::prepare(session.document(), 48000).unwrap();
    let meters = DeviceMeters::observe(&mut renderer, stamp(&session))
        .unwrap()
        .unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp(&session));
    let initial = meters.pendulum(&session, track).0.unwrap();
    assert_eq!(initial.ball_count, 4);
    assert_eq!(initial.balls[0].phase, 0.0);
    assert_eq!(initial.generated_at(0.0), None);
    let other = meters.pendulum(&session, session.track_id(1).unwrap());
    assert!(other.0.is_none() && other.1.is_none());

    control.play();
    for _ in 0..64 {
        audio.process(&mut [[0.0; 2]; 128]);
    }
    let (state, action) = meters.pendulum(&session, track);
    let state = state.unwrap();
    assert_eq!(&state.held[..state.held_count], &[60, 67]);
    assert_eq!(state.balls[0].pitch, Some(60));
    assert_eq!(state.balls[3].pitch, Some(67));
    assert!(state.balls[0].phase > 0.1);
    let (wall, seconds) = state.balls[0].next_wall.unwrap();
    assert_eq!(wall, PendulumWall::High);
    assert!((0.3..0.6).contains(&seconds));
    assert_eq!(state.generated_at(0.25), Some(67));
    assert!(state.levels.iter().any(|&level| level > 0.0));

    assert!(action.unwrap().enqueue(PENDULUM_RESET_PHASE, 0, 1.0));
    audio.process(&mut [[0.0; 2]; 128]);
    let reset = meters.pendulum(&session, track).0.unwrap();
    assert!(reset.balls[0].phase < 0.01);
    assert_eq!(&reset.held[..reset.held_count], &[60, 67]);
    assert_eq!(reset.generated_at(0.25), Some(67));

    control.seek_beat(2.0);
    audio.process(&mut [[0.0; 2]; 128]);
    let sought = meters.pendulum(&session, track).0.unwrap();
    assert_eq!(sought.generated_at(0.25), None);

    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::RenameTrack {
                track,
                name: "B".into(),
            }],
        )
        .unwrap();
    let stale = meters.pendulum(&session, track);
    assert!(stale.0.is_none() && stale.1.is_none());
}

#[test]
fn instrument_card_reads_only_the_current_track_and_graph() {
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39,"tracks":[
                {"type":1,"instrument":{"kind":18}},
                {"type":1,"instrument":{"kind":18},"midiClips":[
                    {"startBeat":0,"lengthBeats":4,"active":true,"notes":[
                        {"pitch":60,"start":0,"length":2,"velocity":0.8}
                    ]}
                ]}
            ]
        }))
        .unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(1).unwrap();
    let mut renderer = Renderer::prepare(session.document(), 44100).unwrap();
    let meters = DeviceMeters::observe(&mut renderer, stamp(&session))
        .unwrap()
        .unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp(&session));
    let mut scope = [0.0; ndms_instruments::GRAIN_SCOPE_VALUES];
    let mut samples = [0.0; 2048];
    for i in 0..2 {
        let id = session.track_id(i).unwrap();
        let (_, _, raw) = meters.read(&session, id, &mut scope, &mut samples).unwrap();
        assert_eq!(raw, &[0.0; 2048]);
    }
    control.play();
    for _ in 0..16 {
        audio.process(&mut [[0.0; 2]; 128]);
    }
    let (values, rate, raw) = meters
        .read(&session, track, &mut scope, &mut samples)
        .unwrap();
    assert_eq!(rate, 44100.0);
    assert_eq!(values.len(), 38);
    assert!(values[23] > -100.0);
    assert!(raw.iter().any(|sample| sample.abs() > 1e-4));
    let quiet = session.track_id(0).unwrap();
    let (_, _, raw) = meters
        .read(&session, quiet, &mut scope, &mut samples)
        .unwrap();
    assert_eq!(raw, &[0.0; 2048]);
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::RenameTrack {
                track,
                name: "B".into(),
            }],
        )
        .unwrap();
    assert!(
        meters
            .read(&session, track, &mut scope, &mut samples)
            .is_none()
    );
}

#[derive(Default)]
pub struct Playback {
    typing: typing::Typing,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    midi_input: midi_input::Inputs,
    piano_preview: piano_preview::PianoPreview,
    remote_input: remote::Input,
    routed_midi: routed_midi::RoutedMidiHub,
    held_keys: held_keys::HeldKeys,
    rolling_since: Option<u64>,
    output: Option<Output>,
    dropouts: status_audio::DropoutCounter,
    diagnostics: diagnostics::Diagnostics,
    dsp_monitor: dsp_monitor::Monitor,
    click_sounds: ndms_engine::ClickSounds,
    click_sounds_dirty: bool,
    external_midi: external_midi::Output,
    streaming: StreamingPolicy,
    warps: WarpStore,
    silent_clips: Vec<String>,
    disk_observer: Option<StreamingObserver>,
    lookahead: Option<HybridCounters>,
    render_threads: ndms_engine::RenderThreads,
    hybrid_observer: Option<(GraphStamp, HybridObserver)>,
    track_peaks: Option<(GraphStamp, crate::studio::RoutingMeters)>,
    remote_levels: Vec<[f32; 2]>,
    device_meters: Option<DeviceMeters>,
    cv_monitors: Option<cv_monitors::CvMonitors>,
    mixer_reader: Option<(GraphStamp, MixerMeterReader)>,
    mixer_visible: bool,
    rest: Option<quiet::Rest>,
    mcp_meters: bool,
    stereo_gate: StereoMeasureGate,
    stereo_master: Option<StereoMaster>,
    stereo: Option<(GraphStamp, Arc<StereoReadback>)>,
    mixer_levels: Vec<Option<MixerLevel>>,
    mixer_master_level: Option<(GraphStamp, MixerLevel)>,
    /// The edits that no graph has yet.
    unpublished_edit: Option<GraphChange>,
    waiting_actions: Option<WaitingActions>,
    route: OutputRoute,
    preferred: device_settings::Preference,
    output_pairs: BTreeMap<String, OutputPairs>,
    output_click: BTreeMap<String, ClickOutput>,
    #[cfg(any(all(windows, target_pointer_width = "64"), test))]
    asio_start: asio::StartGuard,
    #[cfg(any(all(windows, target_pointer_width = "64"), test))]
    asio_resets: shared_output::Resets,
    /// The driver opened again after a reset, and the main window has not said so.
    #[cfg(any(all(windows, target_pointer_width = "64"), test))]
    asio_was_reset: bool,
    output_resume: bool,
    /// The shared output failed during a take. An output opens again when the take ends.
    output_lost: bool,
    output_resets: shared_output::Resets,
    /// Why the chosen output is not in use, until the main window shows it.
    output_notice: Option<String>,
    /// The last such reason, so that a new project does not repeat it.
    output_fallback: Option<String>,
    #[cfg(any(all(windows, target_pointer_width = "64"), test))]
    asio_fallback: Option<asio::Fallback>,
    #[cfg(any(all(windows, target_pointer_width = "64"), test))]
    asio_recovery: Option<AsioSelection>,
    /// A driver that failed during a take. The next output opens when the take ends.
    #[cfg(any(all(windows, target_pointer_width = "64"), test))]
    asio_stopped: Option<asio::Failure>,
    pending: Option<GraphRequest>,
    listener_graph: ListenerGraph,
    hosted_install: Option<(ndms_realtime::HostedAttachReceipt, GraphBindings)>,
    mapped_session: Option<mapped_session::Pending>,
    mapped_output: Option<mapped_session::ApprovedOutput>,
    selecting_mapped_output: bool,
    hosted_permissions: Vec<Consent>,
    custom_permissions: custom_devices::Approvals,
    custom_replacement: Option<custom_devices::ApprovedReplacement>,
    custom_replacement_notice: Option<Result<custom_devices::Notice, String>>,
    custom_audio_attach: Vec<Arc<ndms_engine::custom::CustomTelemetry>>,
    edit_after_custom_audio_attach: Option<(GraphStamp, GraphChange)>,
    custom_audio_attach_error: Option<String>,
    hosted_workers: Vec<HostedWorker>,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    hosted_loads: hosted_loading::Loads,
    pub beat: f64,
    pub playing: bool,
    arrangement_bus_recording: bool,
    /// The project of the last published graph.
    published: Option<Arc<GraphSource>>,
    /// What a device played that had to close before the next one opens.
    closed_graph: Option<(GraphStamp, Renderer)>,
    /// The running take continues on every graph published from now on.
    carrying_take: bool,
    /// The track that the running take records inside the app.
    take_source: Option<TrackId>,
    arrangement_play_anchor: f64,
    /// A manual tempo leads over the Tempo lane in the current revision.
    tempo_held: bool,
    /// The lane took over from a manual tempo that the callback still plays.
    tempo_released: bool,
    /// The project tempo that the playhead already follows and the callback has not reached.
    arriving_tempo: Option<TempoMap>,
    /// The tempo that the playhead follows while the song still shows the one before it.
    followed_tempo: Option<TempoMap>,
    pub(crate) transport_epoch: u64,
    // Unlike callback state, explicit commands do not advance as an owned stop settles.
    pub(crate) transport_command_epoch: u64,
    #[cfg(test)]
    test_silent_route: bool,
    pub peak: [f32; 2],
    pub error: Option<String>,
    pub(crate) damaged: crate::song::DamagedDevices,
    skipped: SkippedControls,
    pub preparing: bool,
    snapshot: Option<Snapshot>,
    graph_target: Option<GraphStamp>,
    render_extent: Option<(GraphStamp, u64)>,
    studio_requests: HashMap<SessionRequestId, Option<StudioRequest>>,
    pub(crate) superseded_strata: Option<SessionRequestId>,
    scene_snapshot: Option<scene_capture::Pending>,
    scene_clock: Option<scene_clock::Pending>,
    mod_wheels: mod_wheels::Moved,
    count_in: Option<recording::SlotCountIn>,
    device_action: Option<device_actions::Pending>,
    slots: BTreeMap<usize, SlotState>,
    slot_cursor: usize,
}

/// Saved links that the playing graph leaves out, and whether the window has said so.
#[derive(Default)]
struct SkippedControls {
    links: Vec<String>,
    unread: bool,
}

impl SkippedControls {
    fn update(&mut self, links: &[String]) {
        if self.links != links {
            self.links = links.to_vec();
            self.unread = !links.is_empty();
        }
    }

    fn take_message(&mut self) -> Option<String> {
        let first = std::mem::take(&mut self.unread).then(|| self.links.first())??;
        Some(match self.links.len() - 1 {
            0 => first.clone(),
            1 => format!("{first} One more link was skipped."),
            more => format!("{first} {more} more links were skipped."),
        })
    }
}

enum StudioRequest {
    Strata,
    RecordingBoundary,
    Local(StudioPlayback),
    Mcp(Box<ndms_mcp::HostRequest>),
    Script(mpsc::SyncSender<Result<(), String>>),
}

#[derive(Clone, Copy)]
struct SlotState {
    position_millibeats: Option<u64>,
    /// The renderer frame that position was read at.
    frame: u64,
    active: Option<usize>,
    pending: Option<usize>,
    /// The playing graph reported it. The state from before an edit may be out of date.
    current: bool,
}

impl HostedPlan {
    pub(crate) fn validate_freeze_track(
        &self,
        document: &ProjectDocument,
        track: usize,
    ) -> Result<(), &'static str> {
        let row = &document.manifest()["tracks"][track];
        let needs_approval = |slot, device: &serde_json::Value| {
            device["bypassed"] != true
                && !device["pluginId"].is_null()
                && !self.inserts.iter().any(|binding| {
                    binding.track == Some(track) && binding.slot == slot && binding.rack.is_none()
                })
        };
        if needs_approval(None, &row["instrument"])
            || crate::song::array(&row["devices"])
                .iter()
                .enumerate()
                .any(|(slot, device)| needs_approval(Some(slot), device))
        {
            return Err("Approve active hosted plug-ins before rendering this track.");
        }
        crate::freeze::validate_racks(document, track, |rack, address, plugin| {
            self.inserts.iter().any(|binding| {
                binding.track == Some(track)
                    && binding.slot == rack
                    && binding.id == plugin
                    && binding
                        .rack
                        .as_ref()
                        .is_some_and(|leaf| leaf.address == address)
            })
        })?;
        if self.custom.has_unapproved_track_device(track, row) {
            return Err("Approve active Custom DSP before rendering this track.");
        }
        Ok(())
    }

    pub(crate) fn includes_export_rack_hosts(&self, hosts: &[crate::song::ExportRackHost]) -> bool {
        hosts.iter().all(|required| {
            self.inserts.iter().any(|binding| {
                binding.track == Some(required.track)
                    && binding.slot.is_none()
                    && binding.id == required.plugin
                    && binding
                        .rack
                        .as_ref()
                        .is_some_and(|leaf| leaf.address == required.address)
            })
        })
    }

    pub fn is_active(&self) -> bool {
        !self.inserts.is_empty()
    }

    pub fn has_custom(&self) -> bool {
        self.custom.needed()
    }

    pub fn streams_wav(&self) -> bool {
        self.policy == StreamingPolicy::Disk
    }

    pub fn prepare_custom_offline(
        &self,
        document: &ProjectDocument,
        rate: u32,
    ) -> Result<Renderer, ndms_export::ExportError> {
        let document = self
            .custom
            .prepare_document(document)
            .map_err(ndms_export::ExportError::Encoding)?;
        Renderer::prepare_with_sources(
            &document,
            rate,
            [],
            &self.custom.programs().for_offline(),
            self.policy,
            &BTreeMap::new(),
        )
        .map_err(Into::into)
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    #[cfg(test)]
    fn prepare_live(
        self,
        document: &ProjectDocument,
        rate: u32,
        frames: Option<u32>,
        previous: Vec<HostedWorker>,
        cancelled: &AtomicBool,
    ) -> Result<PreparedGraph, String> {
        self.prepare_live_with_ready(
            document,
            rate,
            frames,
            previous,
            (cancelled, None),
            (Vec::new(), false),
        )
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    fn prepare_live_with_ready(
        self,
        document: &ProjectDocument,
        rate: u32,
        frames: Option<u32>,
        previous: Vec<HostedWorker>,
        (cancelled, mosaic): (&AtomicBool, Option<&ndms_instruments::MosaicLoader>),
        (mut ready, attach): (Vec<hosted_loading::Ready>, bool),
    ) -> Result<PreparedGraph, String> {
        let document = &hosted_loading::playback_document(
            self.custom.prepare_document(document)?,
            &self.inserts,
        )?;
        if !self.is_active() {
            return Renderer::prepare_with_mosaic_loading(
                document,
                rate,
                Vec::new(),
                self.custom.programs(),
                self.policy,
                LiveSources {
                    mosaic,
                    warps: Some(&self.warps),
                },
            )
            .map(|renderer| PreparedGraph {
                renderer,
                workers: Vec::new(),
            })
            .map_err(|error| error.to_string());
        }
        let frames = frames.ok_or(
            "The selected output did not report its callback size for the plug-in pipeline.",
        )?;
        let worker = (!attach)
            .then(|| installed_worker("ndms-plugin-host"))
            .transpose()?;
        let mut inserts = Vec::with_capacity(self.inserts.len());
        let mut workers = Vec::with_capacity(self.inserts.len());
        for binding in self.inserts {
            if cancelled.load(Ordering::Acquire) {
                return Err("Audio graph preparation cancelled.".into());
            }
            let (control, effect, info) = if let Some(index) = ready
                .iter()
                .position(|item| item.binding.same_instance(&binding))
            {
                let item = ready.swap_remove(index);
                (item.host, item.effect, item.info)
            } else {
                let current = previous
                    .iter()
                    .find(|item| item.binding.same_instance(&binding));
                if attach {
                    let current = current
                        .filter(|item| {
                            item.binding.track == binding.track
                                && item.binding.slot == binding.slot
                                && item.binding.rack_address() == binding.rack_address()
                        })
                        .ok_or("An installed plug-in changed position during attachment.")?;
                    inserts.push(current.continuation.prepare());
                    workers.push(current.clone());
                    continue;
                }
                let state = match current {
                    Some(current) => Some(capture_host_state(&current.control, cancelled)?),
                    None => initial_state(document, &binding)?,
                };
                let config = PlaybackConfig {
                    worker: worker.as_ref().expect("rebuilding hosted workers").clone(),
                    id: binding.id,
                    sample_rate: rate,
                    initial_state: state,
                    timeout: HOST_WAIT,
                };
                let (mut control, effect) = match &binding.binary {
                    Some(binary) => ndms_plugins::start_binary_playback_for_callback(
                        config,
                        binary,
                        frames as usize,
                    ),
                    None => ndms_plugins::start_playback_for_callback(config, frames as usize),
                }
                .map_err(|error| error.to_string())?;
                let info = wait_ready(&mut control, binding.id, cancelled)?;
                if let Some(current) = current {
                    control
                        .continue_touches(&current.touches)
                        .map_err(|_| "The plug-in did not accept its live controls.".to_owned())?;
                }
                (control, effect, info)
            };
            let automation = automation::approved_parameters(&binding, &info);
            let touches = control.touches().clone();
            let cv_ports = hosted_loading::cv_ports(&info.parameters, control.starting_values());
            let control = Arc::new(Mutex::new(control));
            let node = binding.track.map_or(HostedNode::Master, HostedNode::Track);
            let insert = match (binding.rack_address(), binding.slot) {
                (Some(address), rack_slot) => match address.slot {
                    Some(slot) => PreparedHostedInsert::new_rack_effect(
                        node,
                        rack_slot,
                        ndms_racks::HostedEffectAddress {
                            drum: address.drum,
                            chain: address.chain,
                            slot,
                        },
                        effect,
                        control.clone(),
                    ),
                    None => PreparedHostedInsert::new_rack_instrument(
                        binding.track.expect("rack instrument belongs to a track"),
                        ndms_racks::HostedInstrumentAddress {
                            drum: address.drum,
                            chain: address.chain,
                        },
                        effect,
                        control.clone(),
                    ),
                },
                (None, Some(slot)) => {
                    PreparedHostedInsert::new(node, slot, effect, control.clone())
                }
                (None, None) => PreparedHostedInsert::new_instrument(
                    binding.track.expect("instrument belongs to a track"),
                    effect,
                    control.clone(),
                ),
            };
            let insert = insert.map_err(|error| error.to_string())?;
            workers.push(HostedWorker {
                binding,
                facts: hosted_loading::CardFacts::from(&info),
                parameters: info.parameters.clone().into(),
                automation,
                info: Arc::new(info),
                touches,
                cv_ports,
                control,
                continuation: insert.continuation().expect("prepared hosted binding"),
            });
            inserts.push(insert);
        }
        Renderer::prepare_with_mosaic_loading(
            document,
            rate,
            inserts,
            self.custom.programs(),
            self.policy,
            LiveSources {
                mosaic,
                warps: Some(&self.warps),
            },
        )
        .map(|renderer| {
            // Continuations also need the new strip's latency after a sibling attaches.
            for worker in &mut workers {
                if let Some(track) = worker.binding.track
                    && let Some(frames) = renderer.strip_latency(ndms_engine::NodeId::Track(track))
                {
                    worker.facts.latency_ms = 1000.0 * frames as f64 / renderer.sample_rate();
                }
            }
            PreparedGraph { renderer, workers }
        })
        .map_err(|error| error.to_string())
    }

    #[cfg(not(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    )))]
    fn prepare_live(
        self,
        document: &ProjectDocument,
        rate: u32,
        _: Option<u32>,
        _: Vec<HostedWorker>,
        mosaic: &ndms_instruments::MosaicLoader,
    ) -> Result<PreparedGraph, String> {
        if self.is_active() {
            return Err("Audio Unit playback is available on macOS.".into());
        }
        let document = self.custom.prepare_document(document)?;
        Renderer::prepare_with_mosaic_loading(
            &document,
            rate,
            self.custom.programs(),
            self.policy,
            LiveSources {
                mosaic: Some(mosaic),
                warps: Some(&self.warps),
            },
        )
        .map(|renderer| PreparedGraph {
            renderer,
            workers: Vec::new(),
        })
        .map_err(|error| error.to_string())
    }
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
impl HostedPlan {
    pub fn prepare_offline(
        &self,
        document: &ProjectDocument,
        rate: u32,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<HostedOfflineRenderer, ndms_export::ExportError> {
        self.prepare_hosted_offline(document, rate, cancelled, false)
    }

    pub(crate) fn prepare_capture(
        &self,
        document: &ProjectDocument,
        rate: u32,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<HostedOfflineRenderer, ndms_export::ExportError> {
        self.prepare_hosted_offline(document, rate, cancelled, true)
    }

    fn prepare_hosted_offline(
        &self,
        document: &ProjectDocument,
        rate: u32,
        cancelled: &Arc<AtomicBool>,
        capture: bool,
    ) -> Result<HostedOfflineRenderer, ndms_export::ExportError> {
        let make_error = ndms_export::ExportError::Encoding;
        let mut inserts = Vec::with_capacity(self.inserts.len());
        let mut rack_effects = Vec::new();
        let mut rack_instruments = Vec::new();
        for binding in &self.inserts {
            if cancelled.load(Ordering::Acquire) {
                return Err(ndms_export::ExportError::Cancelled);
            }
            let worker = installed_worker("ndms-plugin-host").map_err(make_error)?;
            // A slow plug-in holds the render, as it does in Nota. Only a cancel stops the wait.
            let mut host = PluginHost::open_for_render(
                &worker,
                binding.id,
                binding.binary.as_ref(),
                rate,
                Arc::clone(cancelled),
            )
            .map_err(|error| make_error(error.to_string()))?;
            if let Some(state) = initial_state(document, binding).map_err(make_error)? {
                host.restore_state(&state)
                    .map_err(|error| make_error(error.to_string()))?;
            }
            if capture
                && let Some(address) = binding.rack_address()
                && address.slot.is_none() != host.info().instrument
            {
                return Err(make_error(if address.slot.is_none() {
                    "The selected rack plug-in cannot be used as an instrument.".into()
                } else {
                    "The selected rack plug-in cannot be used as an effect.".into()
                }));
            }
            if let Some(address) = binding.rack_address() {
                match address.slot {
                    Some(slot) => rack_effects.push(
                        PreparedOfflineRackEffect::new(
                            binding.track.map_or(HostedNode::Master, HostedNode::Track),
                            binding.slot,
                            ndms_racks::HostedEffectAddress {
                                drum: address.drum,
                                chain: address.chain,
                                slot,
                            },
                            host,
                        )
                        .map_err(|error| make_error(error.to_string()))?,
                    ),
                    None => rack_instruments.push(
                        PreparedOfflineRackInstrument::new(
                            binding.track.expect("rack instrument belongs to a track"),
                            ndms_racks::HostedInstrumentAddress {
                                drum: address.drum,
                                chain: address.chain,
                            },
                            host,
                        )
                        .map_err(|error| make_error(error.to_string()))?,
                    ),
                }
                continue;
            }
            let insert = match binding.slot {
                Some(slot) => PreparedOfflineHostedInsert::new(
                    binding.track.map_or(HostedNode::Master, HostedNode::Track),
                    slot,
                    host,
                ),
                None => PreparedOfflineHostedInsert::new_instrument(
                    binding.track.expect("instrument belongs to a track"),
                    host,
                ),
            };
            inserts.push(insert.map_err(|error| make_error(error.to_string()))?);
        }
        let document = self.custom.prepare_document(document).map_err(make_error)?;
        HostedOfflineRenderer::prepare_with_rack_plugins(
            &document,
            rate,
            inserts,
            rack_effects,
            rack_instruments,
            &self.custom.programs().for_offline(),
            self.policy,
        )
        .map_err(Into::into)
    }
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(crate) fn same_binary(left: Option<&ApprovedBinary>, right: Option<&ApprovedBinary>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => left.same_approval(right),
        _ => false,
    }
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(crate) fn installed_worker(name: &str) -> Result<std::path::PathBuf, String> {
    let executable = std::env::current_exe()
        .and_then(|path| path.canonicalize())
        .map_err(|error| error.to_string())?;
    let folder = executable
        .parent()
        .ok_or("NDMS installation directory is unavailable.")?;
    worker_beside(folder, name)
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
fn worker_beside(folder: &std::path::Path, name: &str) -> Result<std::path::PathBuf, String> {
    let path = folder.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let metadata = path.symlink_metadata().map_err(|error| {
        // `cargo run -p ndms-desktop` builds no other program. Cargo locks its output folder.
        if folder.join(".cargo-lock").exists() {
            let release = if folder.ends_with("release") {
                " --release"
            } else {
                ""
            };
            format!(
                "{name} has not been built. Run `cargo build --locked{release} -p ndms-plugin-host -p ndms-script-host`, then try again."
            )
        } else {
            format!("Missing installed worker {name}: {error}")
        }
    })?;
    if !metadata.file_type().is_file() {
        return Err(format!(
            "The installed worker {name} is not a regular file."
        ));
    }
    Ok(path)
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
fn initial_state(
    document: &ProjectDocument,
    binding: &HostedBinding,
) -> Result<Option<PluginState>, String> {
    #[cfg(not(target_os = "macos"))]
    if binding.id.binary_format().is_none() {
        return Err("Audio Unit playback is available on macOS.".into());
    }
    if let Some(rack) = &binding.rack {
        return (!rack.state.is_empty())
            .then(|| PluginState::from_bytes(binding.id, rack.state.to_vec()))
            .transpose()
            .map_err(|error| error.to_string());
    }
    binding
        .state
        .as_deref()
        .map(|reference| crate::devices_editor::read_hosted_state(document, binding.id, reference))
        .transpose()
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
fn wait_ready(
    control: &mut PluginControl,
    id: PluginId,
    cancelled: &AtomicBool,
) -> Result<PluginInfo, String> {
    let until = Instant::now() + HOST_WAIT;
    while Instant::now() < until {
        if cancelled.load(Ordering::Acquire) {
            return Err("Audio graph preparation cancelled.".into());
        }
        match control.poll_event() {
            Some(PluginEvent::Ready(info)) if info.descriptor.id == id => return Ok(info),
            Some(PluginEvent::Ready(_)) => {
                return Err("The plug-in worker reported a different component.".into());
            }
            Some(PluginEvent::Failed(error) | PluginEvent::CommandRejected(error)) => {
                return Err(error.to_string());
            }
            _ => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    Err("The plug-in worker did not report ready in time.".into())
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
fn capture_host_state(
    control: &Arc<Mutex<PluginControl>>,
    cancelled: &AtomicBool,
) -> Result<PluginState, String> {
    let mut control = control
        .lock()
        .map_err(|_| "The running plug-in state is unavailable.".to_owned())?;
    control
        .try_command(PluginCommand::SaveState)
        .map_err(|_| "The running plug-in did not accept the state request.".to_owned())?;
    let until = Instant::now() + HOST_WAIT;
    while Instant::now() < until {
        if cancelled.load(Ordering::Acquire) {
            return Err("Audio graph preparation cancelled.".into());
        }
        match control.poll_event() {
            Some(PluginEvent::StateSaved(state)) => return Ok(state),
            Some(PluginEvent::Failed(error) | PluginEvent::CommandRejected(error)) => {
                return Err(error.to_string());
            }
            _ => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    Err("The plug-in worker did not return its state in time.".into())
}

enum HostedTarget<'a> {
    Insert {
        track: Option<usize>,
        slot: Option<usize>,
        effect: &'a serde_json::Value,
    },
    Rack(ndms_session::RackHostedPosition),
}

fn master_slot(session: &ProjectSession, device: DeviceId) -> Option<usize> {
    (0..array(&session.document().manifest()["master"]["devices"]).len())
        .find(|&index| session.master_audio_device_id(index) == Some(device))
}

fn resolve_consent<'a>(session: &'a ProjectSession, consent: &Consent) -> Option<HostedTarget<'a>> {
    if session.stamp().generation != consent.generation {
        return None;
    }
    match consent.owner {
        HostedOwner::Track { track, device } => {
            let (slot, effect) = session.hosted_device(track, device, consent.id)?;
            Some(HostedTarget::Insert {
                track: Some(session.track_index(track)?),
                slot,
                effect,
            })
        }
        HostedOwner::Master(device) => {
            let index = master_slot(session, device)?;
            let (_, _, effect) = session.hosted_effect(HostedEffect::Master(index), consent.id)?;
            Some(HostedTarget::Insert {
                track: None,
                slot: Some(index),
                effect,
            })
        }
        HostedOwner::Rack {
            track,
            rack,
            device,
        } => session
            .hosted_rack_child(track, rack, device, consent.id)
            .map(HostedTarget::Rack),
    }
}

impl Playback {
    pub fn approve_hosted(
        &mut self,
        session: &ProjectSession,
        approval: crate::devices_editor::HostedApproval,
    ) -> Result<(), String> {
        if session.stamp() != approval.stamp {
            return Err("The project changed before the plug-in was approved.".into());
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if approval.plugin_id.binary_format()
            != approval.binary.as_ref().map(ApprovedBinary::format)
        {
            return Err("This plug-in needs approval for an exact binary of its format.".into());
        }
        let consent = Consent {
            owner: HostedOwner::Track {
                track: approval.track,
                device: approval.device,
            },
            id: approval.plugin_id,
            generation: approval.stamp.generation,
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            binary: approval.binary,
        };
        self.install_hosted_consent(session, consent)
    }

    fn install_hosted_consent(
        &mut self,
        session: &ProjectSession,
        consent: Consent,
    ) -> Result<(), String> {
        if resolve_consent(session, &consent).is_none() {
            return Err("The approved plug-in is no longer on the selected device.".into());
        }
        self.hosted_permissions
            .retain(|approval| approval.owner != consent.owner);
        self.hosted_permissions.push(consent);
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        {
            self.hosted_loads.refresh = true;
        }
        Ok(())
    }

    pub(crate) fn custom_device_reviews(
        &mut self,
        session: &ProjectSession,
    ) -> custom_devices::Reviews<'_> {
        self.custom_permissions.reviews(session)
    }

    pub(crate) fn custom_review_telemetry(
        &self,
        review: &custom_devices::Review,
        stamp: ndms_session::Stamp,
    ) -> Option<&ndms_engine::custom::CustomTelemetry> {
        self.custom_permissions
            .telemetry(review, stamp)
            .map(Arc::as_ref)
    }

    pub(crate) fn reviewed_custom_source<'a>(
        &'a self,
        session: &'a ProjectSession,
        device: ndms_session::DeviceId,
    ) -> Option<custom_devices::ReviewedAudioSource<'a>> {
        self.custom_permissions
            .reviewed_audio_source(session, device)
    }

    pub(crate) fn apply_custom_action(
        &mut self,
        session: &ProjectSession,
        action: custom_devices::Action,
    ) -> Result<Option<custom_devices::Notice>, String> {
        let already_approved = match &action {
            custom_devices::Action::Approve { stamp, review }
            | custom_devices::Action::Remember { stamp, review } => {
                self.custom_permissions.telemetry(review, *stamp).is_some()
            }
            _ => false,
        };
        let notice = self.custom_permissions.apply(session, action)?;
        if self.custom_audio_attach_error.is_some()
            && matches!(notice, custom_devices::Notice::Approved { .. })
        {
            self.custom_audio_attach_error = None;
            self.error = None;
        }
        match &notice {
            custom_devices::Notice::Approved { .. } if already_approved => {}
            custom_devices::Notice::Approved { device, .. }
                if self.starts_custom_during_playback(*device) => {}
            custom_devices::Notice::Approved { .. } | custom_devices::Notice::Revoked(_) => {
                self.custom_permissions_changed(Some(session));
            }
            _ => {}
        }
        Ok(Some(notice))
    }

    fn starts_custom_during_playback(&mut self, device: custom_devices::Target) -> bool {
        self.playing
            && self.output.is_some()
            && !self.connecting_output()
            && self.lookahead.is_none()
            && self.custom_permissions.defer_live_audio(device)
    }

    /// The approvals of the Custom devices that the user adds or edits in the app.
    pub(crate) fn custom_approvals(&mut self) -> &mut custom_devices::Approvals {
        &mut self.custom_permissions
    }

    pub(crate) fn load_custom_approvals(&mut self, storage: Option<&dyn eframe::Storage>) {
        self.custom_permissions.load(storage);
    }

    pub(crate) fn save_custom_approvals(&mut self, storage: &mut dyn eframe::Storage) -> bool {
        self.custom_permissions.save(storage)
    }

    pub(crate) fn restore_custom_approvals(&mut self, session: &ProjectSession) {
        self.custom_permissions.restore(session);
    }

    pub(crate) fn has_remembered_custom_approvals(&self) -> bool {
        self.custom_permissions.has_remembered()
    }

    pub(crate) fn forget_custom_approvals(&mut self, session: Option<&ProjectSession>) -> bool {
        let active_revoked = self.custom_permissions.forget_remembered();
        if active_revoked {
            self.custom_permissions_changed(session);
        }
        active_revoked
    }

    fn custom_permissions_changed(&mut self, session: Option<&ProjectSession>) {
        if let Some(output) = &self.output
            && let Some(session) = session
            && let Ok(tempo) = session.playback_tempo()
        {
            let snapshot = output.snapshot();
            if snapshot.playing {
                self.beat = tempo.frame_to_beat(snapshot.position, snapshot.sample_rate);
            }
        }
        self.disconnect_output();
    }

    fn poll_custom_audio_approval(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        recording: bool,
    ) {
        if self.custom_audio_attach_error.is_some()
            || !self.custom_permissions.has_deferred_live_audio()
        {
            return;
        }
        if self.pending.is_some()
            || self.hosted_install.is_some()
            || recording
            || self.device_action.is_some()
            || !self.studio_requests.is_empty()
        {
            ctx.request_repaint_after(Duration::from_millis(10));
            return;
        }
        let target = stamp(session);
        let Some(output) = &mut self.output else {
            return;
        };
        let config = output.config();
        let rate = config.sample_rate;
        let frames = config
            .buffer_frames
            .into_iter()
            .chain(output.status().callback_frames)
            .max();
        let request = match output.control().request_hosted_attach(target) {
            Ok(request) => request,
            Err(error) => {
                if error == ndms_realtime::PublishError::Closed
                    || self.error.is_some()
                    || self.graph_target != Some(target)
                    || output.status().needs_reconnect
                {
                    self.custom_attach_failed(session, error.to_string());
                } else {
                    ctx.request_repaint_after(Duration::from_millis(10));
                }
                return;
            }
        };
        let result = self.hosted_plan(session).and_then(|plan| {
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            let plan = {
                let mut plan = self.hosted_loads.stage_graph(session, plan, false);
                plan.attach = true;
                plan
            };
            prepare_graph(
                ctx,
                session,
                plan,
                rate,
                frames,
                self.hosted_workers.clone(),
                GraphDestination::Publish {
                    beat: self.beat,
                    change: GraphChange::CustomAudioApproval,
                },
            )
        });
        match result {
            Ok(mut job) => {
                job.hosted_attach = Some(request);
                self.pending = Some(job);
                self.custom_audio_attach = self.custom_permissions.deferred_live_audio();
            }
            Err(error) => self.custom_attach_failed(session, error),
        }
    }

    fn custom_attach_failed(&mut self, session: &ProjectSession, error: String) {
        self.custom_audio_attach.clear();
        let healthy = self.output.as_ref().is_some_and(|output| {
            let snapshot = output.snapshot();
            !output.status().needs_reconnect
                && !snapshot.closed
                && !snapshot.faulted
                && !snapshot.render_faulted
        });
        if healthy {
            let message =
                format!("{error} Reconnect audio output to load the approved Custom DSP.");
            self.custom_audio_attach_error = Some(message.clone());
            self.setup_failed(message);
        } else {
            self.custom_permissions_changed(Some(session));
            self.setup_failed(error);
        }
    }

    pub fn set_render_workers(&mut self, limit: Option<usize>, lookahead: bool) {
        let enabled = lookahead && limit != Some(0);
        if limit != self.render_threads.count() || enabled != self.lookahead.is_some() {
            self.disconnect_output();
            self.render_threads = ndms_engine::RenderThreads::new(limit);
            self.lookahead = enabled.then(HybridCounters::default);
        }
    }

    pub fn set_streaming(&mut self, enabled: bool) {
        let policy = if enabled {
            StreamingPolicy::Disk
        } else {
            StreamingPolicy::Memory
        };
        if self.streaming != policy {
            // The project stamp alone cannot distinguish two sample storage policies.
            self.disconnect_output();
            self.streaming = policy;
        }
    }

    /// Lets go of the project files that disk streaming keeps open. This closes the output, and
    /// the next Play opens it again.
    pub(crate) fn close_streamed_files(&mut self) {
        if self.streaming == StreamingPolicy::Disk && self.has_graph() {
            self.disconnect_output();
        }
    }

    pub fn hosted_plan(&self, session: &ProjectSession) -> Result<HostedPlan, String> {
        let mut plan = self.hosted_insert_plan(session)?;
        plan.custom = self.custom_permissions.plan(session)?;
        Ok(plan)
    }

    fn live_hosted_plan(&self, session: &ProjectSession) -> Result<HostedPlan, String> {
        let mut plan = self.hosted_insert_plan(session)?;
        plan.custom = self.custom_permissions.live_plan(session)?;
        Ok(plan)
    }

    fn hosted_insert_plan(&self, session: &ProjectSession) -> Result<HostedPlan, String> {
        let inserts: Result<_, _> = self
            .hosted_permissions
            .iter()
            .filter_map(|permission| {
                let (track, slot, state, rack) = match resolve_consent(session, permission)? {
                    HostedTarget::Rack(leaf) => {
                        if leaf.bypassed {
                            return None;
                        }
                        (leaf.track, leaf.rack_slot, None, Some(leaf))
                    }
                    HostedTarget::Insert {
                        track,
                        slot,
                        effect,
                    } => {
                        if effect["bypassed"].as_bool() == Some(true) {
                            return None;
                        }
                        let state = match &effect["state"] {
                            serde_json::Value::Null => None,
                            serde_json::Value::String(reference)
                                if reference.starts_with("plugin-states/") =>
                            {
                                Some(reference.clone())
                            }
                            _ => {
                                return Some(Err(
                                    "Invalid saved plug-in state reference.".to_owned()
                                ));
                            }
                        };
                        (track, slot, state, None)
                    }
                };
                Some(Ok(HostedBinding {
                    track,
                    slot,
                    owner: permission.owner,
                    id: permission.id,
                    state,
                    rack,
                    #[cfg(any(
                        unix,
                        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                    ))]
                    binary: permission.binary.clone(),
                }))
            })
            .collect();
        Ok(HostedPlan {
            inserts: inserts?,
            custom: custom_devices::Plan::default(),
            policy: self.streaming,
            warps: self.warps.clone(),
            lookahead: self.lookahead.clone(),
            render_threads: self.render_threads.clone(),
        })
    }

    pub(crate) fn freeze_plan(
        &self,
        session: &ProjectSession,
    ) -> Result<impl FnOnce(&ProjectDocument) -> Result<HostedPlan, String> + use<>, String> {
        let mut plan = self.hosted_insert_plan(session)?;
        let rows = &session.document().manifest()["tracks"];
        plan.inserts.retain(|binding| {
            binding
                .track
                .is_none_or(|track| rows[track]["frozenState"].is_null())
        });
        let custom = self.custom_permissions.prepare_plan(session);
        Ok(move |document: &ProjectDocument| {
            plan.custom = custom(document)?;
            Ok(plan)
        })
    }

    pub(crate) fn allow_external_midi(&mut self, permission: impl IntoIterator<Item = (u64, i32)>) {
        self.external_midi.allow(permission);
    }

    pub(crate) fn external_midi_failed(&self) -> impl Iterator<Item = i32> + '_ {
        self.external_midi.failed()
    }

    pub fn connect(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        route: OutputRoute,
    ) -> Result<(), String> {
        self.dropouts.clear_carry();
        let preference = device_settings::Preference::native(&route);
        let resume = self.playing.then_some(self.beat);
        self.output_notice = None;
        self.output_fallback = None;
        self.cancel_mapped_session();
        self.mapped_output = None;
        self.selecting_mapped_output = false;
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        {
            self.asio_fallback = None;
            self.asio_recovery = None;
        }
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        {
            // Exclusive negotiation reserves the endpoint before building the graph.
            if route.mode.is_exclusive() || self.route.mode.is_exclusive() {
                self.release_output_to_reopen();
            }
            if route.mode.is_exclusive() {
                self.connect_wasapi_exclusive(ctx, session, route, resume)
                    .inspect_err(|_| self.retire_unconnected_loads())?;
                self.preferred = preference;
                return Ok(());
            }
        }
        self.selecting_mapped_output = true;
        let result = self.connect_at(ctx, session, route, resume, NativeConnection::Select);
        if result.is_err() {
            self.selecting_mapped_output = false;
            self.retire_unconnected_loads();
        } else {
            self.preferred = preference;
            if let Some(beat) = resume.filter(|_| !self.preparing && !self.playing)
                && let Ok(tempo) = session.playback_tempo()
            {
                self.start_playing(&tempo, beat);
            }
        }
        result
    }

    fn connect_at(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        mut route: OutputRoute,
        start_at: Option<f64>,
        reason: NativeConnection,
    ) -> Result<(), String> {
        if asio_id(&route.settings).is_some() {
            return Err("Connect the ASIO driver again in Audio and MIDI devices.".into());
        }
        let pairs_device = self.restore_output_pairs(&mut route);
        let settings = route.in_use();
        let plan = self.hosted_plan(session)?;
        let target = stamp(session);
        let negotiation = match reason {
            NativeConnection::ChangeBuffer => Output::negotiate_buffer_change(settings),
            #[cfg(target_os = "macos")]
            NativeConnection::Select if settings.buffer_frames.is_some() => {
                Output::negotiate_buffer_change(settings)
            }
            // Linux can connect to no device at all. An explicit device or rate must not replace
            // a working route with a fallback clock.
            #[cfg(target_os = "linux")]
            NativeConnection::Select
                if settings.device_id.is_none() && settings.sample_rate.is_none() =>
            {
                Output::negotiate_playback(settings)
            }
            NativeConnection::Select => Output::negotiate(settings),
        };
        if let Ok(next) = &negotiation {
            Self::verify_pairs_device(pairs_device.as_deref(), next)?;
        }
        if reason == NativeConnection::ChangeBuffer
            && let (Some(output), Ok(next)) = (&self.output, &negotiation)
            && output.config().device_id != next.config().device_id
        {
            return Err("The default audio output changed. Reconnect it in Audio settings.".into());
        }
        if self.external_midi.enabled()
            || plan.is_active()
            || plan.has_custom()
            || plan.streams_wav()
            || plan.lookahead.is_some()
            || crate::song::array(&session.document().manifest()["tracks"])
                .iter()
                .any(|track| {
                    let instrument = &track["instrument"];
                    matches!(instrument["kind"].as_i64(), Some(3 | 4 | 17))
                        && instrument["state"].as_str().is_some_and(|s| !s.is_empty())
                        && instrument["bypassed"] != true
                        && track["frozenState"].is_null()
                })
        {
            let negotiation = negotiation.map_err(|error| error.to_string())?;
            self.prepare_open(ctx, session, plan, negotiation, route, start_at)?;
            return Ok(());
        }

        let document = Playback::live_recording_document(session)?;
        let master = StereoMaster::with_gate(self.stereo_gate.clone());
        let prepared = negotiation.and_then(|negotiation| {
            let mut renderer = Renderer::prepare_with_mosaic_loading(
                document.as_ref(),
                negotiation.config().sample_rate,
                #[cfg(any(
                    unix,
                    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                ))]
                Vec::new(),
                &Default::default(),
                plan.policy,
                LiveSources {
                    mosaic: None,
                    warps: Some(&plan.warps),
                },
            )?;
            let silent_clips = renderer.silent_clips().to_vec();
            renderer.silence_master_monitor_inputs(Self::master_monitor_inputs(session));
            renderer.set_hardware_monitor_routes(Self::hardware_monitor_routes(session));
            renderer.use_render_threads(&plan.render_threads);
            let limit = plan.render_threads.count();
            let observer = renderer.enable_device_workers(document.as_ref(), 0, None, limit)?;
            let device_meters = DeviceMeters::observe(&mut renderer, target)?;
            let peaks = crate::studio::RoutingMeters::observe(&mut renderer, session);
            let meters = renderer.observe_mixer_levels()?;
            let stereo = renderer
                .observe_stereo_with_gate(Some(master.clone()), Some(self.stereo_gate.clone()))?;
            let cv = cv_monitors::CvMonitors::observe(&renderer, session);
            Ok((
                negotiation,
                renderer,
                peaks,
                meters,
                stereo,
                device_meters,
                cv,
                observer,
                silent_clips,
            ))
        });
        let mut resumes = false;
        let connected = prepared.and_then(
            |(
                negotiation,
                mut renderer,
                peaks,
                meters,
                stereo,
                device_meters,
                cv,
                observer,
                silent_clips,
            )| {
                resumes = start_at.is_some()
                    && negotiation.validate_prepared(&renderer).is_ok()
                    && self.resume_closed(&mut renderer, target);
                if let Some(output) = &mut self.output {
                    output.reconnect_prepared_with_stereo(
                        negotiation,
                        renderer,
                        target,
                        Some(master.clone()),
                    )?;
                } else {
                    self.output = Some(negotiation.open_prepared_with_stereo(
                        renderer,
                        target,
                        master.clone(),
                    )?);
                }
                Ok((
                    peaks,
                    meters,
                    stereo,
                    device_meters,
                    cv,
                    observer,
                    silent_clips,
                ))
            },
        );
        let (peaks, meters, stereo, device_meters, cv, observer, silent_clips) = match connected {
            Ok(readback) => readback,
            Err(error) => {
                if self
                    .output
                    .as_ref()
                    .is_some_and(|output| output.status().needs_reconnect)
                {
                    self.playing = false;
                    self.peak = [0.0; 2];
                }
                let error = error.to_string();
                self.error = Some(error.clone());
                return Err(error);
            }
        };
        self.install_stream_state(target, route, Vec::new());
        self.silent_clips = silent_clips;
        self.hybrid_observer = observer.map(|observer| (target, observer));
        self.track_peaks = Some((target, peaks));
        self.mixer_reader = Some((target, meters));
        self.device_meters = device_meters;
        self.cv_monitors = cv;
        self.stereo_master = Some(master);
        self.stereo = Some((target, stereo));
        if resumes {
            self.resume_playing();
        }
        Ok(())
    }

    fn stage_live_hosted(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        plan: HostedPlan,
        previous: &[HostedWorker],
        (rate, frames): (u32, Option<u32>),
        include_ready: bool,
    ) -> Result<LiveHostedPlan, String> {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        {
            if plan.is_active() {
                let frames = frames.ok_or(
                    "The selected output did not report its callback size for the plug-in pipeline.",
                )?;
                self.hosted_loads
                    .sync(ctx, session, &plan, previous, rate, frames as usize);
                return Ok(self.hosted_loads.stage_graph(session, plan, include_ready));
            }
            self.hosted_loads.clear();
        }
        #[cfg(not(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        )))]
        let _ = (ctx, session, previous, rate, frames, include_ready);
        Ok(plan.into())
    }

    fn prepare_open(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        plan: HostedPlan,
        negotiation: OutputNegotiation,
        route: OutputRoute,
        start_at: Option<f64>,
    ) -> Result<(), String> {
        if self
            .cancel_custom_replacement("The audio output changed before the device could switch.")
        {
            let selecting_mapped_output = self.selecting_mapped_output;
            self.custom_permissions_changed(Some(session));
            self.selecting_mapped_output = selecting_mapped_output;
        }
        let config = negotiation.config();
        let previous = if self
            .snapshot
            .is_some_and(|snapshot| snapshot.hosted_unavailable > 0)
        {
            Vec::new()
        } else {
            self.hosted_workers.clone()
        };
        // ALSA chooses its default period only when it opens. A queue that is too long adds no delay.
        let frames = config.buffer_frames.or(Some(4096));
        let plan = self.stage_live_hosted(
            ctx,
            session,
            plan,
            &previous,
            (config.sample_rate, frames),
            true,
        )?;
        let request = prepare_graph(
            ctx,
            session,
            plan,
            config.sample_rate,
            frames,
            previous,
            GraphDestination::Open {
                negotiation: Box::new(negotiation),
                route,
                start_at,
            },
        );
        self.pending = Some(request.inspect_err(|_| self.retire_unconnected_loads())?);
        self.transport_changed();
        self.graph_target = Some(stamp(session));
        self.preparing = true;
        self.error = None;
        Ok(())
    }

    /// Let a test press Play without opening a sound card.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn use_silent_test_route(&mut self) {
        self.test_silent_route = true;
    }

    #[cfg(all(
        test,
        any(
            target_os = "linux",
            target_os = "macos",
            all(windows, target_pointer_width = "64")
        )
    ))]
    pub(crate) fn prepare_test_output(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        start_at: Option<f64>,
    ) -> Result<(), String> {
        self.test_silent_route = true;
        self.prepare_open(
            ctx,
            session,
            self.hosted_plan(session)?,
            Output::negotiate_silent(),
            OutputRoute::default(),
            start_at,
        )
    }

    /// The renderer plays only while the returned workers live.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn prepare_test_renderer(
        &self,
        session: &ProjectSession,
    ) -> (Renderer, impl Sized + use<>) {
        let graph = self
            .hosted_plan(session)
            .unwrap()
            .prepare_live(
                session.document(),
                48_000,
                Some(64),
                Vec::new(),
                &AtomicBool::new(false),
            )
            .unwrap();
        (graph.renderer, graph.workers)
    }

    #[cfg(all(
        test,
        any(
            target_os = "linux",
            target_os = "macos",
            all(windows, target_pointer_width = "64")
        )
    ))]
    pub(crate) fn capture_test_master(
        &mut self,
        session: &ProjectSession,
    ) -> ndms_realtime::BusCapture {
        let control = self.output.as_mut().unwrap().control();
        let target = stamp(session);
        assert_eq!(control.snapshot().stamp, target);
        control
            .start_bus_capture(target, ndms_engine::NodeId::Master, 32_768)
            .unwrap()
    }

    fn install_stream_state(
        &mut self,
        stamp: GraphStamp,
        route: OutputRoute,
        workers: Vec<HostedWorker>,
    ) {
        let route = self.output_opened(route);
        self.transport_changed();
        self.dropouts.on_stream_installed();
        if let Some(output) = &self.output {
            crate::daily_log::info(format_args!(
                "Engine started · {:.0}\u{2009}Hz",
                output.sample_rate()
            ));
        }
        self.stop_audio_tests();
        self.dsp_monitor.stream_changed();
        self.piano_preview = Default::default();
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            self.midi_input = Default::default();
        }
        self.cancel_custom_replacement("The audio output changed before the device could switch.");
        self.hosted_install = None;
        self.custom_audio_attach.clear();
        self.edit_after_custom_audio_attach = None;
        self.custom_audio_attach_error = None;
        self.custom_permissions.reset_live_audio_deferral();
        #[cfg(target_os = "macos")]
        if let Some(output) = &mut self.output {
            let observe = output.control().audio_workgroup_observer();
            output.set_audio_workgroup_observer(Some(Box::new(observe)));
        }
        self.hosted_workers = workers;
        self.click_sounds_dirty = self.click_sounds.iter().any(Option::is_some);
        self.render_extent = None;
        let selected = std::mem::take(&mut self.selecting_mapped_output);
        let mapped_output = self.output.as_ref().and_then(|output| {
            mapped_session::ApprovedOutput::from_connection(output, &route, selected)
        });
        if selected || mapped_output.is_some() {
            self.mapped_output = mapped_output;
        }
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        if route.mode.is_exclusive() {
            self.preferred.exclusive_device = self
                .output
                .as_ref()
                .map(|output| output.config().device_id.clone());
        }
        self.route = route;
        self.restore_click_output();
        self.graph_target = Some(stamp);
        self.waiting_actions = None;
        self.unpublished_edit = None;
        self.snapshot = None;
        self.slots.clear();
        self.studio_requests.clear();
        self.withdraw_device_action();
        self.playing = false;
        self.error = None;
        self.pending = None;
        self.preparing = false;
    }

    pub(crate) fn click_preview_available(&self) -> bool {
        !self.playing
            && self.output.as_ref().is_some_and(|output| {
                output.is_available()
                    && !output.status().needs_reconnect
                    && !output.config().is_silent()
                    && output.count_in_remaining() == 0
            })
    }

    pub(crate) fn click_preview(
        &mut self,
        generation: u64,
        preview: Option<ndms_realtime::ClickPreview>,
    ) -> bool {
        self.output
            .as_mut()
            .is_some_and(|output| output.control().preview_click(generation, preview))
    }

    pub(crate) fn click_preview_requested(&mut self) -> bool {
        self.output
            .as_mut()
            .is_some_and(|output| output.control().click_preview_requested())
    }

    pub(crate) fn click_preview_step(&mut self) -> Option<u32> {
        self.output.as_mut()?.control().click_preview_step()
    }

    pub(crate) fn set_click_sounds(&mut self, sounds: ndms_engine::ClickSounds) {
        self.click_sounds = sounds;
        self.click_sounds_dirty = true;
    }

    // The clock can advance while a script awaits approval. A new launch or route invalidates it.
    fn transport_changed(&mut self) {
        self.transport_command_epoch = self.transport_command_epoch.wrapping_add(1);
        self.transport_epoch = self.transport_epoch.wrapping_add(1);
    }

    pub(crate) fn request_play(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        tempo: &TempoMap,
        end_beat: f64,
        ready: bool,
    ) -> Result<(), String> {
        if self.playing {
            return Ok(());
        }
        if !ready {
            return Err("The project is not ready to play.".into());
        }
        self.play(ctx, session, tempo, end_beat)
    }

    pub fn play(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        tempo: &TempoMap,
        _end_beat: f64,
    ) -> Result<(), String> {
        self.closed_graph = None;
        if let Some(GraphRequest {
            destination: GraphDestination::Open { start_at, .. },
            ..
        }) = &mut self.pending
        {
            *start_at = Some(self.beat);
            return Ok(());
        }
        let needs_reconnect = self
            .output
            .as_ref()
            .is_none_or(|output| output.status().needs_reconnect);
        let exclusive = self.route.mode.is_exclusive();
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        if needs_reconnect && exclusive {
            return self.resume_wasapi_exclusive(ctx, session, Some(self.beat));
        }
        if !needs_reconnect
            && self.external_midi.graph_dirty
            && (exclusive || asio_id(&self.route.settings).is_some())
        {
            self.external_midi.graph_dirty = false;
            self.reconnect_for_external_midi(ctx, session);
            return Err("The updated playback graph is still loading.".into());
        }
        if !needs_reconnect
            && !self.external_midi.graph_dirty
            && self
                .output
                .as_ref()
                .is_some_and(|out| out.config().is_silent())
            && self.leave_silent_output(ctx, session)?
        {
            return Ok(());
        }
        if needs_reconnect || self.external_midi.graph_dirty {
            #[cfg(any(all(windows, target_pointer_width = "64"), test))]
            if asio_id(&self.route.settings).is_some() {
                return self.resume_asio(ctx, session, Some(self.beat));
            }
            return self.open_shared_output(ctx, session, self.route.clone(), Some(self.beat));
        }
        let output = self.output.as_mut().expect("output connected");
        let loaded = output.control().snapshot().stamp;
        // The graph before an edit plays until the edited one takes over.
        let editing = self.preparing && loaded.generation == session.stamp().generation;
        if loaded != stamp(session) && !editing {
            return Err("The current edit has not reached the audio output.".into());
        }
        self.start_playing(tempo, self.beat);
        Ok(())
    }

    fn start_playing(&mut self, tempo: &TempoMap, beat: f64) {
        self.transport_changed();
        let Some(output) = &mut self.output else {
            return;
        };
        if self.listener_graph.transport.is_empty() && !self.preparing {
            let frame = tempo.beat_to_frame(beat, output.sample_rate());
            output.control().seek(frame);
        } else {
            // A stop handler's clock, or the tempo before an edit, can be active on the first block.
            output.control().seek_beat(beat);
        }
        self.external_midi.playing(true);
        output.control().play();
        self.error = None;
        self.playing = true;
        self.arrangement_play_anchor = beat;
    }

    /// Let `renderer` go on where the closed output stopped, with its playing slots.
    fn resume_closed(&mut self, renderer: &mut Renderer, target: GraphStamp) -> bool {
        let playing = self.playing;
        let closed = match &mut self.output {
            Some(output) if playing => output.close(),
            _ => self.closed_graph.take(),
        };
        // An edit since then may have moved the tracks. The Arrangement starts at the beat instead.
        let Some((_, mut closed)) = closed
            .filter(|(stamp, _)| *stamp == target && self.listener_graph.transport.is_empty())
        else {
            return false;
        };
        renderer.resume_from(&mut closed);
        true
    }

    fn resume_playing(&mut self) {
        self.external_midi.playing(true);
        if let Some(output) = &mut self.output {
            output.control().play();
        }
        self.error = None;
        self.playing = true;
    }

    pub fn pause(&mut self, tempo: &TempoMap) {
        self.closed_graph = None;
        self.transport_changed();
        self.cancel_mapped_session();
        self.waiting_actions = None;
        self.external_midi.playing(false);
        if let Some(snapshot) = self.output.as_ref().map(Output::snapshot)
            && snapshot.playing
        {
            self.beat = if let Some(tempo) = &self.arriving_tempo {
                tempo.frame_to_beat(snapshot.position, snapshot.sample_rate)
            } else if !self.listener_graph.transport.is_empty()
                || self.session_transport_active(&snapshot)
                || self.graph_target != Some(snapshot.stamp)
            {
                snapshot.session_beat
            } else {
                tempo.frame_to_beat(snapshot.position, snapshot.sample_rate)
            };
        }
        self.stop_output_at(self.beat);
        self.arrangement_play_anchor = self.beat;
        self.playing = false;
        self.peak = [0.0; 2];
        // The old stream still plays while its replacement is prepared.
        if let Some(GraphRequest {
            destination: GraphDestination::Open { start_at, .. },
            ..
        }) = &mut self.pending
        {
            *start_at = None;
        }
    }

    pub(crate) fn browser_preview_output_available(&self) -> bool {
        !self.connecting_output()
            && self
                .output
                .as_ref()
                .is_some_and(|output| output.is_available() && !output.config().is_silent())
    }

    pub(crate) fn start_sample_preview(
        &mut self,
        samples: Arc<dyn AsRef<[[f32; 2]]> + Send + Sync>,
        rate: u32,
        start: u64,
        repeat: bool,
        gain: f32,
    ) -> Result<ndms_io::SamplePreview, String> {
        if !self.browser_preview_output_available() {
            return Err("Connect an audio output to hear sample previews.".into());
        }
        self.output
            .as_mut()
            .and_then(|output| output.start_sample_preview(samples, rate, start, repeat, gain))
            .ok_or_else(|| "The audio output could not start the sample preview.".into())
    }

    pub(crate) fn start_stream_preview(
        &mut self,
        stream: ndms_io::PreviewStream,
        rate: u32,
        start: u64,
        repeat: bool,
        gain: f32,
    ) -> Result<ndms_io::SamplePreview, String> {
        if !self.browser_preview_output_available() {
            return Err("Connect an audio output to hear sample previews.".into());
        }
        self.output
            .as_mut()
            .and_then(|output| output.start_stream_preview(stream, rate, start, repeat, gain))
            .ok_or_else(|| "The audio output could not start the sample preview.".into())
    }

    pub(crate) fn connecting_output(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|job| matches!(job.destination, GraphDestination::Open { .. }))
    }

    /// Stop returns to where playback started or the last seek went (Transport.h:41).
    pub fn stop(&mut self) {
        self.stop_at(self.arrangement_play_anchor);
    }

    pub(crate) fn stop_at(&mut self, beat: f64) {
        self.closed_graph = None;
        self.transport_changed();
        self.cancel_mapped_session();
        self.waiting_actions = None;
        self.external_midi.playing(false);
        if !self.keep_opening_output() && self.connecting_output() {
            self.pending = None;
            self.retire_unconnected_loads();
            self.preparing = false;
            self.selecting_mapped_output = false;
        }
        self.stop_output_at(beat);
        self.playing = false;
        self.peak = [0.0; 2];
        self.beat = beat;
        self.arrangement_play_anchor = beat;
    }

    pub fn seek(&mut self, beat: f64) {
        self.transport_changed();
        self.cancel_mapped_session();
        self.waiting_actions = None;
        self.beat = beat.clamp(0.0, 1.0e9);
        self.closed_graph = None;
        self.arrangement_play_anchor = self.beat;
        let frame = self.arriving_frame(self.beat);
        if let Some(output) = &mut self.output {
            match frame {
                Some(frame) => output.control().seek(frame),
                None => output.control().seek_beat(self.beat),
            }
        }
    }

    pub fn replace_project(&mut self) {
        self.stop_at(0.0);
        let current = self
            .output
            .as_ref()
            .map_or(self.dropouts.carried(), |output| {
                self.dropouts.count(output.xrun_count())
            });
        self.dropouts.carry_across_project(current);
        self.tempo_held = false;
        self.tempo_released = false;
        self.arriving_tempo = None;
        self.followed_tempo = None;
        let mapped_output = self.mapped_output.take();
        self.disconnect_output();
        self.mapped_output = mapped_output;
        self.hosted_permissions.clear();
        self.custom_permissions.clear();
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        self.hosted_loads.clear();
    }

    fn disconnect_output(&mut self) {
        self.external_midi = Default::default();
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        {
            self.asio_fallback = None;
            self.asio_recovery = None;
        }
        self.release_output();
    }

    /// Close a device that cannot stay open beside its replacement. Healthy plug-ins keep
    /// running until the next graph takes over their live settings.
    fn release_output_to_reopen(&mut self) {
        let healthy = self
            .output
            .as_ref()
            .is_none_or(|output| output.snapshot().hosted_unavailable == 0);
        let workers = std::mem::take(&mut self.hosted_workers);
        let playing = self.playing;
        let closed = (self.output.as_mut()).filter(|_| playing);
        let closed = closed.and_then(Output::close);
        self.release_output();
        self.closed_graph = closed;
        if healthy {
            self.hosted_workers = workers;
        }
    }

    fn release_output(&mut self) {
        self.stop_audio_tests();
        self.transport_changed();
        self.cancel_mapped_session();
        self.mapped_output = None;
        self.selecting_mapped_output = false;
        self.external_midi.playing(false);
        self.cancel_custom_replacement("The audio output changed before the device could switch.");
        self.output = None;
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            self.midi_input = Default::default();
        }
        self.dsp_monitor.stream_changed();
        self.remote_input = remote::Input::default();
        self.held_keys = Default::default();
        self.route.attempt = None;
        self.playing = false;
        self.peak = [0.0; 2];
        self.silent_clips.clear();
        self.disk_observer = None;
        self.hybrid_observer = None;
        self.track_peaks = None;
        self.remote_levels.clear();
        self.mixer_reader = None;
        self.device_meters = None;
        self.cv_monitors = None;
        self.stereo = None;
        self.stereo_master = None;
        self.stereo_gate.set_enabled(false);
        self.mixer_levels.clear();
        self.mixer_master_level = None;
        self.rest = None;
        self.unpublished_edit = None;
        self.hosted_install = None;
        self.custom_audio_attach.clear();
        self.edit_after_custom_audio_attach = None;
        self.custom_audio_attach_error = None;
        self.custom_permissions.reset_live_audio_deferral();
        self.closed_graph = None;
        self.hosted_workers.clear();
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        self.hosted_loads.disconnect();
        self.snapshot = None;
        self.graph_target = None;
        self.listener_graph = ListenerGraph::default();
        self.render_extent = None;
        self.slots.clear();
        self.studio_requests.clear();
        self.withdraw_device_action();
        self.pending = None;
        self.preparing = false;
        self.error = None;
    }

    pub(crate) fn hosted_approved(&mut self, ctx: &Context, session: &ProjectSession) {
        if matches!(
            self.pending.as_ref().map(|job| &job.destination),
            Some(GraphDestination::Open { .. })
        ) {
            self.update_graph(ctx, session);
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if self.output.is_none() && self.pending.is_none() {
            self.prepare_disconnected_hosted(ctx, session);
        }
        ctx.request_repaint();
    }

    pub fn update_graph(&mut self, ctx: &Context, session: &ProjectSession) {
        self.update_graph_for_change(ctx, session, GraphChange::Edit);
    }

    pub(crate) fn has_graph(&self) -> bool {
        self.output.is_some() || self.playing
    }

    fn live_graph(&mut self, session: &ProjectSession) -> Option<LiveGraph> {
        let snapshot = self.snapshot?;
        if snapshot.closed || snapshot.faulted || snapshot.render_faulted {
            return None;
        }
        let ready = self.studio_ready(session);
        let control = self.output.as_mut()?.control();
        match &self.published {
            Some(published) => published.live(control.requested_stamp(), session),
            None => ready.then(|| LiveGraph::of(session)),
        }
    }

    fn advance_revision(&mut self, target: GraphStamp, presentation_only: bool) -> bool {
        let (Some(output), Some(old)) = (&mut self.output, self.graph_target) else {
            return false;
        };
        if self.pending.as_ref().is_some_and(|job| {
            !presentation_only || job.hosted_attach.is_none() || job.target != old
        }) || self.unpublished_edit.is_some()
            || old.generation != target.generation
            || old.revision.checked_add(1) != Some(target.revision)
            || output.control().publish_applied_revision(target).is_err()
        {
            return false;
        }
        if let Some(job) = &mut self.pending {
            job.target = target;
        }
        if let Some((_, bindings)) = &mut self.hosted_install {
            bindings.target = target;
        }
        if self.hosted_install.is_some() || self.pending.is_some() {
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            self.hosted_loads.advance_submitted(old, target);
        }
        self.graph_target = Some(target);
        self.typing.follow(old, target, None);
        self.held_keys.follow(old, target, None, None);
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.midi_input.follow(old, target, None);
        for stamp in [
            self.snapshot.as_mut().map(|v| &mut v.stamp),
            self.cv_monitors.as_mut().map(|v| &mut v.graph),
            self.device_meters.as_mut().map(|v| &mut v.graph),
            self.hybrid_observer.as_mut().map(|v| &mut v.0),
            self.track_peaks.as_mut().map(|v| &mut v.0),
            self.mixer_reader.as_mut().map(|v| &mut v.0),
            self.stereo.as_mut().map(|v| &mut v.0),
            self.render_extent.as_mut().map(|v| &mut v.0),
            self.waiting_actions.as_mut().map(|v| &mut v.target),
        ]
        .into_iter()
        .flatten()
        {
            if *stamp == old {
                *stamp = target;
            }
        }
        true
    }

    /// The beat where playback was last started.
    pub(crate) fn arrangement_play_anchor(&self) -> f64 {
        self.arrangement_play_anchor
    }

    /// Follow a tempo edit with the playhead and the place that Stop returns to.
    pub(crate) fn follow_tempo(&mut self, session: &ProjectSession, before: &TempoMap) {
        let held = session.tempo_overridden();
        let was_held = std::mem::replace(&mut self.tempo_held, held);
        self.tempo_released |= was_held && !held;
        let followed = self.followed_tempo.take();
        let before = followed.as_ref().unwrap_or(before);
        let Ok(after) = session.playback_tempo() else {
            return;
        };
        let (before, was_held) = self
            .listener_graph
            .tempo(session)
            .unwrap_or_else(|| (before.clone(), was_held));
        if self.move_playhead(&before, &after, held || was_held) {
            self.arriving_tempo = (!held && !was_held).then_some(after);
        }
    }

    /// Follow a tempo edit at once, for a transport command that comes before the song's refresh.
    pub(crate) fn follow_unrefreshed_tempo(
        &mut self,
        session: &ProjectSession,
        before: &TempoMap,
    ) -> Option<TempoMap> {
        self.follow_tempo(session, before);
        self.followed_tempo = session.playback_tempo().ok();
        self.followed_tempo.clone()
    }

    /// A tempo written into the lane was held by hand while it was recorded.
    pub(crate) fn release_recorded_tempo(&mut self) {
        self.tempo_held = true;
    }

    /// The playhead keeps its time across a tempo change, so its beat moves. A tempo held over the
    /// Tempo lane changes only the speed.
    fn move_playhead(&mut self, before: &TempoMap, after: &TempoMap, held: bool) -> bool {
        if before == after {
            return false;
        }
        if !held {
            let connecting = match &mut self.pending {
                Some(GraphRequest {
                    destination: GraphDestination::Open { start_at, .. },
                    ..
                }) => start_at.as_mut(),
                _ => None,
            };
            for beat in [&mut self.beat, &mut self.arrangement_play_anchor]
                .into_iter()
                .chain(connecting)
            {
                *beat = after.beat_at_seconds(before.seconds_at(*beat)).max(0.0);
            }
        }
        true
    }

    /// The graph that the callback still plays reads a beat at its own tempo.
    fn arriving_frame(&self, beat: f64) -> Option<u64> {
        let rate = self.output.as_ref()?.sample_rate();
        Some(self.arriving_tempo.as_ref()?.beat_to_frame(beat, rate))
    }

    fn stop_output_at(&mut self, beat: f64) {
        let frame = self.arriving_frame(beat);
        if let Some(output) = &mut self.output {
            match frame {
                Some(frame) => output.control().stop_at(frame),
                None => output.control().stop_at_beat(beat),
            }
        }
    }

    /// The running graph already has what this revision stores, such as a recorded Strata layer.
    /// The next edit compares with it.
    fn follow_live_document(&mut self, session: &ProjectSession) {
        if let Some(published) = &mut self.published
            && let Ok(document) = Self::live_recording_document(session)
            && let Ok(document) = self.listener_graph.apply(session, document.into_owned())
        {
            *published = Arc::new(GraphSource::new(session, document));
        }
    }

    /// One sentence for the status line when a new graph leaves saved links out.
    pub(crate) fn take_skipped_notice(&mut self) -> Option<String> {
        self.skipped.take_message()
    }

    pub(crate) fn update_graph_for_change(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        mut change: GraphChange,
    ) -> bool {
        self.routed_midi.follow(session);
        if self.cancel_custom_replacement("The project changed before the device could switch.") {
            self.custom_permissions_changed(Some(session));
        }
        self.cancel_mapped_session();
        self.custom_permissions.refresh(session);
        if change == GraphChange::CustomReplacement {
            if self.graph_target == Some(stamp(session)) {
                return true;
            }
            change = GraphChange::Edit;
        }
        let target = stamp(session);
        if self.pending.is_none()
            && self.hosted_install.is_none()
            && self.unpublished_edit.is_none()
            && self.listener_graph.transport.is_empty()
            && !self.external_midi.graph_dirty
            && self
                .output
                .as_mut()
                .is_some_and(|output| output.control().requested_stamp() >= target)
        {
            return true;
        }
        if matches!(
            change,
            GraphChange::Presentation | GraphChange::PreserveRender
        ) {
            let target = stamp(session);
            if let Some(job) = &mut self.pending
                && matches!(
                    job.destination,
                    GraphDestination::Publish {
                        change: GraphChange::StrataTempo { .. },
                        ..
                    }
                )
                && job.target.generation == target.generation
                && job.target.revision.checked_add(1) == Some(target.revision)
            {
                job.target = target;
                self.graph_target = Some(target);
                return false;
            }
            if self.advance_revision(target, change == GraphChange::Presentation) {
                self.follow_live_document(session);
                return true;
            }
            // An outstanding or rejected edit must be prepared from the latest document.
            change = GraphChange::Edit;
        }
        if !self.listener_graph.transport.is_empty() && change == GraphChange::Edit {
            // The project's own clock comes back with the edit.
            change = self.edit_with_tempo(session);
        }
        if !self.connecting_output()
            && let Some((receipt, bindings)) = &self.hosted_install
            && bindings.change == GraphChange::CustomAudioApproval
        {
            if receipt.withdraw() {
                self.hosted_install = None;
                self.custom_audio_attach.clear();
            } else {
                if let Some((_, prior)) = self.edit_after_custom_audio_attach {
                    change = self.combined_change(session, prior, change);
                }
                self.edit_after_custom_audio_attach = Some((stamp(session), change));
                return false;
            }
        }
        let waiting = self.waiting_actions.take();
        self.withdraw_device_action();
        if matches!(change, GraphChange::StrataTempo { .. }) && self.unpublished_edit.is_none() {
            self.follow_live_document(session);
        }
        // Unpublished revisions are folded into this graph even when their preparation failed.
        if let Some(prior) = self.unpublished_edit {
            change = self.combined_change(session, prior, change);
        }
        if !change.continues() {
            self.external_midi.playing(false);
        }
        self.unpublished_edit = Some(change);
        self.hosted_permissions
            .retain(|permission| resolve_consent(session, permission).is_some());
        if let Some(GraphRequest {
            destination:
                GraphDestination::Open {
                    negotiation,
                    route,
                    start_at,
                },
            ..
        }) = self.pending.take()
        {
            let attempt = self.hosted_plan(session).and_then(|plan| {
                self.prepare_open(ctx, session, plan, *negotiation, route, start_at)
            });
            if let Err(error) = attempt {
                self.setup_failed(error);
            }
            return false;
        }
        if self.output.is_none() {
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            self.prepare_disconnected_hosted(ctx, session);
            return false;
        }
        let attempt = self.prepare_live_change(
            ctx,
            session,
            GraphDestination::Publish {
                beat: self.beat,
                change,
            },
        );
        match attempt {
            Ok(job) => {
                self.pending = Some(job);
                let target = stamp(session);
                self.graph_target = Some(target);
                let hold_continues = change.continues()
                    || matches!(change, GraphChange::ListenerTempo | GraphChange::TakeTempo);
                if hold_continues {
                    let actions = waiting
                        .filter(|waiting| waiting.target.generation == target.generation)
                        .map_or_else(Vec::new, |waiting| waiting.actions);
                    self.waiting_actions = Some(WaitingActions { target, actions });
                } else {
                    self.slots.clear();
                    self.slot_cursor = 0;
                }
                self.preparing = true;
                hold_continues
            }
            Err(error) => {
                self.setup_failed(error);
                false
            }
        }
    }

    /// The change from the published graph to one with both edits.
    fn combined_change(
        &self,
        session: &ProjectSession,
        prior: GraphChange,
        change: GraphChange,
    ) -> GraphChange {
        use GraphChange::{Edit, ListenerTempo, TakeTempo, Tempo};
        match (prior, change) {
            (TakeTempo, _) | (_, TakeTempo) if self.carrying_take => TakeTempo,
            (Edit | ListenerTempo | TakeTempo, TakeTempo) => TakeTempo,
            (ListenerTempo | TakeTempo, ListenerTempo) => ListenerTempo,
            (ListenerTempo | TakeTempo, Edit) | (Edit, ListenerTempo) => {
                self.edit_with_tempo(session)
            }
            _ if prior.changes_tempo() || change.changes_tempo() => Tempo,
            _ => Edit,
        }
    }

    /// A tempo change that comes with an edit. Launched slots continue only as they were.
    fn edit_with_tempo(&self, session: &ProjectSession) -> GraphChange {
        if (self.published.as_ref()).is_some_and(|graph| graph.same_slots(session)) {
            GraphChange::ListenerTempo
        } else {
            GraphChange::Tempo
        }
    }

    fn prepare_live_change(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        destination: GraphDestination,
    ) -> Result<GraphRequest, String> {
        let output = self.output.as_ref().ok_or("No audio output.")?;
        let rate = output.sample_rate();
        let frames = output
            .config()
            .buffer_frames
            .into_iter()
            .chain(output.status().callback_frames)
            .max();
        let previous = self.hosted_workers.clone();
        let plan = self.live_hosted_plan(session)?;
        let plan = self.stage_live_hosted(ctx, session, plan, &previous, (rate, frames), false)?;
        prepare_graph(ctx, session, plan, rate, frames, previous, destination)
    }

    fn retire_unconnected_loads(&mut self) {
        if self.output.is_none() {
            self.closed_graph = None;
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if self.output.is_none() {
            self.hosted_workers.clear();
            self.hosted_loads.disconnect();
        }
    }

    fn reconnect_for_external_midi(&mut self, ctx: &Context, session: &ProjectSession) {
        let start_at = self.playing.then_some(self.beat);
        #[cfg(test)]
        if self.test_silent_route {
            if let Err(error) = self.prepare_test_output(ctx, session, start_at) {
                self.setup_failed(error);
            }
            return;
        }
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        let result = if self.route.mode.is_exclusive() {
            self.resume_wasapi_exclusive(ctx, session, start_at)
        } else if asio_id(&self.route.settings).is_some() {
            self.resume_asio(ctx, session, start_at)
        } else {
            self.open_shared_output(ctx, session, self.route.clone(), start_at)
        };
        #[cfg(not(any(all(windows, target_pointer_width = "64"), test)))]
        let result = self.open_shared_output(ctx, session, self.route.clone(), start_at);
        if let Err(error) = result {
            self.setup_failed(error);
        }
    }

    fn setup_failed(&mut self, error: String) {
        self.retire_unconnected_loads();
        self.cancel_mapped_session();
        self.selecting_mapped_output = false;
        self.preparing = false;
        self.waiting_actions = None;
        self.error = Some(if self.playing {
            format!("Previous mix still playing. {error}")
        } else {
            error
        });
    }

    fn install_bindings(&mut self, mut bindings: GraphBindings) {
        let target = bindings.target;
        self.external_midi.playing(self.playing);
        self.hosted_workers = bindings.workers;
        let same_devices = (self.published.as_ref())
            .is_some_and(|published| published.same_devices(&bindings.source));
        self.published = Some(bindings.source);
        self.render_extent = Some((target, bindings.duration));
        self.silent_clips = bindings.silent_clips;
        self.disk_observer = bindings.disk_observer;
        if self.hybrid_observer.is_some()
            && let Some(counters) = &self.lookahead
        {
            counters.invalidate();
        }
        // Presentation edits can advance the revision while the callback acknowledges the attach.
        for stamp in [
            bindings.device_meters.as_mut().map(|v| &mut v.graph),
            bindings.cv_monitors.as_mut().map(|v| &mut v.graph),
            bindings.hybrid_observer.as_mut().map(|v| &mut v.0),
            bindings.track_peaks.as_mut().map(|v| &mut v.0),
            bindings.mixer_reader.as_mut().map(|v| &mut v.0),
            bindings.stereo.as_mut().map(|v| &mut v.0),
        ]
        .into_iter()
        .flatten()
        {
            *stamp = target;
        }
        if bindings.change == GraphChange::Edit
            && same_devices
            && let (Some(next), Some(old)) =
                (&mut bindings.device_meters, self.device_meters.take())
            && let Some(output) = &self.output
        {
            // The callback may never render a graph that a later edit supersedes.
            next.outgoing = if output.snapshot().stamp == old.graph {
                old.reader
            } else {
                old.outgoing
            };
        }
        self.hybrid_observer = bindings.hybrid_observer;
        self.track_peaks = bindings.track_peaks;
        self.mixer_reader = bindings.mixer_reader;
        self.device_meters = bindings.device_meters;
        self.cv_monitors = bindings.cv_monitors;
        self.stereo = bindings.stereo;
        if self.graph_target == Some(target) {
            self.unpublished_edit = None;
            self.error = None;
        }
    }

    /// The slots that play on, under the track and scene numbers of the edited project.
    /// A group row keeps its launch until the callback reports again.
    fn slots_after(&self, session: &ProjectSession, map: &GraphMap) -> BTreeMap<usize, SlotState> {
        (self.slots.iter())
            .filter_map(|(&track, slot)| {
                let track = map.tracks().next(track)?;
                Some((
                    track,
                    SlotState {
                        active: slot_after(session, map, track, slot.active),
                        pending: slot_after(session, map, track, slot.pending),
                        current: false,
                        ..*slot
                    },
                ))
            })
            .collect()
    }

    fn poll_graph(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        tempo: &TempoMap,
        hold_hosted_attach: bool,
    ) {
        // An invalidated stream may never deliver another callback. Its replacement cannot wait.
        if !self.connecting_output()
            && let Some((receipt, bindings)) = &self.hosted_install
            && bindings.change != GraphChange::CustomReplacement
        {
            let Some(outcome) = receipt.outcome() else {
                ctx.request_repaint_after(Duration::from_millis(10));
                return;
            };
            let (_, bindings) = self.hosted_install.take().expect("checked pending attach");
            match outcome {
                ndms_realtime::HostedAttachOutcome::Applied => {
                    if bindings.change == GraphChange::CustomAudioApproval {
                        self.custom_permissions
                            .finish_live_audio(&self.custom_audio_attach);
                        self.custom_audio_attach.clear();
                    }
                    self.install_bindings(bindings);
                }
                ndms_realtime::HostedAttachOutcome::Withdrawn => {
                    self.custom_audio_attach.clear();
                }
                ndms_realtime::HostedAttachOutcome::Rejected
                | ndms_realtime::HostedAttachOutcome::Closed => {
                    if bindings.change == GraphChange::CustomAudioApproval {
                        self.custom_audio_attach.clear();
                        if self.pending.is_none() && self.edit_after_custom_audio_attach.is_none() {
                            self.custom_attach_failed(
                                session,
                                "The prepared Custom DSP could not join playback.".into(),
                            );
                        }
                    } else if self.pending.is_none() {
                        self.setup_failed("The prepared plug-in could not join playback.".into());
                    }
                }
            }
        }
        if self.external_midi.enabled() {
            self.keep_screen_session_launches();
        }
        let Some(job) = &self.pending else { return };
        if job.hosted_attach.is_some()
            && (hold_hosted_attach
                || self.output.as_mut().is_some_and(|output| {
                    output.control().recording_blocks_hosted_attach()
                        || output.snapshot().stamp != job.target
                }))
        {
            ctx.request_repaint_after(Duration::from_millis(10));
            return;
        }
        // Apply queued recording stops and cancellations before inheriting pending launches.
        if matches!(
            job.destination,
            GraphDestination::Publish { change, .. } if change.continues()
        ) && self
            .studio_requests
            .values()
            .any(|r| matches!(r, Some(StudioRequest::RecordingBoundary)))
        {
            return;
        }
        let custom_audio_approval = matches!(
            job.destination,
            GraphDestination::Publish {
                change: GraphChange::CustomAudioApproval,
                ..
            }
        );
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                let error = "Playback preparation did not finish.".into();
                if custom_audio_approval {
                    self.custom_attach_failed(session, error);
                } else {
                    self.setup_failed(error);
                }
                return;
            }
        };
        let GraphRequest {
            target,
            destination,
            source,
            hosted_attach,
            ..
        } = self.pending.take().expect("polled prepared graph job");
        self.preparing = false;
        let (prepared, result) = result;
        if target != stamp(session) {
            self.setup_failed("This audio graph was replaced by a newer edit.".into());
            return;
        }
        let (graph, observer) = match result {
            Ok(graph) => graph,
            Err(error) => {
                if custom_audio_approval {
                    self.custom_attach_failed(session, error);
                } else {
                    self.setup_failed(error);
                }
                return;
            }
        };
        let PreparedGraph {
            mut renderer,
            workers,
        } = graph;
        self.damaged.update(renderer.damaged_devices());
        if self.tempo_released && !self.tempo_held {
            renderer.release_tempo();
        }
        self.skipped.update(renderer.skipped_controls());
        let change = match &destination {
            GraphDestination::Listener { change, .. }
            | GraphDestination::Publish { change, .. } => Some(*change),
            GraphDestination::Open { .. } => None,
        };
        let map = (change.and(self.published.as_ref())).and_then(|old| source.after(old));
        let slots = map.as_ref().map(|map| self.slots_after(session, map));
        // The callback may not have seen these yet.
        let actions: Vec<_> = (map.iter())
            .flat_map(|map| {
                (self.studio_requests.iter()).filter_map(|(&id, request)| match request {
                    Some(StudioRequest::Local(action)) => Some((id, action.after(map))),
                    _ => None,
                })
            })
            .collect();
        // A hosted attach inherits the live MIDI route at the callback boundary.
        if hosted_attach.is_some() {
            self.external_midi.inherit_clock(&mut renderer);
        } else {
            let continuing = (map.as_ref())
                .filter(|_| change.is_some_and(GraphChange::continues))
                .map(GraphMap::tracks);
            let config = match &destination {
                GraphDestination::Open { negotiation, .. } => Some(negotiation.config()),
                _ => self.output.as_ref().map(Output::config),
            };
            let latency = config.map_or(Duration::ZERO, ndms_io::OutputConfig::midi_latency);
            if let Err(error) =
                self.external_midi
                    .attach(session, &mut renderer, continuing, latency)
            {
                self.setup_failed(format!("External MIDI output could not start: {error}"));
                return;
            }
        }
        let hybrid_observer = observer.map(|observer| (target, observer));
        let track_peaks = Some((
            target,
            crate::studio::RoutingMeters::observe(&mut renderer, session),
        ));
        let mut device_meters = match DeviceMeters::observe(&mut renderer, target) {
            Ok(meters) => meters,
            Err(error) => {
                self.setup_failed(error.to_string());
                return;
            }
        };
        let mixer_reader = match renderer.observe_mixer_levels() {
            Ok(meters) => Some((target, meters)),
            Err(error) => {
                self.setup_failed(error.to_string());
                return;
            }
        };
        let stereo_master = if matches!(destination, GraphDestination::Open { .. }) {
            Some(StereoMaster::with_gate(self.stereo_gate.clone()))
        } else {
            self.stereo_master.clone()
        };
        let stereo = match renderer
            .observe_stereo_with_gate(stereo_master.clone(), Some(self.stereo_gate.clone()))
        {
            Ok(stereo) => Some((target, stereo)),
            Err(error) => {
                self.setup_failed(error.to_string());
                return;
            }
        };
        let cv_monitors = cv_monitors::CvMonitors::observe(&renderer, session);
        let duration = renderer.duration_frames();
        let silent_clips = renderer.silent_clips().to_vec();
        let disk_observer =
            (self.streaming == StreamingPolicy::Disk).then(|| renderer.streaming_observer());
        match destination {
            GraphDestination::Listener { change, .. }
            | GraphDestination::Publish { change, .. } => {
                if let Some(output) = &mut self.output {
                    let control = output.control();
                    control.reclaim();
                    if let (Some(next), Some(old)) = (&mut device_meters, &self.device_meters)
                        && next.graph.generation == old.graph.generation
                        && next.rate == old.rate
                    {
                        if hosted_attach.is_some() {
                            // An attach moves the live inserts with their observers.
                            next.effects = Arc::clone(&old.effects);
                            next.follow_racks(old, |live, prior| match live.address {
                                ndms_engine::RackAddress::Audio(_) => prior.clone(),
                                _ => live.readback.clone(),
                            });
                        } else if let Some(map) = &map {
                            next.follow(old, map);
                        }
                    }
                    if let GraphChange::StrataTempo { source, .. } = change
                        && map.is_none()
                        && let (Some(next), Some(old)) = (&mut device_meters, &self.device_meters)
                        && old.graph == source
                        && next.rate == old.rate
                    {
                        for (id, observer) in Arc::make_mut(&mut next.effects) {
                            if renderer.has_strata(*id)
                                && let Some(previous) = old.effects.get(id)
                            {
                                *observer = previous.clone();
                            }
                        }
                        next.follow_racks(old, |live, prior| match live.address {
                            ndms_engine::RackAddress::Audio(_) => {
                                live.readback.with_strata_from(prior)
                            }
                            _ => live.readback.clone(),
                        });
                    }
                    let bindings = GraphBindings {
                        target,
                        change,
                        duration,
                        silent_clips,
                        workers,
                        disk_observer,
                        hybrid_observer,
                        track_peaks,
                        mixer_reader,
                        device_meters,
                        cv_monitors,
                        stereo,
                        source,
                    };
                    let previous = control.requested_stamp();
                    let held_keys = (map.as_ref())
                        .filter(|_| change.continues() && hosted_attach.is_none())
                        .map(|map| map.tracks().clone());
                    let result = if let GraphDestination::Listener { .. } = destination {
                        control
                            .publish_listener_preview(target, renderer, map)
                            .map(|()| None)
                    } else if let Some(request) = hosted_attach {
                        // A presentation advance invalidates the previous one-use request.
                        let request = if prepared == target {
                            Ok(request)
                        } else {
                            control.request_hosted_attach(target)
                        };
                        request
                            .and_then(|request| control.publish_hosted_attach(request, renderer))
                            .map(Some)
                    } else {
                        if self.carrying_take
                            && let Some(map) = &map
                        {
                            control.carry_take(target, map.tracks().clone());
                            let source = (self.take_source).and_then(|source| {
                                (track_order(session).iter()).position(|track| *track == source)
                            });
                            if let Some(source) = source {
                                control.set_take_source(target, source);
                            }
                        }
                        match change {
                            GraphChange::Edit
                            | GraphChange::Presentation
                            | GraphChange::PreserveRender => match map {
                                Some(map) => control.publish_edit(target, renderer, map),
                                None => control.publish(target, renderer),
                            },
                            GraphChange::CustomAudioApproval | GraphChange::CustomReplacement => {
                                unreachable!("custom audio changes require an attach request")
                            }
                            GraphChange::Tempo => match map {
                                Some(map) => control.publish_edit(target, renderer, map),
                                None => control.publish_tempo(target, renderer),
                            },
                            GraphChange::ListenerTempo => {
                                control.publish_listener_tempo(target, renderer, map)
                            }
                            GraphChange::TakeTempo => {
                                control.publish_take_tempo(target, renderer, map)
                            }
                            GraphChange::StrataTempo { source, effect } => {
                                control
                                    .publish_strata_tempo(prepared, renderer, (source, effect), map)
                                    .and_then(|()| {
                                        // Later revisions changed presentation only.
                                        for prior in prepared.revision..target.revision {
                                            control.publish_applied_revision(GraphStamp {
                                                revision: prior + 1,
                                                ..prepared
                                            })?;
                                        }
                                        Ok(())
                                    })
                            }
                        }
                        .map(|()| None)
                    };
                    match result {
                        Ok(None) => {
                            if let Some(tracks) = &held_keys {
                                self.typing.follow(previous, target, Some(tracks));
                                self.held_keys.follow(
                                    previous,
                                    target,
                                    Some(tracks),
                                    Some(track_order(session)),
                                );
                                #[cfg(any(
                                    target_os = "macos",
                                    target_os = "linux",
                                    target_os = "windows"
                                ))]
                                self.midi_input.follow(previous, target, Some(tracks));
                            }
                            for (id, action) in actions {
                                (self.studio_requests).insert(id, action.map(StudioRequest::Local));
                            }
                            if let Some(slots) = slots {
                                // The answers arrive together with the new graph.
                                for &track in slots.keys() {
                                    let _ = output.control().read_slot(target, track);
                                }
                                self.slots = slots;
                            }
                            let next = match destination {
                                GraphDestination::Listener { preview, .. } => {
                                    self.follow_listener_tempo(session, &preview);
                                    preview
                                }
                                _ => ListenerGraph::default(),
                            };
                            self.listener_graph = next;
                            self.install_bindings(bindings);
                        }
                        Ok(Some(receipt)) => {
                            self.hosted_install = Some((receipt, bindings));
                            ctx.request_repaint();
                        }
                        Err(error) => {
                            if custom_audio_approval {
                                self.custom_attach_failed(session, error.to_string());
                            } else {
                                self.setup_failed(error.to_string());
                            }
                        }
                    }
                }
            }
            GraphDestination::Open {
                negotiation,
                route,
                start_at,
            } => {
                let negotiation = *negotiation;
                #[cfg(any(all(windows, target_pointer_width = "64"), test))]
                let asio_driver =
                    asio_id(&route.settings).map(|_| negotiation.config().device_name.clone());
                let master = stereo_master.expect("new output has a Master stereo meter");
                let resumes = start_at.is_some()
                    && negotiation.validate_prepared(&renderer).is_ok()
                    && self.resume_closed(&mut renderer, target);
                let result = if let Some(output) = &mut self.output {
                    output
                        .reconnect_prepared_with_stereo(
                            negotiation,
                            renderer,
                            target,
                            Some(master.clone()),
                        )
                        .map(|_| ())
                } else {
                    negotiation
                        .open_prepared_with_stereo(renderer, target, master.clone())
                        .map(|output| self.output = Some(output))
                };
                match result {
                    Ok(()) => {
                        let start_at =
                            start_at.map(|beat| if self.playing { self.beat } else { beat });
                        self.listener_graph = ListenerGraph::default();
                        self.published = Some(source);
                        self.install_stream_state(target, route, workers);
                        self.render_extent = Some((target, duration));
                        self.silent_clips = silent_clips;
                        self.disk_observer = disk_observer;
                        self.hybrid_observer = hybrid_observer;
                        self.track_peaks = track_peaks;
                        self.mixer_reader = mixer_reader;
                        self.device_meters = device_meters;
                        self.cv_monitors = cv_monitors;
                        self.stereo = stereo;
                        self.stereo_master = Some(master);
                        self.unpublished_edit = None;
                        if resumes {
                            self.resume_playing();
                        } else if let Some(beat) = start_at {
                            self.start_playing(tempo, beat);
                        }
                    }
                    Err(error) => {
                        if self
                            .output
                            .as_ref()
                            .is_some_and(|output| output.status().needs_reconnect)
                        {
                            self.playing = false;
                            self.peak = [0.0; 2];
                        }
                        match self.open_after_failed_start(ctx, session, &route, &error, start_at) {
                            Ok(true) => return,
                            Ok(false) => {}
                            Err(error) => {
                                self.setup_failed(route.mode.open_error(error));
                                return;
                            }
                        }
                        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
                        if let Some(fallback) = route.wasapi_fallback(&error) {
                            if let Err(error) =
                                self.open_wasapi_shared_fallback(ctx, session, fallback, start_at)
                            {
                                self.setup_failed(error);
                            }
                            return;
                        }
                        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
                        if let Some(driver) = &asio_driver
                            && asio::can_fallback(&error)
                        {
                            if let Err(error) =
                                self.fallback_from_asio(ctx, session, driver, &error, start_at)
                            {
                                self.setup_failed(error);
                            }
                            return;
                        }
                        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
                        if asio_driver.is_none()
                            && self
                                .asio_fallback
                                .as_ref()
                                .is_some_and(|fallback| !fallback.silent)
                            && matches!(
                                error,
                                ndms_io::IoError::AudioBackend { .. }
                                    | ndms_io::IoError::AudioDeviceUnavailable(_)
                            )
                        {
                            if let Err(error) =
                                self.fallback_to_silent(ctx, session, error, start_at)
                            {
                                self.setup_failed(error);
                            }
                            return;
                        }
                        self.setup_failed(route.mode.open_error(error));
                    }
                }
            }
        }
    }

    pub fn tick(
        &mut self,
        ctx: &Context,
        session: &mut ProjectSession,
        tempo: &TempoMap,
        _end_beat: f64,
        recording: RecordingActivity,
        mut on_launch: impl FnMut(StudioPlayback),
    ) {
        self.routed_midi.follow(session);
        let hold_hosted_attach =
            recording.transport || recording.strata || self.arrangement_bus_recording;
        if self.external_midi.graph_dirty
            && !hold_hosted_attach
            && self.output.is_some()
            && self.pending.is_none()
            && self.hosted_install.is_none()
        {
            self.external_midi.graph_dirty = false;
            self.reconnect_for_external_midi(ctx, session);
        }
        self.poll_custom_replacement(ctx, session, hold_hosted_attach);
        // The panel rechecks the listener's grants and transport before publishing its result.
        if !matches!(
            self.pending.as_ref().map(|job| &job.destination),
            Some(GraphDestination::Listener { .. })
        ) {
            self.poll_graph(ctx, session, tempo, hold_hosted_attach);
        }
        self.poll_output_start(ctx, session, recording.transport);
        if self.hosted_install.is_none()
            && let Some((_, change)) = self.edit_after_custom_audio_attach.take()
        {
            self.update_graph_for_change(ctx, session, change);
        }
        if self.custom_replacement.is_none() {
            self.poll_custom_audio_approval(ctx, session, hold_hosted_attach);
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            self.poll_hosted_loads(ctx, session, hold_hosted_attach);
        }

        let shared_output = self.uses_shared_output();
        let Some(output) = &mut self.output else {
            return;
        };
        output.control().reclaim();
        let status = host::status(output);
        let snapshot = output.control().snapshot();
        if snapshot.stamp == stamp(session) {
            self.arriving_tempo = None;
            self.tempo_released = false;
        }
        let unavailable = status.needs_reconnect
            || snapshot.faulted
            || snapshot.closed
            || snapshot.render_faulted;
        if unavailable {
            #[cfg(target_os = "macos")]
            if status.needs_reconnect || snapshot.closed {
                output.set_audio_workgroup_observer(None);
            }
            disconnect_script_requests(output.control(), &mut self.studio_requests);
        }
        if self.click_sounds_dirty
            && !status.needs_reconnect
            && !snapshot.closed
            && !snapshot.faulted
        {
            self.click_sounds_dirty = !output.control().set_click_sounds(self.click_sounds.clone());
            if self.click_sounds_dirty {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        if let Some(failure) = asio::Failure::detect(output, status, snapshot) {
            self.handle_asio_failure(ctx, session, tempo, failure, snapshot, recording.transport);
            return;
        }
        if shared_output && shared_output::is_lost(&status) {
            self.recover_shared_output(ctx, session, tempo, snapshot, recording.transport);
            return;
        }
        if update_transport_snapshot(&mut self.snapshot, snapshot) {
            self.transport_epoch = self.transport_epoch.wrapping_add(1);
        }
        if let Some(clock) = output.control().take_scene_clock() {
            scene_clock::Pending::add(&mut self.scene_clock, clock, session);
        }
        self.mod_wheels.collect(output.control(), session);
        self.remote_levels = self
            .track_peaks
            .as_ref()
            .filter(|(graph, _)| *graph == snapshot.stamp && *graph == stamp(session))
            .map_or_else(Vec::new, |(_, meters)| meters.peaks.take());
        let previous = self.mixer_master_level.take();
        let rest = self.rest.take();
        if let Some((graph, meters)) = &mut self.mixer_reader {
            let current = *graph == snapshot.stamp
                && *graph == stamp(session)
                && !status.needs_reconnect
                && !snapshot.faulted
                && !snapshot.closed
                && !snapshot.render_faulted;
            let observing = current && (self.mixer_visible || self.mcp_meters);
            meters.set_visible(observing);
            let still = !self.playing
                && !snapshot.playing
                && !snapshot.session_slots_active
                && quiet::is_silent(std::iter::once(&snapshot.peak).chain(&self.remote_levels));
            let rest = rest.filter(|rest| rest.graph == *graph && rest.metered == observing);
            if !observing {
                self.mixer_levels.clear();
            } else if still && rest.as_ref().is_some_and(quiet::Rest::is_resting) {
                self.mixer_master_level = previous;
            } else {
                self.mixer_master_level = meters
                    .poll(&mut self.mixer_levels)
                    .map(|level| (*graph, level));
            }
            let master = self.mixer_master_level.as_ref().map(|(_, level)| level);
            let levels = self.mixer_levels.iter().flatten().chain(master);
            if let Some((_, tracks)) = &self.track_peaks
                && current
                && still
                && quiet::is_silent(levels.map(|level| &level.peak))
            {
                let rest = rest.unwrap_or_else(|| quiet::Rest::new(*graph, observing));
                self.rest = Some(rest.settle(ctx, &tracks.peaks));
            }
        }
        device_actions::Pending::poll_permission(
            &mut self.device_action,
            output.control(),
            session,
            unavailable,
        );
        let polled = poll_studio(
            output.control(),
            session,
            &mut self.studio_requests,
            &mut self.device_action,
            &mut self.scene_snapshot,
            &mut self.slots,
            &mut self.error,
        );
        self.superseded_strata = polled.superseded_strata;
        for launch in polled.launches {
            on_launch(launch);
        }
        if !unavailable && output.control().play_after_group_launch(stamp(session)) {
            self.external_midi.playing(true);
            self.playing = true;
        }
        self.send_waiting_actions(session, snapshot.stamp, polled.stale);
        let Some(output) = &mut self.output else {
            return;
        };
        request_slot_state(
            output.control(),
            session,
            snapshot,
            &self.slots,
            &mut self.slot_cursor,
        );
        let Snapshot {
            playing,
            position,
            sample_rate,
            peak,
            ..
        } = snapshot;
        if self.playing
            && (snapshot.hosted_unavailable > 0 || snapshot.hosted_callback_exceeds_pipeline)
        {
            output.control().stop();
            self.error = Some(if snapshot.hosted_callback_exceeds_pipeline {
                "The device callback exceeded the plug-in buffer. Reconnect the output to rebuild processing.".into()
            } else {
                "A hosted plug-in stopped responding. Playback stopped.".into()
            });
            self.external_midi.playing(false);
            self.playing = false;
            self.peak = [0.0; 2];
            return;
        }
        if let Some(observer) = &self.disk_observer {
            let stats = observer.stats();
            if stats.read_errors != 0 {
                if self.playing {
                    output.control().stop();
                }
                self.external_midi.playing(false);
                self.playing = false;
                self.peak = [0.0; 2];
                self.error =
                    Some("WAV read failed. Reconnect the output after checking the file.".into());
                return;
            }
            if self.playing && stats.rt_underruns != 0 && self.error.is_none() {
                self.error = Some(format!(
                    "Disk streaming missed {} page requests. Try memory playback.",
                    stats.rt_underruns
                ));
            }
        }
        if self.playing && snapshot.hosted_underruns > 0 && self.error.is_none() {
            self.error = Some("A hosted plug-in missed its audio deadline.".into());
        }
        if unavailable {
            if self.playing || self.error.is_none() {
                if self.playing {
                    output.control().stop();
                }
                self.error = Some(status.problem.map_or_else(
                    || {
                        if snapshot.render_faulted {
                            "Audio processing exceeded its capacity.".into()
                        } else {
                            "Audio processing stopped.".into()
                        }
                    },
                    |problem| {
                        format!(
                            "Audio output stopped ({problem:?}). Reconnect the device to continue."
                        )
                    },
                ));
            }
            self.external_midi.playing(false);
            self.playing = false;
            self.peak = [0.0; 2];
        } else if !self.playing && !playing && !self.preparing && snapshot.stamp == stamp(session) {
            self.external_midi.monitor_stopped();
        } else if self.playing && playing {
            let session_active = self.session_transport_active(&snapshot);
            self.beat = if let Some(tempo) = &self.arriving_tempo {
                tempo.frame_to_beat(position, sample_rate)
            } else if session_active
                || !self.listener_graph.transport.is_empty()
                || self.graph_target != Some(snapshot.stamp)
            {
                snapshot.session_beat
            } else {
                tempo.frame_to_beat(position, sample_rate)
            };
            self.peak = peak;
        }
        let resting = self.rest.as_ref().is_some_and(quiet::Rest::is_resting);
        let meters_moving = self.mixer_visible && !unavailable && !resting;
        let refresh = if self.playing || meters_moving || !self.studio_requests.is_empty() {
            Duration::from_millis(32)
        } else if resting && self.hosted_workers.is_empty() {
            quiet::CHECK
        } else {
            // A plug-in's own window can change its settings.
            Duration::from_millis(400)
        };
        ctx.request_repaint_after(refresh);
    }

    /// The pin only asks for a rolling transport (EngineAutomationWrite.cpp 187-189).
    pub(crate) fn tempo_write_available(&self, session: &ProjectSession) -> bool {
        let dragging = matches!(
            &self.pending,
            Some(GraphRequest {
                destination: GraphDestination::Listener { .. },
                ..
            })
        );
        self.write_clock_running(session)
            && (!self.preparing || dragging)
            && self
                .snapshot
                .as_ref()
                .is_none_or(|snapshot| snapshot.stamp == stamp(session))
    }

    /// EngineAutomationWrite.cpp 187-189 holds for every target, also while Session plays.
    pub(crate) fn parameter_write_available(&self, session: &ProjectSession) -> bool {
        self.write_clock_running(session)
    }

    fn write_clock_running(&self, session: &ProjectSession) -> bool {
        (session.document().manifest()["transport"]["loopOn"] != true
            || crate::record::automation_loop::bounds(session).is_some())
            && !self.connecting_output()
            && self
                .output
                .as_ref()
                .is_none_or(|output| output.count_in_remaining() == 0)
            && self.snapshot.as_ref().is_none_or(|snapshot| {
                snapshot.playing
                    && snapshot.stamp.generation == session.stamp().generation
                    && !snapshot.closed
                    && !snapshot.faulted
                    && !snapshot.render_faulted
            })
    }

    fn session_transport_active(&self, snapshot: &Snapshot) -> bool {
        snapshot.session_slots_active
            || snapshot.active_scene.is_some()
            || snapshot.pending_scene.is_some()
            || self
                .slots
                .values()
                .any(|slot| slot.active.is_some() || slot.pending.is_some())
            || !self.studio_requests.is_empty()
    }

    pub(crate) fn listener_session_clock(&self) -> Option<&Snapshot> {
        self.snapshot.as_ref().filter(|snapshot| {
            self.playing
                && snapshot.playing
                && !snapshot.faulted
                && !snapshot.closed
                && !snapshot.render_faulted
                && self.session_transport_active(snapshot)
        })
    }

    pub fn studio_runtime(
        &self,
        session: &ProjectSession,
        session_recording: bool,
    ) -> StudioRuntime {
        let opening = self
            .opening_session(session)
            .filter(|_| !self.studio_ready(session));
        let launch = match self.snapshot.filter(|snap| {
            self.output.is_some() && !snap.faulted && !snap.closed && !snap.render_faulted
        }) {
            None => Err("Start playback to launch Session clips.".into()),
            Some(snapshot) if snapshot.stamp != stamp(session) => {
                Err("Waiting for the revised audio graph.".into())
            }
            Some(snapshot) => Ok(StudioLaunch {
                active_scene: snapshot.active_scene,
                pending_scene: snapshot.pending_scene,
                pending_scene_frame: snapshot.pending_scene_frame,
                scene_error: snapshot
                    .scene_readiness
                    .err()
                    .map(|error| error.to_string()),
                slots: snapshot.session_available.then(|| StudioSlots {
                    active: self
                        .slots
                        .iter()
                        .filter_map(|(track, slot)| Some((session.track_id(*track)?, slot.active?)))
                        .collect(),
                    pending: self
                        .slots
                        .iter()
                        .filter_map(|(track, slot)| {
                            Some((session.track_id(*track)?, slot.pending?))
                        })
                        .collect(),
                    positions: self
                        .slots
                        .iter()
                        .filter_map(|(track, slot)| {
                            slot.active?;
                            let beat = slot.position_millibeats? as f64 / 1000.;
                            // One track is read per frame, so carry the others forward.
                            let since = snapshot.position.saturating_sub(slot.frame) as f64
                                / snapshot.sample_rate;
                            let since = if snapshot.playing { since.min(1.) } else { 0. };
                            Some((
                                session.track_id(*track)?,
                                beat + since * snapshot.session_bpm / 60.,
                            ))
                        })
                        .collect(),
                }),
                frame: snapshot.position,
                sample_rate: snapshot.sample_rate,
                beat: snapshot.session_beat,
                bpm: snapshot.session_bpm,
                meter_numerator: snapshot.session_meter.map(|meter| meter.numerator),
                playing: snapshot.playing,
                recording_slots: Vec::new(),
                recording_midi: Vec::new(),
                joinable_tracks: Vec::new(),
                audio_slots: snapshot.session_audio_available,
            }),
        };
        StudioRuntime {
            launch: opening.map_or(launch, Ok),
            session_recording,
            connectable: self.output.is_none() && !self.preparing,
        }
    }

    pub(crate) fn mixer_meters(
        &self,
        session: &ProjectSession,
    ) -> (&[Option<MixerLevel>], Option<MixerLevel>) {
        if self.studio_ready(session) {
            (
                &self.mixer_levels,
                self.mixer_master_level.map(|(_, level)| level),
            )
        } else {
            (&[], None)
        }
    }

    pub(crate) fn show_mixer_meters(&mut self, visible: bool) {
        let hiding = self.mixer_visible && !visible;
        self.mixer_visible = visible;
        if hiding && !self.mcp_meters {
            self.clear_mixer_meters();
        }
    }

    fn clear_mixer_meters(&mut self) {
        if let Some((_, meters)) = self.mixer_reader.as_mut() {
            meters.set_visible(false);
            meters.poll(&mut self.mixer_levels);
        }
        self.mixer_levels.clear();
        self.mixer_master_level = None;
    }

    pub(crate) fn show_stereo_meter(&self, enabled: bool) {
        self.stereo_gate.set_enabled(enabled);
    }

    pub(crate) fn mixer_master_controls(&self, session: &ProjectSession) -> Option<[f32; 2]> {
        self.studio_ready(session)
            .then_some(self.snapshot?)
            .map(|snapshot| snapshot.master_controls)
    }

    pub(crate) fn routing_activity(
        &self,
        session: &ProjectSession,
    ) -> Option<crate::studio::Activity<'_>> {
        let (graph, meters) = self.track_peaks.as_ref()?;
        let snapshot = self.snapshot?;
        (*graph == stamp(session)
            && *graph == snapshot.stamp
            && !snapshot.closed
            && !snapshot.render_faulted
            && !snapshot.faulted
            && !self.output.as_ref()?.status().needs_reconnect
            && (!snapshot.playing || self.playing)
            && (snapshot.playing
                || snapshot.session_slots_active
                || snapshot.peak.iter().any(|v| *v > 0.)))
        .then_some(crate::studio::Activity {
            meters,
            peaks: &self.remote_levels,
        })
    }

    pub(crate) fn cv_readback(
        &self,
        session: &ProjectSession,
        tempo: &TempoMap,
    ) -> Option<cv_monitors::CvReadback<'_>> {
        if self.output.as_ref()?.status().needs_reconnect {
            return None;
        }
        self.cv_monitors
            .as_ref()?
            .active(session, self.snapshot?, tempo.clock_bpm(self.beat))
    }

    pub(crate) fn mosaic_progress(
        &self,
        session: &ProjectSession,
    ) -> Option<(
        ndms_instruments::MosaicAddress,
        ndms_instruments::MosaicProgress,
    )> {
        self.pending
            .as_ref()
            .filter(|job| job.target == stamp(session))?
            .mosaic
            .active()
    }

    pub(crate) fn device_meters(&self, session: &ProjectSession) -> Option<DeviceMeters> {
        if self.studio_ready(session) && !self.output.as_ref()?.status().needs_reconnect {
            let mut meters = self.device_meters.clone()?;
            meters.outgoing = None;
            Some(meters)
        } else {
            None
        }
    }

    /// Meters of the instruments being heard, which an edit leaves sounding while the graph
    /// for the new revision loads.
    pub(crate) fn sounding_meters(&self, session: &ProjectSession) -> Option<DeviceMeters> {
        self.device_meters(session)
            .or_else(|| self.continuing_meters(session))
    }

    /// Meters for sending actions to instruments that play on into the current revision.
    /// Until the next graph is published these reach the running one, which hands its queue
    /// over at the swap. A new tempo starts the instruments afresh, so it has none. A track or
    /// device that moved is not where the running graph has it.
    pub(crate) fn continuing_meters(&self, session: &ProjectSession) -> Option<DeviceMeters> {
        let target = stamp(session);
        let output = self.output.as_ref()?;
        let mut meters = self.device_meters.clone()?;
        if output.snapshot().stamp == meters.graph {
            meters.outgoing = None;
        }
        (self.graph_target == Some(target)
            && meters.graph.generation == target.generation
            && match self.unpublished_edit {
                Some(GraphChange::Tempo) => false,
                Some(GraphChange::Edit) => {
                    (self.published.as_ref()).is_some_and(|graph| graph.same_layout(session))
                }
                _ => true,
            }
            && !output.status().needs_reconnect)
            .then(|| {
                meters.graph = target;
                meters
            })
    }

    pub(crate) fn mixer_stereo(&self, session: &ProjectSession) -> Option<&StereoReadback> {
        let (graph, stereo) = self.stereo.as_ref()?;
        (*graph == stamp(session)
            && self.studio_ready(session)
            && self
                .output
                .as_ref()
                .is_some_and(|output| !output.status().needs_reconnect))
        .then_some(stereo)
    }

    pub fn status_error(&self) -> Option<&str> {
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        if let Some(fallback) = &self.asio_fallback
            && self.error.is_none()
        {
            return Some(&fallback.reason);
        }
        self.error.as_deref().or_else(|| {
            self.custom_audio_attach_error
                .as_deref()
                .filter(|_| self.custom_permissions.has_deferred_live_audio())
        })
    }

    /// Clips that the playing graph leaves out, with the reason.
    pub fn silent_clips(&self) -> Option<String> {
        (!self.silent_clips.is_empty()).then(|| self.silent_clips.join(" · "))
    }

    pub fn hosted_graph_ready(&self, session: &ProjectSession) -> bool {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if !self.hosted_loads.is_empty() {
            return false;
        }
        self.installed_hosted_workers_ready(session)
    }

    fn installed_hosted_workers_ready(&self, session: &ProjectSession) -> bool {
        !self.hosted_workers.is_empty()
            && self.studio_ready(session)
            && self.snapshot.is_some_and(|snapshot| {
                snapshot.hosted_insert_count as usize == self.hosted_workers.len()
                    && snapshot.hosted_unavailable == 0
                    && !snapshot.hosted_callback_exceeds_pipeline
            })
    }

    /// The keys held on the computer keyboard, game controllers and phones, whatever track they
    /// play (EngineRecordingMidi.cpp:66-82, 335-350).
    pub(crate) fn input_pitches(&self) -> u128 {
        self.keyboard_pitches() | self.remote_input.pitches()
    }

    pub(crate) fn pressed_pitches(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
    ) -> Option<u128> {
        let index = session.track_index(track)?;
        self.studio_ready(session).then_some(())?;
        let control = self.output.as_mut()?.control();
        Some(control.pressed_pitches(stamp(session), index))
    }

    pub(crate) fn graph_readiness(&self, session: &ProjectSession) -> GraphReadiness {
        let target = stamp(session);
        let job = self.pending.as_ref().filter(|job| job.target == target);
        if job.is_some_and(|job| matches!(job.destination, GraphDestination::Open { .. })) {
            return GraphReadiness::Preparing;
        }
        let Some(output) = &self.output else {
            return GraphReadiness::Disconnected;
        };
        if output.status().needs_reconnect
            || self.snapshot.is_some_and(|snapshot| {
                snapshot.closed
                    || snapshot.stamp == target && (snapshot.faulted || snapshot.render_faulted)
            })
        {
            return GraphReadiness::Failed;
        }
        if self.studio_ready(session) {
            return GraphReadiness::Ready;
        }
        if job.is_some()
            || self.hosted_install.as_ref().is_some_and(|(_, bindings)| bindings.target == target)
            || self.edit_after_custom_audio_attach.is_some_and(|(stamp, _)| stamp == target)
            // Publishing succeeds before the callback acknowledges the renderer.
            || self.render_extent.is_some_and(|(stamp, _)| stamp == target)
        {
            GraphReadiness::Preparing
        } else {
            GraphReadiness::Failed
        }
    }

    pub fn studio_ready(&self, session: &ProjectSession) -> bool {
        self.output.is_some()
            && self.snapshot.is_some_and(|snapshot| {
                snapshot.stamp == stamp(session)
                    && !snapshot.closed
                    && !snapshot.faulted
                    && !snapshot.render_faulted
            })
    }

    pub(crate) fn pattern_slot_position(
        &self,
        session: &ProjectSession,
        track: TrackId,
        scene: usize,
    ) -> Option<f64> {
        if !self.playing || !self.snapshot?.playing || !self.studio_ready(session) {
            return None;
        }
        let slot = self.slots.get(&session.track_index(track)?)?;
        (slot.active == Some(scene)).then_some(slot.position_millibeats? as f64 / 1000.)
    }

    pub fn studio_action(
        &mut self,
        session: &ProjectSession,
        action: StudioPlayback,
    ) -> Result<(), String> {
        if self.cancel_mapped_session_action(action) && self.output.is_none() {
            return Ok(());
        }
        let expected = stamp(session);
        let map_track = |track| {
            session
                .track_index(track)
                .ok_or_else(|| "The Session track is no longer present.".to_owned())
        };
        let control = self
            .output
            .as_mut()
            .ok_or("Start playback to launch a Session clip.")?
            .control();
        let current = control.snapshot();
        if self.external_midi.graph_dirty
            || current.faulted
            || current.closed
            || current.render_faulted
        {
            return Err("Wait for a current audio graph before sending Session actions.".into());
        }
        if current.stamp != expected {
            if let Some(waiting) = &mut self.waiting_actions
                && waiting.target == expected
                && waiting.actions.len() < 128
            {
                waiting.actions.push(action);
                self.transport_changed();
                return Ok(());
            }
            return Err("Wait for a current audio graph before sending Session actions.".into());
        }
        let is_group = |index: usize| session.document().manifest()["tracks"][index]["type"] == 3;
        // The original rolls the clock for every launch, even one that only stops its tracks
        // (EngineSession.cpp:191-201). A group launches each of its tracks (SessionView.cs:468).
        let start_on_submit = matches!(
            action,
            StudioPlayback::LaunchScene(_)
                | StudioPlayback::LaunchSlot { .. }
                | StudioPlayback::LaunchSlotWithVelocity { .. }
                | StudioPlayback::ToggleSlot { .. }
        );
        let request = match action {
            StudioPlayback::LaunchScene(scene) => control.queue_scene(expected, scene),
            StudioPlayback::LaunchSlot { track, scene }
            | StudioPlayback::LaunchSlotWithVelocity { track, scene, .. }
            | StudioPlayback::ToggleSlot { track, scene } => {
                let index = map_track(track)?;
                if is_group(index) {
                    control.queue_slot_group(expected, index, scene)
                } else {
                    match action {
                        StudioPlayback::LaunchSlotWithVelocity { velocity, .. } => control
                            .queue_slot_with_velocity(
                                expected,
                                index,
                                scene,
                                f32::from(velocity) / f32::from(u16::MAX),
                            ),
                        StudioPlayback::ToggleSlot { .. } => {
                            control.toggle_slot(expected, index, scene)
                        }
                        _ => control.queue_slot(expected, index, scene),
                    }
                }
            }
            StudioPlayback::CancelScene(scene) => control.cancel_scene_if_pending(expected, scene),
            StudioPlayback::CancelSlot { track, scene } => {
                control.cancel_slot_if_pending(expected, map_track(track)?, scene)
            }
            StudioPlayback::StopAll => control.stop_all_session(expected),
            StudioPlayback::ReleaseSlot { track, scene } => {
                control.release_slot(expected, map_track(track)?, scene)
            }
            StudioPlayback::StopSlot(track) => {
                let index = map_track(track)?;
                if is_group(index) {
                    control.stop_slot_group(expected, index)
                } else {
                    control.stop_slot(expected, index)
                }
            }
            StudioPlayback::ReturnTrack(track) => {
                control.return_track_to_arrangement(expected, map_track(track)?)
            }
            StudioPlayback::ReturnToArrangement => control.return_to_arrangement(expected),
        }
        .map_err(|error| error.to_string())?;
        self.studio_requests
            .insert(request, Some(StudioRequest::Local(action)));
        if !current.playing && start_on_submit && !control.count_in_pending() {
            self.external_midi.playing(true);
            control.play();
            self.playing = true;
        }
        self.transport_changed();
        self.error = None;
        Ok(())
    }

    /// Send what waited for the running graph, behind the actions that an edit overtook.
    fn send_waiting_actions(
        &mut self,
        session: &ProjectSession,
        running: GraphStamp,
        mut actions: Vec<StudioPlayback>,
    ) {
        if running != stamp(session) {
            if let Some(waiting) = &mut self.waiting_actions {
                waiting.actions.splice(..0, actions);
            }
            return;
        }
        if let Some(waiting) = self.waiting_actions.take() {
            actions.extend(waiting.actions);
        }
        if !actions.is_empty() {
            for slot in self.slots.values_mut() {
                slot.current = false;
            }
        }
        for action in actions {
            if let Err(error) = self.studio_action(session, action) {
                self.error = Some(error);
            }
        }
    }

    fn input_snapshot(&mut self) -> Option<(u32, Snapshot)> {
        let output = self.output.as_mut()?;
        let snapshot = output.control().snapshot();
        (!snapshot.closed
            && !snapshot.faulted
            && !snapshot.render_faulted
            && self.graph_target == Some(snapshot.stamp)
            && !output.status().needs_reconnect)
            .then_some((output.sample_rate(), snapshot))
    }

    pub fn input_clock(&mut self) -> Option<(u32, u64)> {
        self.input_snapshot()
            .map(|(rate, snapshot)| (rate, snapshot.position))
    }

    pub(crate) fn recording_session_clock(
        &mut self,
        request: SessionRequestId,
        edited: Option<(u64, GraphStamp)>,
    ) -> Option<(u32, Option<u64>)> {
        let clock = match edited {
            Some((first, expected)) => {
                let rate = self.output.as_ref()?.sample_rate();
                self.take_clock(first, expected).map(|clock| (rate, clock))
            }
            None => self.input_snapshot(),
        };
        clock.map(|(rate, snapshot)| {
            (
                rate,
                snapshot
                    .session_recording_position
                    .filter(|(id, _)| *id == request)
                    .map(|(_, frame)| frame),
            )
        })
    }

    pub fn recording_session_event(&mut self) -> Option<SessionEvent> {
        let event = self.output.as_mut()?.control().poll_session_event()?;
        self.observe_session_event(event);
        Some(event)
    }

    fn observe_session_event(&mut self, event: SessionEvent) {
        if matches!(event.kind, SessionEventKind::Transition(_)) {
            self.transport_changed();
        }
    }

    pub fn recording_session_loss(&mut self) -> Option<u64> {
        Some(self.output.as_mut()?.control().session_event_loss())
    }

    pub(crate) fn asio_input(&self) -> Option<AsioInput<'_>> {
        #[cfg(all(windows, target_pointer_width = "64"))]
        {
            let active = self.active_asio()?;
            Some(AsioInput {
                config: active.input()?,
                active_channels: &active.config().active_inputs,
                names: &active.config().input_channels,
            })
        }
        #[cfg(not(all(windows, target_pointer_width = "64")))]
        None
    }

    pub fn record_monitor_rate(&self) -> Option<u32> {
        self.output
            .as_ref()
            .filter(|output| !output.status().needs_reconnect && !output.config().is_silent())
            .map(Output::sample_rate)
    }

    pub fn set_record_monitor(
        &mut self,
        monitor: Option<Vec<ndms_io::OutputMonitor>>,
    ) -> Result<(), String> {
        self.output
            .as_mut()
            .ok_or("Connect an audio output before enabling monitoring.")?
            .set_monitors(monitor.unwrap_or_default())
            .map_err(|error| error.to_string())
    }

    pub(crate) fn silent_output_message(&self) -> Option<&'static str> {
        if let Some(output) = &self.output {
            return (output.config().is_silent() && !output.status().needs_reconnect)
                .then_some("Playback is silent. Connect an audio output to hear it.");
        }
        None
    }

    pub fn summary(&self) -> String {
        if self.silent_output_message().is_some() {
            return "Silent output · Select an audio device".into();
        }
        self.output.as_ref().map_or_else(
            || "Audio disconnected".to_owned(),
            |output| {
                let cfg = output.config();
                if output.status().needs_reconnect {
                    return "Audio needs reconnect".to_owned();
                }
                let summary = format!(
                    "{}  ·  {}  ·  {}",
                    cfg.device_name,
                    sample_rate(cfg.sample_rate),
                    channel_label(cfg.pair)
                );
                #[cfg(all(windows, target_pointer_width = "64"))]
                if output.asio().is_none() {
                    return format!("{summary}  ·  {}", self.route.mode.wasapi_label());
                }
                summary
            },
        )
    }

    fn output_device_id(&self) -> Option<&str> {
        self.output
            .as_ref()
            .map(|output| output.config().device_id.as_str())
            .or(self.route.settings.device_id.as_deref())
    }

    pub(crate) fn configured_cue_pair(&self) -> Option<ChannelPair> {
        self.output_device_id()
            .and_then(|id| self.output_pairs.get(id))
            .map_or(self.route.in_use().cue_pair, |pairs| pairs.cue)
    }

    pub fn cue_output(&self) -> Option<String> {
        let output = self.output.as_ref()?;
        let config = output.config();
        let pair = config.cue_pair?;
        (!output.status().needs_reconnect)
            .then(|| format!("{} · {}", channel_label(pair), config.device_name))
    }

    pub fn device_details(&self, ui: &mut Ui) {
        if let Some(message) = self.silent_output_message() {
            let message = self
                .route
                .fallback_notice()
                .unwrap_or_else(|| message.into());
            ui.label(RichText::new(message).color(crate::theme::role("Warning")));
            return;
        }
        let Some(output) = &self.output else {
            ui.label(secondary(loc(
                "Connect an output to see the negotiated stream settings.",
            )));
            return;
        };
        let cfg = output.config();
        let status = output.status();
        if status.needs_reconnect {
            ui.label(secondary(loc("Audio output needs reconnect.")));
            return;
        }
        #[cfg(all(windows, target_pointer_width = "64"))]
        if output.asio().is_none() {
            ui.label(secondary(self.route.mode.wasapi_label()));
        }
        if let Some(reason) = self.route.fallback_notice() {
            ui.label(RichText::new(reason).color(crate::theme::role("Warning")));
        }
        let buffer = status.callback_frames.or(cfg.buffer_frames);
        let latency = status.latency_frames.or(cfg.latency_frames);
        if let Some(observer) = &self.disk_observer {
            let stats = observer.stats();
            ui.label(format!(
                "Disk WAV · {} clips · {} KiB cache · {} underruns · {} read errors",
                stats.active_streams,
                stats.stream_cache_bytes / 1024,
                stats.rt_underruns,
                stats.read_errors
            ));
        }
        if let Some((stamp, observer)) = &self.hybrid_observer
            && let Some(snapshot) = self.snapshot.filter(|snapshot| snapshot.stamp == *stamp)
            && observer.track_capacity() > 0
        {
            ui.label(format!(
                "Render workers · {} / {} selected · {} tracks · {} failures",
                if snapshot.playing {
                    observer.track_helpers()
                } else {
                    0
                },
                observer.track_capacity(),
                observer.callback_worker_tracks(),
                observer.failed_workers()
            ));
        }
        if self.lookahead.is_some() {
            if let Some((stamp, observer)) = &self.hybrid_observer
                && let Some(snapshot) = self.snapshot.filter(|snapshot| snapshot.stamp == *stamp)
            {
                let stats = observer.stats(snapshot.playing);
                ui.label(format!(
                    "Lookahead · {} buffered / {} live tracks · {} hits / {} misses · {} invalidations · {} drops",
                    stats.anticipative_tracks, stats.live_tracks, stats.cache_hits, stats.cache_misses,
                    stats.invalidations, stats.drop_ticks
                ));
            } else {
                ui.label(secondary(loc(
                    "Lookahead set to Auto · no buffered tracks in the current mix.",
                )));
            }
        }
        egui::Grid::new("output-settings-live")
            .num_columns(2)
            .spacing([18.0, 7.0])
            .show(ui, |ui| {
                for (label, value) in [
                    ("Device", cfg.device_name.clone()),
                    ("Sample rate", sample_rate(cfg.sample_rate)),
                    ("Cue", self.cue_output().unwrap_or_else(|| "Off".to_owned())),
                    (
                        "Output layout",
                        format!("{} channels  ·  {}", cfg.channels, channel_label(cfg.pair)),
                    ),
                    ("Buffer", frame_duration(buffer, cfg.sample_rate)),
                    ("Reported latency", frame_duration(latency, cfg.sample_rate)),
                    ("Format", cfg.sample_format.clone()),
                    (
                        "Callbacks / errors",
                        format!("{} / {}", status.callback_count, status.error_count),
                    ),
                ] {
                    ui.label(secondary(label));
                    ui.label(digits(value, 11.0));
                    ui.end_row();
                }
                if let Some(input) = self.asio_input()
                    && let Some(total) =
                        round_trip_frames(input.config.latency_frames, latency, buffer)
                {
                    ui.label(secondary(loc("ASIO round trip")));
                    ui.label(digits(frame_duration(Some(total), cfg.sample_rate), 11.0));
                    ui.end_row();
                }
            });
        if let Some(snapshot) = self
            .snapshot
            .filter(|snapshot| snapshot.hosted_insert_count > 0)
        {
            egui::Grid::new("hosted-output-diagnostics")
                .num_columns(2)
                .spacing([18.0, 7.0])
                .show(ui, |ui| {
                    for (label, value) in [
                        ("Hosted inserts", snapshot.hosted_insert_count.to_string()),
                        (
                            "Plug-in pipeline",
                            format!("{} frames", snapshot.hosted_pipeline_frames),
                        ),
                        (
                            "Underruns / late blocks",
                            format!(
                                "{} / {}",
                                snapshot.hosted_underruns, snapshot.hosted_late_blocks
                            ),
                        ),
                    ] {
                        ui.label(secondary(label));
                        ui.label(digits(value, 11.0));
                        ui.end_row();
                    }
                });
        }
    }
}

fn prepare_graph(
    ctx: &Context,
    session: &ProjectSession,
    plan: impl Into<LiveHostedPlan>,
    rate: u32,
    callback_frames: Option<u32>,
    previous: Vec<HostedWorker>,
    destination: GraphDestination,
) -> Result<GraphRequest, String> {
    let mut document = Playback::live_recording_document(session)?.into_owned();
    if let GraphDestination::Listener { preview, .. } = &destination {
        document = preview.apply(session, document)?;
    }
    prepare_graph_document(
        ctx,
        (session, document),
        plan,
        rate,
        callback_frames,
        previous,
        destination,
    )
}

fn prepare_graph_document(
    ctx: &Context,
    (session, document): (&ProjectSession, ProjectDocument),
    plan: impl Into<LiveHostedPlan>,
    rate: u32,
    callback_frames: Option<u32>,
    previous: Vec<HostedWorker>,
    destination: GraphDestination,
) -> Result<GraphRequest, String> {
    let plan = plan.into();
    let tempo_held = session.tempo_overridden()
        || matches!(&destination, GraphDestination::Listener { preview, .. }
            if preview.tempo(session).is_some_and(|(_, held)| held));
    let silent_inputs = Playback::master_monitor_inputs(session);
    let hardware_routes = Playback::hardware_monitor_routes(session);
    let target = stamp(session);
    let source = Arc::new(GraphSource::new(session, document));
    let prepared_source = Arc::clone(&source);
    let warm_beat = match &destination {
        GraphDestination::Open { start_at, .. } => start_at.unwrap_or(0.0),
        GraphDestination::Listener { beat, .. } | GraphDestination::Publish { beat, .. } => *beat,
    };
    let ctx = ctx.clone();
    let (sender, incoming) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let mosaic = crate::song::MosaicPreparation::default();
    let loader = mosaic.loader(&ctx, &cancel);
    std::thread::Builder::new()
        .name("ndms-prepare-graph".into())
        .spawn(move || {
            let document = prepared_source.document();
            let stream = plan.plan.streams_wav();
            let lookahead = (!stream).then(|| plan.plan.lookahead.clone()).flatten();
            let threads = plan.plan.render_threads.clone();
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            let prepared = plan.plan.prepare_live_with_ready(
                document,
                rate,
                callback_frames,
                previous,
                (&worker_cancel, Some(&loader)),
                (plan.ready, plan.attach),
            );
            #[cfg(not(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            )))]
            let prepared =
                plan.plan
                    .prepare_live(document, rate, callback_frames, previous, &loader);
            let result = prepared.and_then(|mut graph| {
                graph.renderer.hold_tempo(tempo_held);
                graph.renderer.silence_master_monitor_inputs(silent_inputs);
                graph.renderer.set_hardware_monitor_routes(hardware_routes);
                if worker_cancel.load(Ordering::Acquire) {
                    return Err("Playback preparation cancelled.".into());
                }
                let frame = TempoMap::from_manifest(document.manifest())
                    .map_err(|e| e.to_string())?
                    .beat_to_frame(warm_beat, rate);
                if stream {
                    graph
                        .renderer
                        .preload_streaming_at(frame)
                        .map_err(|e| e.to_string())?;
                }
                graph.renderer.use_render_threads(&threads);
                let observer = graph
                    .renderer
                    .enable_device_workers(document, frame, lookahead, threads.count())
                    .map_err(|e| e.to_string())?;
                Ok((graph, observer))
            });
            if sender.send((target, result)).is_ok() {
                ctx.request_repaint();
            }
        })
        .map_err(|error| error.to_string())?;
    Ok(GraphRequest {
        result: incoming,
        mosaic,
        target,
        destination,
        source,
        hosted_attach: None,
        _cancel: CancelPreparation(cancel),
    })
}

// An invalidated stream can stop invoking its callback without closing the endpoint.
fn disconnect_script_requests(
    control: &mut ndms_realtime::Control,
    requests: &mut HashMap<SessionRequestId, Option<StudioRequest>>,
) {
    let count = requests.len();
    requests.retain(|_, request| !matches!(request, Some(StudioRequest::Script(_))));
    if requests.len() != count {
        control.stop();
    }
}

struct PolledStudio {
    launches: Vec<StudioPlayback>,
    stale: Vec<StudioPlayback>,
    superseded_strata: Option<SessionRequestId>,
}
fn poll_studio(
    control: &mut ndms_realtime::Control,
    session: &mut ProjectSession,
    requests: &mut HashMap<SessionRequestId, Option<StudioRequest>>,
    device_action: &mut Option<device_actions::Pending>,
    scene_snapshot: &mut Option<scene_capture::Pending>,
    slots: &mut BTreeMap<usize, SlotState>,
    error: &mut Option<String>,
) -> PolledStudio {
    let mut superseded_strata = None;
    let mut launches = Vec::new();
    let mut stale = Vec::new();
    while let Some(receipt) = control.poll_session_receipt() {
        if device_actions::Pending::finish_if_matched(device_action, session, receipt) {
            continue;
        }
        if let Some(snapshot) = scene_snapshot
            && snapshot.accept_receipt(receipt)
        {
            continue;
        }
        let origin = requests.remove(&receipt.id);
        let requested = origin.is_some();
        match origin.flatten() {
            Some(StudioRequest::Strata)
                if matches!(receipt.outcome, SessionOutcome::Superseded) =>
            {
                superseded_strata = Some(receipt.id);
                continue;
            }
            Some(StudioRequest::Mcp(request)) => {
                mcp::acknowledge(*request, session, receipt.outcome)
            }
            Some(StudioRequest::Script(reply)) => {
                let result = match receipt.outcome {
                    SessionOutcome::Canceled { was_pending: false }
                    | SessionOutcome::SlotCanceled {
                        was_pending: false, ..
                    } => Err("The requested Session launch is no longer queued.".into()),
                    SessionOutcome::Rejected(reason) => Err(reason.to_string()),
                    SessionOutcome::Superseded | SessionOutcome::Stale | SessionOutcome::Closed => {
                        Err("Session playback changed before the request could be applied.".into())
                    }
                    SessionOutcome::RendererFaulted => {
                        Err("Session playback is unavailable.".into())
                    }
                    _ => Ok(()),
                };
                let _ = reply.try_send(result);
            }
            // An edit went live first.
            Some(StudioRequest::Local(action))
                if receipt.outcome == SessionOutcome::Stale
                    && receipt.stamp.generation == stamp(session).generation =>
            {
                stale.push(action);
                continue;
            }
            Some(StudioRequest::Local(action))
                if receipt.stamp == stamp(session)
                    && matches!(
                        (action, receipt.outcome),
                        (
                            StudioPlayback::LaunchScene(_),
                            SessionOutcome::Queued { .. }
                        ) | (
                            StudioPlayback::LaunchSlot { .. }
                                | StudioPlayback::LaunchSlotWithVelocity { .. }
                                | StudioPlayback::ToggleSlot { .. },
                            SessionOutcome::SlotQueued { .. }
                                | SessionOutcome::SlotGroupQueued { .. }
                        )
                    ) =>
            {
                launches.push(action)
            }
            _ => (),
        }
        if receipt.stamp != stamp(session) {
            continue;
        }
        match receipt.outcome {
            SessionOutcome::SlotState {
                track,
                active,
                pending,
                position_millibeats,
                frame,
            } => {
                slots.insert(
                    track,
                    SlotState {
                        active,
                        pending,
                        position_millibeats,
                        frame,
                        current: true,
                    },
                );
            }
            SessionOutcome::SlotQueued { track, scene, .. } => {
                let slot = slots.entry(track).or_insert(SlotState {
                    active: None,
                    pending: None,
                    position_millibeats: None,
                    frame: 0,
                    current: true,
                });
                slot.pending = Some(scene);
            }
            SessionOutcome::SlotCanceled {
                track,
                was_pending: true,
            } => {
                if let Some(slot) = slots.get_mut(&track) {
                    slot.pending = None;
                }
            }
            SessionOutcome::TrackReturned { track } => {
                slots.remove(&track);
            }
            SessionOutcome::ReturnedToArrangement => slots.clear(),
            SessionOutcome::DeviceAction {
                result: ndms_engine::BuiltinDeviceOutcome::Unsupported,
                ..
            } if requested => {
                *error = Some("The prepared device could not perform this action.".into());
            }
            SessionOutcome::Rejected(reason) if requested => *error = Some(reason.to_string()),
            SessionOutcome::Stale | SessionOutcome::Superseded | SessionOutcome::Closed
                if requested =>
            {
                *error =
                    Some("The audio graph changed before processing the Session request.".into());
            }
            _ => {}
        }
    }
    PolledStudio {
        launches,
        stale,
        superseded_strata,
    }
}

fn update_transport_snapshot(previous: &mut Option<Snapshot>, snapshot: Snapshot) -> bool {
    let active_scene = previous.and_then(|snapshot| snapshot.active_scene);
    let lost_events =
        previous.is_some_and(|old| snapshot.session_event_loss > old.session_event_loss);
    *previous = Some(snapshot);
    active_scene != snapshot.active_scene || lost_events
}

#[test]
fn script_transport_epoch_observes_quantized_session_changes_and_ignores_rolling_beats() {
    let document = ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "session": {"launchQuant": 0.01},
            "sceneCount": 1,
            "tracks": [{"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                {"scene": 0, "lengthBeats": 1, "notes": []}
            ]}]
        }))
        .unwrap();
    let session = ProjectSession::new(document);
    let target = stamp(&session);
    let (mut control, mut audio) = ndms_realtime::connect(
        Renderer::prepare(session.document(), 48_000).unwrap(),
        target,
    );
    let mut playback = Playback::default();
    let mut poll = |control: &mut ndms_realtime::Control| {
        if update_transport_snapshot(&mut playback.snapshot, control.snapshot()) {
            playback.transport_changed();
        }
        while let Some(event) = control.poll_session_event() {
            playback.observe_session_event(event);
        }
        (playback.transport_epoch, playback.snapshot.unwrap())
    };

    control.play();
    audio.process(&mut [[0.0; 2]; 1]);
    let (rolling_epoch, rolling) = poll(&mut control);
    control.queue_scene(target, 0).unwrap();
    audio.process(&mut [[0.0; 2]; 100]);
    let (pending_epoch, pending) = poll(&mut control);
    assert_eq!(pending_epoch, rolling_epoch);
    assert!(pending.position > rolling.position);
    assert_eq!(pending.pending_scene, Some(0));
    assert_eq!(pending.active_scene, None);

    audio.process(&mut [[0.0; 2]; 200]);
    let (active_epoch, active) = poll(&mut control);
    assert_eq!(active.active_scene, Some(0));
    assert_ne!(active_epoch, pending_epoch);
    audio.process(&mut [[0.0; 2]; 100]);
    let (next_epoch, next) = poll(&mut control);
    assert!(next.session_beat > active.session_beat);
    assert_eq!(next_epoch, active_epoch);

    control.stop_slot(target, 0).unwrap();
    audio.process(&mut [[0.0; 2]; 25]);
    let (stop_pending_epoch, stop_pending) = poll(&mut control);
    assert_eq!(stop_pending.active_scene, Some(0));
    assert_eq!(stop_pending_epoch, active_epoch);
    audio.process(&mut [[0.0; 2]; 100]);
    let (stopped_epoch, stopped) = poll(&mut control);
    assert_eq!(stopped.active_scene, Some(0));
    assert_ne!(stopped_epoch, stop_pending_epoch);
}

/// The scene of an existing slot after an edit.
fn slot_after(
    session: &ProjectSession,
    map: &GraphMap,
    track: usize,
    scene: Option<usize>,
) -> Option<usize> {
    let scene = map.scene_after(scene?)?;
    array(&session.document().manifest()["tracks"][track]["sessionSlots"])
        .iter()
        .any(|slot| slot["scene"].as_u64().unwrap_or(0) == scene as u64)
        .then_some(scene)
}

fn request_slot_state(
    control: &mut ndms_realtime::Control,
    session: &ProjectSession,
    snapshot: Snapshot,
    slots: &BTreeMap<usize, SlotState>,
    cursor: &mut usize,
) {
    let expected = stamp(session);
    if snapshot.stamp != expected || !snapshot.playing {
        return;
    }
    let tracks = array(&session.document().manifest()["tracks"]);
    if tracks.is_empty() {
        return;
    }
    for (&track, _) in slots.iter().filter(|(_, slot)| !slot.current) {
        let _ = control.read_slot(expected, track);
    }
    for _ in 0..tracks.len() {
        let track = *cursor % tracks.len();
        let filled = !array(&tracks[track]["sessionSlots"]).is_empty();
        if filled && control.observe_slot(expected, track).is_err() {
            // The same track is next once the callback has caught up.
            break;
        }
        *cursor = (track + 1) % tracks.len();
        if filled {
            break;
        }
    }
}

pub(crate) fn track_order(session: &ProjectSession) -> Vec<TrackId> {
    (0..).map_while(|index| session.track_id(index)).collect()
}

fn stamp(session: &ProjectSession) -> GraphStamp {
    let stamp = session.stamp();
    GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    }
}

fn round_trip_frames(input: Option<u32>, output: Option<u32>, buffer: Option<u32>) -> Option<u32> {
    input
        .filter(|&n| n > 0)?
        .checked_add(output.filter(|&n| n > 0).or(buffer).filter(|&n| n > 0)?)
}

fn frame_duration(frames: Option<u32>, rate: u32) -> String {
    match frames {
        None => "Unknown".into(),
        Some(n) if rate == 0 => format!("{n} frames"),
        Some(n) => format!("{n} frames · {:.1} ms", frame_ms(n, rate)),
    }
}

fn frame_ms(frames: u32, rate: u32) -> f64 {
    f64::from(frames) * 1000.0 / f64::from(rate)
}

#[test]
fn f1984_audio_settings_use_negotiated_rate_and_asio_latencies() {
    assert_eq!(frame_duration(Some(128), 48_000), "128 frames · 2.7 ms");
    assert_eq!(frame_duration(Some(128), 44_100), "128 frames · 2.9 ms");
    assert_eq!(frame_duration(None, 48_000), "Unknown");
    assert_eq!(frame_duration(Some(128), 0), "128 frames");
    assert_eq!(round_trip_frames(Some(32), Some(64), Some(128)), Some(96));
    assert_eq!(round_trip_frames(Some(32), Some(0), Some(128)), Some(160));
    assert_eq!(round_trip_frames(Some(0), Some(64), Some(128)), None);
    assert_eq!(round_trip_frames(Some(32), None, None), None);
}

fn sample_rate(rate: u32) -> String {
    format!("{} kHz", f64::from(rate) / 1000.0)
}

#[derive(Default)]
pub struct Devices {
    pub visible: bool,
    #[cfg(all(windows, target_pointer_width = "64"))]
    asio: asio::Devices,
    drafts: [OutputRoute; 2],
    active_draft: usize,
    editing_device: Option<(usize, String)>,
    output_names: Vec<String>,
    inventory: Option<Result<DeviceInventory, String>>,
    settings_audio: Option<Result<Vec<AudioDeviceInfo>, String>>,
}

impl Devices {
    pub fn open(&mut self) {
        self.visible = true;
        self.refresh();
        #[cfg(all(windows, target_pointer_width = "64"))]
        self.asio.refresh();
    }

    fn refresh(&mut self) {
        self.editing_device = None;
        self.settings_audio = None;
        self.inventory = Some(ndms_io::enumerate().map_err(|error| error.to_string()));
        #[cfg(all(windows, target_pointer_width = "64"))]
        self.asio.refresh();
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        playback: &Playback,
        session: Option<&ProjectSession>,
        _selected_track: Option<ndms_session::TrackId>,
        _midi: &mut crate::midi_monitor::Monitor,
        capture_active: bool,
    ) -> Option<crate::Action> {
        if !self.visible {
            return None;
        }
        let has_project = session.is_some();
        let mut visible = self.visible;
        let mut action = None;
        egui::Window::new(loc("Audio and MIDI devices"))
            .open(&mut visible)
            .default_width(500.0)
            .resizable(true)
            .vscroll(true)
            .show(ctx, |ui| {
                action = self.audio_panel(
                    ui,
                    playback,
                    has_project,
                    capture_active,
                    None,
                    crate::settings::Language::English,
                );
                let inventory = self
                    .inventory
                    .as_ref()
                    .and_then(|value| value.as_ref().ok());
                ui.separator();
                ui.label(strong(loc("MIDI ports"), 16.0));
                if let Some(inventory) = inventory {
                    if inventory.midi.backend.is_none() {
                        ui.label(secondary(loc(
                            "MIDI enumeration is unavailable on this platform.",
                        )));
                    } else {
                        #[cfg(any(
                            target_os = "macos",
                            target_os = "linux",
                            target_os = "windows"
                        ))]
                        _midi.show(
                            ui,
                            &inventory.midi,
                            session,
                            _selected_track,
                            capture_active,
                        );
                    }
                }
            });
        self.visible = visible;
        action
    }
}

fn asio_id(settings: &OutputSettings) -> Option<&str> {
    settings.device_id.as_deref()?.strip_prefix("asio:")
}

fn select_device<'a>(
    devices: &'a [AudioDeviceInfo],
    id: Option<&str>,
) -> Option<&'a AudioDeviceInfo> {
    devices
        .iter()
        .find(|device| id.map_or(device.is_default_output, |id| device.id == id))
}

fn cue_channels(ui: &mut Ui, draft: &mut OutputSettings, channels: u16, names: &[String]) {
    let available = output_routing::choices(channels)
        .find(|pair| !pair.overlaps(draft.pair))
        .or_else(|| {
            let mut free =
                (0..channels).filter(|ch| *ch != draft.pair.left && *ch != draft.pair.right);
            let left = free.next()?;
            Some(ChannelPair {
                left,
                right: free.next().unwrap_or(left),
            })
        });
    let mut enabled = draft.cue_pair.is_some();
    if ui
        .add_enabled(
            (channels > 2 && available.is_some()) || enabled,
            egui::Checkbox::new(&mut enabled, "Separate Cue output"),
        )
        .changed()
    {
        draft.cue_pair = available.filter(|_| enabled);
    }
    if output_routing::too_narrow_for_cue(channels) {
        output_routing::narrow_cue_label(ui, channels);
    } else if let Some(cue) = &mut draft.cue_pair {
        output_routing::pair_picker(ui, "Cue", cue, Some(draft.pair), channels, names);
    }
}

#[test]
fn asio_route_without_a_saved_driver_requires_an_explicit_connection() {
    let session = ProjectSession::new(ProjectDocument::new());
    let tempo = session.playback_tempo().unwrap();
    let mut playback = Playback {
        route: OutputSettings {
            device_id: Some("asio:synthetic-driver".into()),
            ..Default::default()
        }
        .into(),
        ..Default::default()
    };
    let error = playback
        .play(&Context::default(), &session, &tempo, 0.0)
        .unwrap_err();
    assert_eq!(
        error,
        "Connect the ASIO driver again in Audio and MIDI devices."
    );
    assert_eq!(playback.summary(), "Audio disconnected");
    assert!(!playback.preparing);
}

#[test]
fn cue_selection_uses_free_outputs_and_can_be_disabled_after_reconnect() {
    use egui::accesskit::{Action, ActionRequest};
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut draft = OutputSettings {
        pair: ChannelPair { left: 2, right: 0 },
        ..Default::default()
    };
    let frame = |draft: &mut OutputSettings, channels, events| {
        let output = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| cue_channels(ui, draft, channels, &[]));
            },
        );
        output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| node.label() == Some("Separate Cue output"))
            .unwrap()
    };
    let (target, _) = frame(&mut draft, 4, vec![]);
    let click = || {
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target,
            data: None,
        })]
    };
    frame(&mut draft, 4, click());
    assert_eq!(draft.cue_pair, Some(ChannelPair { left: 1, right: 3 }));
    assert!(draft.validate_channels(4).is_ok());
    draft.pair = ChannelPair::default();
    assert!(draft.validate_channels(2).is_err());
    frame(&mut draft, 2, click());
    assert_eq!(draft.cue_pair, None);
    let (_, checkbox) = frame(&mut draft, 2, vec![]);
    assert!(checkbox.is_disabled());
}

fn channel(ui: &mut Ui, label: &str, value: &mut u16, channels: u16) {
    let caption = ui.label(secondary(label));
    let number = u32::from(*value) + 1;
    let selected = if *value >= channels {
        format!("{number} (unavailable)")
    } else {
        number.to_string()
    };
    egui::ComboBox::from_id_salt(("channel", label))
        .width(60.0)
        .selected_text(selected)
        .show_ui(ui, |ui| {
            for channel in 0..channels {
                ui.selectable_value(value, channel, (channel + 1).to_string());
            }
        })
        .response
        .labelled_by(caption.id);
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn lookahead_follows_saved_edits_and_plays_on_past_the_same_tempo_mapped_frame()
-> Result<(), Box<dyn std::error::Error>> {
    use ndms_session::{ClipKind, Command};

    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota");
    let document = ProjectDocument::open(&path)?;
    let mut manifest = document.manifest().clone();
    manifest["master"]["automation"] = serde_json::json!([{"target":6,"points":[
        {"beat":0.0,"value":120.0},{"beat":1.0,"value":99.0}
    ]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest)?);
    let render = |session: &ProjectSession| -> Result<_, Box<dyn std::error::Error>> {
        let doc = session.document();
        let mut graph = Renderer::prepare(doc, 48_000)?;
        let observer = graph
            .enable_device_hybrid(doc, 0, Default::default())?
            .unwrap();
        let mut pcm = [[0.0; 2]; 1024];
        graph.process(&mut pcm);
        assert_eq!(observer.stats(true).cache_misses, 0);
        assert!(observer.stats(true).cache_hits > 0);
        let mut serial = [[0.0; 2]; 1024];
        Renderer::prepare(doc, 48_000)?.process(&mut serial);
        assert_eq!(pcm, serial);
        Ok(pcm)
    };
    let original = render(&session)?;
    let clip = session
        .clip_id(session.track_id(0).unwrap(), ClipKind::Audio, 0)
        .unwrap();
    session.apply(
        session.stamp(),
        &[Command::SetClipGain { clip, gain: 0.25 }],
    )?;
    let edited = render(&session)?;
    assert_ne!(edited, original);
    session.undo(session.stamp())?;
    assert_eq!(render(&session)?, original);
    session.redo(session.stamp())?;
    assert_eq!(render(&session)?, edited);
    let dir = tempfile::tempdir()?;
    let saved = dir.path().join("Edited.nota");
    ndms_storage::save_as(session.document(), &saved)?;
    let mut session = ProjectSession::new(ProjectDocument::open(&saved)?);
    assert_eq!(render(&session)?, edited);

    let ctx = Context::default();
    let tempo = session.playback_tempo()?;
    let end = Renderer::prepare(session.document(), 48_000)?.duration_frames();
    for auto in [false, true] {
        let mut playback = Playback::default();
        playback.set_render_workers(None, auto);
        playback.prepare_test_output(&ctx, &session, Some(0.0))?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            playback.tick(&ctx, &mut session, &tempo, 99.0, Default::default(), |_| {});
            assert_eq!(playback.error, None);
            // Nota's playhead has no end to stop at (Transport.cpp 64-67).
            if let Some(snapshot) = playback.snapshot.filter(|s| s.position > end) {
                assert!(snapshot.playing && playback.playing);
                assert_eq!(
                    playback.beat,
                    tempo.frame_to_beat(snapshot.position, 48_000)
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "silent output failed to pass frame {end}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(playback.render_extent, Some((stamp(&session), end)));
        assert_eq!(playback.hybrid_observer.is_some(), auto);
        if let Some((_, observer)) = playback.hybrid_observer {
            assert!(observer.stats(false).cache_hits > 0);
            assert_eq!(observer.failed_workers(), 0);
        }
    }
    Ok(())
}

/// Windows refuses to rename a project folder while a file in it is open.
#[cfg(target_os = "linux")]
#[test]
fn streamed_project_files_close_before_a_save_moves_the_folder()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let bundle = dir.path().canonicalize()?.join("Streamed.nota");
    std::fs::create_dir(&bundle)?;
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2]; 480_000],
    }
    .write_wav(&bundle.join("long.wav"))?;
    std::fs::write(
        bundle.join("project.json"),
        serde_json::json!({
            "formatVersion":39,"transport":{"bpm":120},
            "tracks":[{"type":0,"audioClips":[{"sample":"long.wav"}]}]
        })
        .to_string(),
    )?;
    let open = || {
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
            .filter(|path| path.starts_with(&bundle))
            .count()
    };
    let ctx = Context::default();
    let mut session = ProjectSession::new(ProjectDocument::open(&bundle)?);
    let tempo = session.playback_tempo()?;
    for (streaming, held) in [(false, false), (true, true)] {
        let mut playback = Playback::default();
        playback.set_streaming(streaming);
        playback.prepare_test_output(&ctx, &session, Some(0.0))?;
        let deadline = Instant::now() + Duration::from_secs(20);
        while playback.output.is_none() {
            assert!(Instant::now() < deadline, "the silent output did not open");
            playback.tick(&ctx, &mut session, &tempo, 99.0, Default::default(), |_| {});
            assert_eq!(playback.error, None);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(open() > 0, held);
        playback.close_streamed_files();
        assert_eq!(playback.output.is_some(), !held);
        while open() > 0 {
            assert!(Instant::now() < deadline, "a project file stayed open");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    Ok(())
}

#[test]
fn lookahead_buffers_only_eligible_clips_and_keeps_the_serial_mix()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let bundle = dir.path().join("Lookahead.nota");
    std::fs::create_dir(&bundle)?;
    let mut source = ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.0; 2]; 48_000],
    };
    source.frames[24_017] = [0.25, -0.125];
    source.write_wav(&bundle.join("pulse.wav"))?;
    std::fs::write(
        bundle.join("project.json"),
        serde_json::json!({
            "formatVersion":39,"transport":{"bpm":120},
            "tracks":[
                {"type":0,"audioClips":[{"sample":"pulse.wav"}]},
                {"type":0,"armed":true,"audioClips":[{"sample":"pulse.wav"}]}
            ]
        })
        .to_string(),
    )?;
    let session = ProjectSession::new(ProjectDocument::open(&bundle)?);
    let context = Context::default();
    let mut playback = Playback::default();
    let prepare = |p: &Playback| -> Result<_, Box<dyn std::error::Error>> {
        let job = prepare_graph(
            &context,
            &session,
            p.hosted_plan(&session)?,
            48_000,
            Some(128),
            Vec::new(),
            GraphDestination::Publish {
                beat: 1.0,
                change: GraphChange::Edit,
            },
        )?;
        let (target, graph) = job.result.recv_timeout(Duration::from_secs(10))?;
        assert_eq!(target, stamp(&session));
        Ok(graph?)
    };
    let render = |mut graph: PreparedGraph| {
        graph.renderer.seek(24_000);
        let mut frames = [[0.0; 2]; 128];
        graph.renderer.process(&mut frames);
        frames
    };
    // RenderGraphWaves.cpp:74-83 and 212-240. Two independent tracks share the render
    // threads in every mode. Without the look-ahead none of them is cached.
    let all_live = |observer: Option<HybridObserver>| {
        observer.is_none_or(|observer| {
            let stats = observer.stats(true);
            (
                stats.anticipative_tracks,
                stats.live_tracks,
                stats.cache_hits,
            ) == (0, 2, 0)
        })
    };
    let (serial, off) = prepare(&playback)?;
    assert!(all_live(off));
    let expected = render(serial);
    assert!(expected[17][0] > 0.0);
    playback.set_render_workers(None, true);
    let (mut graph, active) = prepare(&playback)?;
    let observer = active.unwrap();
    let start = observer.stats(true);
    assert!(start.active);
    assert_eq!((start.anticipative_tracks, start.live_tracks), (1, 1));
    assert!(!observer.stats(false).active);
    graph.renderer.seek(24_000);
    let mut output = [[0.0; 2]; 128];
    graph.renderer.process(&mut output);
    assert_eq!(output, expected);
    let stats = observer.stats(true);
    assert!(stats.cache_hits > 0);
    assert_eq!((stats.cache_misses, stats.drop_ticks), (0, 0));
    drop(graph);
    assert!(!observer.stats(true).active);
    playback.set_streaming(true);
    let (_, disk) = prepare(&playback)?;
    assert!(all_live(disk));
    playback.set_streaming(false);
    playback.set_render_workers(None, false);
    assert!(all_live(prepare(&playback)?.1));
    Ok(())
}

#[test]
fn render_workers_follow_graph_edits_with_lookahead_disabled()
-> Result<(), Box<dyn std::error::Error>> {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota");
    let document = ProjectDocument::open(&path)?;
    let mut manifest = document.manifest().clone();
    let mut tracks = vec![manifest["tracks"][0].clone(); 3];
    for (index, row) in tracks[1..].iter_mut().enumerate() {
        row["armed"] = serde_json::json!(true);
        row["devices"] = serde_json::json!([{
            "builtinKind":1, "params":[-35,8,0.1,20,0,0,100,1],
            "sidechainSource":0, "sidechainTapPre":index == 0
        }]);
    }
    tracks[0]["mainOutput"] = serde_json::json!(-1);
    manifest["tracks"] = serde_json::json!(tracks);
    let mut session = ProjectSession::new(document.with_manifest(manifest)?);
    let context = Context::default();
    let render = |session: &ProjectSession| -> Result<_, Box<dyn std::error::Error>> {
        let mut playback = Playback::default();
        let mut expected = [[0.0; 2]; 1024];
        Renderer::prepare(session.document(), 48_000)?.process(&mut expected);
        for limit in [0, 1, 32] {
            playback.set_render_workers(Some(limit), false);
            let job = prepare_graph(
                &context,
                session,
                playback.hosted_plan(session)?,
                48_000,
                Some(128),
                Vec::new(),
                GraphDestination::Publish {
                    beat: 0.0,
                    change: GraphChange::Edit,
                },
            )?;
            let (target, result) = job.result.recv_timeout(Duration::from_secs(10))?;
            assert_eq!(target, stamp(session));
            let (mut graph, observer) = result?;
            let mut pcm = [[0.0; 2]; 1024];
            graph.renderer.process(&mut pcm);
            assert_eq!(pcm, expected);
            assert_eq!(observer.is_some(), limit > 0, "limit {limit}");
            if let Some(observer) = observer {
                assert_eq!(observer.track_capacity(), 1);
                assert_eq!(observer.stats(true).anticipative_tracks, 0);
                assert_eq!(observer.stats(true).cache_hits, 0);
            }
        }
        Ok(expected)
    };
    let original = render(&session)?;
    let track = session.track_id(1).unwrap();
    session.apply(
        session.stamp(),
        &[ndms_session::Command::SetVolume { track, value: 0.1 }],
    )?;
    let edited = render(&session)?;
    assert_ne!(edited, original);
    session.undo(session.stamp())?;
    assert_eq!(render(&session)?, original);
    session.redo(session.stamp())?;
    assert_eq!(render(&session)?, edited);
    let dir = tempfile::tempdir()?;
    let saved = dir.path().join("Keyed.nota");
    ndms_storage::save_as(session.document(), &saved)?;
    assert_eq!(
        render(&ProjectSession::new(ProjectDocument::open(&saved)?))?,
        edited
    );
    Ok(())
}

#[cfg(test)]
mod hosted_tests {
    use super::*;
    use ndms_session::{Command, DeviceKind};

    #[test]
    fn f2422_workers_are_found_only_beside_the_program_and_development_builds_name_the_command() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("release");
        std::fs::create_dir(&folder).unwrap();
        let find = |name: &str| worker_beside(&folder, name);
        let packaged = find("ndms-plugin-host").unwrap_err();
        assert!(packaged.starts_with("Missing installed worker ndms-plugin-host"));
        std::fs::write(folder.join(".cargo-lock"), b"").unwrap();
        for name in ["ndms-plugin-host", "ndms-plugin-scan", "ndms-script-host"] {
            let path = folder.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            let missing = find(name).unwrap_err();
            assert!(missing.contains(
                "`cargo build --locked --release -p ndms-plugin-host -p ndms-script-host`"
            ));
            std::fs::create_dir(&path).unwrap();
            assert!(find(name).unwrap_err().contains("not a regular file"));
            std::fs::remove_dir(&path).unwrap();
            std::fs::write(&path, b"worker").unwrap();
            assert_eq!(find(name).unwrap(), path);
            assert!(worker_beside(root.path(), name).is_err());
        }
    }

    #[cfg(target_os = "macos")]
    mod stock_au;
    #[cfg(target_os = "linux")]
    mod workgroup;

    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        all(windows, target_pointer_width = "64")
    ))]
    #[test]
    fn f2356_explicit_audio_approval_joins_the_running_silent_clock() {
        let ctx = Context::default();
        let doc = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [{"type": 1, "instrument":{"kind":0},
                    "devices":[{"builtinKind":4}],
                    "midiClips":[{"startBeat":0.0,"lengthBeats":128.0,
                        "notes":[{"pitch":60,"start":0.0,"length":128.0}]}]}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let source = |multiplier| {
            format!(
                "export default device({{ process(l, r) {{ return [l * {multiplier}, r]; }} }});"
            )
        };
        session
            .apply(
                session.stamp(),
                &[Command::InsertCustomDevice {
                    track: Some(track),
                    kind: DeviceKind::Audio,
                    index: 0,
                    source: source(2),
                    samples: Vec::new(),
                }],
            )
            .unwrap();
        let device = custom_devices::Device {
            track,
            stage: DeviceKind::Audio,
            id: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
        };

        let mut playback = Playback::default();
        let tempo = session.playback_tempo().unwrap();
        playback
            .prepare_test_output(&ctx, &session, Some(0.0))
            .unwrap();
        let tick = |playback: &mut Playback, session: &mut ProjectSession| {
            playback.tick(
                &ctx,
                session,
                &tempo,
                128.0,
                RecordingActivity::default(),
                |_| {},
            );
            assert!(playback.error.is_none(), "{:?}", playback.error);
        };
        let deadline = Instant::now() + Duration::from_secs(4);
        while !playback
            .snapshot
            .is_some_and(|snapshot| snapshot.playing && snapshot.position > 0)
        {
            assert!(Instant::now() < deadline, "silent output did not start");
            tick(&mut playback, &mut session);
            std::thread::sleep(Duration::from_millis(1));
        }
        let initial_position = playback.snapshot.unwrap().position;
        let approve = |playback: &mut Playback, session: &ProjectSession| {
            let stamp = session.stamp();
            let Some(custom_devices::Notice::Inspected { review, .. }) = playback
                .apply_custom_action(
                    session,
                    custom_devices::Action::Inspect {
                        stamp,
                        device: device.into(),
                    },
                )
                .unwrap()
            else {
                panic!("expected custom audio review");
            };
            let Some(custom_devices::Notice::Approved { telemetry, .. }) = playback
                .apply_custom_action(session, custom_devices::Action::Approve { stamp, review })
                .unwrap()
            else {
                panic!("expected exact audio approval");
            };
            telemetry
        };
        let wait_for_grant = |playback: &mut Playback,
                              session: &mut ProjectSession,
                              telemetry: &ndms_engine::custom::CustomTelemetry,
                              after: u64| {
            let deadline = Instant::now() + Duration::from_secs(4);
            while telemetry.fault().0 != 0
                || playback.hosted_install.is_some()
                || !playback.snapshot.is_some_and(|snapshot| {
                    snapshot.stamp == stamp(session)
                        && snapshot.playing
                        && snapshot.position > after
                })
            {
                assert!(
                    Instant::now() < deadline,
                    "approved DSP did not join the callback"
                );
                tick(playback, session);
                assert!(playback.output.is_some());
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let first = approve(&mut playback, &session);
        playback.poll_custom_audio_approval(&ctx, &session, false);
        assert!(playback.pending.as_ref().unwrap().hosted_attach.is_some());
        let stock = session.device_id(track, DeviceKind::Audio, 1).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device: stock,
                    index: 0,
                    value: -18.0,
                }],
            )
            .unwrap();
        playback.update_graph_for_change(&ctx, &session, GraphChange::Edit);
        let edited = stamp(&session);
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            playback.tick(
                &ctx,
                &mut session,
                &tempo,
                128.0,
                RecordingActivity {
                    transport: true,
                    ..RecordingActivity::default()
                },
                |_| {},
            );
            assert_eq!(first.fault().0, 4, "ordinary edit enabled a deferred grant");
            assert!(playback.error.is_none(), "{:?}", playback.error);
            if playback
                .snapshot
                .is_some_and(|snapshot| snapshot.stamp == edited)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "routing edit did not reach the callback"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        wait_for_grant(&mut playback, &mut session, &first, initial_position);
        let position_before_edit = playback.snapshot.unwrap().position;

        session
            .apply(
                session.stamp(),
                &[Command::SetCustomDeviceSource {
                    device: device.id,
                    source: source(3),
                }],
            )
            .unwrap();
        playback.update_graph(&ctx, &session);
        assert!(
            playback
                .custom_permissions
                .plan(&session)
                .unwrap()
                .has_unapproved_track_device(0, &session.document().manifest()["tracks"][0])
        );
        let replacement = approve(&mut playback, &session);
        wait_for_grant(
            &mut playback,
            &mut session,
            &replacement,
            position_before_edit,
        );
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        all(windows, target_pointer_width = "64")
    ))]
    #[test]
    fn f2356_stalled_callback_withdraws_custom_attach_before_master_edit() {
        let ctx = Context::default();
        let doc = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [{"type": 1, "instrument":{"kind":0},
                    "devices":[{"builtinKind":4}],
                    "midiClips":[{"startBeat":0.0,"lengthBeats":128.0,
                        "notes":[{"pitch":60,"start":0.0,"length":128.0}]}]}]
            }))
            .unwrap();
        let mut authored = ProjectSession::new(doc);
        authored
            .apply(
                authored.stamp(),
                &[Command::InsertCustomDevice {
                    track: authored.track_id(0),
                    kind: DeviceKind::Audio,
                    index: 1,
                    source: "export default device({process(l,r) { return [l * 2, r]; }});".into(),
                    samples: Vec::new(),
                }],
            )
            .unwrap();
        let mut manifest = authored.document().manifest().clone();
        let row = manifest["tracks"][0]["devices"]
            .as_array_mut()
            .unwrap()
            .pop()
            .unwrap();
        manifest["master"]["devices"] = serde_json::json!([row]);
        let doc = authored.document().with_manifest(manifest).unwrap();

        for edit in ["bypass", "remove", "routing"] {
            let mut session = ProjectSession::new(doc.clone());
            let tempo = session.playback_tempo().unwrap();
            let mut playback = Playback::default();
            playback
                .prepare_test_output(&ctx, &session, Some(0.0))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(4);
            while !playback
                .output
                .as_ref()
                .is_some_and(|output| output.snapshot().playing)
            {
                playback.poll_graph(&ctx, &session, &tempo, false);
                assert!(Instant::now() < deadline, "silent clock did not begin");
                std::thread::sleep(Duration::from_millis(1));
            }
            let old_stamp = stamp(&session);
            let (entered, running) = mpsc::channel();
            let (resume, wait) = mpsc::channel();
            playback
                .output
                .as_mut()
                .unwrap()
                .control()
                .arm_rolling_capture(
                    old_stamp,
                    None,
                    None,
                    Box::new(move |frame| {
                        let _ = entered.send(frame);
                        let _ = wait.recv_timeout(Duration::from_secs(4));
                        false
                    }),
                )
                .unwrap();
            assert!(
                running
                    .recv_timeout(Duration::from_secs(4))
                    .unwrap()
                    .is_some()
            );

            let device = custom_devices::Target::Master(0);
            let Some(custom_devices::Notice::Inspected { review, .. }) = playback
                .apply_custom_action(
                    &session,
                    custom_devices::Action::Inspect {
                        stamp: session.stamp(),
                        device,
                    },
                )
                .unwrap()
            else {
                panic!("expected master review")
            };
            let Some(custom_devices::Notice::Approved { telemetry, .. }) = playback
                .apply_custom_action(
                    &session,
                    custom_devices::Action::Approve {
                        stamp: session.stamp(),
                        review,
                    },
                )
                .unwrap()
            else {
                panic!("expected master approval")
            };
            playback.poll_custom_audio_approval(&ctx, &session, false);
            let deadline = Instant::now() + Duration::from_secs(2);
            while playback.hosted_install.is_none() {
                playback.poll_graph(&ctx, &session, &tempo, false);
                assert!(Instant::now() < deadline, "custom graph did not submit");
                std::thread::sleep(Duration::from_millis(1));
            }
            let receipt = playback.hosted_install.as_ref().unwrap().0.clone();
            assert_eq!(receipt.outcome(), None);
            let stalled_position = playback.output.as_ref().unwrap().snapshot().position;

            for name in ["First rename", "Second rename"] {
                let track = session.track_id(0).unwrap();
                session
                    .apply(
                        session.stamp(),
                        &[Command::RenameTrack {
                            track,
                            name: name.into(),
                        }],
                    )
                    .unwrap();
                assert!(playback.update_graph_for_change(
                    &ctx,
                    &session,
                    GraphChange::Presentation
                ));
                let control = playback.output.as_mut().unwrap().control();
                assert_eq!(control.requested_stamp(), stamp(&session));
                assert_eq!(control.snapshot().position, stalled_position);
            }

            if edit == "routing" {
                let track = session.track_id(0).unwrap();
                let stock = session.device_id(track, DeviceKind::Audio, 0).unwrap();
                session
                    .apply(
                        session.stamp(),
                        &[Command::SetDeviceParameter {
                            device: stock,
                            index: 0,
                            value: -18.0,
                        }],
                    )
                    .unwrap();
            } else {
                let mut manifest = session.document().manifest().clone();
                if edit == "remove" {
                    manifest["master"]["devices"] = serde_json::json!([]);
                } else {
                    manifest["master"]["devices"][0]["bypassed"] = serde_json::json!(true);
                }
                let edited = session.document().with_manifest(manifest).unwrap();
                session.replace(edited);
            }
            playback.update_graph_for_change(&ctx, &session, GraphChange::Edit);
            assert_eq!(
                receipt.outcome(),
                Some(ndms_realtime::HostedAttachOutcome::Withdrawn)
            );
            assert!(playback.pending.is_some());
            resume.send(()).unwrap();

            let deadline = Instant::now() + Duration::from_secs(4);
            loop {
                playback.poll_graph(&ctx, &session, &tempo, false);
                assert!(playback.error.is_none(), "{:?}", playback.error);
                if playback.output.as_ref().unwrap().snapshot().stamp == stamp(&session) {
                    break;
                }
                assert!(Instant::now() < deadline, "master edit stalled");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(telemetry.fault().0, 4);
            if edit == "routing" {
                playback.poll_custom_audio_approval(&ctx, &session, false);
                let pending = playback.pending.as_mut().unwrap();
                let (sender, failed) = mpsc::channel();
                pending.result = failed;
                sender
                    .send((stamp(&session), Err("Synthetic preparation failed.".into())))
                    .unwrap();
                playback.poll_graph(&ctx, &session, &tempo, false);
                let before = playback.output.as_ref().unwrap().snapshot();
                assert!(
                    playback
                        .error
                        .as_ref()
                        .unwrap()
                        .contains("Synthetic preparation failed.")
                );
                playback.poll_custom_audio_approval(&ctx, &session, false);
                assert!(playback.pending.is_none());
                let deadline = Instant::now() + Duration::from_secs(4);
                while playback.output.as_ref().unwrap().snapshot().position <= before.position {
                    assert!(
                        Instant::now() < deadline,
                        "healthy playback stopped after attach failure"
                    );
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(telemetry.fault().0, 4);
                assert!(playback.custom_permissions.has_deferred_live_audio());
                playback.start_playing(&tempo, 0.0);
                assert!(playback.error.is_none());
                let warning = playback.status_error().unwrap();
                assert!(warning.contains("Synthetic preparation failed."));
                assert!(warning.contains("Reconnect audio output"));
                playback.disconnect_output();
                assert!(playback.status_error().is_none());
            }
        }
    }

    #[test]
    fn approval_binds_only_the_exact_live_device_and_project_generation()
    -> Result<(), Box<dyn std::error::Error>> {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = serde_json::json!([{"type": 0, "devices": [
            {"builtinKind": -1, "pluginId": "au:aufx:lpas:appl", "bypassed": true}
        ]}]);
        let mut session = ProjectSession::new(document.with_manifest(manifest)?);
        let mut playback = Playback::default();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let approval = crate::devices_editor::HostedApproval {
            stamp: session.stamp(),
            track,
            device,
            plugin_id: PluginId::AppleLowPass,
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            binary: None,
        };
        let approved_at = approval.stamp;
        playback.approve_hosted(&session, approval)?;
        assert!(!playback.hosted_plan(&session)?.is_active());
        session.apply(
            session.stamp(),
            &[Command::SetDeviceBypass {
                device,
                bypassed: false,
            }],
        )?;
        assert!(playback.hosted_plan(&session)?.is_active());

        session.replace(ProjectDocument::new());
        assert!(!playback.hosted_plan(&session)?.is_active());
        let stale = crate::devices_editor::HostedApproval {
            stamp: approved_at,
            track,
            device,
            plugin_id: PluginId::AppleLowPass,
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            binary: None,
        };
        assert!(playback.approve_hosted(&session, stale).is_err());
        Ok(())
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    #[test]
    #[ignore = "requires the self-built VST3 note fixture and installed scan/host workers"]
    fn vst3_instrument_reopens_silently_until_approved_and_matches_live_to_export()
    -> Result<(), Box<dyn std::error::Error>> {
        use ndms_plugins::{BinaryFormat, StagedBinary, scan_binary};
        use serde_json::json;

        let path = std::env::var_os("NDMS_TEST_VST3_INSTRUMENT").expect("self-built VST3");
        let binary =
            StagedBinary::stage(BinaryFormat::Vst3, std::path::Path::new(&path))?.approve();
        let worker = installed_worker("ndms-plugin-host")?;
        let catalog = scan_binary(&installed_worker("ndms-plugin-scan")?, &binary, HOST_WAIT)?;
        let plugin_id = PluginId::Vst3(*b"NDMSTESTNOTEV3T1");
        assert_eq!(catalog.len(), 1);
        assert!(catalog[0].instrument && catalog[0].id == plugin_id);
        let beat = |frame| f64::from(frame) / 24_000.0;
        let project = ProjectDocument::new().with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":1, "instrument":{"kind":-2}, "volume":1.0, "pan":0.0,
                "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                    {"pitch":60,"start":beat(13),"length":beat(56),"velocity":1.0}
                ]}]
            }]
        }))?;
        let mut session = ProjectSession::new(project);
        let track = session.track_id(0).unwrap();
        session.apply(
            session.stamp(),
            &[Command::InsertHostedInstrument { track, plugin_id }],
        )?;
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let mut host = PluginHost::open_binary(&worker, plugin_id, &binary, 48_000, HOST_WAIT)?;
        host.set_parameter(0, 0.25)?;
        let bytes = host.save_state()?.as_bytes().to_vec();
        host.close()?;
        session.apply(
            session.stamp(),
            &[Command::SetHostedPluginState {
                device,
                expected_state: None,
                bytes,
            }],
        )?;
        let mut playback = Playback::default();
        let approval = crate::devices_editor::HostedApproval {
            stamp: session.stamp(),
            track,
            device,
            plugin_id,
            binary: Some(binary),
        };
        playback.approve_hosted(&session, approval.clone())?;
        assert!(!playback.hosted_plan(&session)?.is_active());
        session.apply(
            session.stamp(),
            &[Command::SetDeviceBypass {
                device,
                bypassed: false,
            }],
        )?;
        assert!(playback.hosted_plan(&session)?.is_active());
        let scratch = tempfile::tempdir()?;
        let saved = scratch.path().join("Instrument.nota");
        ndms_storage::save_as(session.document(), &saved)?;
        session.replace(ProjectDocument::open(&saved)?);
        assert!(!playback.hosted_plan(&session)?.is_active());
        assert!(playback.approve_hosted(&session, approval.clone()).is_err());
        let track = session.track_id(0).unwrap();
        playback.approve_hosted(
            &session,
            crate::devices_editor::HostedApproval {
                stamp: session.stamp(),
                track,
                device: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
                ..approval
            },
        )?;

        let cancel = Arc::new(AtomicBool::new(false));
        let plan = playback.hosted_plan(&session)?;
        let mut offline = plan.prepare_offline(session.document(), 48_000, &cancel)?;
        let mut main = [[0.0; 2]; 192];
        let mut tap = [[0.0; 2]; 192];
        offline.process_track_tap(&mut main, 0, &mut tap)?;
        assert_eq!(tap[..77], [[0.0; 2]; 77]);
        assert_eq!(tap[77..133], [[0.25; 2]; 56]);
        assert_eq!(tap[133..], [[0.0; 2]; 59]);
        assert!(main[77][0] > 0.0);
        let mut graph =
            plan.prepare_live(session.document(), 48_000, Some(64), Vec::new(), &cancel)?;
        let mut live = [[0.0; 2]; 192];
        for block in live.chunks_mut(64) {
            graph.renderer.process(block);
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(graph.renderer.hosted_telemetry().underruns, 0);
        assert_eq!(live, main);
        Ok(())
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    #[test]
    #[ignore = "requires self-built NDMS VST2/VST3 fixtures and sibling ndms-plugin-host"]
    fn selected_binary_uses_the_same_approval_and_state_for_live_and_offline_rendering()
    -> Result<(), Box<dyn std::error::Error>> {
        exercise_selected_binary(false)
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    #[test]
    #[ignore = "requires self-built VST2/VST3 sidechain fixtures and sibling ndms-plugin-host"]
    fn f0442_selected_binary_receives_the_key_in_live_playback_and_wav_export()
    -> Result<(), Box<dyn std::error::Error>> {
        exercise_selected_binary(true)
    }

    /// The last of 32 callbacks in a row that every worker answered in time.
    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    fn settled_live(renderer: &mut Renderer) -> Vec<[f32; 2]> {
        let until = Instant::now() + Duration::from_secs(5);
        let mut settled = Vec::new();
        while settled.len() < 32 * 128 {
            assert!(Instant::now() < until, "the plug-in workers did not settle");
            let underruns = renderer.hosted_telemetry().underruns;
            let mut block = [[0.0; 2]; 128];
            renderer.process(&mut block);
            if renderer.hosted_telemetry().underruns != underruns || block[0] == [0.0; 2] {
                settled.clear();
            } else {
                settled.extend(block);
            }
            std::thread::sleep(Duration::from_secs_f64(128.0 / 48_000.0));
        }
        settled.split_off(24 * 128)
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    #[test]
    #[ignore = "requires the self-built NDMS VST3 gain fixture and sibling ndms-plugin-host"]
    fn f1659_master_rack_effect_processes_the_mix_only_while_approved()
    -> Result<(), Box<dyn std::error::Error>> {
        use ndms_plugins::{BinaryFormat, StagedBinary};
        use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
        use ndms_session::{RackEdit, RackHostedAddress};
        use serde_json::json;

        let source = std::env::var_os("NDMS_TEST_VST3_FIXTURE").expect("self-built VST3");
        let binary =
            StagedBinary::stage(BinaryFormat::Vst3, std::path::Path::new(&source))?.approve();
        let plugin = PluginId::Vst3(*b"NDMSTESTGAINV3T1");
        let mut host = PluginHost::open_binary(
            &installed_worker("ndms-plugin-host")?,
            plugin,
            &binary,
            48_000,
            HOST_WAIT,
        )?;
        host.set_parameter(0, 0.25)?;
        let saved = host.save_state()?.as_bytes().to_vec();
        host.close()?;

        let scratch = tempfile::tempdir()?;
        let bundle = scratch.path().join("Input.nota");
        std::fs::create_dir_all(bundle.join("samples"))?;
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.4, -0.2]; 5 * 48_000],
        }
        .write_wav(&bundle.join("samples/input.wav"))?;
        std::fs::write(
            bundle.join("project.json"),
            json!({"formatVersion":39,"tracks":[{
                "type":0,"audioClips":[{"sample":"samples/input.wav","startBeat":0}]
            }]})
            .to_string(),
        )?;
        let document = ProjectDocument::open(&bundle)?;
        let dry = Renderer::prepare(&document, 48_000)?.render(1024, 128)?;
        let mut rack = RackState::empty(RackKind::Audio);
        rack.chains.push(Chain {
            effects: vec![Child {
                plugin_id: plugin.to_string(),
                bypassed: true,
                payload: Payload::Bytes(saved),
                ..Child::default()
            }],
            ..Chain::default()
        });
        let (document, reference) = document.with_plugin_state(&rack.encode()?)?;
        let mut manifest = document.manifest().clone();
        manifest["master"]["devices"] =
            json!([{"builtinKind":1,"bypassed":true},{"builtinKind":5,"state":reference}]);
        let mut session = ProjectSession::new(document.with_manifest(manifest)?);
        let mut playback = Playback::default();
        let approve = |session: &mut ProjectSession, playback: &mut Playback| {
            let rack = session.master_audio_device_id(1).unwrap();
            session
                .apply(
                    session.stamp(),
                    &[Command::EditRack {
                        rack,
                        edit: RackEdit::ActivateHostedEffect {
                            chain: 0,
                            slot: 0,
                            plugin_id: plugin,
                        },
                    }],
                )
                .unwrap();
            let request = crate::devices_editor::RackHostedRequest {
                stamp: session.stamp(),
                track: TrackId::MASTER,
                rack,
                rack_slot: Some(1),
                address: RackHostedAddress {
                    drum: None,
                    chain: 0,
                    slot: Some(0),
                },
                plugin,
                enabled: true,
            };
            playback.set_rack_hosted(session, request, Some(binary.clone()))
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let render = |session: &ProjectSession, playback: &Playback| {
            let plan = playback.hosted_plan(session).unwrap();
            if !plan.is_active() {
                return Renderer::prepare(session.document(), 48_000)
                    .unwrap()
                    .render(1024, 128)
                    .unwrap()
                    .frames;
            }
            let mut offline = plan
                .prepare_offline(session.document(), 48_000, &cancel)
                .unwrap();
            let mut frames = vec![[0.0; 2]; 1024];
            offline.process(&mut frames).unwrap();
            frames
        };
        let level = |frames: &[[f32; 2]]| frames[512][0] / dry.frames[512][0];

        assert_eq!(level(&render(&session, &playback)), 1.0);
        approve(&mut session, &mut playback)?;
        assert!((level(&render(&session, &playback)) - 0.25).abs() < 1.0e-6);
        let mut graph = playback.hosted_plan(&session)?.prepare_live(
            session.document(),
            48_000,
            Some(128),
            Vec::new(),
            &cancel,
        )?;
        assert_eq!(graph.renderer.hosted_telemetry().inserts, 1);
        assert!((level(&settled_live(&mut graph.renderer)) - 0.25).abs() < 1.0e-6);
        drop(graph);

        session.undo(session.stamp())?;
        assert_eq!(level(&render(&session, &playback)), 1.0);
        session.redo(session.stamp())?;
        let path = scratch.path().join("Saved.nota");
        ndms_storage::save_as(session.document(), &path)?;
        let mut reopened = ProjectSession::new(ProjectDocument::open(&path)?);
        let mut playback = Playback::default();
        assert_eq!(level(&render(&reopened, &playback)), 1.0);
        approve(&mut reopened, &mut playback)?;
        assert!((level(&render(&reopened, &playback)) - 0.25).abs() < 1.0e-6);
        Ok(())
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    #[test]
    #[ignore = "requires the self-built NDMS VST3 instrument and gain fixtures and sibling workers"]
    fn f1659_outer_macro_reaches_plugins_inside_a_nested_drum_rack()
    -> Result<(), Box<dyn std::error::Error>> {
        use ndms_plugins::{BinaryFormat, StagedBinary};
        use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
        use ndms_session::{RackEdit, RackHostedAddress, RackMappingTarget};
        use serde_json::json;

        let external = |plugin: PluginId| Child {
            plugin_id: plugin.to_string(),
            bypassed: true,
            ..Child::default()
        };
        let note = PluginId::Vst3(*b"NDMSTESTNOTEV3T1");
        let gain = PluginId::Vst3(*b"NDMSTESTGAINV3T1");
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            trigger: 60,
            instrument: external(note),
            effects: vec![external(gain)],
            ..Chain::default()
        });
        let mut root = RackState::empty(RackKind::Instrument);
        root.chains.push(Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Child::default()
            },
            ..Chain::default()
        });
        let (document, reference) = ProjectDocument::new().with_plugin_state(&root.encode()?)?;
        let mut session = ProjectSession::new(document.with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":1, "instrument":{"kind":3,"state":reference},
                "midiClips":[{"startBeat":0,"lengthBeats":16,"notes":[
                    {"pitch":60,"start":0,"length":16,"velocity":1.0}
                ]}]
            }]
        }))?);
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let mut playback = Playback::default();
        for (slot, plugin, variable) in [
            (None, note, "NDMS_TEST_VST3_INSTRUMENT"),
            (Some(0), gain, "NDMS_TEST_VST3_FIXTURE"),
        ] {
            let source = std::env::var_os(variable).expect("self-built VST3");
            let binary =
                StagedBinary::stage(BinaryFormat::Vst3, std::path::Path::new(&source))?.approve();
            let mut request = crate::devices_editor::RackHostedRequest {
                stamp: session.stamp(),
                track,
                rack,
                rack_slot: None,
                address: RackHostedAddress {
                    drum: Some(0),
                    chain: 0,
                    slot,
                },
                plugin,
                enabled: true,
            };
            session.apply(session.stamp(), &[request.activation_command()])?;
            request.stamp = session.stamp();
            playback.set_rack_hosted(&session, request, Some(binary))?;
        }
        let nested = |edit| Command::EditNestedDrumRack {
            rack,
            outer_chain: 0,
            edit,
        };
        let map = |macro_index, target| RackEdit::AddMapping {
            macro_index,
            target,
            min: 0.0,
            max: 1.0,
        };
        let hosted = |slot, plugin_id| RackMappingTarget::Hosted {
            chain: 0,
            slot,
            plugin_id,
            parameter: 0,
            parameter_count: 1,
        };
        let set = |index, value| Command::EditRack {
            rack,
            edit: RackEdit::SetMacro {
                index,
                value: Some(value),
                name: None,
            },
        };
        let mut commands = vec![
            nested(map(0, hosted(None, note))),
            nested(map(1, hosted(Some(0), gain))),
        ];
        for parameter in 0..2 {
            commands.push(Command::EditRack {
                rack,
                edit: map(
                    parameter,
                    RackMappingTarget::Instrument {
                        chain: 0,
                        parameter,
                    },
                ),
            });
            commands.push(set(parameter, 1.0));
        }
        session.apply(session.stamp(), &commands)?;

        let cancel = Arc::new(AtomicBool::new(false));
        let peaks = |session: &ProjectSession| {
            let peak = |frames: &[[f32; 2]]| {
                frames
                    .iter()
                    .flatten()
                    .fold(0.0_f32, |peak, sample| peak.max(sample.abs()))
            };
            let plan = playback.hosted_plan(session).unwrap();
            let mut offline = plan
                .prepare_offline(session.document(), 48_000, &cancel)
                .unwrap();
            let mut rendered = vec![[0.0; 2]; 4096];
            offline.process(&mut rendered).unwrap();
            let mut graph = plan
                .prepare_live(session.document(), 48_000, Some(128), Vec::new(), &cancel)
                .unwrap();
            assert_eq!(graph.workers.len(), 2);
            assert!(
                graph
                    .workers
                    .iter()
                    .all(|worker| worker.parameters.len() == 1)
            );
            let live = settled_live(&mut graph.renderer);
            [peak(&rendered[2048..]), peak(&live)]
        };
        let full = peaks(&session);
        assert!(full.iter().all(|peak| *peak > 0.01), "{full:?}");
        for (note, gain) in [(0.5, 1.0), (1.0, 0.25), (0.5, 0.25)] {
            session.apply(session.stamp(), &[set(0, note), set(1, gain)])?;
            for (scaled, full) in peaks(&session).into_iter().zip(full) {
                let expected = full * (note * gain) as f32;
                assert!((scaled - expected).abs() < 1.0e-5, "{scaled} != {expected}");
            }
        }
        Ok(())
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    fn exercise_selected_binary(keyed: bool) -> Result<(), Box<dyn std::error::Error>> {
        use ndms_plugins::{BinaryFormat, StagedBinary};
        use serde_json::json;

        for (format, variable, id) in [
            (
                BinaryFormat::Vst2,
                if keyed {
                    "NDMS_TEST_VST2_KEY"
                } else {
                    "NDMS_TEST_VST2_FIXTURE"
                },
                "vst2:4e444732",
            ),
            (
                BinaryFormat::Vst3,
                if keyed {
                    "NDMS_TEST_VST3_KEY"
                } else {
                    "NDMS_TEST_VST3_FIXTURE"
                },
                "vst3:4e444d53544553544741494e56335431",
            ),
        ] {
            let source = std::path::PathBuf::from(
                std::env::var_os(variable).expect("self-built fixture path"),
            );
            let plugin_id: PluginId = id.parse()?;
            let binary = StagedBinary::stage(format, &source)?.approve();
            let scratch = tempfile::tempdir()?;
            let bundle = scratch.path().join("Input.nota");
            std::fs::create_dir_all(bundle.join("samples"))?;
            ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[0.4, -0.2]; 4096],
            }
            .write_wav(&bundle.join("samples/input.wav"))?;
            std::fs::write(
                bundle.join("project.json"),
                json!({
                    "formatVersion": 39,
                    "transport": {"bpm":120},
                    "tracks": [{
                        "type": 0,
                        "audioClips": [{"sample":"samples/input.wav","startBeat":0}],
                    }],
                })
                .to_string(),
            )?;
            let document = ProjectDocument::open(&bundle)?;
            let reference = Renderer::prepare(&document, 48_000)?.render(1024, 128)?;
            let document = if keyed {
                let mut manifest = document.manifest().clone();
                let mut key = manifest["tracks"][0].clone();
                key["mainOutput"] = json!(-1);
                manifest["tracks"].as_array_mut().unwrap().push(key);
                document.with_manifest(manifest)?
            } else {
                document
            };
            let mut session = ProjectSession::new(document);
            let track = session.track_id(0).unwrap();
            session.apply(
                session.stamp(),
                &[Command::InsertHostedPlugin {
                    track,
                    index: 0,
                    plugin_id,
                }],
            )?;
            let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
            if keyed {
                session.apply(
                    session.stamp(),
                    &[Command::SetTrackSidechain {
                        track,
                        device_index: Some(0),
                        source: session.track_id(1),
                        part: None,
                        tap_pre: Some(true),
                        gain_db: None,
                    }],
                )?;
            }
            let mut plugin = PluginHost::open_binary(
                &installed_worker("ndms-plugin-host")?,
                plugin_id,
                &binary,
                48_000,
                HOST_WAIT,
            )?;
            plugin.set_parameter(0, 0.25)?;
            let state = plugin.save_state()?;
            plugin.close()?;
            session.apply(
                session.stamp(),
                &[Command::SetHostedPluginState {
                    device,
                    expected_state: None,
                    bytes: state.as_bytes().to_vec(),
                }],
            )?;
            let mut playback = Playback::default();
            let mut approval = crate::devices_editor::HostedApproval {
                stamp: session.stamp(),
                track,
                device,
                plugin_id,
                binary: None,
            };
            assert!(playback.approve_hosted(&session, approval.clone()).is_err());
            approval.binary = Some(binary);
            playback.approve_hosted(&session, approval)?;
            assert!(!playback.hosted_plan(&session)?.is_active());
            session.apply(
                session.stamp(),
                &[Command::SetDeviceBypass {
                    device,
                    bypassed: false,
                }],
            )?;

            let plan = playback.hosted_plan(&session)?;
            let cancel = AtomicBool::new(false);
            let destination = scratch.path().join("Wet.wav");
            let export = crate::files::ExportJob::start(
                &Context::default(),
                session.document(),
                destination.clone(),
                crate::files::ExportMode::Mix,
                ndms_export::ExportOptions::default(),
                Some(plan.clone()),
            )?;
            let until = Instant::now() + Duration::from_secs(4);
            loop {
                if let Some(result) = export.poll() {
                    assert_eq!(result?.files, std::slice::from_ref(&destination));
                    break;
                }
                assert!(Instant::now() < until, "hosted export did not finish");
                std::thread::sleep(Duration::from_millis(2));
            }
            let wet = ndms_media::Audio::read(&destination)?;
            let live_gain = if keyed { 1.25 } else { 0.25 };
            let offline_gain = if keyed && format == BinaryFormat::Vst3 {
                -live_gain
            } else {
                live_gain
            };
            for (sample, dry) in wet.frames[512].iter().zip(reference.frames[512]) {
                assert!((sample - dry * offline_gain).abs() < 1.0e-6);
            }
            let mut graph = plan.clone().prepare_live(
                session.document(),
                48_000,
                Some(128),
                Vec::new(),
                &cancel,
            )?;
            assert_eq!(graph.renderer.hosted_telemetry().inserts, 1);
            assert_eq!(
                graph.renderer.hosted_telemetry().minimum_pipeline_frames,
                128
            );
            let strip = graph
                .renderer
                .strip_latency(ndms_engine::NodeId::Track(0))
                .unwrap();
            assert_eq!(strip, ndms_plugins::BLOCK_FRAMES);
            assert_eq!(
                graph.workers[0].facts.latency_ms,
                1000.0 * strip as f64 / 48_000.0
            );
            let mut output = [[0.0; 2]; 128];
            for _ in 0..4 {
                graph.renderer.process(&mut output);
                std::thread::sleep(Duration::from_millis(15));
            }
            for (sample, dry) in output[32].iter().zip(reference.frames[512]) {
                assert!((sample - dry * live_gain).abs() < 1.0e-6);
            }

            drop(graph);
            let output = Output::negotiate_silent();
            let config = output.config();
            let graph = plan.prepare_live(
                session.document(),
                config.sample_rate,
                config.buffer_frames,
                Vec::new(),
                &cancel,
            )?;
            let expected_ms = 1000.0
                * graph
                    .renderer
                    .strip_latency(ndms_engine::NodeId::Track(0))
                    .unwrap() as f64
                / graph.renderer.sample_rate();
            let target = stamp(&session);
            playback.hosted_workers = graph.workers;
            playback.graph_target = Some(target);
            playback.output = Some(output.open_prepared(graph.renderer, target)?);
            let until = Instant::now() + Duration::from_secs(3);
            while !playback.studio_ready(&session) {
                assert!(Instant::now() < until);
                playback.snapshot = Some(playback.output.as_mut().unwrap().control().snapshot());
                std::thread::yield_now();
            }
            assert_eq!(playback.mcp_hosted_automation(&session).len(), 1);
            let facts = playback.track_hosted_facts(&session);
            let facts = facts.get(&device).unwrap();
            assert_eq!(facts.parameters, 1);
            assert_eq!(facts.latency_ms, expected_ms);
            playback
                .snapshot
                .as_mut()
                .unwrap()
                .hosted_callback_exceeds_pipeline = true;
            assert!(playback.mcp_hosted_automation(&session).is_empty());
            assert!(playback.track_hosted_facts(&session).is_empty());
            playback
                .snapshot
                .as_mut()
                .unwrap()
                .hosted_callback_exceeds_pipeline = false;
            playback.snapshot.as_mut().unwrap().hosted_insert_count += 1;
            assert!(playback.mcp_hosted_automation(&session).is_empty());
            playback.snapshot.as_mut().unwrap().hosted_insert_count -= 1;
            hosted_loading::tests::fail_sibling_load(&mut playback);
            assert!(!playback.hosted_graph_ready(&session));
            assert_eq!(playback.mcp_hosted_automation(&session).len(), 1);
            session.apply(
                session.stamp(),
                &[Command::SetMasterVolume { volume: 0.77 }],
            )?;
            assert!(playback.mcp_hosted_automation(&session).is_empty());

            let reopened = ProjectSession::new(session.document().clone());
            assert!(!playback.hosted_plan(&reopened)?.is_active());
            assert!(playback.track_hosted_facts(&reopened).is_empty());
            session.apply(
                session.stamp(),
                &[
                    Command::RemoveDevice { device },
                    Command::InsertHostedPlugin {
                        track,
                        index: 0,
                        plugin_id,
                    },
                ],
            )?;
            assert!(playback.track_hosted_facts(&session).is_empty());
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn missing_linux_output_is_visible_before_playback_and_while_using_the_silent_clock() {
    // The output opens at launch, silently if need be (MainWindowViewModel.cs:142-148).
    let launches = asio::startup_tests::Launches::new();
    asio::startup_tests::host::script(|script| script.shared_failures = 1);
    let app = launches.start();
    assert!(!app.playback.playing);
    assert_eq!(
        app.playback.summary(),
        "Silent output · Select an audio device"
    );
    assert_eq!(
        app.playback.silent_output_message(),
        Some("Playback is silent. Connect an audio output to hear it.")
    );
    assert_eq!(
        asio::startup_tests::notice(&app),
        "The system default output failed: no default audio output device. Playback is silent. Connect an audio output to hear it."
    );

    let mut playback = Playback::default();
    let negotiation = Output::negotiate_silent();
    let renderer =
        Renderer::prepare(&ProjectDocument::new(), negotiation.config().sample_rate).unwrap();
    playback.output = Some(
        negotiation
            .open_prepared(
                renderer,
                GraphStamp {
                    generation: 1,
                    revision: 1,
                },
            )
            .unwrap(),
    );
    assert_eq!(playback.summary(), "Silent output · Select an audio device");
    assert_eq!(
        playback.silent_output_message(),
        Some("Playback is silent. Connect an audio output to hear it.")
    );
    assert_eq!(playback.record_monitor_rate(), None);
}

#[cfg(test)]
mod tempo_recording_tests {
    use std::time::Instant;

    use super::*;
    use crate::{Action, Desktop, record::tempo::Gesture};

    pub(super) fn await_clock(
        app: &mut Desktop,
        ctx: &Context,
        ready: impl Fn(Snapshot) -> bool,
    ) -> Snapshot {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let workspace = app.workspace.as_mut().unwrap();
            app.playback.tick(
                ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                workspace.song.end_beat,
                Default::default(),
                |_| {},
            );
            assert_eq!(app.playback.error, None);
            if let Some(snapshot) = app.playback.snapshot.filter(|snapshot| ready(*snapshot)) {
                return snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the software playback clock"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn arrange_seek_during_tempo_preparation_keeps_the_requested_beat() {
        seek_during_tempo_preparation(false);
    }

    #[test]
    fn f1022_seek_keeps_its_beat_when_controller_commit_supersedes_tempo_preparation() {
        seek_during_tempo_preparation(true);
    }

    fn seek_during_tempo_preparation(record_controller: bool) {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, Vec::new());
        app.replace(ProjectDocument::new(), &ctx);
        if record_controller {
            app.dispatch(Action::ToggleTempoRecording, &ctx);
            app.playback.playing = true;
            app.playback.beat = 2.0;
            app.dispatch(
                Action::ControllerCommands(vec![ndms_session::Command::SetMasterVolume {
                    volume: 0.25,
                }]),
                &ctx,
            );
            assert!(app.parameter_recording_pending());
        }
        let workspace = app.workspace.as_mut().unwrap();
        let original = stamp(&workspace.session);
        app.playback
            .connect_recording_test_clock(&workspace.session);
        workspace
            .session
            .apply(
                workspace.session.stamp(),
                &[ndms_session::Command::SetTempo { bpm: 150.0 }],
            )
            .unwrap();
        let tempo_target = stamp(&workspace.session);
        app.revision_changed_for_graph(&ctx, GraphChange::Tempo);
        app.dispatch(Action::Seek(10.0), &ctx);
        let target = stamp(&app.workspace.as_ref().unwrap().session);
        assert_eq!(
            target.revision,
            tempo_target.revision + u64::from(record_controller)
        );
        assert!(!app.parameter_recording_pending());

        let deadline = Instant::now() + Duration::from_secs(3);
        let old_clock = loop {
            let snapshot = app.playback.output.as_mut().unwrap().control().snapshot();
            assert_eq!(snapshot.stamp, original);
            if snapshot.position > 0 {
                break snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "software clock did not process the seek"
            );
            std::thread::yield_now();
        };

        let committed = await_clock(&mut app, &ctx, |snapshot| snapshot.stamp == target);
        assert_eq!(committed.session_bpm, 150.0);
        assert_eq!(committed.session_beat, 10.0);
        // A seek reads the new tempo (reference RenderBlockLoop.cpp 396-407), so the outgoing
        // graph already stands on the sample of beat 10 at 150 BPM.
        assert_eq!(old_clock.session_bpm, 120.0);
        assert_eq!(old_clock.session_beat, 8.0);
        assert_eq!(old_clock.position, committed.position);
    }

    #[test]
    fn f0120_pause_during_tempo_preparation_stops_at_the_same_sample_in_both_graphs() {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, Vec::new());
        app.replace(ProjectDocument::new(), &ctx);
        let workspace = app.workspace.as_mut().unwrap();
        let original = stamp(&workspace.session);
        app.playback
            .connect_recording_test_clock(&workspace.session);
        app.playback.start_playing(&workspace.song.tempo, 10.0);
        await_clock(&mut app, &ctx, |s| s.playing && s.session_beat >= 10.0);
        let workspace = app.workspace.as_mut().unwrap();
        workspace
            .session
            .apply(
                workspace.session.stamp(),
                &[ndms_session::Command::SetTempo { bpm: 150.0 }],
            )
            .unwrap();
        let target = stamp(&workspace.session);
        app.revision_changed_for_graph(&ctx, GraphChange::Tempo);
        app.dispatch(Action::PlayPause, &ctx);
        // Beat 10 at 120 BPM is beat 12.5 at 150 BPM: reference Transport.h 47-59.
        let paused = app.playback.beat;
        assert!(paused >= 12.5);
        // The old clock must consume Pause before the UI publishes the prepared graph.
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let snapshot = app.playback.output.as_mut().unwrap().control().snapshot();
            assert_eq!(snapshot.stamp, original);
            if !snapshot.playing {
                assert!((snapshot.session_beat * 1.25 - paused).abs() < 0.0001);
                break;
            }
            assert!(Instant::now() < deadline, "software clock did not pause");
            std::thread::yield_now();
        }
        let committed = await_clock(&mut app, &ctx, |s| s.stamp == target);
        assert!(!committed.playing);
        assert_eq!(committed.session_bpm, 150.0);
        assert!((committed.session_beat - paused).abs() < 0.0001);
    }

    #[test]
    fn f0120_transport_pause_and_stop_move_the_software_playback_clock() {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, Vec::new());
        app.replace(ProjectDocument::new(), &ctx);
        let workspace = app.workspace.as_mut().unwrap();
        app.playback
            .connect_recording_test_clock(&workspace.session);
        app.playback.start_playing(&workspace.song.tempo, 2.0);

        let initial = await_clock(&mut app, &ctx, |snapshot| {
            snapshot.playing && snapshot.session_beat > 2.0
        });
        app.dispatch(Action::PlayPause, &ctx);
        let paused = await_clock(&mut app, &ctx, |snapshot| !snapshot.playing);
        assert!(paused.position >= initial.position);
        assert_eq!(
            paused.position,
            app.workspace
                .as_ref()
                .unwrap()
                .song
                .tempo
                .beat_to_frame(app.playback.beat, paused.sample_rate)
        );

        let workspace = app.workspace.as_mut().unwrap();
        workspace.assets.validation = Some(Ok(48_000 * 60));
        #[cfg(not(target_os = "linux"))]
        app.dispatch(Action::PlayPause, &ctx);
        #[cfg(target_os = "linux")]
        app.playback
            .start_playing(&workspace.song.tempo, app.playback.beat);

        let resumed = await_clock(&mut app, &ctx, |snapshot| snapshot.playing);
        assert!(resumed.position >= paused.position);
        app.dispatch(Action::PlayStop, &ctx);
        let stopped = await_clock(&mut app, &ctx, |snapshot| !snapshot.playing);
        assert_eq!(stopped.position, paused.position);
    }

    #[test]
    fn f0075_released_tempo_write_reaches_the_running_playback_clock() {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, Vec::new());
        app.replace(ProjectDocument::new(), &ctx);
        let workspace = app.workspace.as_ref().unwrap();
        let before = workspace.session.stamp();
        app.playback
            .connect_recording_test_clock(&workspace.session);
        app.playback.seek(2.0);
        app.playback.play_recording_test_clock();
        let initial = await_clock(&mut app, &ctx, |snapshot| {
            snapshot.playing && snapshot.session_beat >= 2.0
        });
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.dispatch(
            Action::TempoGesture(
                before,
                Some(Gesture::Drag {
                    bpm: 60.0,
                    changed: true,
                }),
            ),
            &ctx,
        );
        let still_playing = await_clock(&mut app, &ctx, |snapshot| {
            snapshot.session_beat >= initial.session_beat + 0.1
        });
        assert_eq!(still_playing.session_bpm, 120.0);

        app.dispatch(
            Action::TempoGesture(
                before,
                Some(Gesture::Release {
                    bpm: 60.0,
                    changed: true,
                }),
            ),
            &ctx,
        );
        let target = stamp(&app.workspace.as_ref().unwrap().session);
        assert_eq!(target.revision, before.revision + 1);
        let committed = await_clock(&mut app, &ctx, |snapshot| snapshot.stamp == target);
        assert!(committed.playing);
        assert_eq!(committed.session_bpm, 60.0);
        assert!(committed.session_beat >= still_playing.session_beat);
        assert!(committed.position > still_playing.position);
    }

    #[test]
    fn unchanged_stamp_graph_update_does_not_publish_a_stale_graph() {
        let ctx = Context::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        let tempo = session.playback_tempo().unwrap();
        let mut playback = Playback::default();
        playback
            .prepare_test_output(&ctx, &session, Some(0.0))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !playback.studio_ready(&session) {
            playback.tick(&ctx, &mut session, &tempo, 16.0, Default::default(), |_| {});
            assert_eq!(playback.error, None);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }

        // A no-op edit leaves the session stamp unchanged; requesting a graph update for the
        // already-published stamp must not leave a stale publish job in flight.
        playback.update_graph_for_change(&ctx, &session, GraphChange::Edit);
        playback.stop();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            playback.tick(&ctx, &mut session, &tempo, 16.0, Default::default(), |_| {});
            assert_eq!(playback.error, None);
            if !playback.preparing {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(playback.studio_ready(&session));
    }
}
