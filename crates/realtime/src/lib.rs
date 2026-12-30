// SPDX-License-Identifier: AGPL-3.0-only

#![forbid(unsafe_code)]

mod bus_capture;
mod click;
mod count_in;
mod effect_preview;
mod live_midi;
mod midi_preview;
mod mix;
mod routed_midi;
mod session;

pub use bus_capture::{BusCapture, BusCaptureFault, BusCaptureStartError};
pub use click::ClickPreview;
pub use count_in::{CountInClock, CountInError, CountInMixer, CountInTempo};
pub use live_midi::{LiveMidiStats, LiveMidiSubmitError};
pub use routed_midi::{RoutedMidi, RoutedMidiInput, RoutedMidiKind};

use std::any::Any;
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Release, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64};

pub use ndms_engine::SessionMeter;
#[cfg(unix)]
use ndms_engine::workgroup::AudioUnitWorkgroups;
use ndms_engine::{
    GraphMap, HardwareMonitorRoute, MIX_FRAMES, MonitorSource, NodeId, Renderer, SceneError,
    TrackMap,
};
use rtrb::{Consumer, Producer, RingBuffer};
use session::{Command as SessionCommand, SessionAudio, SessionControl};

pub use session::{
    DeviceActionPermit, MAX_RECORDING_SLOTS, SESSION_EVENT_CAPACITY, SessionEvent,
    SessionEventKind, SessionOutcome, SessionPass, SessionPlayback, SessionReceipt,
    SessionRequestId, SessionSubmitError, SessionTempo,
};

const GRAPH_QUEUE_CAPACITY: usize = 4;
const GRAPH_PAGE_WAIT_BLOCKS: u8 = 32;
const SCRATCH_FRAMES: usize = 128;

/// The click that a stopped graph plays, handed over in the buffers of the callback.
#[derive(Clone, Copy)]
enum StoppedClick {
    None,
    /// The Main buffer holds it for this destination.
    To(ndms_engine::ClickDestination),
    /// Each buffer holds its own part.
    Buses,
}

/// Project generation and revision, ordered by generation first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GraphStamp {
    pub generation: u64,
    pub revision: u64,
}

/// Physical indices for each stereo bus. Repeated indices fold that bus to mono.
#[derive(Clone, Copy)]
pub struct DeviceOutputs {
    pub main: [usize; 2],
    pub cue: Option<[usize; 2]>,
}

impl DeviceOutputs {
    fn valid(self, channels: usize) -> bool {
        self.main.iter().all(|&ch| ch < channels)
            && self.cue.is_none_or(|cue| {
                cue.iter()
                    .all(|ch| *ch < channels && !self.main.contains(ch))
            })
    }
}

/// An interleaved callback after it has consumed the published transport commands.
pub struct DeviceCallback<'a, T> {
    endpoint: &'a mut AudioEndpoint,
    output: &'a mut [T],
    channels: usize,
    routes: DeviceOutputs,
    valid: bool,
}

impl<T: Copy> DeviceCallback<'_, T> {
    /// Resolve the authorized route against the graph pinned for this callback.
    pub fn monitor_track(&self, generation: u64, route: HardwareMonitorRoute) -> Option<usize> {
        let graph = self.endpoint.active.as_ref()?;
        if !self.valid || generation != graph.stamp.generation {
            return None;
        }
        graph.renderer.hardware_monitor_track(route)
    }

    pub fn render(
        self,
        convert: impl FnMut(f32) -> T,
        monitor: Option<&mut MonitorHook<'_>>,
        track_monitor: Option<DeviceTrackMonitor<'_>>,
    ) {
        let mut input = track_monitor.and_then(|monitor| {
            Some((
                self.monitor_track(monitor.generation, monitor.route)?,
                monitor.read,
            ))
        });
        let active = input.is_some();
        let mut source = |track, _, frames: &mut [[f32; 2]]| {
            input
                .as_mut()
                .is_some_and(|(index, read)| *index == track && read(frames))
        };
        self.render_with_sources(convert, monitor, active.then_some(&mut source));
    }

    /// Render the tracks resolved by monitor_track before applying the device mix.
    pub fn render_with_sources(
        self,
        mut convert: impl FnMut(f32) -> T,
        monitor: Option<&mut MonitorHook<'_>>,
        track_monitor: Option<&mut MonitorSource<'_>>,
    ) {
        if !self.valid {
            self.output.fill(convert(0.0));
            return;
        }
        self.endpoint.render_device(
            self.output,
            self.channels,
            self.routes,
            convert,
            monitor,
            track_monitor,
        );
    }
}

/// Input audio owned by the output callback, bound to one project and hardware route.
pub struct DeviceTrackMonitor<'a> {
    pub generation: u64,
    pub route: HardwareMonitorRoute,
    pub read: &'a mut dyn FnMut(&mut [[f32; 2]]) -> bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snapshot {
    pub stamp: GraphStamp,
    pub position: u64,
    pub sample_rate: f64,
    pub playing: bool,
    pub peak: [f32; 2],
    pub master_controls: [f32; 2],
    pub rejected: u64,
    /// A panic stopped the endpoint. Rebuild the endpoint to resume.
    pub faulted: bool,
    /// A renderer capacity failure muted the graph. Seek or publish a new graph to recover.
    pub render_faulted: bool,
    pub closed: bool,
    pub pending_scene: Option<usize>,
    pub active_scene: Option<usize>,
    pub pending_scene_frame: Option<u64>,
    pub session_audio_available: bool,
    pub session_slots_active: bool,
    /// The song itself plays, not only launched clips.
    pub arrangement_active: bool,
    pub session_available: bool,
    pub scene_readiness: Result<(), SceneError>,
    pub session_beat: f64,
    pub session_bpm: f64,
    pub session_meter: Option<SessionMeter>,
    pub session_event_loss: u64,
    /// Pass request and rendered frame with transport wraps accumulated.
    pub session_recording_position: Option<(SessionRequestId, u64)>,
    /// Frames removed from `position` by song loop wraps since this output opened.
    pub looped_frames: u64,
    pub hosted_insert_count: u64,
    pub hosted_unavailable: u64,
    pub hosted_underruns: u64,
    pub hosted_late_blocks: u64,
    pub hosted_pipeline_frames: u64,
    pub hosted_callback_exceeds_pipeline: bool,
}

/// The tempo and signature a launched scene gave the transport.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SceneClock {
    pub bpm: Option<f64>,
    pub meter: Option<SessionMeter>,
}

/// The last value of each kind with its count, so a late reader misses neither.
#[derive(Clone, Copy, Default)]
struct SceneClockReport {
    generation: u64,
    tempos: u64,
    bpm: f64,
    meters: u64,
    meter: [u8; 2],
}

impl SceneClockReport {
    fn add(&mut self, generation: u64, change: ndms_engine::SceneClockChange) {
        self.generation = generation;
        if let Some(bpm) = change.bpm {
            self.tempos = self.tempos.wrapping_add(1);
            self.bpm = bpm;
        }
        if let Some(meter) = change.meter {
            self.meters = self.meters.wrapping_add(1);
            self.meter = [meter.numerator, meter.denominator];
        }
    }

    fn since(self, seen: Self) -> SceneClock {
        SceneClock {
            bpm: (self.tempos != seen.tempos).then_some(self.bpm),
            meter: (self.meters != seen.meters).then_some(SessionMeter {
                numerator: self.meter[0],
                denominator: self.meter[1],
            }),
        }
    }

    fn words(self) -> [u64; 5] {
        [
            self.generation,
            self.tempos,
            self.bpm.to_bits(),
            self.meters,
            u16::from_le_bytes(self.meter).into(),
        ]
    }

