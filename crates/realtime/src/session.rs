// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ndms_engine::{Renderer, SceneError, SessionObserver, SessionTransition, TrackMap};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::GraphStamp;

const REQUEST_CAPACITY: usize = 8;
pub const MAX_RECORDING_SLOTS: usize = 16;
// A 64-track snapshot and a Scene replacement need 64 starts, 64 stop/start pairs and clock markers.
pub const SESSION_EVENT_CAPACITY: usize = 256;
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionRequestId(pub(crate) u64);

impl SessionRequestId {
    pub(crate) fn allocate() -> Result<Self, SessionSubmitError> {
        NEXT_REQUEST
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current.checked_add(1)
            })
            .map(SessionRequestId)
            .map_err(|_| SessionSubmitError::IdExhausted)
    }
}

/// Keep until the approved command is consumed. Dropping an older permit cannot
/// cancel a later request on the same stream.
#[must_use]
pub struct DeviceActionPermit {
    id: SessionRequestId,
    allowed: Arc<AtomicU64>,
}

impl Drop for DeviceActionPermit {
    fn drop(&mut self) {
        let _ = self
            .allowed
            .compare_exchange(self.id.0, 0, Ordering::Release, Ordering::Relaxed);
    }
}

/// Retain until the recording stops. A late drop cannot disarm a newer pass.
#[must_use]
pub struct SessionPass {
    id: SessionRequestId,
    closed_through: Arc<AtomicU64>,
}

impl SessionPass {
    pub fn id(&self) -> SessionRequestId {
        self.id
    }
}

