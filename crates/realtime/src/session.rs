// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ndms_engine::{Renderer, SceneError, SessionTransition};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::GraphStamp;

const REQUEST_CAPACITY: usize = 8;
const EVENT_CAPACITY: usize = 128;
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionRequestId(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SessionSubmitError {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEventKind {
    Transition(SessionTransition),
    ActiveSlotSnapshot {
        frame: u64,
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
    RenderFault {
        frame: u64,
    },
    Closed {
        frame: u64,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum Command {
    QueueScene(usize),
    QueueLandingScene {
        scene: usize,
        quantum: Option<f64>,
    },
    QueueSlotImmediate {
        track: usize,
        scene: usize,
    },
    CancelScene,
    CancelSceneIfPending(usize),
    ReturnToArrangement,
    ReturnTrackToArrangement(usize),
    QueueSlot {
        track: usize,
        scene: usize,
    },
    QueueSlotWithVelocity {
        track: usize,
        scene: usize,
        velocity: f32,
    },
    CancelSlot(usize),
    CancelSlotIfPending {
        track: usize,
        scene: usize,
    },
    ReleaseSlot {
        track: usize,
        scene: usize,
    },
    StopSlot(usize),
    StopScene(usize),
    StopAllSession,
    CaptureActiveSlots,
    SnapshotActiveScene,
    ReadSlot(usize),
    DeviceAction(ndms_engine::BuiltinDeviceAction),
}

#[derive(Clone, Copy)]
pub(crate) struct Request {
    id: SessionRequestId,
    pub stamp: GraphStamp,
    pub seek_version: u64,
    pub command: Command,
}

pub(crate) struct SessionControl {
    requests: Producer<Request>,
    receipts: Consumer<SessionReceipt>,
    outstanding: VecDeque<(SessionRequestId, GraphStamp)>,
    events: Consumer<SessionEvent>,
    event_loss: Arc<AtomicU64>,
}

pub(crate) struct SessionAudio {
    requests: Consumer<Request>,
    receipts: Producer<SessionReceipt>,
    events: Producer<SessionEvent>,
    event_loss: Arc<AtomicU64>,
    event_sequence: u64,
}

pub(crate) fn connect() -> (SessionControl, SessionAudio) {
    let (request_out, request_in) = RingBuffer::new(REQUEST_CAPACITY);
    let (receipt_out, receipt_in) = RingBuffer::new(REQUEST_CAPACITY);
    let (event_out, event_in) = RingBuffer::new(EVENT_CAPACITY);
    let event_loss = Arc::new(AtomicU64::new(0));
    (
        SessionControl {
            requests: request_out,
            receipts: receipt_in,
            outstanding: VecDeque::with_capacity(REQUEST_CAPACITY),
            events: event_in,
            event_loss: Arc::clone(&event_loss),
        },
        SessionAudio {
            requests: request_in,
            receipts: receipt_out,
            events: event_out,
            event_loss,
            event_sequence: 0,
        },
    )
}

impl SessionControl {
    pub fn submit(
        &mut self,
        stamp: GraphStamp,
        seek_version: u64,
        command: Command,
    ) -> Result<SessionRequestId, SessionSubmitError> {
        if self.outstanding.len() >= REQUEST_CAPACITY {
            return Err(SessionSubmitError::Full);
        }
        let id = NEXT_REQUEST
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current.checked_add(1)
            })
            .map(SessionRequestId)
            .map_err(|_| SessionSubmitError::IdExhausted)?;
        self.requests
            .push(Request {
                id,
                stamp,
                seek_version,
                command,
            })
            .map_err(|_| SessionSubmitError::Full)?;
        self.outstanding.push_back((id, stamp));
        Ok(id)
    }

    pub fn receipt(&mut self, closed: bool) -> Option<SessionReceipt> {
        if let Ok(receipt) = self.receipts.pop() {
            let key = self.outstanding.pop_front();
            debug_assert_eq!(key, Some((receipt.id, receipt.stamp)));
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
                })
        } else {
            None
        }
    }

    pub fn event(&mut self) -> Option<SessionEvent> {
        self.events.pop().ok()
    }

    pub fn event_loss(&self) -> u64 {
        self.event_loss.load(Ordering::Acquire)
    }
}

impl SessionAudio {
    pub fn count(&self) -> usize {
        self.requests.slots()
    }

    pub fn next(&mut self, may_apply: impl FnOnce(Request) -> bool) -> Option<Request> {
        if self.receipts.is_full() || !may_apply(*self.requests.peek().ok()?) {
            return None;
        }
        self.requests.pop().ok()
    }

    pub fn acknowledge(&mut self, request: Request, outcome: SessionOutcome) {
        self.receipts
            .push(SessionReceipt {
                id: request.id,
                stamp: request.stamp,
                outcome,
            })
            .expect("reserved Session receipt slot");
    }

    pub fn event(&mut self, stamp: GraphStamp, kind: SessionEventKind) {
        self.event_sequence = self.event_sequence.wrapping_add(1);
        let event = SessionEvent {
            sequence: self.event_sequence,
            stamp,
            kind,
        };
        if self.events.push(event).is_err() {
            self.note_loss();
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

    pub fn apply(
        &mut self,
        renderer: &mut Renderer,
        stamp: GraphStamp,
        request: Request,
        arrangement_running: bool,
        device_action_allowed: bool,
        playing: bool,
    ) -> SessionOutcome {
        match request.command {
            Command::DeviceAction(action) => {
                if !device_action_allowed {
                    SessionOutcome::Superseded
                } else {
                    SessionOutcome::DeviceAction {
                        live: playing,
                        result: renderer.run_builtin_device_action(action),
                    }
                }
            }
            Command::SnapshotActiveScene => {
                let tracks = 0..renderer.session_track_count();
                let count = tracks
                    .clone()
                    .filter(|&track| renderer.active_slot(track).is_some())
                    .count();
                if count > self.events.slots() {
                    return SessionOutcome::SceneSnapshotFull;
                }
                for track in tracks {
                    if let Some(scene) = renderer.active_slot(track) {
                        self.event(
                            stamp,
                            SessionEventKind::SceneClip {
                                request: request.id,
                                track,
                                scene,
                            },
                        );
                    }
                }
                SessionOutcome::SceneSnapshot {
                    frame: renderer.position(),
                    count,
                }
            }
            Command::CaptureActiveSlots => {
                let frame = renderer.position();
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
                self.event(stamp, SessionEventKind::ActiveSlotSnapshot { frame });
                SessionOutcome::ActiveSlotsCaptured { frame }
            }
            Command::QueueScene(scene) => {
                match renderer.queue_scene_with_arrangement(scene, arrangement_running) {
                    Ok(frame) => SessionOutcome::Queued { scene, frame },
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
            Command::CancelScene => SessionOutcome::Canceled {
                was_pending: renderer.cancel_scene(),
            },
            Command::CancelSceneIfPending(scene) => SessionOutcome::Canceled {
                was_pending: renderer.pending_scene() == Some(scene) && renderer.cancel_scene(),
            },
            Command::ReturnToArrangement => {
                renderer.return_to_arrangement_with_session_changes(|change| {
                    self.transition(stamp, change)
                });
                SessionOutcome::ReturnedToArrangement
            }
            Command::ReturnTrackToArrangement(track) => {
                match renderer.return_track_to_arrangement_with_session_changes(track, |change| {
                    self.transition(stamp, change)
                }) {
                    Ok(()) => SessionOutcome::TrackReturned { track },
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::QueueSlot { track, scene } => {
                match renderer.queue_slot_with_arrangement(track, scene, arrangement_running) {
                    Ok(frame) => SessionOutcome::SlotQueued {
                        track,
                        scene,
                        frame,
                    },
                    Err(error) => SessionOutcome::Rejected(error),
                }
            }
            Command::QueueSlotWithVelocity {
                track,
                scene,
                velocity,
            } => {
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
            Command::CancelSlotIfPending { track, scene } => SessionOutcome::SlotCanceled {
                track,
                was_pending: renderer.pending_slot(track) == Some(scene)
                    && renderer.cancel_slot(track),
            },
            Command::ReleaseSlot { track, scene } => match renderer.release_slot(track, scene) {
                Ok(frame) => SessionOutcome::SlotReleased {
                    track,
                    scene,
                    frame,
                },
                Err(error) => SessionOutcome::Rejected(error),
            },
            Command::StopSlot(track) => match renderer.stop_slot(track) {
                Ok(frame) => SessionOutcome::SlotStopped { track, frame },
                Err(error) => SessionOutcome::Rejected(error),
            },
            Command::StopScene(scene) => match renderer.stop_scene(scene) {
                Ok(frame) => SessionOutcome::SceneStopped { scene, frame },
                Err(error) => SessionOutcome::Rejected(error),
            },
            Command::StopAllSession => match renderer.stop_all_session() {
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