    fn from_words([generation, tempos, bpm, meters, meter]: [u64; 5]) -> Self {
        Self {
            generation,
            tempos,
            bpm: f64::from_bits(bpm),
            meters,
            meter: (meter as u16).to_le_bytes(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PublishError {
    #[error("graph stamp must be newer than the last published stamp")]
    Stale,
    #[error("the audio graph queue is full")]
    Full,
    #[error("the current audio graph cannot be refreshed while recording")]
    Recording,
    #[error("graph sample rate does not match the audio endpoint")]
    SampleRateMismatch,
    #[error("the audio endpoint is closed")]
    Closed,
}

/// A one-use request to attach prepared hosted devices to the current project revision.
pub struct HostedAttachRequest {
    stamp: GraphStamp,
    identity: Arc<()>,
    deadline: Option<std::time::Instant>,
}

impl HostedAttachRequest {
    /// Limit when the callback may begin installation, independent of UI polling.
    pub fn with_deadline(mut self, deadline: std::time::Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }
}

struct AttachClaim {
    outcome: AtomicU8,
    deadline: Option<std::time::Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HostedAttachOutcome {
    Applied = 1,
    Rejected,
    Closed,
    Withdrawn,
}

const ATTACH_PENDING: u8 = 0;
const ATTACH_CLAIMED: u8 = u8::MAX;

/// Callback acknowledgement for one same-stamp hosted attach.
#[derive(Clone)]
pub struct HostedAttachReceipt {
    claim: Arc<AttachClaim>,
    shared: Arc<Shared>,
}

impl HostedAttachReceipt {
    /// Withdraw a candidate while it is still queued and the callback has not begun installing it.
    pub fn withdraw(&self) -> bool {
        self.claim
            .outcome
            .compare_exchange(
                ATTACH_PENDING,
                HostedAttachOutcome::Withdrawn as u8,
                AcqRel,
                Acquire,
            )
            .is_ok()
    }

    pub fn outcome(&self) -> Option<HostedAttachOutcome> {
        let accepting = self.shared.accepting_graphs.load(Acquire);
        match self.claim.outcome.load(Acquire) {
            value if value == HostedAttachOutcome::Applied as u8 => {
                Some(HostedAttachOutcome::Applied)
            }
            value if value == HostedAttachOutcome::Rejected as u8 => {
                Some(HostedAttachOutcome::Rejected)
            }
            value if value == HostedAttachOutcome::Withdrawn as u8 => {
                Some(HostedAttachOutcome::Withdrawn)
            }
            _ if !accepting => Some(HostedAttachOutcome::Closed),
            _ => None,
        }
    }
}

struct PendingHostedAttach {
    receipt: HostedAttachReceipt,
    controllers: Option<Arc<ndms_engine::ControllerReceipts>>,
}

struct Graph {
    stamp: GraphStamp,
    // Captures, prerolls and note previews belong to this renderer across presentation edits.
    render_stamp: GraphStamp,
    renderer: Renderer,
    position: GraphPosition,
    listener_applied: Option<Arc<AtomicBool>>,
    hosted_attach: Option<Arc<AttachClaim>>,
    /// The first graph whose live input still belongs to this one.
    continued_from: Option<GraphStamp>,
    layouts: Vec<live_midi::Layout>,
    previews: Arc<mix::Previews>,
    effect_previews: Arc<effect_preview::Previews>,
    // The new index of every outgoing track, when the running take continues here.
    take_tracks: Option<TrackMap>,
    // The track that a running take records, if it exists in this graph.
    take_source: Option<usize>,
    // What this graph takes over from the one published before it.
    edit: Option<GraphMap>,
}

#[derive(Clone, Copy)]
enum GraphPosition {
    Sample,
    Edit,
    Beat,
    Tempo,
    ListenerTempo,
    TakeTempo,
    StrataTempo {
        source_renderer: GraphStamp,
        effect: ndms_engine::EffectId,
    },
}

impl Graph {
    fn snapshot(
        &self,
        peak: [f32; 2],
        playing: bool,
        faulted: bool,
        callback_frames: usize,
    ) -> Snapshot {
        let renderer = &self.renderer;
        let render_faulted = renderer.faulted();
        let session_valid = !faulted && !render_faulted;
        let [
            hosted_insert_count,
            hosted_unavailable,
            hosted_underruns,
            hosted_late_blocks,
            hosted_pipeline_frames,
        ] = self.hosted_stats();
        Snapshot {
            stamp: self.stamp,
            position: renderer.position(),
            sample_rate: renderer.sample_rate(),
            playing,
            peak,
            master_controls: renderer.master_controls(),
            rejected: 0,
            faulted,
            render_faulted,
            closed: false,
            pending_scene: if session_valid {
                renderer.pending_scene()
            } else {
                None
            },
            active_scene: if session_valid {
                renderer.active_scene()
            } else {
                None
            },
            pending_scene_frame: if session_valid {
                renderer.pending_scene_frame()
            } else {
                None
            },
            session_audio_available: session_valid && renderer.session_audio_available(),
            session_slots_active: session_valid && renderer.has_active_or_pending_slots(),
            arrangement_active: session_valid && renderer.arrangement_active(),
            session_available: session_valid && renderer.session_available(),
            scene_readiness: if session_valid {
                renderer.scene_readiness()
            } else {
                Err(SceneError::Unavailable)
            },
            session_beat: if session_valid {
                renderer.session_beat()
            } else {
                0.0
            },
            session_bpm: if session_valid {
                renderer.session_bpm()
            } else {
                0.0
            },
            session_meter: if session_valid {
                renderer.session_meter()
            } else {
                None
            },
            session_event_loss: 0,
            session_recording_position: None,
            looped_frames: 0,
            hosted_insert_count,
            hosted_unavailable,
            hosted_underruns,
            hosted_late_blocks,
            hosted_pipeline_frames,
            hosted_callback_exceeds_pipeline: hosted_pipeline_frames != 0
                && callback_frames as u64 > hosted_pipeline_frames,
        }
    }

    fn hosted_stats(&self) -> [u64; 5] {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        {
            let hosted = self.renderer.hosted_telemetry();
            [
                hosted.inserts,
                hosted.unavailable,
                hosted.underruns,
                hosted.late_blocks,
                hosted.minimum_pipeline_frames,
            ]
        }
        #[cfg(not(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        )))]
        {
            [0; 5]
        }
    }
}

impl Snapshot {
    /// Device formats cannot represent a fractional offline clock.
    pub fn device_rate(&self) -> Option<u32> {
        (self.sample_rate.fract() == 0.0 && (1.0..=f64::from(u32::MAX)).contains(&self.sample_rate))
            .then_some(self.sample_rate as u32)
    }

    fn words(self) -> [u64; 20] {
        let (request, recorded_frame) = self
            .session_recording_position
            .map_or((0, 0), |(request, frame)| (request.0, frame));
        let packed_meter = self.session_meter.map_or(0, |meter| {
            (u64::from(meter.numerator) << 16) | (u64::from(meter.denominator) << 24)
        });
        let flags = u64::from(self.playing)
            | (u64::from(self.faulted) << 1)
            | (u64::from(self.pending_scene.is_some()) << 2)
            | (u64::from(self.active_scene.is_some()) << 3)
            | (u64::from(self.pending_scene_frame.is_some()) << 4)
            | (u64::from(self.render_faulted) << 5)
            | (u64::from(self.session_audio_available) << 6)
            | (u64::from(self.hosted_callback_exceeds_pipeline) << 7)
            | (u64::from(self.session_available) << 8)
            | (u64::from(self.scene_readiness.is_ok()) << 9)
            | (u64::from(self.session_slots_active) << 10)
            | (u64::from(self.arrangement_active) << 11)
            | packed_meter;
        [
            self.stamp.generation,
            self.stamp.revision,
            self.position,
            self.peak[0].to_bits().into(),
            self.peak[1].to_bits().into(),
            flags,
            self.pending_scene.unwrap_or_default() as u64,
            self.active_scene.unwrap_or_default() as u64,
            self.pending_scene_frame.unwrap_or_default(),
            self.session_beat.to_bits(),
            self.session_bpm.to_bits(),
            self.hosted_insert_count,
            self.hosted_unavailable,
            self.hosted_underruns,
            self.hosted_late_blocks,
            self.hosted_pipeline_frames,
            u64::from(self.master_controls[0].to_bits())
                | (u64::from(self.master_controls[1].to_bits()) << 32),
            request,
            recorded_frame,
            self.looped_frames,
        ]
    }

    fn update_from_words(&mut self, words: [u64; 20]) {
        let [
            generation,
            revision,
            position,
            left,
            right,
            flags,
            pending,
            active,
            deadline,
            beat,
            bpm,
            hosted_insert_count,
            hosted_unavailable,
            hosted_underruns,
            hosted_late_blocks,
            hosted_pipeline_frames,
            master_controls,
            request,
            recorded_frame,
            looped_frames,
        ] = words;
        self.stamp = GraphStamp {
            generation,
            revision,
        };
        self.position = position;
        self.looped_frames = looped_frames;
        self.session_recording_position =
            (request != 0).then_some((SessionRequestId(request), recorded_frame));
        self.peak = [f32::from_bits(left as u32), f32::from_bits(right as u32)];
        self.master_controls = [
            f32::from_bits(master_controls as u32),
            f32::from_bits((master_controls >> 32) as u32),
        ];
        self.playing = flags & 1 != 0;
        self.faulted = flags & 2 != 0;
        self.render_faulted = flags & 32 != 0;
        self.session_audio_available = flags & 64 != 0;
        self.hosted_callback_exceeds_pipeline = flags & 128 != 0;
        self.session_available = flags & 256 != 0;
        self.session_slots_active = flags & 1024 != 0;
        self.arrangement_active = flags & 2048 != 0;
        self.scene_readiness = if flags & 512 != 0 {
            Ok(())
        } else {
            Err(SceneError::Unavailable)
        };
        self.pending_scene = (flags & 4 != 0).then_some(pending as usize);
        self.active_scene = (flags & 8 != 0).then_some(active as usize);
        self.pending_scene_frame = (flags & 16 != 0).then_some(deadline);
        self.session_beat = f64::from_bits(beat);
        self.session_bpm = f64::from_bits(bpm);
        let numerator = (flags >> 16) as u8;
        let denominator = (flags >> 24) as u8;
        self.session_meter = (denominator != 0).then_some(SessionMeter {
            numerator,
            denominator,
        });
        self.hosted_insert_count = hosted_insert_count;
        self.hosted_unavailable = hosted_unavailable;
        self.hosted_underruns = hosted_underruns;
        self.hosted_late_blocks = hosted_late_blocks;
        self.hosted_pipeline_frames = hosted_pipeline_frames;
    }
}

enum Retired {
    Graph(Box<Graph>),
    Closed {
        graph: Option<Box<Graph>>,
        pending: Consumer<Box<Graph>>,
        midi_batch: Box<[ndms_engine::LiveMidiEvent]>,
    },
    Panic(Box<dyn Any + Send>),
    Custom(Box<dyn Send>),
}

/// Single writer. A read either observes one complete update or defers to the next block.
struct Mailbox<const N: usize> {
    sequence: AtomicU64,
    words: [AtomicU64; N],
}

impl<const N: usize> Mailbox<N> {
    fn new(words: [u64; N]) -> Self {
        Self {
            sequence: AtomicU64::new(0),
            words: words.map(AtomicU64::new),
        }
    }

    fn write(&self, words: [u64; N]) {
        let sequence = self.sequence.load(SeqCst);
        self.sequence.store(sequence.wrapping_add(1), SeqCst);
        for (word, value) in self.words.iter().zip(words) {
            word.store(value, SeqCst);
        }
        self.sequence.store(sequence.wrapping_add(2), SeqCst);
    }

    fn read(&self) -> Option<[u64; N]> {
        let sequence = self.sequence.load(SeqCst);
        if sequence & 1 != 0 {
            return None;
        }
        let words = std::array::from_fn(|index| self.words[index].load(SeqCst));
        (sequence == self.sequence.load(SeqCst)).then_some(words)
    }
}

#[derive(Clone, Copy)]
enum SeekPosition {
    Frame(u64),
    Beat(f64),
}

#[derive(Clone, Copy)]
struct Intent {
    stamp: GraphStamp,
    // Presentation changes advance the document revision without replacing the renderer.
    render_revision: u64,
    // Every graph published after this one continues a take that started on it.
    take_revision: u64,
    seek_version: u64,
    stop_version: u64,
    count_in_version: u64,
    count_in_frames: u64,
    count_in_enabled: bool,
    position: SeekPosition,
    playing: bool,
}

impl Intent {
    fn render_stamp(&self) -> GraphStamp {
        GraphStamp {
            revision: self.render_revision,
            ..self.stamp
        }
    }

    fn renders(&self, stamp: GraphStamp) -> bool {
        self.stamp.generation == stamp.generation
            && (self.render_revision..=self.stamp.revision).contains(&stamp.revision)
    }

    /// Whether a take armed on this renderer still belongs to the newest publication.
    fn keeps_take(&self, stamp: GraphStamp) -> bool {
        self.stamp.generation == stamp.generation
            && (self.take_revision..=self.render_revision).contains(&stamp.revision)
    }

    fn words(self) -> [u64; 10] {
        let (position, by_beat) = match self.position {
            SeekPosition::Frame(frame) => (frame, false),
            SeekPosition::Beat(beat) => (beat.to_bits(), true),
        };
        [
            self.stamp.generation,
            self.stamp.revision,
            self.render_revision,
            self.take_revision,
            self.seek_version,
            self.stop_version,
            self.count_in_version,
            self.count_in_frames,
            position,
            u64::from(self.playing)
                | (u64::from(by_beat) << 1)
                | (u64::from(self.count_in_enabled) << 2),
        ]
    }

    fn from_words(
        [
            generation,
            revision,
            render_revision,
            take_revision,
            seek_version,
            stop_version,
            count_in_version,
            count_in_frames,
            position,
            flags,
        ]: [u64; 10],
    ) -> Self {
        Self {
            stamp: GraphStamp {
                generation,
                revision,
            },
            render_revision,
            take_revision,
            seek_version,
            stop_version,
            count_in_version,
            count_in_frames,
            count_in_enabled: flags & 4 != 0,
            position: if flags & 2 == 0 {
                SeekPosition::Frame(position)
            } else {
                SeekPosition::Beat(f64::from_bits(position))
            },
            playing: flags & 1 != 0,
        }
    }
}

struct Shared {
    workgroup: ndms_engine::workgroup::DeviceWorkgroup,
    intent: Mailbox<10>,
    snapshot: Mailbox<20>,
    scene_clock: Mailbox<5>,
    control_alive: AtomicBool,
    accepting_graphs: AtomicBool,
    session_closed: AtomicBool,
}

/// Keep the control handle alive until the audio stream has been dropped, then reclaim on
/// the control thread. The audio endpoint and both queues are prepared by this call.
pub fn connect(renderer: Renderer, stamp: GraphStamp) -> (Control, AudioEndpoint) {
    let mut renderer = renderer;
    #[cfg(unix)]
    let audio_units = {
        let mut hosts = AudioUnitWorkgroups::default();
        hosts.replace(renderer.take_audio_units());
        hosts
    };
    let (pending_out, pending_in) = RingBuffer::new(GRAPH_QUEUE_CAPACITY);
    // One extra slot for a panic payload and one for the active graph at shutdown.
    let (retired_out, retired_in) = RingBuffer::new(GRAPH_QUEUE_CAPACITY + 2);
    let (live_control, live_audio) = live_midi::connect(&renderer);
    let (routed_midi, routed_audio) = routed_midi::connect();
    if !routed_midi::prepare(&mut renderer) {
        routed_audio.lose();
    }
    let (preview_control, preview_audio) = midi_preview::connect();
    let (mix, previews) = mix::connect(&renderer);
    let (effect_preview, effect_previews) = effect_preview::connect(&renderer);
    let graph = Graph {
        stamp,
        render_stamp: stamp,
        renderer,
        position: GraphPosition::Sample,
        listener_applied: None,
        hosted_attach: None,
        continued_from: None,
        previews,
        effect_previews,
        take_tracks: None,
        take_source: None,
        edit: None,
        layouts: Vec::new(),
    };
    let snapshot = graph.snapshot([0.0; 2], false, false, 0);
    let (session_control, session_audio) = session::connect();
    let (bus_commands, bus_audio) = bus_capture::connect();
    let (count_in_control, count_in_audio) = count_in::connect();
    let (click_control, click_audio) = click::connect();
    let intent = Intent {
        stamp,
        render_revision: stamp.revision,
        take_revision: stamp.revision,
        seek_version: 0,
        stop_version: 0,
        count_in_version: 0,
        count_in_frames: 0,
        count_in_enabled: false,
        position: SeekPosition::Frame(snapshot.position),
        playing: false,
    };
    let shared = Arc::new(Shared {
        workgroup: Default::default(),
        intent: Mailbox::new(intent.words()),
        snapshot: Mailbox::new(snapshot.words()),
        scene_clock: Mailbox::new(SceneClockReport::default().words()),
        control_alive: AtomicBool::new(true),
        accepting_graphs: AtomicBool::new(true),
        session_closed: AtomicBool::new(false),
    });
    graph.renderer.bind_device_workgroup(&shared.workgroup);
    (
        Control {
            #[cfg(unix)]
            audio_units,
            pending: pending_out,
            retired: retired_in,
            session: session_control,
            bus: bus_commands,
            count_in: count_in_control,
            click: click_control,
            device_action_request: None,
            recording_boundaries: VecDeque::with_capacity(MAX_RECORDING_SLOTS),
            live: live_control,
            routed_midi,
            midi_preview: preview_control,
            mix,
            effect_preview,
            shared: Arc::clone(&shared),
            intent,
            hosted_attach: None,
            pending_hosted_attach: None,
            listener_applied: None,
            take_tracks: None,
            take_source: None,
            edit: None,
            layouts: Vec::new(),
            rejected: 0,
            sample_rate: snapshot.sample_rate,
            cached: Cell::new(snapshot),
            scene_clock_seen: SceneClockReport::default(),
        },
        AudioEndpoint {
            pending: Some(pending_in),
            retired: retired_out,
            session: session_audio,
            bus: bus_audio,
            count_in: count_in_audio,
            click: click_audio,
            live: live_audio,
            routed_midi: routed_audio,
            midi_preview: preview_audio,
            active: Some(Box::new(graph)),
            graph_page_wait: 0,
            custom_fades_pending: true,
            shared,
            seek_version: 0,
            stop_version: 0,
            playing: false,
            faulted: false,
            scene_clock: SceneClockReport::default(),
        },
    )
}

/// The input clock, optional internal bus and Session pass share one callback boundary.
pub struct RollingCapture {
    pub bus: Option<BusCapture>,
    pub session: Option<SessionPass>,
}

/// The single producer. Prepare renderers, publish edits and reclaim graphs on this thread.
pub struct Control {
    #[cfg(unix)]
    audio_units: AudioUnitWorkgroups,
    pending: Producer<Box<Graph>>,
    retired: Consumer<Retired>,
    session: SessionControl,
    bus: bus_capture::Commands,
    count_in: count_in::Control,
    click: click::Control,
    device_action_request: Option<SessionRequestId>,
    /// The latest recording launches. Lanes that join a take can wait at the same time.
    recording_boundaries: VecDeque<(SessionRequestId, Option<SessionOutcome>)>,
    live: live_midi::LiveControl,
    routed_midi: RoutedMidiInput,
    midi_preview: midi_preview::Control,
    mix: mix::Writer,
    effect_preview: effect_preview::Writer,
    shared: Arc<Shared>,
    intent: Intent,
    hosted_attach: Option<Arc<()>>,
    pending_hosted_attach: Option<PendingHostedAttach>,
    listener_applied: Option<Arc<AtomicBool>>,
    // The track order that the next publication gives a running take.
    take_tracks: Option<(GraphStamp, TrackMap)>,
    take_source: Option<(GraphStamp, usize)>,
    edit: Option<GraphMap>,
    // The track orders of the graphs before the current one.
    layouts: Vec<live_midi::Layout>,
    rejected: u64,
    sample_rate: f64,
    cached: Cell<Snapshot>,
    scene_clock_seen: SceneClockReport,
}

impl Control {
    /// Register this stream's observer on the control thread after native startup.
    #[cfg(unix)]
    pub fn audio_workgroup_observer(&self) -> impl FnMut(Option<&str>) + Send + 'static {
        self.audio_units.observer()
    }

    /// What tracks send to the tracks that listen to them.
    pub fn routed_midi(&mut self) -> &mut RoutedMidiInput {
        &mut self.routed_midi
    }

    /// Bind one recording bus to the latest published graph. The buffer is allocated here.
    pub fn start_bus_capture(
        &mut self,
        stamp: GraphStamp,
        node: NodeId,
        capacity_frames: usize,
    ) -> Result<BusCapture, BusCaptureStartError> {
        if !self.shared.accepting_graphs.load(Acquire) {
            return Err(BusCaptureStartError::Closed);
        }
        if stamp != self.intent.stamp {
            return Err(BusCaptureStartError::Stale);
        }
        self.bus
            .start(
                &self.shared,
                self.intent.render_stamp(),
                Some((node, capacity_frames)),
                None,
            )
            .map(|capture| capture.expect("requested a bus"))
    }

    /// Arm the first rendered sample on this running graph. A retake may seek on that boundary.
    /// The acknowledgement runs on the audio thread. Return false to cancel the bus tap.
    pub fn arm_rolling_capture(
        &mut self,
        stamp: GraphStamp,
        source: Option<(NodeId, usize)>,
        retake_frame: Option<u64>,
        acknowledge: Box<dyn Fn(Option<u64>) -> bool + Send>,
    ) -> Result<Option<BusCapture>, BusCaptureStartError> {
        self.arm_rolling_take(stamp, source, retake_frame, acknowledge, false)
            .map(|take| take.bus)
    }

    /// Begin the Session pass only if the input clock accepts this same rendered sample.
    pub fn arm_rolling_take(
        &mut self,
        stamp: GraphStamp,
        source: Option<(NodeId, usize)>,
        retake_frame: Option<u64>,
        acknowledge: Box<dyn Fn(Option<u64>) -> bool + Send>,
        follow_session: bool,
    ) -> Result<RollingCapture, BusCaptureStartError> {
        if !self.shared.accepting_graphs.load(Acquire) {
            return Err(BusCaptureStartError::Closed);
        }
        if stamp != self.intent.stamp || !self.intent.playing || self.count_in_pending() {
            return Err(BusCaptureStartError::Stale);
        }
        let seek_version = self
            .intent
            .seek_version
            .wrapping_add(u64::from(retake_frame.is_some()));
        let session = follow_session
            .then(SessionRequestId::allocate)
            .transpose()
            .map_err(|_| BusCaptureStartError::IdExhausted)?;
        let capture = self.bus.start(
            &self.shared,
            self.intent.render_stamp(),
            source,
            Some(bus_capture::RollingStart {
                session: session.map(|id| (stamp, id)),
                seek_version,
                acknowledge,
                state: bus_capture::RollingState::Pending,
            }),
        )?;
        if let Some(frame) = retake_frame {
            self.seek(frame);
        }
        Ok(RollingCapture {
            bus: capture,
            session: session.map(|id| self.session.pass(id)),
        })
    }

    /// Replace the active touches for this exact graph. Missing faders return to their
    /// prepared values at the next block. A stale or invalid update changes nothing.
    pub fn preview_mix(
        &mut self,
        stamp: GraphStamp,
        values: &[(ndms_engine::MixTarget, f32)],
    ) -> bool {
        self.finish_hosted_attach();
        stamp == self.intent.stamp
            && self.shared.accepting_graphs.load(Acquire)
            && self.mix.replace(values)
    }

    pub fn clear_mix_previews(&mut self) {
        self.finish_hosted_attach();
        self.mix.replace(&[]);
    }

    /// Replace the held device controls on this exact graph. A stopped transport still
    /// sounds live notes and monitored inputs, so it takes them too.
    /// Unknown controls and out-of-range values are ignored.
    pub fn preview_effect_parameters(
        &mut self,
        stamp: GraphStamp,
        values: &[ndms_engine::EffectTouch],
    ) -> bool {
        self.finish_hosted_attach();
        if stamp != self.intent.stamp || !self.shared.accepting_graphs.load(Acquire) {
            return false;
        }
        self.effect_preview.replace(values);
        true
    }

    pub fn clear_effect_parameter_previews(&mut self) {
        self.finish_hosted_attach();
        self.effect_preview.replace(&[]);
    }

    /// Preview Arrangement MIDI on the current graph without publishing a project revision.
    pub fn preview_midi(
        &mut self,
        stamp: GraphStamp,
        preview: ndms_engine::MidiPreview,
    ) -> Result<(), PublishError> {
        if !self.shared.accepting_graphs.load(Acquire) {
            Err(PublishError::Closed)
        } else if stamp != self.intent.stamp {
            Err(PublishError::Stale)
        } else if preview.sample_rate() != self.sample_rate {
            Err(PublishError::SampleRateMismatch)
        } else if self
            .midi_preview
            .submit(self.intent.render_stamp(), preview)
        {
            Ok(())
        } else {
            Err(PublishError::Full)
        }
    }

    pub fn cancel_midi_preview(&mut self) {
        self.midi_preview.cancel();
    }

    /// False once a transport or Session request dropped the last preview.
    pub fn midi_preview_wanted(&self) -> bool {
        self.midi_preview.wanted()
    }

    pub fn midi_preview_rejected(&self) -> bool {
        self.midi_preview.rejected()
    }

    /// Keep the running take through the next publication, which must have this stamp.
    /// `tracks` starts from the graph published before it.
    pub fn carry_take(&mut self, stamp: GraphStamp, tracks: TrackMap) {
        self.take_tracks = Some((stamp, tracks));
    }

    /// The index of the track that the running take records, in the publication with this stamp.
    /// It lets a take continue on a source that was deleted and then restored.
    pub fn set_take_source(&mut self, stamp: GraphStamp, track: usize) {
        self.take_source = Some((stamp, track));
    }

    /// Queue a prepared graph. A new generation resets the transport. Rejected graphs are
    /// dropped here, and the caller can retry the same stamp with a newly prepared renderer.
    pub fn publish(&mut self, stamp: GraphStamp, renderer: Renderer) -> Result<(), PublishError> {
        self.publish_graph(stamp, renderer, GraphPosition::Sample)
    }

    /// Queue the graph of an edited project. Everything that the edit leaves alone plays on.
    /// `map` starts from the graph published before it. Use `publish` for another project, or
    /// when nothing may continue.
    pub fn publish_edit(
        &mut self,
        stamp: GraphStamp,
        renderer: Renderer,
        map: GraphMap,
    ) -> Result<(), PublishError> {
        self.publish_mapped(stamp, renderer, GraphPosition::Edit, Some(map))
    }

    fn publish_mapped(
        &mut self,
        stamp: GraphStamp,
        renderer: Renderer,
        position: GraphPosition,
        map: Option<GraphMap>,
    ) -> Result<(), PublishError> {
        self.edit = map;
        let result = self.publish_graph(stamp, renderer, position);
        self.edit = None;
        result
    }

    /// Install a different tempo map at the next block without moving the musical playhead.
    pub fn publish_preserving_beat(
        &mut self,
        stamp: GraphStamp,
        renderer: Renderer,
    ) -> Result<(), PublishError> {
        self.publish_graph(stamp, renderer, GraphPosition::Beat)
    }

    /// Install a tempo edit at the next block. The playhead keeps its sample, or its beat while a
    /// manual tempo leads over the Tempo lane before or after the edit.
    pub fn publish_tempo(
        &mut self,
        stamp: GraphStamp,
        renderer: Renderer,
    ) -> Result<(), PublishError> {
        self.publish_graph(stamp, renderer, GraphPosition::Tempo)
    }

    /// Replace a listener's temporary mix or transport on the current revision. `map` starts
    /// from the graph published before it. Without a map, only the Session goes on.
    pub fn publish_listener_preview(
        &mut self,
        stamp: GraphStamp,
        renderer: Renderer,
        map: Option<GraphMap>,
    ) -> Result<(), PublishError> {
        self.finish_hosted_attach();
        self.check_current_graph(stamp)?;
        if self.count_in_pending() {
            return Err(PublishError::Recording);
        }
        let position = if map.is_none() {
            GraphPosition::ListenerTempo
        } else {
            GraphPosition::Edit
        };
        self.edit = map;
        let applied = Some(Arc::new(AtomicBool::new(false)));
        let result = self.queue_graph(stamp, renderer, position, None, applied);
        self.edit = None;
        result
    }

    /// A listener replacement has the same stamp as its predecessor. A recorder
    /// needs the first completed block on the restored clock before it can arm.
    pub fn listener_preview_pending(&self) -> bool {
        self.listener_applied
            .as_ref()
            .is_some_and(|applied| !applied.load(Acquire))
    }

    /// A kept listener changes the revision. Its transport changes leave the
    /// launched slots intact, unlike an arbitrary project edit at the same beat. Everything else
    /// goes on along `map`, which starts from the graph published before it.
    pub fn publish_listener_tempo(
        &mut self,
        stamp: GraphStamp,
        renderer: Renderer,
        map: Option<GraphMap>,
    ) -> Result<(), PublishError> {
        if self.recording_blocks_hosted_attach() || self.count_in_pending() {
            return Err(PublishError::Recording);
        }
        self.publish_mapped(stamp, renderer, GraphPosition::ListenerTempo, map)
    }

    /// Install a tempo-only edit under the running take. Its bus and Session pass continue on the
    /// next graph from the same rendered sample. A count-in that the callback has started keeps
    /// the beats that are left and changes its speed. Everything else goes on along `map`, which
    /// starts from the graph published before it.
    pub fn publish_take_tempo(
        &mut self,
        stamp: GraphStamp,
        renderer: Renderer,
        map: Option<GraphMap>,
    ) -> Result<(), PublishError> {
        if self.count_in_pending() && !self.count_in.admit_tempo() {
            return Err(PublishError::Recording);
        }
        self.publish_mapped(stamp, renderer, GraphPosition::TakeTempo, map)
    }

    /// Install a tempo-only edit while continuing Session and the current Strata inserts.
    /// Everything else goes on along `map`, which starts from the graph published before it.
    pub fn publish_strata_tempo(
        &mut self,
        stamp: GraphStamp,
        renderer: Renderer,
        (source, effect): (GraphStamp, ndms_engine::EffectId),
        map: Option<GraphMap>,
    ) -> Result<(), PublishError> {
        if source != self.intent.stamp
            || source != self.snapshot().stamp
            || source.generation != stamp.generation
            || source.revision.checked_add(1) != Some(stamp.revision)
            || !renderer.has_strata(effect)
        {
            return Err(PublishError::Stale);
        }
        let position = GraphPosition::StrataTempo {
            source_renderer: self.intent.render_stamp(),
            effect,
        };
        self.publish_mapped(stamp, renderer, position, map)
    }

    /// Advance one presentation-only revision without touching devices or their queues.
    /// The caller must verify that the only manifest changes are device folds.
    pub fn publish_device_fold(&mut self, stamp: GraphStamp) -> Result<(), PublishError> {
        self.publish_applied_revision(stamp)
    }

    /// Advance the document revision when the live graph already has the committed state.
    /// No pending graph update or unapplied edit may be included in this revision.
    pub fn publish_applied_revision(&mut self, stamp: GraphStamp) -> Result<(), PublishError> {
        if !self.shared.accepting_graphs.load(Acquire) {
            return Err(PublishError::Closed);
        }
        if stamp.generation != self.intent.stamp.generation
            || self.intent.stamp.revision.checked_add(1) != Some(stamp.revision)
        {
            return Err(PublishError::Stale);
        }
        self.clear_effect_parameter_previews();
        self.hosted_attach = None;
        self.intent.stamp = stamp;
        self.shared.intent.write(self.intent.words());
        Ok(())
    }

    pub fn request_hosted_attach(
        &mut self,
        stamp: GraphStamp,
    ) -> Result<HostedAttachRequest, PublishError> {
        self.finish_hosted_attach();
        self.check_current_graph(stamp)?;
        let identity = Arc::new(());
        self.hosted_attach = Some(identity.clone());
        Ok(HostedAttachRequest {
            stamp,
            identity,
            deadline: None,
        })
    }

    pub fn publish_hosted_attach(
        &mut self,
        request: HostedAttachRequest,
        renderer: Renderer,
    ) -> Result<HostedAttachReceipt, PublishError> {
        if !self
            .hosted_attach
            .as_ref()
            .is_some_and(|pending| Arc::ptr_eq(pending, &request.identity))
        {
            return Err(PublishError::Stale);
        }
        self.hosted_attach = None;
        self.check_current_graph(request.stamp)?;
        let receipt = HostedAttachReceipt {
            claim: Arc::new(AttachClaim {
                outcome: AtomicU8::new(ATTACH_PENDING),
                deadline: request.deadline,
            }),
            shared: Arc::clone(&self.shared),
        };
        self.queue_graph(
            request.stamp,
            renderer,
            GraphPosition::Sample,
            Some(receipt.clone()),
            None,
        )?;
        Ok(receipt)
    }

    fn finish_hosted_attach(&mut self) {
        if let Some(outcome) = self
            .pending_hosted_attach
            .as_ref()
            .and_then(|pending| pending.receipt.outcome())
        {
            let pending = self
                .pending_hosted_attach
                .take()
                .expect("hosted attach receipt");
            #[cfg(unix)]
            self.audio_units
                .finish_attach(outcome == HostedAttachOutcome::Applied);
            if outcome == HostedAttachOutcome::Applied {
                self.live.receipts = pending.controllers;
            } else if outcome == HostedAttachOutcome::Rejected {
                self.rejected = self.rejected.saturating_add(1);
            }
        }
    }

    /// Whether a recording request or capture must finish before a hosted attach.
    pub fn recording_blocks_hosted_attach(&self) -> bool {
        self.bus.has_active_capture()
            || self.session.has_active_pass()
            || self
                .recording_boundaries
                .iter()
                .any(|(_, outcome)| outcome.is_none())
    }

    fn check_current_graph(&self, stamp: GraphStamp) -> Result<(), PublishError> {
        if !self.shared.accepting_graphs.load(Acquire) {
            return Err(PublishError::Closed);
        }
        if stamp != self.intent.stamp
            || stamp != self.snapshot().stamp
            || self.pending.slots() != GRAPH_QUEUE_CAPACITY
            || self.pending_hosted_attach.is_some()
        {
            return Err(PublishError::Stale);
        }
        if self.recording_blocks_hosted_attach() {
            return Err(PublishError::Recording);
        }
        Ok(())
    }

    fn publish_graph(
        &mut self,
        stamp: GraphStamp,
        renderer: Renderer,
        position: GraphPosition,
    ) -> Result<(), PublishError> {
        if stamp <= self.intent.stamp {
            self.rejected = self.rejected.saturating_add(1);
            return Err(if self.shared.accepting_graphs.load(Acquire) {
                PublishError::Stale
            } else {
                PublishError::Closed
            });
        }
        self.queue_graph(stamp, renderer, position, None, None)
    }

    /// Keep the way from every earlier track order to the next one, for live input that was
    /// addressed before an edit.
    fn follow_layout(&mut self) {
        let Some(edit) = &self.edit else {
            self.layouts.clear();
            return;
        };
        let tracks = edit.tracks();
        if tracks.is_identity() {
            return;
        }
        for layout in &mut self.layouts {
            layout.tracks = layout.tracks.then(tracks);
        }
        self.layouts.push(live_midi::Layout {
            until: self.intent.stamp.revision,
            tracks: tracks.clone(),
        });
    }

    fn queue_graph(
        &mut self,
        stamp: GraphStamp,
        renderer: Renderer,
        position: GraphPosition,
        hosted_attach: Option<HostedAttachReceipt>,
        listener_applied: Option<Arc<AtomicBool>>,
    ) -> Result<(), PublishError> {
        let take_tracks = self
            .take_tracks
            .take()
            .filter(|(carried, _)| *carried == stamp)
            .map(|(_, tracks)| tracks);
        let take_source = (self.take_source.take())
            .filter(|(carried, _)| *carried == stamp)
            .map(|(_, track)| track);
        let carries_take = take_tracks.is_some() || matches!(position, GraphPosition::TakeTempo);
        let result = if !self.shared.accepting_graphs.load(Acquire) {
            Err(PublishError::Closed)
        } else if renderer.sample_rate() != self.sample_rate {
            Err(PublishError::SampleRateMismatch)
        } else if self.pending.slots() == 0 {
            Err(PublishError::Full)
        } else {
            if hosted_attach.is_none() {
                self.follow_layout();
            }
            let slot = self.pending.write_chunk_uninit(1).expect("a free slot");
            let mut renderer = renderer;
            routed_midi::prepare(&mut renderer);
            renderer.bind_device_workgroup(&self.shared.workgroup);
            let controllers = renderer.controller_receipts();
            let (previews, effect_previews) = if hosted_attach.is_some() {
                (self.mix.previews(), self.effect_preview.previews())
            } else {
                let (mix, previews) = mix::connect(&renderer);
                let (effect_preview, effect_previews) = effect_preview::connect(&renderer);
                self.mix = mix;
                self.effect_preview = effect_preview;
                (previews, effect_previews)
            };
            let render_stamp = if hosted_attach.is_some() {
                self.intent.render_stamp()
            } else {
                stamp
            };
            #[cfg(unix)]
            if hosted_attach.is_some() {
                self.audio_units.stage(renderer.take_audio_units());
            } else {
                self.audio_units.replace(renderer.take_audio_units());
            }
            slot.fill_from_iter([Box::new(Graph {
                stamp,
                render_stamp,
                renderer,
                position,
                listener_applied: listener_applied.clone(),
                hosted_attach: hosted_attach
                    .as_ref()
                    .map(|receipt| Arc::clone(&receipt.claim)),
                continued_from: None,
                layouts: self.layouts.clone(),
                previews,
                effect_previews,
                take_tracks,
                take_source,
                edit: self.edit.take(),
            })]);
            if let Some(receipt) = hosted_attach {
                self.pending_hosted_attach = Some(PendingHostedAttach {
                    receipt,
                    controllers,
                });
                return Ok(());
            }
            self.pending_hosted_attach = None;
            self.listener_applied = listener_applied;
            self.live.receipts = controllers;
            Ok(())
        };

        match result {
            Ok(()) => {
                self.hosted_attach = None;
                self.midi_preview.cancel();
                let changed_generation = stamp.generation != self.intent.stamp.generation;
                self.intent.stamp = stamp;
                self.intent.render_revision = stamp.revision;
                if changed_generation || !carries_take {
                    self.intent.take_revision = stamp.revision;
                }
                if changed_generation {
                    self.stop();
                } else {
                    self.shared.intent.write(self.intent.words());
                }
            }
            Err(_) => self.rejected = self.rejected.saturating_add(1),
        }
        result
    }

    /// Submit an atomic group of offset-zero events for the current graph and playhead.
    /// Earlier revisions may submit key releases for presses continued into the current graph.
    pub fn enqueue_live_midi(
        &mut self,
        stamp: GraphStamp,
        events: &[ndms_engine::LiveMidiEvent],
    ) -> Result<(), LiveMidiSubmitError> {
        let continued_release = stamp.generation == self.intent.stamp.generation
            && stamp.revision < self.intent.stamp.revision
            && !events.is_empty()
            && events.iter().all(|event| event.is_key_release());
        let result = if !self.shared.accepting_graphs.load(Acquire) {
            Err(LiveMidiSubmitError::Closed)
        } else if stamp != self.intent.stamp && !continued_release {
            Err(LiveMidiSubmitError::Stale)
        } else {
            self.live
                .enqueue(stamp, self.intent.seek_version, !continued_release, events)
        };
        if result.is_err() {
            self.live.reject();
        }
        result
    }

    pub fn delivered_controller(&self, track: usize, controller: u8) -> Option<f32> {
        self.controller_receipts()?.get(track, controller)
    }

    /// Where a hand left the mod wheel of a track since the last call on this graph.
    pub fn take_mod_wheel(&self, stamp: GraphStamp, track: usize) -> Option<f32> {
        self.snapshot_for(stamp)?;
        self.controller_receipts()?.take_mod_wheel(track)
    }

    /// Live keys held on the current graph, excluding scheduled notes and release tails.
    pub fn pressed_pitches(&self, stamp: GraphStamp, track: usize) -> u128 {
        if !self
            .snapshot_for(stamp)
            .is_some_and(|snapshot| !snapshot.faulted && !snapshot.render_faulted)
        {
            return 0;
        }
        self.controller_receipts()
            .map_or(0, |receipts| receipts.pressed_pitches(track))
    }

    fn controller_receipts(&self) -> Option<&ndms_engine::ControllerReceipts> {
        if let Some(pending) = &self.pending_hosted_attach
            && pending.receipt.outcome() == Some(HostedAttachOutcome::Applied)
        {
            return pending.controllers.as_deref();
        }
        self.live.receipts.as_deref()
    }

    pub fn live_midi_stats(&self) -> LiveMidiStats {
        self.live.stats()
    }

    /// Loop one meter pattern while the current graph's transport is stopped.
    pub fn preview_click(&mut self, generation: u64, pattern: Option<ClickPreview>) -> bool {
        if pattern.is_some_and(|pattern| {
            generation != self.intent.stamp.generation
                || self.intent.playing
                || !self.shared.accepting_graphs.load(Acquire)
                || !pattern.valid()
        }) {
            return false;
        }
        self.click.preview(generation, pattern);
        true
    }

    /// Set the device click destination and gain on the next callback, including after graph replacement.
    pub fn set_click_output(&mut self, destination: ndms_engine::ClickDestination, gain: f32) {
        self.click.set_output(destination, gain);
    }

    pub fn click_preview_requested(&self) -> bool {
        self.click.requested()
    }

    pub fn click_preview_step(&self) -> Option<u32> {
        self.click.step()
    }

    /// Queue already-decoded sounds. Replaced samples are reclaimed on this thread.
    pub fn set_click_sounds(&mut self, sounds: ndms_engine::ClickSounds) -> bool {
        self.shared.accepting_graphs.load(Acquire) && self.click.set_sounds(sounds)
    }

    pub fn play(&mut self) {
        self.click.preview(0, None);
        self.intent.playing = true;
        self.intent.count_in_enabled = false;
        self.shared.intent.write(self.intent.words());
    }

    /// Play after rendering a one-shot count-in from the current transport position.
    /// A zero-length count-in starts ordinary playback without invoking the mixer.
    pub fn play_after_count_in(
        &mut self,
        frames: u64,
        mixer: Box<CountInMixer>,
    ) -> Result<(), CountInError> {
        if !self.shared.accepting_graphs.load(Acquire) {
            return Err(CountInError::Closed);
        }
        if frames == 0 {
            self.play();
            return Ok(());
        }
        self.schedule_count_in(frames.into(), mixer, None)
    }

    /// Seek and count in on the matching Arrangement graph before the first recording sample.
    pub fn play_after_arrangement_count_in(
        &mut self,
        stamp: GraphStamp,
        frame: u64,
        clock: impl Into<CountInClock>,
        mixer: Box<CountInMixer>,
    ) -> Result<(), CountInError> {
        self.arm_arrangement_take(stamp, frame, clock, mixer, false)
            .map(|_| ())
    }

    /// Open a Session pass at the first Arrangement sample, after the count-in.
    pub fn arm_arrangement_take(
        &mut self,
        stamp: GraphStamp,
        frame: u64,
        clock: impl Into<CountInClock>,
        mixer: Box<CountInMixer>,
        follow_session: bool,
    ) -> Result<Option<SessionPass>, CountInError> {
        if stamp != self.intent.stamp {
            return Err(CountInError::Stale);
        }
        let session = follow_session
            .then(SessionRequestId::allocate)
            .transpose()
            .map_err(|_| CountInError::IdExhausted)?;
        self.schedule_count_in(
            clock.into(),
            mixer,
            Some(count_in::Boundary {
                stamp: self.intent.render_stamp(),
                frame,
                start: count_in::Start::Arrangement {
                    pass: session.map(|id| ((stamp, id), frame)),
                    loops: false,
                },
            }),
        )?;
        Ok(session.map(|id| self.session.pass(id)))
    }

    /// Queue an empty Session recording on the first playback sample after the count-in.
    /// A zero-length prefix still calls the mixer once to open the capture clock.
    /// The mixer writes a unity-gain click to Main scratch for routing by the renderer.
    pub fn play_after_session_count_in(
        &mut self,
        stamp: GraphStamp,
        frame: u64,
        slot: (usize, usize),
        clock: impl Into<CountInClock>,
        mixer: Box<CountInMixer>,
    ) -> Result<(), CountInError> {
        if stamp != self.intent.stamp {
            return Err(CountInError::Stale);
        }
        self.schedule_count_in(
            clock.into(),
            mixer,
            Some(count_in::Boundary {
                stamp: self.intent.render_stamp(),
                frame,
                start: count_in::Start::Slot(slot.0, slot.1),
            }),
        )
    }

    fn schedule_count_in(
        &mut self,
        clock: CountInClock,
        mixer: Box<CountInMixer>,
        boundary: Option<count_in::Boundary>,
    ) -> Result<(), CountInError> {
        if !self.shared.accepting_graphs.load(Acquire) {
            return Err(CountInError::Closed);
        }
        let version = self.intent.count_in_version.wrapping_add(1);
        let frames = clock.frames();
        self.count_in.request(version, clock, mixer, boundary)?;
        if let Some(boundary) =
            boundary.filter(|b| matches!(b.start, count_in::Start::Arrangement { .. }))
        {
            self.intent.position = SeekPosition::Frame(boundary.frame);
            self.intent.seek_version = self.intent.seek_version.wrapping_add(1);
        }
        self.midi_preview.cancel();
        self.click.preview(0, None);
        self.intent.count_in_version = version;
        self.intent.count_in_frames = frames;
        self.intent.count_in_enabled = true;
        self.intent.playing = true;
        self.shared.intent.write(self.intent.words());
        Ok(())
    }

    /// Return the remaining count-in frames, including requests awaiting the next callback.
    pub fn count_in_remaining(&self) -> u64 {
        if !self.intent.count_in_enabled || !self.shared.accepting_graphs.load(Acquire) {
            return 0;
        }
        self.count_in
            .remaining(self.intent.count_in_version, self.intent.count_in_frames)
    }

    /// A count-in may also be pending when its duration is zero.
    pub fn count_in_pending(&self) -> bool {
        self.intent.count_in_enabled
            && self.shared.accepting_graphs.load(Acquire)
            && self.count_in.pending(self.intent.count_in_version)
    }

    /// End every voice where the playhead stands, after the release of a key was lost.
    pub fn release_voices(&mut self) {
        let position = self.snapshot().position;
        if self.intent.playing {
            self.seek(position);
        } else {
            self.stop_at(position);
        }
    }

    /// Stop and rewind at the next block boundary, even when the graph queue is full.
    pub fn stop(&mut self) {
        self.stop_at(0);
    }

    pub fn stop_at(&mut self, frame: u64) {
        self.stop_at_position(SeekPosition::Frame(frame));
    }

    pub fn stop_at_beat(&mut self, beat: f64) {
        self.stop_at_position(SeekPosition::Beat(beat));
    }

    fn stop_at_position(&mut self, position: SeekPosition) {
        self.intent.playing = false;
        self.intent.stop_version = self.intent.seek_version.wrapping_add(1);
        self.click.preview(0, None);
        self.set_seek(position);
    }

    pub fn seek(&mut self, frame: u64) {
        self.set_seek(SeekPosition::Frame(frame));
    }

    /// Resolve the requested beat after all queued graph changes at the callback boundary.
    pub fn seek_beat(&mut self, beat: f64) {
        self.set_seek(SeekPosition::Beat(beat));
    }

    /// End every voice where the transport is, because a live release was lost.
    pub fn release_live_voices(&mut self) {
        let snapshot = self.snapshot();
        if !snapshot.playing {
            // A resting transport moves under held keys. Only a stop ends them.
            self.intent.stop_version = self.intent.seek_version.wrapping_add(1);
        }
        self.seek(snapshot.position);
    }

    fn set_seek(&mut self, position: SeekPosition) {
        self.clear_effect_parameter_previews();
        if self.count_in_pending() {
            self.intent.playing = false;
        }
        self.intent.count_in_enabled = false;
        self.intent.position = position;
        self.intent.seek_version = self.intent.seek_version.wrapping_add(1);
        self.shared.intent.write(self.intent.words());
    }

    pub fn queue_scene(
        &mut self,
        stamp: GraphStamp,
        scene: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.request_session_playback(stamp, SessionPlayback::QueueScene(scene), None)
    }

    pub fn queue_landing_scene(
        &mut self,
        stamp: GraphStamp,
        scene: usize,
        quantum: Option<f64>,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session(stamp, SessionCommand::QueueLandingScene { scene, quantum })
    }

    pub fn queue_slot_immediate(
        &mut self,
        stamp: GraphStamp,
        track: usize,
        scene: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session(stamp, SessionCommand::QueueSlotImmediate { track, scene })
    }

    /// Queue the empty recording slot at the next launch quantum, or at the next callback.
    /// The callback picks the frame and reports it in the outcome. The frame counts on
    /// through song loops, like `position + looped_frames`.
    pub fn queue_recording_boundary(
        &mut self,
        stamp: GraphStamp,
        track: usize,
        scene: usize,
        quantized: bool,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.queue_recording_boundaries(stamp, &[(track, scene)], quantized)
    }

    pub fn queue_recording_boundaries(
        &mut self,
        stamp: GraphStamp,
        slots: &[(usize, usize)],
        quantized: bool,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        let id = self.submit_session(
            stamp,
            SessionCommand::QueueRecordingBoundary {
                slots: session::RecordingSlots::new(slots)?,
                quantized,
            },
        )?;
        if self.recording_boundaries.len() == MAX_RECORDING_SLOTS {
            // The request queue is shorter, so the oldest entry has its outcome.
            self.recording_boundaries.pop_front();
        }
        self.recording_boundaries.push_back((id, None));
        Ok(id)
    }

    pub fn cancel_recording_boundaries(
        &mut self,
        stamp: GraphStamp,
        slots: &[(usize, usize)],
    ) -> Result<SessionRequestId, SessionSubmitError> {
        if let &[(track, scene)] = slots {
            return self.cancel_slot_if_pending(stamp, track, scene);
        }
        self.submit_session(
            stamp,
            SessionCommand::CancelRecordingBoundaries(session::RecordingSlots::new(slots)?),
        )
    }

    pub fn recording_boundary_outcome(&self, id: SessionRequestId) -> Option<SessionOutcome> {
        let (_, outcome) = self
            .recording_boundaries
            .iter()
            .find(|(request, _)| *request == id)?;
        *outcome
    }

    pub fn cancel_scene(
        &mut self,
        stamp: GraphStamp,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session(stamp, SessionCommand::CancelScene(None))
    }

    /// Cancel only if this scene is still pending when the callback dispatches the request.
    pub fn cancel_scene_if_pending(
        &mut self,
        stamp: GraphStamp,
        scene: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session(stamp, SessionCommand::CancelScene(Some(scene)))
    }

    pub fn return_to_arrangement(
        &mut self,
        stamp: GraphStamp,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.request_session_playback(stamp, SessionPlayback::ReturnToArrangement, None)
    }

    /// Return one track at the callback boundary while preserving the global playback mode.
    pub fn return_track_to_arrangement(
        &mut self,
        stamp: GraphStamp,
        track: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.request_session_playback(
            stamp,
            SessionPlayback::ReturnTrackToArrangement(track),
            None,
        )
    }

    pub fn queue_slot(
        &mut self,
        stamp: GraphStamp,
        track: usize,
        scene: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session(stamp, SessionCommand::QueueSlot { track, scene })
    }

    pub fn toggle_slot(
        &mut self,
        stamp: GraphStamp,
        track: usize,
        scene: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session(stamp, SessionCommand::ToggleSlot { track, scene })
    }

    pub fn queue_slot_group(
        &mut self,
        stamp: GraphStamp,
        group: usize,
        scene: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session(stamp, SessionCommand::QueueSlotGroup { group, scene })
    }

    /// A confirmed script must still match the observed Session at the callback boundary.
    pub fn request_session_playback(
        &mut self,
        stamp: GraphStamp,
        action: SessionPlayback,
        reviewed_loss: Option<u64>,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        if let Some(loss) = reviewed_loss
            && (!self.session.events_current(loss)
                || self.count_in_pending()
                || matches!(
                    action,
                    SessionPlayback::CancelSceneIfPending { revision: None, .. }
                        | SessionPlayback::CancelSlotIfPending { revision: None, .. }
                ))
        {
            return Err(SessionSubmitError::Stale);
        }
        self.submit_session_request(stamp, SessionCommand::Playback(action), reviewed_loss)
    }

    /// Drain all receipts first. A later stop or cancellation can withdraw the last launch.
    pub fn play_after_group_launch(&mut self, stamp: GraphStamp) -> bool {
        let Some((accepted, seek)) = self.session.take_launch_start() else {
            return false;
        };
        if self.intent.playing
            || self.intent.stamp != stamp
            || !self.intent.renders(accepted)
            || self.intent.seek_version != seek
            || !self.shared.accepting_graphs.load(Acquire)
        {
            return false;
        }
        self.play();
        true
    }

    pub fn queue_slot_with_velocity(
        &mut self,
        stamp: GraphStamp,
        track: usize,
        scene: usize,
        velocity: f32,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.request_session_playback(
            stamp,
            SessionPlayback::QueueSlotWithVelocity {
                track,
                scene,
                velocity,
            },
            None,
        )
    }

    pub fn cancel_slot(
        &mut self,
        stamp: GraphStamp,
        track: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session(stamp, SessionCommand::CancelSlot(track))
    }

    /// Cancel launches still pending for the named row on this track and its group descendants.
    /// The callback applies the cancellation as a single request with one receipt.
    pub fn cancel_slot_if_pending(
        &mut self,
        stamp: GraphStamp,
        track: usize,
        scene: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.request_session_playback(
            stamp,
            SessionPlayback::CancelSlotIfPending {
                track,
                scene,
                revision: None,
            },
            None,
        )
    }

    pub fn release_slot(
        &mut self,
        stamp: GraphStamp,
        track: usize,
        scene: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.request_session_playback(stamp, SessionPlayback::ReleaseSlot { track, scene }, None)
    }

    pub fn stop_slot(
        &mut self,
        stamp: GraphStamp,
        track: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.request_session_playback(stamp, SessionPlayback::StopSlot(track), None)
    }

    pub fn stop_slot_group(
        &mut self,
        stamp: GraphStamp,
        group: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session(stamp, SessionCommand::StopSlotGroup(group))
    }

    pub fn stop_scene(
        &mut self,
        stamp: GraphStamp,
        scene: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.request_session_playback(stamp, SessionPlayback::StopScene(scene), None)
    }

    pub fn stop_all_session(
        &mut self,
        stamp: GraphStamp,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.request_session_playback(stamp, SessionPlayback::StopAllSession, None)
    }

    /// The callback publishes one pass boundary before its active slots and any later changes.
    pub fn start_session_pass(
        &mut self,
        stamp: GraphStamp,
    ) -> Result<SessionPass, SessionSubmitError> {
        let id = self.submit_session(stamp, SessionCommand::StartPass)?;
        Ok(self.session.pass(id))
    }

    /// Report currently active slots and a trailing completion marker.
    pub fn capture_active_slots(
        &mut self,
        stamp: GraphStamp,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session(stamp, SessionCommand::CaptureActiveSlots)
    }

    /// Capture all currently playing Session slots at one callback boundary.
    pub fn snapshot_active_scene(
        &mut self,
        stamp: GraphStamp,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session(stamp, SessionCommand::SnapshotActiveScene)
    }

    /// Capture active and cancellable Session launches at the same callback boundary.
    pub fn snapshot_session_launches(
        &mut self,
        stamp: GraphStamp,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session(stamp, SessionCommand::SnapshotLaunches)
    }

    /// Request one track's slot state at the callback boundary.
    pub fn read_slot(
        &mut self,
        stamp: GraphStamp,
        track: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session(stamp, SessionCommand::ReadSlot(track))
    }

    /// Read a slot for display. When the callback is late, frames of the interface would fill the
    /// queue, so half of it stays free for the musician's requests.
    pub fn observe_slot(
        &mut self,
        stamp: GraphStamp,
        track: usize,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        if self.session.half_full() {
            return Err(SessionSubmitError::Full);
        }
        self.read_slot(stamp, track)
    }

    /// Run one built-in action at the next graph boundary. Poll its Session receipt for the result.
    pub fn submit_device_action(
        &mut self,
        stamp: GraphStamp,
        action: ndms_engine::BuiltinDeviceAction,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        if self.device_action_request.is_some() {
            return Err(SessionSubmitError::Full);
        }
        let id = self.submit_session(stamp, SessionCommand::DeviceAction(action))?;
        self.device_action_request = Some(id);
        Ok(id)
    }

    pub fn device_action_permit(&self, id: SessionRequestId) -> DeviceActionPermit {
        self.session.device_action_permit(id)
    }

    pub fn cancel_device_action(&mut self, id: SessionRequestId) {
        drop(self.device_action_permit(id));
    }

    fn submit_session(
        &mut self,
        stamp: GraphStamp,
        command: SessionCommand,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        self.submit_session_request(stamp, command, None)
    }

    fn submit_session_request(
        &mut self,
        stamp: GraphStamp,
        command: SessionCommand,
        reviewed_loss: Option<u64>,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        if !self.shared.accepting_graphs.load(Acquire) {
            return Err(SessionSubmitError::Closed);
        }
        if stamp != self.intent.stamp {
            return Err(SessionSubmitError::Stale);
        }
        if command.interrupts_midi_preview() {
            self.midi_preview.cancel();
        }
        self.session
            .submit(stamp, self.intent.seek_version, command, reviewed_loss)
    }

    /// Every accepted request produces one receipt. Drain receipts to make room for new requests.
    pub fn poll_session_receipt(&mut self) -> Option<SessionReceipt> {
        let receipt = self
            .session
            .receipt(self.shared.session_closed.load(Acquire))?;
        if self.device_action_request == Some(receipt.id) {
            self.device_action_request = None;
        }
        if let Some((_, outcome)) = self
            .recording_boundaries
            .iter_mut()
            .find(|(id, _)| *id == receipt.id)
        {
            *outcome = Some(receipt.outcome);
        }
        Some(receipt)
    }

    pub fn poll_session_event(&mut self) -> Option<SessionEvent> {
        self.session.event()
    }

    /// A nonzero increase means the event stream lost transitions or discontinuities.
    pub fn session_event_loss(&self) -> u64 {
        self.session.event_loss()
    }

    /// Stamp accepted by new requests, including a graph waiting for its first callback.
    pub fn requested_stamp(&self) -> GraphStamp {
        self.intent.stamp
    }

    pub fn snapshot_for(&self, stamp: GraphStamp) -> Option<Snapshot> {
        let snapshot = self.snapshot();
        (self.intent.stamp == stamp && snapshot.stamp == stamp && !snapshot.closed)
            .then_some(snapshot)
    }

    /// Return the latest complete audio block, or the previous one during an update.
    pub fn snapshot(&self) -> Snapshot {
        let mut snapshot = self.cached.get();
        let closed = self.shared.session_closed.load(Acquire);
        if let Some(words) = self.shared.snapshot.read() {
            snapshot.update_from_words(words);
            self.cached.set(snapshot);
        }
        if self.intent.renders(snapshot.stamp) {
            snapshot.stamp = self.intent.stamp;
        }
        snapshot.closed = closed;
        if closed {
            snapshot.playing = false;
            snapshot.peak = [0.0; 2];
            snapshot.pending_scene = None;
            snapshot.active_scene = None;
            snapshot.pending_scene_frame = None;
            snapshot.session_audio_available = false;
            snapshot.session_available = false;
            snapshot.session_slots_active = false;
            snapshot.arrangement_active = false;
            snapshot.scene_readiness = Err(SceneError::Unavailable);
            snapshot.session_beat = 0.0;
            snapshot.session_bpm = 0.0;
            snapshot.session_meter = None;
            snapshot.session_recording_position = None;
            snapshot.hosted_unavailable = snapshot.hosted_insert_count;
            snapshot.hosted_callback_exceeds_pipeline = false;
        }
        snapshot.rejected = self.rejected;
        snapshot.session_event_loss = self.session.event_loss();
        snapshot
    }

    /// Read what launched scenes set since the last read. A scene takes effect at its launch
    /// boundary, or at once on a stopped transport. A cancelled launch reports nothing.
    pub fn take_scene_clock(&mut self) -> Option<SceneClock> {
        let report = SceneClockReport::from_words(self.shared.scene_clock.read()?);
        let clock = report.since(std::mem::replace(&mut self.scene_clock_seen, report));
        (clock != SceneClock::default() && report.generation == self.intent.stamp.generation)
            .then_some(clock)
    }

    /// Destroy returned graphs on the control thread and report how many were dropped.
    pub fn reclaim(&mut self) -> usize {
        self.reclaim_with(drop)
    }

    /// The graph that a closed endpoint was playing. Later graphs that it never played are dropped.
    pub fn take_closed_graph(&mut self) -> Option<(GraphStamp, Renderer)> {
        let mut closed = None;
        self.reclaim_with(|graph| closed = Some(graph));
        closed
            .filter(|graph| !graph.renderer.faulted())
            .map(|graph| (graph.stamp, graph.renderer))
    }

    fn reclaim_with(&mut self, closed: impl FnOnce(Box<Graph>)) -> usize {
        let mut closed = Some(closed);
        self.finish_hosted_attach();
        self.bus.reclaim();
        self.count_in.reclaim();
        self.midi_preview.reclaim();
        let mut count = 0;
        while let Ok(retired) = self.retired.pop() {
            match retired {
                Retired::Graph(graph) => {
                    drop(graph);
                    count += 1;
                }
                Retired::Closed {
                    graph,
                    mut pending,
                    midi_batch,
                } => {
                    #[cfg(unix)]
                    self.audio_units.replace(Vec::new());
                    // A publication racing with close can still be in the queue.
                    // Its workers must also be joined here on the control thread.
                    while let Ok(queued) = pending.pop() {
                        drop(queued);
                        count += 1;
                    }
                    count += usize::from(graph.is_some());
                    if let Some(graph) = graph
                        && let Some(closed) = closed.take()
                    {
                        closed(graph);
                    }
                    drop(midi_batch);
                }
                Retired::Panic(payload) => drop(payload),
                Retired::Custom(runtime) => drop(runtime),
            }
        }
        count
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        self.bus.close();
        self.shared.control_alive.store(false, Release);
    }
}

/// Single consumer owned by the audio callback. Move it to the device before playback.
pub struct AudioEndpoint {
    pending: Option<Consumer<Box<Graph>>>,
    retired: Producer<Retired>,
    session: SessionAudio,
    bus: bus_capture::Audio,
    count_in: count_in::Audio,
    click: click::Audio,
    live: live_midi::LiveAudio,
    routed_midi: routed_midi::Audio,
    midi_preview: midi_preview::Audio,
    active: Option<Box<Graph>>,
    graph_page_wait: u8,
    custom_fades_pending: bool,
    shared: Arc<Shared>,
    seek_version: u64,
    stop_version: u64,
    playing: bool,
    faulted: bool,
    scene_clock: SceneClockReport,
}

impl AudioEndpoint {
    /// Capture on the control thread before starting the output callback.
    pub fn device_workgroup(&self) -> ndms_engine::workgroup::DeviceWorkgroup {
        self.shared.workgroup.clone()
    }

    /// Wait for direct hosted effects in the active graph between whole-tile simulated callbacks.
    #[doc(hidden)]
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub fn wait_for_pending_hosted_insert_wet(
        &mut self,
        deadline: std::time::Instant,
    ) -> Result<(), String> {
        if let Some(graph) = &mut self.active {
            graph
                .renderer
                .wait_for_pending_hosted_insert_wet(deadline)?;
        }
        Ok(())
    }

    /// Let the look-ahead worker finish between callbacks that follow no clock.
    #[doc(hidden)]
    pub fn settle_ahead(&mut self) {
        if let Some(graph) = &mut self.active {
            graph.renderer.settle_ahead();
        }
    }

    pub fn process(&mut self, output: &mut [[f32; 2]]) {
        self.begin_block(output.len());
        let hybrid_began = self.begin_hybrid_callback(output.len());
        let mut peak = [0.0; 2];
        self.render_frames(output, None, &mut peak, &mut None, None);
        if self.faulted {
            output.fill([0.0; 2]);
            peak = [0.0; 2];
        }
        self.end_block(peak, output.len(), hybrid_began);
    }

    pub fn process_interleaved(&mut self, output: &mut [f32], channels: usize) {
        self.process_interleaved_with(output, channels, |sample| sample);
    }

    /// The converter runs in the audio callback and must be realtime-safe.
    /// Mono averages the stereo pair. Other layouts receive the pair in channels 0 and 1.
    pub fn process_interleaved_with<T: Copy>(
        &mut self,
        output: &mut [T],
        channels: usize,
        convert: impl FnMut(f32) -> T,
    ) {
        self.process_device(output, channels, None, convert, None, None);
    }

    /// The hook sees the stereo mix before device conversion, including while transport is stopped.
    /// Count-in and playback segments are reported separately when they share a callback.
    /// It runs on the callback thread and must avoid blocking, allocation, and deallocation.
    pub fn process_interleaved_with_monitor<T: Copy>(
        &mut self,
        output: &mut [T],
        channels: usize,
        convert: impl FnMut(f32) -> T,
        mut monitor: impl FnMut(GraphStamp, u64, bool, &mut [[f32; 2]]),
    ) {
        self.process_device(output, channels, None, convert, Some(&mut monitor), None);
    }

    /// Render Main and Cue in one pass. Repeated indices within a bus select mono.
    /// Input monitoring and browser previews use Main. The metronome keeps its own route.
    pub fn process_interleaved_with_cue<T: Copy>(
        &mut self,
        output: &mut [T],
        channels: usize,
        routes: [usize; 4],
        convert: impl FnMut(f32) -> T,
        monitor: impl FnMut(GraphStamp, u64, bool, &mut [[f32; 2]]),
    ) {
        self.process_interleaved_with_device_monitor(
            output,
            channels,
            Some(routes),
            convert,
            monitor,
            None,
        );
    }

    /// Route an approved physical input through its track before the device mix hook.
    pub fn process_interleaved_with_device_monitor<T: Copy>(
        &mut self,
        output: &mut [T],
        channels: usize,
        routes: Option<[usize; 4]>,
        convert: impl FnMut(f32) -> T,
        mut monitor: impl FnMut(GraphStamp, u64, bool, &mut [[f32; 2]]),
        track_monitor: Option<DeviceTrackMonitor<'_>>,
    ) {
        self.process_device(
            output,
            channels,
            routes,
            convert,
            Some(&mut monitor),
            track_monitor,
        );
    }

    fn process_device<T: Copy>(
        &mut self,
        output: &mut [T],
        channels: usize,
        routes: Option<[usize; 4]>,
        convert: impl FnMut(f32) -> T,
        monitor: Option<&mut MonitorHook<'_>>,
        track_monitor: Option<DeviceTrackMonitor<'_>>,
    ) {
        self.begin_device_callback(output, channels, routes).render(
            convert,
            monitor,
            track_monitor,
        );
    }

    /// Consume transport commands before the device reads inputs published before those commands.
    pub fn begin_device_callback<'a, T>(
        &'a mut self,
        output: &'a mut [T],
        channels: usize,
        routes: Option<[usize; 4]>,
    ) -> DeviceCallback<'a, T> {
        let routes = match routes {
            Some([l, r, cl, cr]) => DeviceOutputs {
                main: [l, r],
                cue: Some([cl, cr]),
            },
            None => DeviceOutputs {
                main: [0, usize::from(channels > 1)],
                cue: None,
            },
        };
        self.begin_routed_device_callback(output, channels, routes)
    }

    /// Select both output buses before rendering, including a lone Main with no Cue.
    pub fn begin_routed_device_callback<'a, T>(
        &'a mut self,
        output: &'a mut [T],
        channels: usize,
        routes: DeviceOutputs,
    ) -> DeviceCallback<'a, T> {
        let valid = routes.valid(channels);
        if valid {
            self.begin_block(output.len().checked_div(channels).unwrap_or(0));
        }
        DeviceCallback {
            endpoint: self,
            output,
            channels,
            routes,
            valid,
        }
    }