impl Drop for SessionPass {
    fn drop(&mut self) {
        self.closed_through.fetch_max(self.id.0, Ordering::Release);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SessionSubmitError {
    #[error("invalid set of Session recording slots")]
    InvalidSlots,
    #[error("Session command stamp does not match the latest published graph")]
    Stale,
    #[error("Session command or receipt queue is full")]
    Full,
    #[error("the audio endpoint is closed")]
    Closed,
    #[error("Session request identifiers are exhausted")]
    IdExhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionReceipt {
    pub id: SessionRequestId,
    pub stamp: GraphStamp,
    pub outcome: SessionOutcome,
    pub(crate) seek_version: u64,
    has_stopped_slots: bool,
    stopped_scene: Option<usize>,
    start_on_accept: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionOutcome {
    Queued {
        scene: usize,
        frame: u64,
    },
    Canceled {
        was_pending: bool,
    },
    ReturnedToArrangement,
    TrackReturned {
        track: usize,
    },
    SlotQueued {
        track: usize,
        scene: usize,
        frame: u64,
    },
    SlotGroupQueued {
        frame: u64,
    },
    SlotGroupStopped {
        frame: u64,
    },
    SlotCanceled {
        track: usize,
        was_pending: bool,
    },
    SlotReleased {
        track: usize,
        scene: usize,
        frame: Option<u64>,
    },
    SlotStopped {
        track: usize,
        frame: u64,
    },
    SceneStopped {
        scene: usize,
        frame: Option<u64>,
    },
    ActiveSlotsCaptured {
        frame: u64,
    },
    SceneSnapshot {
        frame: u64,
        count: usize,
    },
    LaunchSnapshot {
        count: usize,
        scene: Option<usize>,
        revision: u64,
    },
    SceneSnapshotFull,
    SessionStopped {
        frame: Option<u64>,
    },
    SlotState {
        track: usize,
        pending: Option<usize>,
        active: Option<usize>,
        position_millibeats: Option<u64>,
        frame: u64,
    },
    Rejected(SceneError),
    DeviceAction {
        live: bool,
        result: ndms_engine::BuiltinDeviceOutcome,
    },
    RendererFaulted,
    Stale,
    Superseded,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionEvent {
    pub sequence: u64,
    pub stamp: GraphStamp,
    pub kind: SessionEventKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionTempo {
    pub frame: u64,
    beat: u64,
    bpm: u64,
}

impl SessionTempo {
    fn new(frame: u64, beat: f64, bpm: f64) -> Self {
        Self {
            frame,
            beat: beat.to_bits(),
            bpm: bpm.to_bits(),
        }
    }

    pub fn beat(self) -> f64 {
        f64::from_bits(self.beat)
    }

    pub fn bpm(self) -> f64 {
        f64::from_bits(self.bpm)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEventKind {
    Transition(SessionTransition),
    Tempo(SessionTempo),
    Wrapped {
        end: u64,
        landing: u64,
    },
    PassStarted {
        request: SessionRequestId,
        clock: SessionTempo,
    },
    ActiveSlotSnapshot {
        frame: u64,
    },
    QueuedClip {
        request: SessionRequestId,
        track: usize,
        scene: usize,
        direct: bool,
    },
    SceneClip {
        request: SessionRequestId,
        track: usize,
        scene: usize,
    },
    GraphReplaced {
        next: GraphStamp,
        frame: u64,
    },
    /// The take continues on a graph with another project tempo. `frame` is the outgoing
    /// position. `clock` gives the position and tempo of the same instant in the next graph.
    TakeTempo {
        next: GraphStamp,
        frame: u64,
        clock: SessionTempo,
    },
    /// The take continues on an edited graph from this position.
    /// Transitions after this event use the track order of `next`.
    TakeCarried {
        next: GraphStamp,
        frame: u64,
    },
    RenderFault {
        frame: u64,
    },
    Closed {
        frame: u64,
    },
}

#[derive(Clone, Copy)]
pub enum SessionPlayback {
    QueueScene(usize),
    CancelSceneIfPending {
        scene: usize,
        revision: Option<u64>,
    },
    CancelSlotIfPending {
        revision: Option<u64>,
        track: usize,
        scene: usize,
    },
    QueueSlotWithVelocity {
        track: usize,
        scene: usize,
        velocity: f32,
    },
    ReleaseSlot {
        track: usize,
        scene: usize,
    },
    StopSlot(usize),
    StopScene(usize),
    StopAllSession,
    ReturnToArrangement,
    ReturnTrackToArrangement(usize),
}

// Keep a whole take in one callback request, including takes larger than the queue.
#[derive(Clone, Copy)]
pub(crate) struct RecordingSlots {
    slots: [(u32, u32); MAX_RECORDING_SLOTS],
    len: usize,
}

impl RecordingSlots {
    pub(crate) fn new(slots: &[(usize, usize)]) -> Result<Self, SessionSubmitError> {
        let mut result = Self {
            slots: [(0, 0); MAX_RECORDING_SLOTS],
            len: slots.len(),
        };
        if slots.is_empty() || slots.len() > MAX_RECORDING_SLOTS {
            return Err(SessionSubmitError::InvalidSlots);
        }
        for (index, &(track, scene)) in slots.iter().enumerate() {
            if slots[..index].iter().any(|&(other, _)| other == track) {
                return Err(SessionSubmitError::InvalidSlots);
            }
            result.slots[index] = (
                track
                    .try_into()
                    .map_err(|_| SessionSubmitError::InvalidSlots)?,
                scene
                    .try_into()
                    .map_err(|_| SessionSubmitError::InvalidSlots)?,
            );
        }
        Ok(result)
    }

    fn iter(&self) -> impl Iterator<Item = (usize, usize)> + Clone {
        self.slots[..self.len]
            .iter()
            .map(|&(track, scene)| (track as usize, scene as usize))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Command {
    Playback(SessionPlayback),
    QueueLandingScene {
        scene: usize,
        quantum: Option<f64>,
    },
    QueueSlotImmediate {
        track: usize,
        scene: usize,
    },
    QueueRecordingBoundary {
        slots: RecordingSlots,
        quantized: bool,
    },
    CancelRecordingBoundaries(RecordingSlots),
    CancelScene(Option<usize>),
    QueueSlot {
        track: usize,
        scene: usize,
    },
    QueueSlotGroup {
        group: usize,
        scene: usize,
    },
    ToggleSlot {
        track: usize,
        scene: usize,
    },
    CancelSlot(usize),
    StopSlotGroup(usize),
    CaptureActiveSlots,
    StartPass,
    SnapshotActiveScene,
    SnapshotLaunches,
    ReadSlot(usize),
    DeviceAction(ndms_engine::BuiltinDeviceAction),
}

impl Command {
    /// Strata keeps its own clock, so a queued loop command still runs after play, seek or stop.
    pub(crate) fn outlives_transport(self) -> bool {
        matches!(
            self,
            Self::DeviceAction(ndms_engine::BuiltinDeviceAction::Audio { kind: 15, .. })
        )
    }

    pub(crate) fn interrupts_midi_preview(self) -> bool {
        match self {
            Self::Playback(action) => !matches!(
                action,
                SessionPlayback::ReleaseSlot { .. }
                    | SessionPlayback::CancelSceneIfPending { .. }
                    | SessionPlayback::CancelSlotIfPending { .. }
            ),
            Self::QueueLandingScene { .. }
            | Self::QueueSlotImmediate { .. }
            | Self::QueueRecordingBoundary { .. }
            | Self::QueueSlot { .. }
            | Self::QueueSlotGroup { .. }
            | Self::ToggleSlot { .. }
            | Self::StopSlotGroup(_)
            | Self::StartPass => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Request {
    id: SessionRequestId,
    pub stamp: GraphStamp,
    pub seek_version: u64,
    pub command: Command,
    reviewed: Option<(u64, u64)>,
}

impl Request {
    /// Whether the transport moved after this request. Devices keep no playhead
    /// (Nota's EngineDeviceParams.cpp:151-153), so only a stop withdraws their commands,
    /// while Strata keeps its own clock across transport changes.
    pub fn moved_past(self, seek: u64, stop: u64) -> bool {
        if self.command.outlives_transport() {
            return false;
        }
        match self.command {
            Command::DeviceAction(_) => stop.wrapping_sub(self.seek_version) as i64 > 0,
            _ => self.seek_version != seek,
        }
    }
}

pub(crate) struct SessionControl {
    requests: Producer<Request>,
    receipts: Consumer<SessionReceipt>,
    outstanding: VecDeque<(SessionRequestId, GraphStamp)>,
    launch_start: Option<(GraphStamp, u64, Option<usize>)>,
    events: Consumer<SessionEvent>,
    last_transition: u64,
    event_loss: Arc<AtomicU64>,
    device_action: Arc<AtomicU64>,
    closed_through: Arc<AtomicU64>,
    latest_pass: Option<SessionRequestId>,
}

pub(crate) struct SessionAudio {
    requests: Consumer<Request>,
    receipts: Producer<SessionReceipt>,
    events: Producer<SessionEvent>,
    last_transition: u64,
    event_loss: Arc<AtomicU64>,
    device_action: Arc<AtomicU64>,
    closed_through: Arc<AtomicU64>,
    event_sequence: u64,
    capture_clock: Option<(GraphStamp, SessionRequestId)>,
    // Modulo 2^64: a faster tempo moves the position back, a slower one moves it ahead.
    capture_wrap_offset: u64,
    /// Frames removed from the transport by every song loop wrap so far.
    pub looped_frames: u64,
}

pub(crate) fn connect() -> (SessionControl, SessionAudio) {
    let (request_out, request_in) = RingBuffer::new(REQUEST_CAPACITY);
    let (receipt_out, receipt_in) = RingBuffer::new(REQUEST_CAPACITY);
    let (event_out, event_in) = RingBuffer::new(SESSION_EVENT_CAPACITY);
    let device_action = Arc::new(AtomicU64::new(0));
    let closed_through = Arc::new(AtomicU64::new(0));
    let event_loss = Arc::new(AtomicU64::new(0));
    (
        SessionControl {
            requests: request_out,
            receipts: receipt_in,
            outstanding: VecDeque::with_capacity(REQUEST_CAPACITY),
            launch_start: None,
            events: event_in,
            last_transition: 0,
            event_loss: Arc::clone(&event_loss),
            device_action: Arc::clone(&device_action),
            closed_through: Arc::clone(&closed_through),
            latest_pass: None,
        },
        SessionAudio {
            requests: request_in,
            receipts: receipt_out,
            events: event_out,
            last_transition: 0,
            event_loss,
            device_action,
            closed_through,
            event_sequence: 0,
            capture_clock: None,
            capture_wrap_offset: 0,
            looped_frames: 0,
        },
    )
}

impl SessionControl {
    pub fn device_action_permit(&self, id: SessionRequestId) -> DeviceActionPermit {
        DeviceActionPermit {
            id,
            allowed: Arc::clone(&self.device_action),
        }
    }

    pub fn pass(&mut self, id: SessionRequestId) -> SessionPass {
        self.latest_pass = Some(id);
        SessionPass {
            id,
            closed_through: Arc::clone(&self.closed_through),
        }
    }

    pub fn has_active_pass(&self) -> bool {
        self.latest_pass
            .is_some_and(|id| id.0 > self.closed_through.load(Ordering::Acquire))
    }

    pub fn events_current(&self, loss: u64) -> bool {
        self.events.is_empty() && self.event_loss() == loss
    }

    pub fn submit(
        &mut self,
        stamp: GraphStamp,
        seek_version: u64,
        command: Command,
        reviewed_loss: Option<u64>,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        if self.outstanding.len() >= REQUEST_CAPACITY {
            return Err(SessionSubmitError::Full);
        }
        let id = SessionRequestId::allocate()?;
        if matches!(command, Command::DeviceAction(_)) {
            self.device_action.store(id.0, Ordering::Release);
        }
        self.requests
            .push(Request {
                id,
                stamp,
                seek_version,
                command,
                reviewed: reviewed_loss.map(|loss| (self.last_transition, loss)),
            })
            .map_err(|_| SessionSubmitError::Full)?;
        self.outstanding.push_back((id, stamp));
        Ok(id)
    }

    pub fn half_full(&self) -> bool {
        self.outstanding.len() >= REQUEST_CAPACITY / 2
    }

    pub fn take_launch_start(&mut self) -> Option<(GraphStamp, u64)> {
        if self.outstanding.is_empty() {
            self.launch_start
                .take()
                .map(|(stamp, seek, _)| (stamp, seek))
        } else {
            None
        }
    }

    pub fn receipt(&mut self, closed: bool) -> Option<SessionReceipt> {
        if let Ok(receipt) = self.receipts.pop() {
            let key = self.outstanding.pop_front();
            debug_assert_eq!(key, Some((receipt.id, receipt.stamp)));
            if receipt.start_on_accept {
                let scene = match receipt.outcome {
                    SessionOutcome::Queued { scene, .. } => Some(scene),
                    _ => None,
                };
                self.launch_start = Some((receipt.stamp, receipt.seek_version, scene));
            }
            if let Some((_, _, scene)) = self.launch_start {
                let pending = match scene {
                    Some(scene) => receipt.stopped_scene == Some(scene),
                    None => receipt.has_stopped_slots,
                };
                if !pending {
                    self.launch_start = None;
                }
            }
            return Some(receipt);
        }

        // Teardown publishes its final receipts before setting closed.
        if closed {
            self.outstanding
                .pop_front()
                .map(|(id, stamp)| SessionReceipt {
                    id,
                    stamp,
                    outcome: SessionOutcome::Closed,
                    seek_version: 0,
                    has_stopped_slots: false,
                    stopped_scene: None,
                    start_on_accept: false,
                })
        } else {
            None
        }
    }

    pub fn event(&mut self) -> Option<SessionEvent> {
        let event = self.events.pop().ok()?;
        if matches!(event.kind, SessionEventKind::Transition(_)) {
            self.last_transition = event.sequence;
        }
        Some(event)
    }

    pub fn event_loss(&self) -> u64 {
        self.event_loss.load(Ordering::Acquire)
    }
}

struct Performance<'a> {
    audio: &'a mut SessionAudio,
    stamp: GraphStamp,
}

impl SessionObserver for Performance<'_> {
    fn wrapped(&mut self, end: u64, landing: u64) {
        self.audio.looped_frames += end - landing;
        if let Some(stamp) = self.audio.recording_stamp() {
            self.audio.shift_capture_clock(end, landing);
            self.audio
                .event(stamp, SessionEventKind::Wrapped { end, landing });
        }
    }

    fn transition(&mut self, change: SessionTransition) {
        self.audio.transition(self.stamp, change);
    }

    fn tempo(&mut self, frame: u64, beat: f64, bpm: f64) {
        if let Some(stamp) = self.audio.recording_stamp() {
            self.audio.event(
                stamp,
                SessionEventKind::Tempo(SessionTempo::new(frame, beat, bpm)),
            );
        }
    }
}

impl SessionAudio {
    pub fn performance(&mut self, stamp: GraphStamp) -> impl SessionObserver + '_ {
        Performance { audio: self, stamp }
    }

    pub fn recording_position(&self, position: u64) -> Option<(SessionRequestId, u64)> {
        let (_, request) = self.capture_clock?;
        self.recording_stamp()?;
        Some((request, position.wrapping_add(self.capture_wrap_offset)))
    }

    fn shift_capture_clock(&mut self, from: u64, to: u64) {
        self.capture_wrap_offset = self.capture_wrap_offset.wrapping_add(from).wrapping_sub(to);
    }

    /// Keep the pass open on the next graph. Slots that graph could not continue stop.
    /// Without `tracks`, both graphs have the same track order.
    #[allow(clippy::too_many_arguments)]
    pub fn carry_take(
        &mut self,
        stamp: GraphStamp,
        previous: &Renderer,
        frame: u64,
        next: GraphStamp,
        renderer: &Renderer,
        tempo: bool,
        tracks: Option<&TrackMap>,
    ) {
        let landing = renderer.position();
        self.shift_capture_clock(frame, landing);
        if tempo {
            let clock = SessionTempo::new(landing, renderer.session_beat(), renderer.session_bpm());
            self.event(stamp, SessionEventKind::TakeTempo { next, frame, clock });
        }
        for track in 0..previous.session_track_count() {
            let continued = match tracks {
                Some(tracks) => tracks.next(track),
                None => Some(track),
            };
            if let Some(scene) = previous.active_slot(track)
                && continued.is_none_or(|track| renderer.active_slot(track).is_none())
            {
                self.transition(
                    stamp,
                    SessionTransition {
                        track,
                        scene,
                        frame: landing,
                        started: false,
                        capture: None,
                    },
                );
            }
        }
        if tracks.is_some() {
            self.event(
                stamp,
                SessionEventKind::TakeCarried {
                    next,
                    frame: landing,
                },
            );
        }
    }

    pub fn count(&self) -> usize {
        self.requests.slots()
    }

    pub fn next(&mut self, may_apply: impl FnOnce(Request) -> bool) -> Option<Request> {
        if self.receipts.is_full() || !may_apply(*self.requests.peek().ok()?) {
            return None;
        }
        self.requests.pop().ok()
    }

    pub fn superseded(&self, request: Request) -> bool {
        request.reviewed.is_some_and(|(transition, loss)| {
            transition != self.last_transition || loss != self.event_loss.load(Ordering::Acquire)
        })
    }

    pub fn acknowledge(
        &mut self,
        request: Request,
        outcome: SessionOutcome,
        stopped: Option<&Renderer>,
    ) {
        self.receipts
            .push(SessionReceipt {
                id: request.id,
                stamp: request.stamp,
                outcome,
                seek_version: request.seek_version,
                has_stopped_slots: stopped.is_some_and(Renderer::has_active_or_pending_slots),
                stopped_scene: stopped.and_then(Renderer::pending_scene),
                start_on_accept: matches!(outcome, SessionOutcome::SlotGroupQueued { .. })
                    || matches!(request.command, Command::Playback(_))
                        && matches!(
                            outcome,
                            SessionOutcome::Queued { .. } | SessionOutcome::SlotQueued { .. }
                        ),
            })
            .expect("reserved Session receipt slot");
    }

    pub(crate) fn recording_stamp(&self) -> Option<GraphStamp> {
        let (stamp, id) = self.capture_clock?;
        (id.0 > self.closed_through.load(Ordering::Acquire)).then_some(stamp)
    }

    pub fn event(&mut self, stamp: GraphStamp, kind: SessionEventKind) {
        // A pass keeps its opening revision through folds, up to the first actual replacement.
        let stamp = match kind {
            SessionEventKind::GraphReplaced { .. } | SessionEventKind::Closed { .. } => {
                let original = self.recording_stamp();
                self.capture_clock = None;
                original.unwrap_or(stamp)
            }
            SessionEventKind::Transition(_)
            | SessionEventKind::TakeTempo { .. }
            | SessionEventKind::TakeCarried { .. }
            | SessionEventKind::RenderFault { .. } => self.recording_stamp().unwrap_or(stamp),
            _ => stamp,
        };
        self.event_sequence = self.event_sequence.wrapping_add(1);
        let event = SessionEvent {
            sequence: self.event_sequence,
            stamp,
            kind,
        };
        if self.events.push(event).is_err() {
            self.note_loss();
        } else if matches!(kind, SessionEventKind::Transition(_)) {
            self.last_transition = event.sequence;
        }
    }

    pub fn transition(&mut self, stamp: GraphStamp, change: SessionTransition) {
        self.event(stamp, SessionEventKind::Transition(change));
    }

    pub fn render_fault(&mut self, stamp: GraphStamp, frame: u64) {
        self.note_loss();
        self.event(stamp, SessionEventKind::RenderFault { frame });
    }

    pub fn note_loss(&self) {
        self.event_loss.fetch_add(1, Ordering::Release);
    }

    /// Open a take's pass on the frame that the take was armed on. A tempo changed during its
    /// count-in can have moved the playhead from there.
    pub(crate) fn open_take(
        &mut self,
        renderer: &Renderer,
        (stamp, id): (GraphStamp, SessionRequestId),
        armed: u64,
    ) {
        self.capture_slots(renderer, stamp, Some(id));
        self.shift_capture_clock(armed, renderer.position());
    }

    pub(crate) fn capture_slots(
        &mut self,
        renderer: &Renderer,
        stamp: GraphStamp,
        pass: Option<SessionRequestId>,
    ) -> SessionOutcome {
        let frame = renderer.position();
        if let Some(id) = pass {
            if id.0 <= self.closed_through.load(Ordering::Acquire) {
                return SessionOutcome::Superseded;
            }
            self.capture_clock = Some((stamp, id));
            self.capture_wrap_offset = 0;
            self.event(
                stamp,
                SessionEventKind::PassStarted {
                    request: id,
                    clock: SessionTempo::new(
                        frame,
                        renderer.session_beat(),
                        renderer.session_bpm(),
                    ),
                },
            );
        }
        for track in 0..renderer.session_track_count() {
            if let Some((scene, phase, gain)) = renderer.active_slot_capture(track, frame) {
                self.transition(
                    stamp,
                    SessionTransition {
                        track,
                        scene,
                        frame,
                        started: true,
                        capture: Some(ndms_engine::SlotCapture::new(phase, gain)),
                    },
                );
            }
        }
        if pass.is_none() {
            self.event(stamp, SessionEventKind::ActiveSlotSnapshot { frame });
        }
        SessionOutcome::ActiveSlotsCaptured { frame }
    }

    pub fn apply(
        &mut self,
        renderer: &mut Renderer,
        stamp: GraphStamp,
        request: Request,
        arrangement_running: bool,
        playing: bool,
    ) -> SessionOutcome {
        match request.command {
            Command::DeviceAction(action) => {
                let allowed = self
                    .device_action
                    .compare_exchange(request.id.0, 0, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok();
                if !allowed {
                    SessionOutcome::Superseded
                } else {
                    SessionOutcome::DeviceAction {
                        live: playing,
                        result: renderer.run_builtin_device_action(action),
                    }
                }
            }
            Command::SnapshotActiveScene | Command::SnapshotLaunches => {
                let queued = matches!(request.command, Command::SnapshotLaunches);
                let tracks = 0..renderer.session_track_count();
                let (active, waiting) = tracks.clone().fold((0, 0), |(active, waiting), track| {
                    (
                        active + usize::from(renderer.active_slot(track).is_some()),
                        waiting + usize::from(queued && renderer.pending_slot(track).is_some()),
                    )
                });
                let capacity = self.events.slots();
                if active > capacity {
                    return SessionOutcome::SceneSnapshotFull;
                }
                // Preserve capture_scene when only the additional queue would overflow.
                let queued = queued && active + waiting <= capacity;
                let count = if queued { active + waiting } else { active };
                for track in tracks {
                    if let Some(scene) = renderer.active_slot(track) {
                        self.event(
                            request.stamp,
                            SessionEventKind::SceneClip {
                                request: request.id,
                                track,
                                scene,
                            },
                        );
                    }
                    if queued && let Some((scene, direct)) = renderer.queued_slot(track) {
                        self.event(
                            request.stamp,
                            SessionEventKind::QueuedClip {
                                request: request.id,
                                track,
                                scene,
                                direct,
                            },
                        );
                    }
                }
                if queued {
                    SessionOutcome::LaunchSnapshot {
                        count,
                        scene: renderer.cancellable_scene(),
                        revision: renderer.launch_revision(),
                    }
                } else {
                    SessionOutcome::SceneSnapshot {
                        frame: renderer.position(),
                        count,
                    }
                }
            }
            Command::CaptureActiveSlots => self.capture_slots(renderer, request.stamp, None),
            Command::StartPass => self.capture_slots(renderer, request.stamp, Some(request.id)),
            Command::Playback(SessionPlayback::QueueScene(scene)) => {
                let before = renderer.session_bpm();
                match renderer.queue_scene_with_arrangement(scene, arrangement_running) {
                    Ok(frame) => {
                        // On the first callback the clock can change before rendering starts.
                        if !arrangement_running && before != renderer.session_bpm() {
                            self.performance(stamp).tempo(
                                renderer.position(),
                                renderer.session_beat(),
                                renderer.session_bpm(),
                            );
                        }
                        SessionOutcome::Queued { scene, frame }
                    }
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::QueueLandingScene {
                quantum: Some(quantum),
                ..
            } if !(0.0..=32.0).contains(&quantum) => {
                SessionOutcome::Rejected(SceneError::IncompatibleClock)
            }
            Command::QueueLandingScene { scene, quantum } => {
                match renderer.queue_landing_scene(scene, quantum) {
                    Ok(frame) => SessionOutcome::Queued { scene, frame },
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::QueueSlotImmediate { track, scene } => {
                match renderer.queue_slot_immediate(track, scene) {
                    Ok(frame) => SessionOutcome::SlotQueued {
                        track,
                        scene,
                        frame,
                    },
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::QueueRecordingBoundary { slots, quantized } => {
                if !playing {
                    return SessionOutcome::Rejected(SceneError::IncompatibleClock);
                }
                let (track, scene) = slots.iter().next().expect("nonempty recording targets");
                let looped = self.looped_frames;
                match renderer
                    .queue_recording_slots(slots.iter(), !quantized, arrangement_running)
                    .map(|frame| frame + looped)
                {
                    Ok(frame) if slots.len > 1 => SessionOutcome::SlotGroupQueued { frame },
                    Ok(frame) => SessionOutcome::SlotQueued {
                        track,
                        scene,
                        frame,
                    },
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::CancelRecordingBoundaries(slots) => {
                let mut was_pending = false;
                for (track, scene) in slots.iter() {
                    was_pending |= renderer.cancel_slot_if_pending(track, scene);
                }
                SessionOutcome::Canceled { was_pending }
            }
            // The Studio button targets the pending scene. MCP and scripts target the
            // whole row, including individual clips queued outside a scene launch.
            Command::CancelScene(expected) => SessionOutcome::Canceled {
                was_pending: expected.is_none_or(|scene| renderer.pending_scene() == Some(scene))
                    && renderer.cancel_scene(),
            },
            Command::Playback(SessionPlayback::CancelSceneIfPending { scene, revision }) => {
                if revision.is_some_and(|expected| expected != renderer.launch_revision()) {
                    return SessionOutcome::Superseded;
                }
                SessionOutcome::Canceled {
                    was_pending: renderer.cancel_scene_row(scene),
                }
            }
            Command::Playback(SessionPlayback::ReturnToArrangement) => {
                renderer.return_to_arrangement_with_session_changes(|change| {
                    self.transition(stamp, change)
                });
                SessionOutcome::ReturnedToArrangement
            }
            Command::Playback(SessionPlayback::ReturnTrackToArrangement(track)) => {
                match renderer.return_track_to_arrangement_with_session_changes(track, |change| {
                    self.transition(stamp, change)
                }) {
                    Ok(()) => SessionOutcome::TrackReturned { track },
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::ToggleSlot { track, scene } if renderer.pending_slot(track) == Some(scene) => {
                SessionOutcome::SlotCanceled {
                    track,
                    was_pending: renderer.cancel_slot_if_pending(track, scene),
                }
            }
            Command::ToggleSlot { track, scene } if renderer.active_slot(track) == Some(scene) => {
                match renderer.stop_slot(track) {
                    Ok(frame) => SessionOutcome::SlotStopped { track, frame },
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::QueueSlot { track, scene } | Command::ToggleSlot { track, scene } => {
                match renderer.queue_slot_with_arrangement(track, scene, arrangement_running) {
                    Ok(frame) => SessionOutcome::SlotQueued {
                        track,
                        scene,
                        frame,
                    },
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::QueueSlotGroup { group, scene } => {
                match renderer.queue_slot_group(group, scene, arrangement_running) {
                    Ok(frame) => SessionOutcome::SlotGroupQueued { frame },
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::Playback(SessionPlayback::QueueSlotWithVelocity {
                track,
                scene,
                velocity,
            }) => {
                match renderer.queue_slot_with_velocity(track, scene, velocity, arrangement_running)
                {
                    Ok(frame) => SessionOutcome::SlotQueued {
                        track,
                        scene,
                        frame,
                    },
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::CancelSlot(track) if track < renderer.session_track_count() => {
                SessionOutcome::SlotCanceled {
                    track,
                    was_pending: renderer.cancel_slot(track),
                }
            }
            Command::Playback(SessionPlayback::CancelSlotIfPending {
                track,
                scene,
                revision,
            }) => {
                if revision.is_some_and(|expected| expected != renderer.launch_revision()) {
                    return SessionOutcome::Superseded;
                }
                SessionOutcome::SlotCanceled {
                    track,
                    was_pending: renderer.cancel_slot_if_pending(track, scene),
                }
            }
            Command::Playback(SessionPlayback::ReleaseSlot { track, scene }) => {
                match renderer.release_slot(track, scene) {
                    Ok(frame) => SessionOutcome::SlotReleased {
                        track,
                        scene,
                        frame,
                    },
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::Playback(SessionPlayback::StopSlot(track)) => {
                match renderer.stop_slot_with_transport(track, playing) {
                    Ok(frame) => SessionOutcome::SlotStopped { track, frame },
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::StopSlotGroup(group) => match renderer.stop_slot_group(group, playing) {
                Ok(frame) => SessionOutcome::SlotGroupStopped { frame },
                Err(error) => SessionOutcome::Rejected(error),
            },
            Command::Playback(SessionPlayback::StopScene(scene)) => {
                match renderer.stop_scene(scene) {
                    Ok(frame) => SessionOutcome::SceneStopped { scene, frame },
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::Playback(SessionPlayback::StopAllSession) => match renderer.stop_all_session()
            {
                Ok(frame) => SessionOutcome::SessionStopped { frame },
                Err(error) => SessionOutcome::Rejected(error),
            },
            Command::ReadSlot(track) if track < renderer.session_track_count() => {
                SessionOutcome::SlotState {
                    track,
                    pending: renderer.pending_slot(track),
                    active: renderer.active_slot(track),
                    position_millibeats: renderer
                        .active_slot_position(track)
                        .map(|beat| (beat * 1000.0).round_ties_even() as u64),
                    frame: renderer.position(),
                }
            }
            Command::CancelSlot(track) | Command::ReadSlot(track) => {
                SessionOutcome::Rejected(SceneError::InvalidTrack(track))
            }
        }
    }
}