    fn render_device<T: Copy>(
        &mut self,
        output: &mut [T],
        channels: usize,
        routes: DeviceOutputs,
        mut convert: impl FnMut(f32) -> T,
        mut monitor: Option<&mut MonitorHook<'_>>,
        mut track_monitor: Option<&mut MonitorSource<'_>>,
    ) {
        let callback_frames = output.len().checked_div(channels).unwrap_or(0);
        let hybrid_began = self.begin_hybrid_callback(callback_frames);
        let silence = convert(0.0);
        let mut peak = [0.0; 2];

        if channels != 0
            && !self.faulted
            && self.shared.control_alive.load(Acquire)
            && (self.playing
                || self.count_in.is_active()
                || self.click.active()
                || monitor.is_some()
                || self
                    .active
                    .as_ref()
                    .is_some_and(|graph| graph.renderer.has_live_preview()))
        {
            let pre_roll = self.count_in.prefix_len(callback_frames);
            self.active
                .as_mut()
                .expect("active graph")
                .renderer
                .begin_device_output_callback(callback_frames - pre_roll);
            let mut scratch = [[0.0; 2]; SCRATCH_FRAMES];
            let mut cue = [[0.0; 2]; SCRATCH_FRAMES];
            for chunk in output.chunks_mut(channels.saturating_mul(SCRATCH_FRAMES)) {
                let frames = &mut scratch[..chunk.len() / channels];
                self.render_frames(
                    frames,
                    routes.cue.map(|_| &mut cue[..frames.len()]),
                    &mut peak,
                    &mut monitor,
                    track_monitor.as_deref_mut(),
                );
                if self.faulted {
                    output.fill(silence);
                    peak = [0.0; 2];
                    break;
                }
                if routes.cue.is_some() {
                    let bus = &mut cue[..frames.len()];
                    for sample in bus.as_flattened_mut() {
                        *sample = if sample.is_finite() {
                            sample.clamp(-1.0, 1.0)
                        } else {
                            0.0
                        };
                    }
                    self.active
                        .as_mut()
                        .expect("active graph")
                        .renderer
                        .observe_device_cue(bus);
                }
                let mut interleaved = chunk.chunks_exact_mut(channels);
                for (i, (&frame, device_frame)) in frames.iter().zip(&mut interleaved).enumerate() {
                    device_frame.fill(silence);
                    let mut place = |[l, r]: [usize; 2], [left, right]: [f32; 2]| {
                        if l == r {
                            device_frame[l] = convert(0.5 * left + 0.5 * right);
                        } else {
                            device_frame[l] = convert(left);
                            device_frame[r] = convert(right);
                        }
                    };
                    place(routes.main, frame);
                    if let Some(outputs) = routes.cue {
                        place(outputs, cue[i]);
                    }
                }
                interleaved.into_remainder().fill(silence);
            }
        } else {
            output.fill(silence);
        }
        self.end_block(peak, callback_frames, hybrid_began);
    }

    fn begin_block(&mut self, frames: usize) {
        if self.faulted || !self.shared.control_alive.load(Acquire) {
            self.playing = false;
            return;
        }
        // Acquire the request tail before reading the transport intent that precedes those requests.
        let requests = self.session.count();
        let live_count = self.live.count();
        let mut attach_intent = None;
        for _ in 0..GRAPH_QUEUE_CAPACITY {
            if self.retired.slots() <= 2 {
                break;
            }
            let pending = self.pending.as_mut().expect("open endpoint");
            let Ok(graph) = pending.peek() else {
                break;
            };
            let alone = pending.slots() == 1;
            let can_defer = alone && (frames == 0 || self.graph_page_wait < GRAPH_PAGE_WAIT_BLOCKS);
            let current = self.active.as_ref().expect("active graph");
            let same_stamp_attach = graph
                .hosted_attach
                .as_ref()
                .is_some_and(|claim| claim.outcome.load(Acquire) == ATTACH_PENDING)
                && graph.render_stamp == current.render_stamp;
            let streamed_attach = same_stamp_attach && graph.renderer.has_streamed_audio();
            // Use the same transport intent for page checks and this callback's render.
            let checked_intent = same_stamp_attach
                .then(|| self.shared.intent.read().map(Intent::from_words))
                .flatten();
            let intent_blocks_attach = same_stamp_attach
                && checked_intent.is_none_or(|intent| {
                    streamed_attach && intent.seek_version != self.seek_version
                });
            let recording_blocks_attach = same_stamp_attach
                && (self.bus.blocks_graph_attach()
                    || self.session.recording_stamp().is_some()
                    || self.count_in.is_active());
            if alone && (recording_blocks_attach || intent_blocks_attach) {
                break;
            }
            // The transport can start in this callback, where the playhead already is.
            let starts_here = || {
                let intent = self.shared.intent.read().map(Intent::from_words);
                intent.is_some_and(|next| next.playing && next.seek_version == self.seek_version)
            };
            let attach_ready = if streamed_attach {
                graph
                    .renderer
                    .stream_pages_ready(&current.renderer, frames, None)
            } else if can_defer && graph.edit.is_some() && (self.playing || starts_here()) {
                graph
                    .renderer
                    .stream_pages_ready(&current.renderer, frames, graph.edit.as_ref())
            } else {
                Ok(true)
            };
            let cold_tempo = can_defer
                && graph.edit.is_none()
                && (matches!(
                    graph.position,
                    GraphPosition::ListenerTempo | GraphPosition::TakeTempo
                ) || matches!(graph.position, GraphPosition::StrataTempo { source_renderer, effect }
                    if source_renderer == current.render_stamp
                        && current.renderer.may_hold_strata(effect)))
                && !graph
                    .renderer
                    .strata_tempo_session_pages_ready(&current.renderer);
            if can_defer && (matches!(attach_ready, Ok(false)) || cold_tempo) {
                // Polling commands does not consume a device buffer.
                self.graph_page_wait += u8::from(frames != 0);
                break;
            }
            // A graph that takes over the sound needs every strip at the playhead. The
            // others only have to get their strips back.
            let continues = graph.stamp.generation == current.stamp.generation
                && (graph.hosted_attach.is_some()
                    || graph.edit.is_some()
                    || !matches!(graph.position, GraphPosition::Sample | GraphPosition::Beat));
            let current = self.active.as_mut().expect("active graph");
            if !if continues {
                current.renderer.release_ahead(self.playing)
            } else {
                current.renderer.recall_ahead()
            } {
                break;
            }
            let Ok(slot) = self.retired.write_chunk_uninit(1) else {
                break;
            };
            let Ok(mut graph) = pending.pop() else {
                break;
            };
            self.graph_page_wait = 0;
            let current = self.active.as_mut().expect("active graph");
            if let Some(claim) = &graph.hosted_attach {
                let outcome = &claim.outcome;
                if outcome
                    .compare_exchange(ATTACH_PENDING, ATTACH_CLAIMED, AcqRel, Acquire)
                    .is_err()
                {
                    slot.fill_from_iter([Retired::Graph(graph)]);
                    continue;
                }
                if claim
                    .deadline
                    .is_some_and(|end| std::time::Instant::now() >= end)
                    || recording_blocks_attach
                    || intent_blocks_attach
                    || !matches!(attach_ready, Ok(true))
                    || graph.render_stamp != current.render_stamp
                    || !graph
                        .renderer
                        .effect_parameter_previews()
                        .eq(current.renderer.effect_parameter_previews())
                    || !graph.renderer.can_continue_hosted_attach_from(
                        &current.renderer,
                        self.midi_preview.original_schedule(),
                    )
                {
                    outcome.store(HostedAttachOutcome::Rejected as u8, Release);
                    slot.fill_from_iter([Retired::Graph(graph)]);
                    continue;
                }

                let adopted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.midi_preview.restore(&mut current.renderer);
                    current.renderer.clear_effect_parameter_previews();
                    graph.effect_previews.refresh();
                    if !graph
                        .renderer
                        .continue_hosted_attach_from(&mut current.renderer, self.playing)
                    {
                        return false;
                    }
                    if self.playing {
                        graph.renderer.continue_pan_law_from(&current.renderer);
                    }
                    graph.previews.refresh();
                    true
                }));
                match adopted {
                    Ok(true) => {
                        // A fold may have advanced the presentation while this attach was held.
                        graph.stamp = checked_intent
                            .filter(|intent| intent.renders(current.stamp))
                            .map_or(current.stamp, |intent| intent.stamp);
                        graph.continued_from = current.continued_from;
                        // Another attach is refused between this event and the stored outcome.
                        graph.renderer.continue_loops_from(&mut current.renderer);
                        self.session.event(
                            graph.stamp,
                            SessionEventKind::GraphReplaced {
                                next: graph.stamp,
                                frame: current.renderer.position(),
                            },
                        );
                        graph
                            .renderer
                            .continue_click_sounds_from(&mut current.renderer);
                        self.custom_fades_pending = true;
                        slot.fill_from_iter(self.active.replace(graph).map(Retired::Graph));
                        self.active
                            .as_ref()
                            .expect("installed graph")
                            .hosted_attach
                            .as_ref()
                            .expect("hosted attach outcome")
                            .outcome
                            .store(HostedAttachOutcome::Applied as u8, Release);
                        if (alone || streamed_attach) && checked_intent.is_some() {
                            attach_intent = checked_intent;
                            break;
                        }
                    }
                    Ok(false) => {
                        outcome.store(HostedAttachOutcome::Rejected as u8, Release);
                        slot.fill_from_iter([Retired::Graph(graph)]);
                    }
                    Err(payload) => {
                        outcome.store(HostedAttachOutcome::Rejected as u8, Release);
                        slot.fill_from_iter([Retired::Graph(graph)]);
                        self.renderer_panicked(payload);
                        return;
                    }
                }
                continue;
            }
            self.midi_preview.restore(&mut current.renderer);
            current.renderer.clear_effect_parameter_previews();
            let outgoing_position = current.renderer.position();
            let same_generation = current.stamp.generation == graph.stamp.generation;
            let position = if same_generation {
                if matches!(graph.position, GraphPosition::Beat) {
                    graph
                        .renderer
                        .arrangement_frame_at(current.renderer.session_beat())
                } else {
                    outgoing_position
                }
            } else {
                self.count_in.cancel();
                self.playing = false;
                0
            };
            let takes_tempo = matches!(graph.position, GraphPosition::TakeTempo);
            let carries_take = same_generation && (takes_tempo || graph.take_tracks.is_some());
            if !carries_take {
                self.session.event(
                    current.stamp,
                    SessionEventKind::GraphReplaced {
                        next: graph.stamp,
                        frame: outgoing_position,
                    },
                );
            }
            let continued_sound = if same_generation {
                match graph.position {
                    _ if graph.edit.is_some() => Some(std::panic::catch_unwind(
                        std::panic::AssertUnwindSafe(|| {
                            let continued = graph.edit.as_ref().is_some_and(|map| {
                                let previous = &mut current.renderer;
                                (graph.renderer).continue_from_with(
                                    previous,
                                    map,
                                    self.playing,
                                    |_| {},
                                )
                            });
                            if !continued {
                                graph.renderer.seek_for_graph_install(position);
                                return;
                            }
                            graph.continued_from =
                                current.continued_from.or(Some(current.render_stamp));
                            if self.playing {
                                graph.renderer.continue_pan_law_from(&current.renderer);
                            }
                        }),
                    )),
                    GraphPosition::Tempo
                    | GraphPosition::ListenerTempo
                    | GraphPosition::TakeTempo => Some(std::panic::catch_unwind(
                        std::panic::AssertUnwindSafe(|| {
                            if matches!(graph.position, GraphPosition::Tempo) {
                                graph.renderer.seek_for_tempo_install(&current.renderer);
                            } else {
                                graph
                                    .renderer
                                    .continue_session_tempo_from(&mut current.renderer);
                            }
                            if self.playing {
                                graph.renderer.wrap_passed_loop(&current.renderer);
                            }
                        }),
                    )),
                    GraphPosition::StrataTempo {
                        source_renderer,
                        effect,
                    } => Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                        || {
                            if current.render_stamp != source_renderer
                                || !graph
                                    .renderer
                                    .continue_strata_tempo_from(&mut current.renderer, effect)
                            {
                                graph.renderer.seek_for_tempo_install(&current.renderer);
                            }
                            if self.playing {
                                graph.renderer.wrap_passed_loop(&current.renderer);
                            }
                        },
                    ))),
                    GraphPosition::Edit | GraphPosition::Sample | GraphPosition::Beat => Some(
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            graph.renderer.seek_for_graph_install(position);
                        })),
                    ),
                }
            } else {
                None
            };
            if carries_take && matches!(continued_sound, Some(Ok(()))) {
                let mut count_in_stamp = current.render_stamp;
                if let Some(tracks) = &graph.take_tracks {
                    self.count_in
                        .carry(count_in_stamp, graph.render_stamp, tracks);
                    count_in_stamp = graph.render_stamp;
                }
                if takes_tempo {
                    // Whoever reads the event finds the count-in's change in its clock.
                    self.count_in.carry_tempo(
                        graph.renderer.session_bpm() / current.renderer.session_bpm(),
                        (count_in_stamp, graph.render_stamp),
                        graph.renderer.position(),
                        current.renderer.loop_armed(),
                    );
                }
                self.session.carry_take(
                    current.stamp,
                    &current.renderer,
                    outgoing_position,
                    graph.stamp,
                    &graph.renderer,
                    takes_tempo,
                    graph.take_tracks.as_ref(),
                );
                self.bus.carry(
                    current.render_stamp,
                    graph.render_stamp,
                    graph.take_tracks.as_ref(),
                    graph.take_source,
                );
            }
            if same_generation {
                graph.renderer.continue_loop_fade_from(&current.renderer);
            }
            graph
                .renderer
                .continue_click_sounds_from(&mut current.renderer);
            if same_generation {
                graph.renderer.continue_loops_from(&mut current.renderer);
            }
            self.custom_fades_pending = true;
            if self.playing {
                graph.renderer.rest_ahead();
            }
            slot.fill_from_iter(self.active.replace(graph).map(Retired::Graph));
            match continued_sound {
                Some(Err(payload)) => {
                    self.renderer_panicked(payload);
                    return;
                }
                None if !self.run_renderer(|renderer, _, _, _| renderer.seek(position)) => {
                    return;
                }
                _ => {}
            }
        }

        if let Some(graph) = &mut self.active {
            graph.previews.apply(&mut graph.renderer);
            self.click.apply_sounds(&mut graph.renderer);
            self.click.apply_output(&mut graph.renderer);
        }
        let intent = attach_intent.or_else(|| self.shared.intent.read().map(Intent::from_words));
        let Some(intent) = intent else { return };
        let graph = self.active.as_mut().expect("active graph");
        if intent.renders(graph.stamp) {
            graph.stamp = intent.stamp;
        }
        let active = graph.stamp;
        let render_stamp = graph.render_stamp;
        // The look-ahead worker can still be rendering a strip that a change needs. The
        // change then waits for the next callback, and the worker takes no new work.
        let interrupted = self.seek_version != intent.seek_version
            || self.playing && !intent.playing
            || !self.count_in.is_synced(intent.count_in_version)
            || requests > 0
            || graph.effect_previews.is_changed();
        if interrupted
            && intent.stamp.generation == active.generation
            && !graph.renderer.recall_ahead()
        {
            return;
        }
        let stopped = self.stop_version != intent.stop_version;
        let arrangement_running = self.playing && !stopped;
        let resting = !self.playing && !stopped;
        if intent.stamp.generation == active.generation {
            self.count_in
                .sync(intent.count_in_version, intent.count_in_enabled);
            let playing = intent.playing && !self.count_in.is_active() && !self.count_in.rejected;
            if self.seek_version != intent.seek_version {
                let stops = self.playing || stopped;
                if !self.run_renderer(|renderer, session, stamp, _| {
                    let frame = match intent.position {
                        SeekPosition::Frame(frame) => frame,
                        SeekPosition::Beat(beat) => renderer.arrangement_frame_at(beat),
                    };
                    let emit = |change| session.transition(stamp, change);
                    if arrangement_running && playing {
                        renderer.seek_while_playing(frame, emit);
                    } else if stops {
                        renderer.stop_with_session_changes(frame, emit);
                    } else {
                        renderer.seek_while_parked(frame, 0.0, emit);
                    }
                }) {
                    return;
                }
                self.seek_version = intent.seek_version;
                if !resting {
                    self.live.reset_at(intent.seek_version);
                }
            }
            self.stop_version = intent.stop_version;
            self.playing = playing;
        } else if intent.stamp.generation > active.generation {
            // The previous project waits in silence while the new graph is queued.
            self.count_in.cancel();
            self.playing = false;
        }

        if let Some(graph) = &mut self.active {
            if !self.playing {
                graph.renderer.end_loop_fade();
            }
            graph.effect_previews.apply(&mut graph.renderer);
        }
        self.bus.refresh(render_stamp, intent, self.playing);
        self.click.sync(
            active.generation,
            !self.playing && !self.count_in.is_active(),
        );

        if let Some(graph) = &mut self.active {
            let available = !self.count_in.is_active();
            if !self.midi_preview.has_change(available)
                || graph.renderer.release_ahead(self.playing)
            {
                self.midi_preview
                    .sync(render_stamp, &mut graph.renderer, available);
            }
        }

        // Quantize launches against the armed timeline even while the prefix holds it still.
        let arrangement_running = arrangement_running
            || matches!(
                self.count_in.boundary().map(|b| b.start),
                Some(count_in::Start::Arrangement { .. })
            );
        for _ in 0..requests {
            let Some(request) = self.session.next(|request| {
                // A presentation change may follow a renderer still waiting for retirement space.
                request.stamp <= active
                    || request.stamp < intent.stamp && !intent.renders(request.stamp)
            }) else {
                break;
            };
            let outcome = if active != intent.stamp || !intent.renders(request.stamp) {
                SessionOutcome::Stale
            } else if request.moved_past(intent.seek_version, intent.stop_version)
                || self.session.superseded(request)
            {
                SessionOutcome::Superseded
            } else if self
                .active
                .as_ref()
                .expect("active graph")
                .renderer
                .faulted()
            {
                SessionOutcome::RendererFaulted
            } else {
                if request.command.interrupts_midi_preview() {
                    let graph = self.active.as_mut().expect("active graph");
                    self.midi_preview.restore(&mut graph.renderer);
                }
                let mut outcome = SessionOutcome::Closed;
                let playing = self.playing;
                self.run_renderer(|renderer, session, stamp, _| {
                    outcome = session.apply(renderer, stamp, request, arrangement_running, playing);
                });
                outcome
            };
            let stopped = self
                .active
                .as_ref()
                .map(|graph| &graph.renderer)
                .filter(|renderer| !self.playing && !self.faulted && !renderer.faulted());
            self.session.acknowledge(request, outcome, stopped);
            if self.faulted {
                break;
            }
        }
        if !self.faulted {
            let graph = self.active.as_mut().expect("active graph");
            self.live.drain(
                active,
                intent,
                (graph.continued_from, &graph.layouts),
                live_count,
                &mut graph.renderer,
            );
        }
    }

    fn render_frames(
        &mut self,
        mut frames: &mut [[f32; 2]],
        mut cue: Option<&mut [[f32; 2]]>,
        peak: &mut [f32; 2],
        monitor: &mut Option<&mut MonitorHook<'_>>,
        mut source: Option<&mut MonitorSource<'_>>,
    ) {
        let graph = self.active.as_ref().expect("active graph");
        let (stamp, position) = (graph.stamp, graph.renderer.position());
        let prefix_len = self.count_in.prefix_len(frames.len());
        if !frames.is_empty()
            && self.count_in.is_active()
            && !self.faulted
            && self.shared.control_alive.load(Acquire)
        {
            let boundary = self.count_in.boundary();
            if boundary.is_some_and(|boundary| {
                boundary.stamp != graph.render_stamp || boundary.frame != position
            }) {
                self.count_in.reject();
                self.playing = false;
                frames.fill([0.0; 2]);
                if let Some(cue) = cue {
                    cue.fill([0.0; 2]);
                }
                return;
            }
            let (prefix, tail) = frames.split_at_mut(prefix_len);
            let (mut cue_prefix, cue_tail) = cue.map_or((None, None), |cue| {
                let (prefix, tail) = cue.split_at_mut(prefix_len);
                (Some(prefix), Some(tail))
            });
            let click_output = boundary.map(|_| self.click.output(&graph.renderer));
            let mix_cue = if click_output.is_none() {
                cue_prefix.as_deref_mut()
            } else {
                None
            };
            if let Err(payload) = self.count_in.render(prefix, mix_cue, !tail.is_empty()) {
                self.renderer_panicked(payload);
                prefix.fill([0.0; 2]);
                tail.fill([0.0; 2]);
                for cue in cue_prefix.into_iter().chain(cue_tail) {
                    cue.fill([0.0; 2]);
                }
                return;
            }
            // The count-in replaces the metronome ahead of the Main devices, pan and fader, and
            // the stopped tracks play on (RenderBlockLoop.cpp 621-649).
            let click = match click_output {
                Some((destination, gain)) => {
                    for frame in prefix.iter_mut() {
                        *frame = frame.map(|sample| sample * gain);
                    }
                    StoppedClick::To(destination)
                }
                None => StoppedClick::Buses,
            };
            let clicked = self.render_stopped(
                prefix,
                cue_prefix.as_deref_mut(),
                source.as_deref_mut(),
                click,
            );
            if !clicked {
                prefix.fill([0.0; 2]);
                tail.fill([0.0; 2]);
                for cue in cue_prefix.into_iter().chain(cue_tail) {
                    cue.fill([0.0; 2]);
                }
                return;
            }
            sanitize_and_measure(prefix, peak);
            if let Some(hook) = monitor.as_deref_mut() {
                hook(stamp, position, false, prefix);
                sanitize_and_measure(prefix, &mut [0.0; 2]);
            }
            self.playing = !self.count_in.is_active();
            if self.playing
                && let Some(boundary) = boundary
            {
                match boundary.start {
                    count_in::Start::Arrangement { pass, loops } => {
                        self.run_renderer(|renderer, session, _, _| {
                            if loops {
                                renderer.enter_loop();
                            }
                            if let Some((pass, armed)) = pass {
                                session.open_take(renderer, pass, armed);
                            }
                        });
                    }
                    count_in::Start::Slot(track, scene) => {
                        let mut launched = false;
                        self.run_renderer(|renderer, _, _, _| {
                            launched = renderer
                                .queue_empty_recording(track, scene, true, true)
                                .is_ok();
                        });
                        if !launched {
                            self.count_in.reject();
                            self.playing = false;
                        }
                    }
                }
            }
            if tail.is_empty() {
                return;
            }
            frames = tail;
            cue = cue_tail;
        }

        self.render_transport(frames, cue, peak, source);
        if !self.faulted
            && !frames.is_empty()
            && let Some(hook) = monitor.as_deref_mut()
        {
            hook(stamp, position, self.playing, frames);
            sanitize_and_measure(frames, &mut [0.0; 2]);
        }
    }

    fn render_transport(
        &mut self,
        frames: &mut [[f32; 2]],
        mut cue: Option<&mut [[f32; 2]]>,
        peak: &mut [f32; 2],
        source: Option<&mut MonitorSource<'_>>,
    ) {
        let rendered = if self.faulted || !self.shared.control_alive.load(Acquire) {
            false
        } else if self.playing {
            self.render_playing(frames, cue.as_deref_mut(), source)
        } else {
            let graph = self.active.as_ref().expect("active graph");
            let click = if self.count_in.is_active() || graph.renderer.faulted() {
                None
            } else {
                self.click.render(&graph.renderer, frames)
            };
            let click = click.map_or(StoppedClick::None, StoppedClick::To);
            self.render_stopped(frames, cue.as_deref_mut(), source, click)
        };
        if !rendered {
            frames.fill([0.0; 2]);
            if let Some(cue) = cue {
                cue.fill([0.0; 2]);
            }
            return;
        }
        sanitize_and_measure(frames, peak);
    }

    /// Run the stopped graph. `main`, and `cue` for [`StoppedClick::Buses`], bring the click in
    /// and take the output.
    fn render_stopped(
        &mut self,
        main: &mut [[f32; 2]],
        mut cue: Option<&mut [[f32; 2]]>,
        mut source: Option<&mut MonitorSource<'_>>,
        click: StoppedClick,
    ) -> bool {
        // The graph has room for one mix block of the click.
        let block = match click {
            StoppedClick::None => main.len(),
            _ => MIX_FRAMES,
        };
        self.follow_routed_midi(false);
        let end = main.len();
        let mut start = 0;
        loop {
            let range = start..end.min(start + block);
            let length = range.len();
            start = range.end;
            let main = &mut main[range.clone()];
            let cue = cue.as_deref_mut().map(|cue| &mut cue[range]);
            let rendered = self.run_renderer(|renderer, session, stamp, _| {
                match click {
                    StoppedClick::None => {}
                    StoppedClick::To(destination) => {
                        renderer.queue_stopped_click(destination, main);
                    }
                    StoppedClick::Buses => {
                        renderer.queue_stopped_buses(main, cue.as_deref().unwrap_or_default());
                    }
                }
                let position = renderer.position();
                let faulted = renderer.faulted();
                renderer.process_live_preview_with_track_monitor(main, cue, source.as_deref_mut());
                if !faulted && renderer.faulted() {
                    session.render_fault(stamp, position);
                }
            });
            if rendered {
                self.pass_on_routed_midi(length);
            }
            if !rendered || start == end {
                return rendered;
            }
        }
    }

    fn render_playing(
        &mut self,
        frames: &mut [[f32; 2]],
        mut cue: Option<&mut [[f32; 2]]>,
        source: Option<&mut MonitorSource<'_>>,
    ) -> bool {
        let graph = self.active.as_ref().expect("active graph");
        let render_stamp = graph.render_stamp;
        let first_frame = graph.renderer.position();
        self.follow_routed_midi(true);
        let length = frames.len();
        let rendered = self.run_renderer(|renderer, session, stamp, bus| {
            let position = renderer.position();
            let faulted = renderer.faulted();
            let writer = if frames.is_empty() {
                None
            } else {
                bus.writer(render_stamp, position, faulted, |(stamp, id)| {
                    session.capture_slots(renderer, stamp, Some(id));
                })
            };
            let emit = session.performance(stamp);
            if let Some(writer) = writer {
                if !writer.render(renderer, frames, cue.as_deref_mut(), emit, source) {
                    frames.fill([0.0; 2]);
                    if let Some(cue) = cue {
                        cue.fill([0.0; 2]);
                    }
                }
            } else if cue.is_some() || source.is_some() {
                if renderer
                    .process_device_with_track_monitor(
                        frames,
                        cue.as_deref_mut(),
                        |_, _, _| {},
                        emit,
                        source,
                    )
                    .is_err()
                {
                    frames.fill([0.0; 2]);
                    if let Some(cue) = cue {
                        cue.fill([0.0; 2]);
                    }
                }
            } else {
                renderer.process_with_session_observer(frames, emit);
            }
            if !faulted && renderer.faulted() {
                session.render_fault(stamp, position);
            }
        });
        if rendered {
            if self.bus.take_began() {
                self.routed_midi.take_started(first_frame);
            }
            self.pass_on_routed_midi(length);
        }
        rendered
    }

    /// Tell the recorder of routed MIDI what the next frames belong to.
    fn follow_routed_midi(&mut self, playing: bool) {
        if let Some(graph) = &mut self.active {
            let (stamp, looped) = (graph.render_stamp, self.session.looped_frames);
            self.routed_midi
                .begin(&mut graph.renderer, stamp, playing, looped);
        }
    }

    fn pass_on_routed_midi(&mut self, frames: usize) {
        if let Some(graph) = &mut self.active {
            self.routed_midi.rendered(&mut graph.renderer, frames);
        }
    }

    fn run_renderer(
        &mut self,
        run: impl FnOnce(&mut Renderer, &mut SessionAudio, GraphStamp, &mut bus_capture::Audio),
    ) -> bool {
        let graph = self.active.as_mut().expect("active graph");
        let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run(
                &mut graph.renderer,
                &mut self.session,
                graph.stamp,
                &mut self.bus,
            );
        })) else {
            return true;
        };

        self.renderer_panicked(payload);
        false
    }

    fn renderer_panicked(&mut self, payload: Box<dyn std::any::Any + Send>) {
        self.bus.fail(BusCaptureFault::RenderFailed);
        self.count_in.cancel();
        self.faulted = true;
        self.playing = false;
        self.session.note_loss();
        self.shared.accepting_graphs.store(false, Release);
        // The exchange loop leaves a slot for this payload and another for teardown.
        self.retired
            .write_chunk_uninit(1)
            .expect("reserved panic retirement slot")
            .fill_from_iter([Retired::Panic(payload)]);
    }

    fn begin_hybrid_callback(&mut self, frames: usize) -> Option<std::time::Instant> {
        if frames != 0 && (self.playing || self.count_in.is_active()) {
            self.active
                .as_mut()?
                .renderer
                .begin_device_hybrid_callback()
        } else {
            None
        }
    }

    fn end_block(
        &mut self,
        peak: [f32; 2],
        callback_frames: usize,
        hybrid_began: Option<std::time::Instant>,
    ) {
        let graph = self.active.as_mut().expect("active graph");
        self.routed_midi.begin(
            &mut graph.renderer,
            graph.render_stamp,
            self.playing,
            self.session.looped_frames,
        );
        self.routed_midi.publish();
        while self.custom_fades_pending && self.retired.slots() > 2 {
            let Ok(slot) = self.retired.write_chunk_uninit(1) else {
                break;
            };
            let (runtime, pending) = graph.renderer.take_retired_custom_fade(self.playing);
            let Some(runtime) = runtime else {
                self.custom_fades_pending = pending;
                break;
            };
            slot.fill_from_iter([Retired::Custom(runtime)]);
        }
        let mut snapshot = graph.snapshot(peak, self.playing, self.faulted, callback_frames);
        snapshot.session_recording_position = self.session.recording_position(snapshot.position);
        snapshot.looped_frames = self.session.looped_frames;
        self.shared.snapshot.write(snapshot.words());
        if let Some(change) = graph.renderer.take_scene_clock_change() {
            self.scene_clock.add(graph.stamp.generation, change);
            self.shared.scene_clock.write(self.scene_clock.words());
        }
        if let Some(applied) = &graph.listener_applied
            && !applied.load(std::sync::atomic::Ordering::Relaxed)
        {
            applied.store(true, Release);
        }
        self.count_in.report();
        if let Some(began) = hybrid_began {
            // A stop, count-in or render fault can finish the callback without
            // more playback. Retire the request without granting lookahead.
            let frames = if self.playing && !self.faulted {
                callback_frames
            } else {
                0
            };
            graph.renderer.finish_device_hybrid_callback(frames, began);
        }
        if self.faulted {
            self.close_session();
        }
    }

    fn close_session(&mut self) {
        if !self.shared.session_closed.load(Acquire) {
            let graph = self.active.as_ref().expect("active graph");
            self.session.event(
                graph.stamp,
                SessionEventKind::Closed {
                    frame: graph.renderer.position(),
                },
            );
            self.shared.session_closed.store(true, Release);
        }
    }
}

type MonitorHook<'a> = dyn FnMut(GraphStamp, u64, bool, &mut [[f32; 2]]) + 'a;

fn sanitize_and_measure(frames: &mut [[f32; 2]], peak: &mut [f32; 2]) {
    for frame in frames {
        for (sample, peak) in frame.iter_mut().zip(peak.iter_mut()) {
            if !sample.is_finite() {
                *sample = 0.0;
            }
            *peak = peak.max(sample.abs());
        }
    }
}

impl Drop for AudioEndpoint {
    fn drop(&mut self) {
        self.shared.accepting_graphs.store(false, Release);
        self.count_in.close();
        self.close_session();
        self.retired
            .write_chunk_uninit(1)
            .expect("reserved graph teardown slot")
            .fill_from_iter([Retired::Closed {
                graph: self.active.take(),
                pending: self.pending.take().expect("open endpoint"),
                midi_batch: self.live.take_batch(),
            }]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reviewed_stop_is_superseded_when_a_slot_changes_before_the_callback() {
        let stamp = GraphStamp {
            generation: 9,
            revision: 5,
        };
        let renderer = Renderer::prepare(&ndms_project::ProjectDocument::new(), 48_000).unwrap();
        let (mut control, mut audio) = connect(renderer, stamp);
        for (action, lost) in [
            (SessionPlayback::StopSlot(0), false),
            (SessionPlayback::StopSlot(0), true),
            (
                SessionPlayback::CancelSceneIfPending {
                    scene: 1,
                    revision: Some(0),
                },
                false,
            ),
            (
                SessionPlayback::CancelSlotIfPending {
                    track: 0,
                    scene: 1,
                    revision: Some(0),
                },
                true,
            ),
        ] {
            let loss = control.session_event_loss();
            let id = control
                .request_session_playback(stamp, action, Some(loss))
                .unwrap();
            if lost {
                audio.session.note_loss();
            } else {
                audio.session.transition(
                    stamp,
                    ndms_engine::SessionTransition {
                        track: 0,
                        scene: 1,
                        frame: 1,
                        started: true,
                        capture: None,
                    },
                );
            }
            audio.process(&mut []);
            let receipt = control.poll_session_receipt().unwrap();
            assert_eq!(receipt.id, id);
            assert_eq!(receipt.outcome, SessionOutcome::Superseded);
            while control.poll_session_event().is_some() {}
        }
    }

    #[test]
    fn replaces_nonfinite_samples_before_metering_and_output() {
        let mut frames = [
            [f32::NAN, 0.75],
            [f32::INFINITY, f32::NEG_INFINITY],
            [-0.5, 0.25],
        ];
        let mut peak = [0.0; 2];
        sanitize_and_measure(&mut frames, &mut peak);
        assert_eq!(frames, [[0.0, 0.75], [0.0, 0.0], [-0.5, 0.25]]);
        assert_eq!(peak, [0.5, 0.75]);
    }

    #[test]
    fn hosted_attach_is_single_use_and_leaves_the_transport_running() {
        let document = ndms_project::ProjectDocument::new();
        let renderer = || Renderer::prepare(&document, 48_000).unwrap();
        let stamp = GraphStamp {
            generation: 3,
            revision: 5,
        };
        let (mut control, mut audio) = connect(renderer(), stamp);
        let (mut other, _) = connect(renderer(), stamp);
        control.play();
        audio.process(&mut [[0.0; 2]; 128]);
        let before = control.snapshot().position;

        assert_eq!(control.publish(stamp, renderer()), Err(PublishError::Stale));
        let superseded = control.request_hosted_attach(stamp).unwrap();
        let current = control.request_hosted_attach(stamp).unwrap();
        assert!(matches!(
            control.publish_hosted_attach(superseded, renderer()),
            Err(PublishError::Stale)
        ));
        let wrong_output = control.request_hosted_attach(stamp).unwrap();
        assert!(matches!(
            other.publish_hosted_attach(wrong_output, renderer()),
            Err(PublishError::Stale)
        ));
        assert!(matches!(
            control.publish_hosted_attach(current, renderer()),
            Err(PublishError::Stale)
        ));

        let capture = control
            .start_bus_capture(stamp, NodeId::Master, 256)
            .unwrap();
        assert!(matches!(
            control.request_hosted_attach(stamp),
            Err(PublishError::Recording)
        ));
        drop(capture);
        let first_route = GraphStamp {
            revision: 3,
            ..stamp
        };
        audio.active.as_mut().unwrap().continued_from = Some(first_route);
        let attach = control.request_hosted_attach(stamp).unwrap();
        control.publish_hosted_attach(attach, renderer()).unwrap();
        assert!(matches!(
            control.request_hosted_attach(stamp),
            Err(PublishError::Stale)
        ));
        audio.process(&mut [[0.0; 2]; 128]);
        let active = control.snapshot();
        assert!(active.playing);
        assert_eq!(active.stamp, stamp);
        assert_eq!(active.position, before + 128);
        assert_eq!(
            audio.active.as_ref().unwrap().continued_from,
            Some(first_route)
        );

        let old = control.request_hosted_attach(stamp).unwrap();
        let newer = GraphStamp {
            revision: 6,
            ..stamp
        };
        control.publish(newer, renderer()).unwrap();
        audio.process(&mut [[0.0; 2]; 128]);
        assert_eq!(control.snapshot().stamp, newer);
        assert!(matches!(
            control.publish_hosted_attach(old, renderer()),
            Err(PublishError::Stale)
        ));
    }

    #[test]
    fn attach_defers_when_the_transport_is_publishing_a_fold() {
        let document = ndms_project::ProjectDocument::new();
        let renderer = || Renderer::prepare(&document, 48_000).unwrap();
        let stamp = GraphStamp {
            generation: 1,
            revision: 0,
        };
        let (mut control, mut audio) = connect(renderer(), stamp);
        let attach = control.request_hosted_attach(stamp).unwrap();
        let receipt = control.publish_hosted_attach(attach, renderer()).unwrap();
        let sequence = control.shared.intent.sequence.fetch_add(1, SeqCst);
        audio.process(&mut [[0.0; 2]; 64]);
        assert_eq!(receipt.outcome(), None);
        assert!(control.poll_session_event().is_none());
        control.shared.intent.sequence.store(sequence + 2, SeqCst);
        let folded = GraphStamp {
            revision: 1,
            ..stamp
        };
        control.publish_device_fold(folded).unwrap();
        audio.process(&mut [[0.0; 2]; 64]);
        assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Applied));
        assert_eq!(control.poll_session_event().unwrap().stamp, folded);
    }

    #[test]
    fn a_renderer_panic_mutes_and_retires_its_payload() {
        struct PanicPayload(Arc<AtomicBool>);
        impl Drop for PanicPayload {
            fn drop(&mut self) {
                self.0.store(true, Release);
            }
        }

        let document = ndms_project::ProjectDocument::new();
        let stamp = GraphStamp {
            generation: 0,
            revision: 0,
        };
        let (mut control, mut audio) =
            connect(Renderer::prepare(&document, 48_000).unwrap(), stamp);
        let dropped = Arc::new(AtomicBool::new(false));
        let payload = PanicPayload(Arc::clone(&dropped));
        assert!(!audio.run_renderer(|_, _, _, _| std::panic::panic_any(payload)));
        assert!(!dropped.load(Acquire));
        control.play();
        let mut output = [[1.0; 2]; 128];
        audio.process(&mut output);
        assert_eq!(output, [[0.0; 2]; 128]);
        assert!(control.snapshot().faulted);
        assert_eq!(control.snapshot().session_event_loss, 1);
        assert!(!control.snapshot().playing);
        assert_eq!(
            control.publish(
                GraphStamp {
                    revision: 1,
                    ..stamp
                },
                Renderer::prepare(&document, 48_000).unwrap(),
            ),
            Err(PublishError::Closed)
        );
        control.reclaim();
        assert!(dropped.load(Acquire));
    }
}
