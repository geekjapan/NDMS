// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

use eframe::egui::Context;
use ndms_mcp::{HostOutcome, TakeRetryResult};
use ndms_realtime::{SessionEventKind, SessionOutcome, SessionRequestId, Snapshot};
use ndms_recording::RecordingError;
use ndms_session::{SessionTakeFollow, SessionTakeKind, SessionTakePlan, Stamp, TrackId};

use super::{
    Capture, Finished, Intent, Origin, Phase, RecordingState,
    capture::{AudioSource, Settings, SlotBus, Target},
};

pub(super) type OpenSlotCapture =
    fn(
        &Path,
        Origin,
        &ndms_session::ProjectSession,
        &Settings,
        Option<u32>,
        Target,
    ) -> Result<(Capture, Option<Vec<ndms_io::OutputMonitor>>), String>;
use crate::{
    Desktop,
    playback::{Playback, SlotCountIn},
};

pub(super) struct Active {
    pub(super) plan: SessionTakePlan,
    pub(super) cancelled: bool,
    boundary_stamp: Option<Stamp>,
    /// The unquantized launch of the clip that this take adds to, until its frame is known.
    clip_launch: Option<SessionRequestId>,
    /// The callback has not yet reported the quantum of this launch.
    launch: Option<SessionRequestId>,
    pub(super) retry_boundary: Option<RetryBoundary>,
    pub(super) count_in_clock: Option<ndms_io::RecordingClock>,
    suppress_landing: bool,
    frame: u64,
}

pub(super) struct Authorization {
    receiver: mpsc::Receiver<Result<(), ndms_io::IoError>>,
    stamp: Stamp,
    pub(super) track: TrackId,
    pub(super) scene: usize,
}

pub(super) struct Joined {
    active: Active,
    phase: JoinPhase,
}

enum JoinPhase {
    Capturing(Box<Capture>),
    Finishing(mpsc::Receiver<Finished>, PathBuf),
}

impl Joined {
    pub(super) fn capture(&self) -> Option<&Capture> {
        match &self.phase {
            JoinPhase::Capturing(capture) => Some(capture),
            JoinPhase::Finishing(..) => None,
        }
    }

    pub(super) fn journal(&self) -> &Path {
        match &self.phase {
            JoinPhase::Capturing(capture) => capture.directory(),
            JoinPhase::Finishing(_, journal) => journal,
        }
    }

    #[cfg(test)]
    pub(super) fn finishing(&mut self) -> Option<&mut mpsc::Receiver<Finished>> {
        match &mut self.phase {
            JoinPhase::Capturing(_) => None,
            JoinPhase::Finishing(receiver, _) => Some(receiver),
        }
    }

    pub(super) fn capture_mut(&mut self) -> Option<&mut Capture> {
        match &mut self.phase {
            JoinPhase::Capturing(capture) => Some(capture),
            JoinPhase::Finishing(..) => None,
        }
    }
}

pub(super) struct RetryBoundary {
    request: SessionRequestId,
    pub(super) host: Option<super::mcp::Request>,
}

pub(super) struct SlotRetry {
    quantized: bool,
    others: Vec<SessionTakePlan>,
}

impl RetryBoundary {
    fn finish(self, stamp: Stamp, result: TakeRetryResult) {
        if let Some(host) = self.host {
            host.finish(Ok(HostOutcome::TakeRetried(result)), stamp);
        }
    }
}

impl Active {
    fn new(plan: SessionTakePlan, queued: bool) -> Self {
        Self {
            plan,
            cancelled: false,
            boundary_stamp: queued.then_some(plan.stamp),
            clip_launch: None,
            launch: None,
            retry_boundary: None,
            count_in_clock: None,
            suppress_landing: false,
            frame: plan.capture_frame,
        }
    }

    fn launching(mut self, request: Option<SessionRequestId>) -> Self {
        let unquantized = self.plan.start_frame == self.plan.capture_frame;
        self.clip_launch = request.filter(|_| unquantized && self.plan.overdub_length().is_some());
        self
    }

    /// The output's frame on the take's clock, which runs on while the song loops or changes
    /// tempo. `None` once this output can no longer be the one that the take started on.
    fn frame_at(
        &self,
        capture: &Capture,
        session: &ndms_session::ProjectSession,
        clock: &Snapshot,
    ) -> Option<u64> {
        let frame = elapsed(&self.plan, clock)?;
        capture
            .slot_position(session, clock, frame, self.frame)
            .filter(|&frame| frame >= self.frame && clock.device_rate() == Some(self.plan.rate))
    }

    fn pending(&self, capture: &Capture) -> bool {
        self.frame < self.plan.start_frame || capture.before_start()
    }

    pub(super) fn cancel_waiting(&mut self, playback: &mut Playback, capture: &Capture) {
        if self.count_in_clock.is_some() && playback.slot_count_pending() {
            self.cancelled = true;
            playback.cancel_slot_count_in(self.plan);
        } else if self.pending(capture) || self.retry_boundary.is_some() {
            self.cancelled = true;
            self.launch = None;
            if let Some(queued) = self.boundary_stamp {
                let plan = self.plan;
                playback.cancel_recording_boundaries(
                    plan,
                    queued,
                    !capture.unplaced(),
                    &[(plan.track_index, plan.scene)],
                );
            }
        }
        if let Some(boundary) = self.retry_boundary.take() {
            boundary.finish(self.plan.stamp, TakeRetryResult::Failed);
        }
    }
}

impl Active {
    /// Start the open input on the frame where the callback launched the slot.
    fn place(
        &mut self,
        session: &ndms_session::ProjectSession,
        capture: &mut Capture,
        outcome: SessionOutcome,
    ) -> Result<(), String> {
        let (SessionOutcome::SlotQueued { frame, .. } | SessionOutcome::SlotGroupQueued { frame }) =
            outcome
        else {
            return Err("Playback did not accept the Session recording boundary.".into());
        };
        // The callback counts on through song loops, as the plan does from its own first lap.
        let frame = frame
            .checked_sub(self.plan.looped_frames)
            .ok_or("Playback changed before the Session recording started.")?;
        self.plan = self
            .plan
            .launched_at(session, frame)
            .map_err(|error| error.to_string())?;
        capture.place_slot(&self.plan);
        Ok(())
    }
}

fn with_journal(error: &str, capture: &Capture) -> String {
    let journal = capture.directory().display();
    format!("{error} Recovery journal: {journal}")
}

fn recording_clock(
    playback: &mut Playback,
    session: &ndms_session::ProjectSession,
) -> Result<Snapshot, String> {
    playback
        .slot_recording_clock(session)
        .ok_or_else(|| "Playback changed before the Session recording started.".into())
}

/// Playback runs on while the inputs open, so a quantum that has passed moves to the next one.
fn next_quantum(
    session: &ndms_session::ProjectSession,
    plan: SessionTakePlan,
    clock: &Snapshot,
) -> Result<SessionTakePlan, String> {
    let position =
        elapsed(&plan, clock).ok_or("Playback changed before the Session recording started.")?;
    if position <= plan.start_frame {
        return Ok(plan);
    }
    SessionTakePlan::new(session, plan.track, plan.scene, plan.rate, clock.position)
        .and_then(|next| {
            let wait = next.start_frame - clock.position;
            plan.launched_at(session, position + wait)
        })
        .map_err(|error| error.to_string())
}

/// Launch the slot of a take once its input is open. The callback picks the quantum when it
/// has to stop what the track plays.
fn launch_slot(
    playback: &mut Playback,
    session: &ndms_session::ProjectSession,
    mut plan: SessionTakePlan,
    capture: &mut Capture,
    quantized: bool,
) -> Result<Active, String> {
    let quantized = quantized && plan.start_frame > plan.capture_frame;
    if quantized {
        plan = next_quantum(session, plan, &recording_clock(playback, session)?)?;
    }
    let request = playback.queue_recording_boundary(session, plan, quantized)?;
    let mut active = Active::new(plan, request.is_some());
    active.launch = request.filter(|_| quantized);
    if active.launch.is_none() {
        active = active.launching(request);
        capture.place_slot(&plan);
    }
    Ok(active)
}

/// The output's frame counted from the plan's clock, with later song loop wraps added back.
pub(crate) fn elapsed(plan: &SessionTakePlan, clock: &Snapshot) -> Option<u64> {
    let looped = clock.looped_frames.checked_sub(plan.looped_frames)?;
    Some(clock.position + looped)
}

pub(super) struct Landing {
    stamp: Stamp,
    track: TrackId,
    scene: usize,
    follow: Option<SessionTakeFollow>,
    launched: Option<u64>,
    until: Instant,
}

pub(crate) struct RemoteSlotTake<'a> {
    pub(crate) plan: SessionTakePlan,
    pub(crate) pending: bool,
    capture: &'a Capture,
}

impl RemoteSlotTake<'_> {
    pub(super) fn directory(&self) -> &Path {
        self.capture.directory()
    }

    pub(crate) fn preview(&self) -> Option<(ndms_recording::TakePreview, u64)> {
        if self.pending {
            return None;
        }
        self.capture.take_preview()
    }

    /// The beats that the take has recorded at a capture sample.
    pub(crate) fn beats(&self, tempo: &ndms_transport::TempoMap, sample: i128) -> f64 {
        self.capture.slot_beats(&self.plan, tempo, sample)
    }

    pub(crate) fn length(&self, tempo: &ndms_transport::TempoMap, now: u64) -> Option<f64> {
        self.capture.slot_length(&self.plan, tempo, now)
    }

    /// The slot's own position while the playhead stands on `beat`. A MIDI slot plays on where a
    /// tempo edit or the song loop moves the playhead.
    pub(super) fn position(&self, tempo: Option<&ndms_transport::TempoMap>, beat: f64) -> f64 {
        tempo
            .and_then(|tempo| self.capture.slot_counter(&self.plan, tempo))
            .unwrap_or_else(|| (beat - self.plan.start_beat).max(0.0))
    }
}

impl RecordingState {
    /// Whether every slot of the take is recording and can continue on an edited project.
    pub(super) fn slots_take_edits(&self) -> bool {
        self.every_slot(Capture::slot_takes_edits)
    }

    /// Whether they can continue through a tempo edit too.
    pub(super) fn slots_take_tempo(&self, project: &ndms_session::ProjectSession) -> bool {
        self.every_slot(|capture| capture.slot_takes_tempo(project))
    }

    fn every_slot(&self, follows: impl Fn(&Capture) -> bool) -> bool {
        let takes = |active: &Active, capture: &Capture| {
            !active.cancelled
                && active.retry_boundary.is_none()
                && active.count_in_clock.is_none()
                && !active.pending(capture)
                && follows(capture)
        };
        let primary = match (&self.active_slot, &self.phase) {
            (Some(active), Phase::Capturing(capture)) => takes(active, capture),
            (None, Phase::Idle) => true,
            _ => false,
        };
        primary
            && (self.joined_slots.iter())
                .all(|slot| (slot.capture()).is_some_and(|capture| takes(&slot.active, capture)))
    }

    fn slot_lanes_mut(&mut self) -> impl Iterator<Item = (&mut Active, &mut Capture)> {
        let primary = match (&mut self.active_slot, &mut self.phase) {
            (Some(active), Phase::Capturing(capture)) => Some((active, capture.as_mut())),
            _ => None,
        };
        let joined = (self.joined_slots.iter_mut()).filter_map(|slot| match &mut slot.phase {
            JoinPhase::Capturing(capture) => Some((&mut slot.active, capture.as_mut())),
            JoinPhase::Finishing(..) => None,
        });
        primary.into_iter().chain(joined)
    }

    pub(super) fn slots_follow_tempo(
        &mut self,
        project: &ndms_session::ProjectSession,
        before: &ndms_transport::TempoMap,
        loss: Option<u64>,
    ) {
        for (active, capture) in self.slot_lanes_mut() {
            capture.slot_follows_tempo(&mut active.plan, project, before, loss);
        }
        // The tempo is an undo step of its own between two landings.
        self.previous_slot_landing = None;
    }

    /// Keep every slot take on the edited project. Returns the tracks that it no longer has.
    pub(super) fn slots_follow_edit(
        &mut self,
        project: &ndms_session::ProjectSession,
    ) -> Vec<TrackId> {
        let mut deleted = Vec::new();
        for (active, _) in self.slot_lanes_mut() {
            if active.plan.stamp != project.stamp() && !active.plan.follow_edit(project) {
                deleted.push(active.plan.track);
            }
        }
        // An edit between two landings is an undo step of its own.
        if (self.previous_slot_landing).is_some_and(|landing| landing != project.stamp()) {
            self.previous_slot_landing = None;
        }
        deleted
    }

    /// Whether an edit put a clip where a take is about to land.
    pub(super) fn records_into(&self, slots: &[(TrackId, usize)]) -> bool {
        (self.active_slot.iter())
            .chain(self.joined_slots.iter().map(|slot| &slot.active))
            .any(|slot| slots.contains(&(slot.plan.track, slot.plan.scene)))
    }

    pub(super) fn awaiting_slot_retry(&self) -> bool {
        self.active_slot
            .as_ref()
            .is_some_and(|slot| slot.retry_boundary.is_some())
    }

    pub(crate) fn can_retry_take(&self) -> bool {
        if self.joining_slot.is_some() || self.retry.is_some() {
            return false;
        }
        if !self.slot_take_in_progress() {
            return matches!(&self.phase, Phase::Capturing(capture)
                if !capture.stopping() && capture.arrangement_beat().is_some());
        }
        !self.awaiting_slot_retry()
            && self.live_slot_takes().count()
                == self.joined_slots.len() + usize::from(self.active_slot.is_some())
    }

    pub(super) fn promote_remaining_slot(&mut self) {
        if matches!(self.phase, Phase::Idle) {
            let first = self.joined_slots.remove(0);
            let JoinPhase::Capturing(capture) = first.phase else {
                unreachable!("only live lanes can retry")
            };
            self.active_slot = Some(first.active);
            self.phase = Phase::Capturing(capture);
        }
    }

    pub(super) fn retire_joined_slots(&mut self) -> Vec<(TrackId, usize)> {
        self.joined_slots
            .drain(..)
            .map(|slot| {
                let JoinPhase::Finishing(receiver, journal) = slot.phase else {
                    unreachable!("all old inputs stopped before retry")
                };
                self.retired_slot_takes
                    .push(super::retry::RetiredSlotTake { receiver, journal });
                (slot.active.plan.track, slot.active.plan.scene)
            })
            .collect()
    }

    pub(crate) fn remote_slot_take(&self, generation: u64) -> Option<RemoteSlotTake<'_>> {
        self.live_slot_takes()
            .find(|take| take.plan.stamp.generation == generation)
    }

    /// Whether the audio input is already open for a take in a slot.
    pub(super) fn records_an_audio_slot(&self) -> bool {
        self.live_slot_takes()
            .any(|take| !take.pending && take.plan.kind == ndms_session::SessionTakeKind::Audio)
    }

    pub(super) fn live_slot_takes(&self) -> impl Iterator<Item = RemoteSlotTake<'_>> {
        let awaiting = self.awaiting_slot_retry();
        let primary = match (&self.active_slot, &self.phase) {
            (Some(active), Phase::Capturing(capture)) => Some((active, capture.as_ref())),
            _ => None,
        };
        primary
            .into_iter()
            .chain(
                self.joined_slots
                    .iter()
                    .filter_map(|slot| Some((&slot.active, slot.capture()?))),
            )
            .filter(|(active, capture)| !active.cancelled && !capture.stopping())
            .map(move |(active, capture)| RemoteSlotTake {
                plan: active.plan,
                pending: awaiting || active.count_in_clock.is_some() || active.pending(capture),
                capture,
            })
    }

    pub(crate) fn slot_indicator(&self) -> Option<(TrackId, usize, bool)> {
        self.slot_indicators().next()
    }

    pub(crate) fn slot_indicators(&self) -> impl Iterator<Item = (TrackId, usize, bool)> + '_ {
        self.live_slot_takes()
            .map(|take| (take.plan.track, take.plan.scene, take.pending))
    }

    /// Tracks that hear their live input for a slot take. RenderSessionAndMonitor.cpp:39-53
    /// lets a recorded slot hear it whether its track is armed or not.
    pub(crate) fn slot_tracks(&self, session: &ndms_session::ProjectSession) -> Vec<usize> {
        self.slot_indicators()
            .filter_map(|(track, _, _)| session.track_index(track))
            .collect()
    }

    pub(crate) fn holds_transport(&self) -> bool {
        self.capturing() || !self.slot_landings.is_empty()
    }

    /// Every slot take has ended and only its file is still being written. The callback follows
    /// none of them any more, so clips can start and stop as they do without a recording.
    pub(crate) fn only_writing_slot_takes(&self) -> bool {
        self.joining_slot.is_none()
            && self.retry.is_none()
            && self
                .joined_slots
                .iter()
                .all(|slot| slot.capture().is_none())
            && match &self.phase {
                Phase::Finishing(..) => self.active_slot.is_some(),
                Phase::Idle => !self.joined_slots.is_empty(),
                _ => false,
            }
    }

    /// A launch after a take has ended replaces the clip that the take would start.
    pub(crate) fn supersede_landings(&mut self, track: Option<TrackId>) {
        let covers = |other: TrackId| track.is_none_or(|track| track == other);
        self.slot_landings.retain(|landing| !covers(landing.track));
        if matches!(self.phase, Phase::Finishing(..))
            && let Some(active) = &mut self.active_slot
        {
            active.suppress_landing |= covers(active.plan.track);
        }
        for slot in &mut self.joined_slots {
            if matches!(slot.phase, JoinPhase::Finishing(..)) {
                slot.active.suppress_landing |= covers(slot.active.plan.track);
            }
        }
    }

    /// Journals on their way into the project, from one track's slot or the whole recording.
    pub(super) fn unsettled_takes(&self, track: Option<TrackId>) -> Vec<PathBuf> {
        if self.retry.is_some() {
            return Vec::new(); // Retry already gave these takes up.
        }
        let first = match &self.phase {
            Phase::Capturing(capture) => Some(capture.directory()),
            Phase::Finishing(_, journal) => Some(journal.as_path()),
            _ => None,
        };
        let slot = self.active_slot.as_ref().map(|slot| slot.plan.track);
        first
            .filter(|_| track.is_none() || track == slot)
            .into_iter()
            .chain(
                self.joined_slots
                    .iter()
                    .filter(|slot| track.is_none_or(|track| track == slot.active.plan.track))
                    .map(|slot| match &slot.phase {
                        JoinPhase::Capturing(capture) => capture.directory(),
                        JoinPhase::Finishing(_, journal) => journal,
                    }),
            )
            .map(Path::to_owned)
            .collect()
    }

    /// Whether this track's slot is still recording or on its way into the project.
    pub(super) fn slot_unsettled(&self, track: TrackId) -> bool {
        self.active_slot
            .iter()
            .chain(self.joined_slots.iter().map(|slot| &slot.active))
            .any(|slot| slot.plan.track == track)
    }

    pub(crate) fn slot_take_in_progress(&self) -> bool {
        self.active_slot.is_some() || !self.joined_slots.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn test_pending_join(
        &mut self,
        stamp: Stamp,
        track: TrackId,
        scene: usize,
    ) -> mpsc::Sender<Result<(), ndms_io::IoError>> {
        let (send, receiver) = mpsc::channel();
        self.permission_attempt = self.permission_attempt.wrapping_add(1);
        self.joining_slot = Some(Authorization {
            receiver,
            stamp,
            track,
            scene,
        });
        send
    }

    pub(crate) fn can_join_slot(&self, track: TrackId) -> bool {
        self.joining_slot.is_none() && self.join_target_available(track)
    }

    fn join_target_available(&self, track: TrackId) -> bool {
        usize::from(self.active_slot.is_some()) + self.joined_slots.len()
            < ndms_realtime::MAX_RECORDING_SLOTS
            && self.retry.is_none()
            && self
                .active_slot
                .as_ref()
                .is_none_or(|active| active.plan.track != track && active.retry_boundary.is_none())
            && self
                .joined_slots
                .iter()
                .all(|slot| slot.active.plan.track != track)
            // A slot that waits for its launch takes others along. Nota ea4778c2 refuses them
            // only during the count-in (recording/EngineRecordingMidi.cpp 205-208).
            && (self.active_slot.iter()).all(|active| active.count_in_clock.is_none())
            && self.live_slot_takes().next().is_some()
    }

    pub(super) fn cancel_slot_materialization(&mut self, track: TrackId) {
        if let Some(active) = &mut self.active_slot
            && active.plan.track == track
        {
            active.cancelled = true;
        }
        if let Some(slot) = self
            .joined_slots
            .iter_mut()
            .find(|slot| slot.active.plan.track == track)
        {
            slot.active.cancelled = true;
        }
    }

    fn clear_finished_slot_take(&mut self) {
        self.mcp_slots.retain(|track| {
            self.active_slot
                .as_ref()
                .is_some_and(|slot| slot.plan.track == *track)
                || self
                    .joined_slots
                    .iter()
                    .any(|slot| slot.active.plan.track == *track)
        });
        if !self.slot_take_in_progress() && self.joining_slot.is_none() {
            self.slot_take_start = None;
            self.previous_slot_landing = None;
        }
    }
}

/// What the owner should know before a take goes into a slot that holds a clip.
#[cfg(test)]
fn over_clip_notice(
    session: &ndms_session::ProjectSession,
    track: TrackId,
    scene: usize,
) -> &'static str {
    match SessionTakePlan::changes_clip(session, track, scene) {
        Some(SessionTakeKind::Audio) => " The take replaces the audio clip in this slot.",
        Some(SessionTakeKind::Midi) => " The take adds notes to the clip in this slot.",
        None => "",
    }
}
impl Desktop {
    pub(super) fn clear_finished_slot_take(&mut self) {
        let slots = self.recording.slot_take_start.is_some();
        self.recording.clear_finished_slot_take();
        if slots && self.recording.slot_take_start.is_none() {
            self.playback.leave_take();
        }
    }

    pub(super) fn authorize_slot(
        &mut self,
        ctx: &Context,
        track: TrackId,
        scene: usize,
    ) -> Result<(), String> {
        if !self.recording.busy() {
            return self.authorize_recording(ctx, Intent::Slot { track, scene });
        }
        if !self.recording.can_join_slot(track) {
            return Err("Choose a slot on another track while a Session slot is recording.".into());
        }
        let plan = self.plan_slot_join(track, scene)?;
        let session = &self
            .workspace
            .as_ref()
            .ok_or("Open a project first.")?
            .session;
        let bus_source = super::capture::slot_bus(session, plan.track_index)?;
        let audio_already_running = self
            .recording
            .live_slot_takes()
            .any(|take| take.plan.kind == ndms_session::SessionTakeKind::Audio);
        let bus_already_running = self
            .recording
            .live_slot_takes()
            .any(|take| take.capture.records_playback());
        // Nota ea4778c2 records one internal-bus Session slot at a time and does not mix it
        // with hardware audio lanes (recording/EngineRecordingAudio.cpp 176).
        if plan.kind == ndms_session::SessionTakeKind::Audio
            && (bus_already_running || bus_source.is_some() && audio_already_running)
        {
            return Err(
                "An internal bus Session slot cannot share a take with another audio slot.".into(),
            );
        }
        if plan.kind == ndms_session::SessionTakeKind::Audio
            && bus_source.is_none()
            && !audio_already_running
        {
            self.recording.sync_asio_input(self.playback.asio_input());
            self.recording.joining_slot = Some(Authorization {
                receiver: self.request_recording_permission(ctx)?,
                stamp: plan.stamp,
                track,
                scene,
            });
            Ok(())
        } else {
            self.start_slot_join(plan, Capture::start)
        }
    }

    pub(super) fn poll_slot_join_authorization(&mut self) {
        let Some(join) = &self.recording.joining_slot else {
            return;
        };
        let result = match join.receiver.try_recv() {
            Ok(result) => result.map_err(|error| error.to_string()),
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("Microphone permission did not complete.".into())
            }
            Err(mpsc::TryRecvError::Empty) => return,
        };
        let join = self
            .recording
            .joining_slot
            .take()
            .expect("polled Session join");
        let result = result.and_then(|()| {
            if !self.recording.join_target_available(join.track) {
                return Err("The Session take ended before the input was ready.".into());
            }
            let plan = self.plan_slot_join(join.track, join.scene)?;
            if plan.stamp != join.stamp {
                return Err("The recording target changed. Choose the slot again.".into());
            }
            self.start_slot_join(plan, Capture::start)
        });
        self.finish_mcp_authorization(
            result
                .as_ref()
                .map(|_| ())
                .map_err(|_| ndms_mcp::HostRequestError::Unavailable),
        );
        self.recording.message = result.err();
        self.clear_finished_slot_take();
    }

    fn plan_slot_join(&mut self, track: TrackId, scene: usize) -> Result<SessionTakePlan, String> {
        let (plan, count_in) = self.plan_slot(track, scene)?;
        if count_in.is_some() {
            return Err("Playback stopped before the Session slot could join.".into());
        }
        Ok(plan)
    }

    pub(super) fn start_slot_join(
        &mut self,
        plan: SessionTakePlan,
        open: OpenSlotCapture,
    ) -> Result<(), String> {
        if !self.recording.join_target_available(plan.track) {
            return Err("This track cannot join the current Session take.".into());
        }
        let session = &self
            .workspace
            .as_ref()
            .ok_or("Open a project first.")?
            .session;
        let bus_source = super::capture::slot_bus(session, plan.track_index)?;
        let slot_bus = if let Some(node) = bus_source {
            let bus_clock = ndms_io::RecordingClock::default();
            let (rate, capture) =
                self.playback
                    .prepare_slot_bus(session, node, Some(bus_clock.clone()))?;
            Some(SlotBus {
                rate,
                capture,
                rolling: Some(bus_clock),
            })
        } else {
            None
        };
        let session = &self
            .workspace
            .as_ref()
            .ok_or("Open a project first.")?
            .session;
        let root = self
            .recording
            .recovery_root
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("ndms-recordings"));
        let clock = ndms_io::RecordingClock::default();
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        clock.start(super::capture::host_time());
        let monitor_busy = matches!(&self.recording.phase, Phase::Capturing(capture) if capture.monitoring())
            || self
                .recording
                .joined_slots
                .iter()
                .filter_map(Joined::capture)
                .any(Capture::monitoring);
        let (mut capture, monitor) = open(
            &root,
            Origin::from_session(session),
            session,
            &self.recording.input_settings(&self.settings.current),
            (!monitor_busy)
                .then(|| self.playback.record_monitor_rate())
                .flatten(),
            Target::Slot(plan, Some(clock), slot_bus),
        )?;
        capture.hold(&self.playback.held_presses());
        let quantized = plan.kind == SessionTakeKind::Midi;
        let active = launch_slot(&mut self.playback, session, plan, &mut capture, quantized)
            .map_err(|error| with_journal(&error, &capture))?;
        if let Some(monitor) = monitor {
            capture.monitor_result(self.playback.set_record_monitor(Some(monitor)));
        }
        self.recording.joined_slots.push(Joined {
            active,
            phase: JoinPhase::Capturing(Box::new(capture)),
        });
        Ok(())
    }

    pub(super) fn tick_joined_slots(
        &mut self,
        ctx: &Context,
        finalize: &mut impl FnMut(super::capture::Finalize, &Context) -> mpsc::Receiver<Finished>,
    ) {
        if self.recording.joined_slots.is_empty() {
            return;
        }
        let project = self.workspace.as_ref().map(|workspace| &workspace.session);
        let clock = project.and_then(|session| {
            self.playback
                .live_slot_take_clock(session, self.recording.slot_take_start?)
                .filter(|clock| clock.playing)
        });
        let awaiting = self.recording.awaiting_slot_retry();
        let mut index = 0;
        while index < self.recording.joined_slots.len() {
            let slot = &mut self.recording.joined_slots[index];
            match &mut slot.phase {
                JoinPhase::Capturing(capture) => {
                    if !capture.stopping() {
                        let current = clock.zip(project).and_then(|(clock, session)| {
                            (session.stamp() == slot.active.plan.stamp)
                                .then(|| slot.active.frame_at(capture, session, &clock))?
                        });
                        if let Some(frame) = current {
                            slot.active.frame = frame;
                        } else {
                            slot.active.suppress_landing = true;
                            capture.fail_slot("Playback changed before the Session take finished.");
                        }
                    }
                    if capture.tick() && !awaiting {
                        let mut slot = self.recording.joined_slots.remove(index);
                        let JoinPhase::Capturing(mut capture) = slot.phase else {
                            unreachable!()
                        };
                        if capture.monitoring() {
                            capture.monitor_result(self.playback.set_record_monitor(None));
                        }
                        let journal = capture.directory().to_owned();
                        slot.phase =
                            JoinPhase::Finishing(finalize(capture.stop_streams(), ctx), journal);
                        self.recording.joined_slots.insert(index, slot);
                    }
                }
                JoinPhase::Finishing(..) if self.playback.pending_mcp_session_request() => {}
                // The old journals stay recoverable, but must never land in the project.
                JoinPhase::Finishing(..) if self.recording.retry.is_some() => {}
                JoinPhase::Finishing(receiver, _) => match receiver.try_recv() {
                    Ok(finished) => {
                        let slot = self.recording.joined_slots.remove(index);
                        let JoinPhase::Finishing(_, journal) = slot.phase else {
                            unreachable!()
                        };
                        self.finish_slot_recording(ctx, slot.active, finished, &journal);
                        self.clear_finished_slot_take();
                        break;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        let slot = self.recording.joined_slots.remove(index);
                        let JoinPhase::Finishing(_, journal) = slot.phase else {
                            unreachable!()
                        };
                        self.recording.message = Some(format!(
                            "The recording worker stopped. Recovery journal: {}",
                            journal.display()
                        ));
                        self.clear_finished_slot_take();
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                },
            }
            index += 1;
        }
        ctx.request_repaint_after(Duration::from_millis(12));
    }

    pub(super) fn plan_slot(
        &mut self,
        track: TrackId,
        scene: usize,
    ) -> Result<(SessionTakePlan, Option<SlotCountIn>), String> {
        let workspace = self.workspace.as_ref().ok_or("Open a project first.")?;
        let session = &workspace.session;
        let clock = self.playback.slot_start_clock(session).ok_or(
            "Connect the audio output and wait for the current Session graph before recording a slot.",
        )?;
        let map = session
            .playback_tempo()
            .map_err(|error| error.to_string())?;
        let beat = map.frame_to_beat(clock.position, clock.sample_rate);
        if (clock.session_beat - beat).abs() > 1e-4 {
            return Err("Return to the Arrangement clock before recording this slot.".into());
        }
        let rate = clock
            .device_rate()
            .ok_or("Recording requires an integral device sample rate.")?;
        let count = if clock.playing {
            None
        } else {
            Some(SlotCountIn::new(
                session,
                beat,
                map.clock_bpm(beat),
                rate,
                self.recording.settings.count_in_bars,
            )?)
        };
        let plan = if let Some(count) = &count {
            SessionTakePlan::from_stop(session, track, scene, rate, clock.position, count.frames)
        } else {
            SessionTakePlan::while_playing(session, track, scene, rate, clock.position)
        }
        .map_err(|error| error.to_string())?
        .after_loops(clock.looped_frames);
        if plan.kind == SessionTakeKind::Audio {
            let settings = self.recording.input_settings(&self.settings.current);
            let tracks = session.document().manifest()["tracks"]
                .as_array()
                .ok_or("The project does not contain a track list.")?;
            let track = &tracks[plan.track_index];
            if let AudioSource::Physical(first, width) =
                super::capture::audio_source(track, plan.track_index, tracks.len())?
                && !crate::settings::input_setup::channels_enabled(
                    &settings.disabled_inputs,
                    first,
                    width,
                )
            {
                return Err("The Session slot's audio input is switched off.".into());
            }
        }
        Ok((plan, count))
    }

    pub(super) fn start_slot_recording(
        &mut self,
        expected: Stamp,
        track: TrackId,
        scene: usize,
    ) -> Result<(), String> {
        let (plan, count_in) = self.plan_slot(track, scene)?;
        self.start_slot_plan(expected, plan, count_in, None, Capture::start)
    }

    /// Record again from the next launch quantum, or at once when launching is unquantized.
    /// The inputs open once while playback runs on. The callback then picks the quantum, so a
    /// slow input moves the take to a later one (SessionPlayer.cpp maybeApply).
    pub(super) fn start_slot_retry(
        &mut self,
        plan: SessionTakePlan,
        others: Vec<(TrackId, usize)>,
        open: OpenSlotCapture,
    ) -> Result<(), String> {
        let session = &self
            .workspace
            .as_ref()
            .ok_or("Open a project first.")?
            .session;
        let clock = self
            .playback
            .slot_recording_clock(session)
            .filter(|clock| {
                clock.device_rate() == Some(plan.rate)
                    && elapsed(&plan, clock).is_some_and(|frame| frame >= plan.capture_frame)
            })
            .ok_or("Playback changed before the Session recording restarted.")?;
        let quantized = session.document().manifest()["session"]["launchQuant"]
            .as_f64()
            .unwrap_or(4.0)
            > 0.0;
        // A retry launches audio and MIDI on the same quantum. An audio take started by hand
        // begins at once, so it cannot be used to plan a retried lane.
        let lane = |track, scene| {
            SessionTakePlan::new(session, track, scene, plan.rate, clock.position)
                .map(|lane| lane.after_loops(clock.looped_frames))
                .map_err(|error| error.to_string())
        };
        let others = others
            .into_iter()
            .map(|(track, scene)| lane(track, scene))
            .collect::<Result<_, _>>()?;
        let plan = lane(plan.track, plan.scene)?;
        let retry = SlotRetry { quantized, others };
        self.start_slot_plan(plan.stamp, plan, None, Some(retry), open)
    }

    pub(super) fn start_slot_plan(
        &mut self,
        expected: Stamp,
        plan: SessionTakePlan,
        count_in: Option<SlotCountIn>,
        retry: Option<SlotRetry>,
        open: OpenSlotCapture,
    ) -> Result<(), String> {
        if plan.stamp != expected {
            return Err("The recording target changed. Choose the slot again.".into());
        }
        let session = &self.workspace.as_ref().expect("validated session").session;
        let bus_source = super::capture::slot_bus(session, plan.track_index)?;
        let slot_bus = if let Some(node) = bus_source {
            let rolling_clock = count_in.is_none().then(ndms_io::RecordingClock::default);
            let (rate, capture) =
                self.playback
                    .prepare_slot_bus(session, node, rolling_clock.clone())?;
            Some(SlotBus {
                rate,
                capture,
                rolling: rolling_clock,
            })
        } else {
            None
        };
        let session = &self.workspace.as_ref().expect("validated session").session;
        let origin = Origin::from_session(session);
        let root = self
            .recording
            .recovery_root
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("ndms-recordings"));
        let clock = count_in
            .as_ref()
            .map(|_| ndms_io::RecordingClock::default());
        let waits_for_quantum = plan.start_frame > plan.capture_frame;
        // Playback runs on while the input opens, so its frames follow the host time.
        let input_clock = if clock.is_none() && (retry.is_some() || waits_for_quantum) {
            let shared = ndms_io::RecordingClock::default();
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            shared.start(super::capture::host_time());
            Some(shared)
        } else {
            clock.clone()
        };
        let settings = self.recording.input_settings(&self.settings.current);
        let (mut capture, mut monitor) = open(
            &root,
            origin,
            session,
            &settings,
            self.playback.record_monitor_rate(),
            Target::Slot(plan, input_clock.clone(), slot_bus),
        )?;
        let held = self.playback.held_presses();
        capture.hold(&held);
        let mut joined = Vec::new();
        let mut monitor_lane = None;
        let launched = match (count_in.zip(clock.clone()), retry) {
            (Some((count, clock)), _) => self
                .playback
                .start_slot_count_in(session, plan, count, clock)
                .map(|()| {
                    capture.place_slot(&plan);
                    Active::new(plan, false)
                }),
            (None, Some(retry)) => {
                let mut slots = vec![(plan.track_index, plan.scene)];
                for lane in retry.others {
                    let (mut capture, output) = open(
                        &root,
                        Origin::from_session(session),
                        session,
                        &settings,
                        if monitor.is_none() {
                            self.playback.record_monitor_rate()
                        } else {
                            None
                        },
                        Target::Slot(lane, input_clock.clone(), None),
                    )?;
                    capture.hold(&held);
                    if output.is_some() {
                        monitor = output;
                        monitor_lane = Some(joined.len());
                    }
                    slots.push((lane.track_index, lane.scene));
                    joined.push(Joined {
                        active: Active::new(lane, true),
                        phase: JoinPhase::Capturing(Box::new(capture)),
                    });
                }
                recording_clock(&mut self.playback, session).and_then(|clock| {
                    let plan = next_quantum(session, plan, &clock)?;
                    for slot in &mut joined {
                        slot.active.plan = next_quantum(session, slot.active.plan, &clock)?;
                    }
                    let request = self.playback.queue_recording_boundaries(
                        session,
                        plan,
                        &slots,
                        retry.quantized,
                    )?;
                    Ok(Active {
                        retry_boundary: Some(RetryBoundary {
                            request,
                            host: None,
                        }),
                        ..Active::new(plan, true)
                    })
                })
            }
            (None, None) => launch_slot(
                &mut self.playback,
                session,
                plan,
                &mut capture,
                waits_for_quantum,
            ),
        };
        let mut active = launched.map_err(|error| with_journal(&error, &capture))?;
        active.count_in_clock = clock;
        if let Some(monitor) = monitor {
            let source = monitor_lane
                .and_then(|i| joined[i].capture_mut())
                .unwrap_or(&mut capture);
            source.monitor_result(self.playback.set_record_monitor(Some(monitor)));
        }
        if active.retry_boundary.is_none() {
            self.recording.slot_landings.clear();
        }
        self.recording.joined_slots = joined;
        self.recording.active_slot = Some(active);
        self.playback.hold_slot_recording_transport();
        self.recording.slot_take_start = Some(plan.stamp);
        self.recording.previous_slot_landing = None;
        self.recording.phase = Phase::Capturing(Box::new(capture));
        if let Some(workspace) = &self.workspace {
            self.playback.follow_take(&workspace.session, None);
        }
        Ok(())
    }

    /// Place the callback's tempo changes in every slot take that waits for one.
    pub(super) fn poll_slot_tempo(&mut self) {
        if !self.recording.awaits_tempo() {
            return;
        }
        while let Some(event) = self.playback.recording_session_event() {
            self.playback.accept_scene_snapshot_event(event);
            if let SessionEventKind::TakeTempo { next, frame, clock } = event.kind {
                for (active, capture) in self.recording.slot_lanes_mut() {
                    capture.slot_tempo_event(&mut active.plan, next, frame, clock);
                }
            }
        }
        let loss = self.playback.recording_session_loss();
        for (_, capture) in self.recording.slot_lanes_mut() {
            capture.slot_tempo_loss(loss);
        }
    }

    /// Learn on which frame an unquantized launch started the clips that the take adds to.
    fn poll_clip_launches(&mut self) {
        let playback = &mut self.playback;
        for (active, _) in self.recording.slot_lanes_mut() {
            let Some(outcome) = (active.clip_launch)
                .and_then(|request| playback.recording_boundary_outcome(request))
            else {
                continue;
            };
            active.clip_launch = None;
            if let SessionOutcome::SlotQueued { frame, .. }
            | SessionOutcome::SlotGroupQueued { frame } = outcome
            {
                let started = Some(frame).filter(|&frame| frame > active.plan.start_frame);
                active.plan.overdub_start = started;
            }
        }
    }

    /// Start each take on the quantum where the callback launched its slot.
    pub(super) fn place_launched_slots(&mut self) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let primary = match (&mut self.recording.active_slot, &mut self.recording.phase) {
            (Some(active), Phase::Capturing(capture)) => Some((active, capture.as_mut())),
            _ => None,
        };
        let joined = self.recording.joined_slots.iter_mut().filter_map(|slot| {
            let JoinPhase::Capturing(capture) = &mut slot.phase else {
                return None;
            };
            Some((&mut slot.active, capture.as_mut()))
        });
        for (active, capture) in primary.into_iter().chain(joined) {
            let Some(outcome) = active
                .launch
                .and_then(|request| self.playback.recording_boundary_outcome(request))
            else {
                continue;
            };
            active.launch = None;
            if let Err(error) = active.place(&workspace.session, capture, outcome) {
                active.suppress_landing = true;
                capture.fail_slot(&error);
            }
        }
    }

    pub(super) fn poll_slot_recording(&mut self) {
        self.poll_clip_launches();
        let retry_cancelled = self
            .recording
            .active_slot
            .as_ref()
            .and_then(|active| active.retry_boundary.as_ref())
            .and_then(|boundary| boundary.host.as_ref())
            .is_some_and(|request| {
                !request.inputs_current(&self.recording, &self.settings.current)
                    || self
                        .workspace
                        .as_ref()
                        .is_none_or(|workspace| !request.current(&workspace.session))
            });
        if retry_cancelled {
            self.cancel_restarted_slots();
            return;
        }
        let Some(active) = &mut self.recording.active_slot else {
            return;
        };
        let Phase::Capturing(capture) = &mut self.recording.phase else {
            return;
        };
        if capture.stopping() && active.retry_boundary.is_none() {
            return;
        }
        let pending = active.count_in_clock.is_some() && self.playback.slot_count_pending();
        let clock = self.workspace.as_ref().and_then(|workspace| {
            let session = &workspace.session;
            if session.stamp() != active.plan.stamp {
                return None;
            }
            let clock = self
                .playback
                .live_slot_take_clock(session, self.recording.slot_take_start?)?;
            let frame = active.frame_at(capture, session, &clock)?;
            Some((clock, frame))
        });
        if let Some((clock, frame)) = clock {
            if clock.playing
                && active
                    .count_in_clock
                    .as_ref()
                    .is_none_or(|origin| origin.host_time().is_some())
            {
                capture.sync_slot_bus_loops(clock.looped_frames);
                active.count_in_clock = None;
                active.frame = frame;
                if let Some(boundary) = &active.retry_boundary
                    && let Some(outcome) =
                        self.playback.recording_boundary_outcome(boundary.request)
                    && let Some(workspace) = &self.workspace
                {
                    let boundary = active
                        .retry_boundary
                        .take()
                        .expect("matching retry boundary");
                    let mut placed = active.place(&workspace.session, capture, outcome);
                    for slot in &mut self.recording.joined_slots {
                        if let JoinPhase::Capturing(capture) = &mut slot.phase {
                            placed = placed.and_then(|()| {
                                slot.active.place(&workspace.session, capture, outcome)
                            });
                        }
                    }
                    if let Err(error) = placed {
                        boundary.finish(active.plan.stamp, TakeRetryResult::Failed);
                        self.cancel_restarted_slots();
                        self.recording.message = Some(error);
                        return;
                    }
                    boundary.finish(active.plan.stamp, TakeRetryResult::Session);
                }
                return;
            }
            if pending && clock.position == active.plan.start_frame {
                return;
            }
        }
        if active.count_in_clock.is_some() {
            self.playback.cancel_slot_count_in(active.plan);
        }
        if let Some(boundary) = active.retry_boundary.take() {
            let stamp = self
                .workspace
                .as_ref()
                .map_or(active.plan.stamp, |workspace| workspace.session.stamp());
            boundary.finish(stamp, TakeRetryResult::Failed);
            self.cancel_restarted_slots();
            return;
        }
        active.suppress_landing = true;
        capture.fail_slot("Playback changed before the Session take finished.");
    }

    pub(crate) fn stop_slot_capture(&mut self, target: Option<TrackId>) {
        self.end_slot_captures(target, true);
    }

    fn cancel_restarted_slots(&mut self) {
        if let Some(active) = &mut self.recording.active_slot {
            active.cancelled = true;
        }
        for slot in &mut self.recording.joined_slots {
            slot.active.cancelled = true;
        }
        self.stop_attempt_inputs();
    }

    pub(super) fn stop_attempt_inputs(&mut self) {
        self.stop_slot_inputs(None, false);
    }

    pub(super) fn end_slot_captures(&mut self, target: Option<TrackId>, suppress_landing: bool) {
        let matches_track = |track| target.is_none_or(|target| target == track);
        if suppress_landing {
            self.recording
                .slot_landings
                .retain(|landing| !matches_track(landing.track));
        }
        if self
            .recording
            .joining_slot
            .as_ref()
            .is_some_and(|join| matches_track(join.track))
        {
            self.recording.joining_slot = None;
            self.finish_mcp_authorization(Err(ndms_mcp::HostRequestError::Denied));
        }
        if self
            .recording
            .active_slot
            .as_ref()
            .is_some_and(|slot| matches_track(slot.plan.track))
            || self
                .recording
                .joined_slots
                .iter()
                .any(|slot| matches_track(slot.active.plan.track))
        {
            self.cancel_retry();
        }
        self.stop_slot_inputs(target, suppress_landing);
    }

    fn stop_slot_inputs(&mut self, target: Option<TrackId>, suppress_landing: bool) {
        let matches_track = |track| target.is_none_or(|target| target == track);
        // Only the primary owns the callback receipt, but it covers every input.
        let awaiting = self.recording.awaiting_slot_retry();
        // Input may lead the transport. Use the same output snapshot for every lane,
        // even when Stop arrives between the callback and the next UI tick.
        if let Some(workspace) = &self.workspace
            && let Some(first) = self.recording.slot_take_start
            && let Some(clock) = self
                .playback
                .live_slot_take_clock(&workspace.session, first)
        {
            let recording = &mut self.recording;
            if let (Some(lane), Phase::Capturing(capture)) =
                (&mut recording.active_slot, &recording.phase)
            {
                let frame = lane.frame_at(capture, &workspace.session, &clock);
                lane.frame = frame.unwrap_or(lane.frame);
            }
            for slot in &mut recording.joined_slots {
                if let JoinPhase::Capturing(capture) = &slot.phase {
                    let lane = &mut slot.active;
                    let frame = lane.frame_at(capture, &workspace.session, &clock);
                    lane.frame = frame.unwrap_or(lane.frame);
                }
            }
        }
        if target.is_none()
            && !self.recording.joined_slots.is_empty()
            && let Some(active) = self.recording.active_slot.as_mut()
            && let Some(queued) = active.boundary_stamp.take()
        {
            let unplaced =
                matches!(&self.recording.phase, Phase::Capturing(capture) if capture.unplaced());
            let mut slots = vec![(active.plan.track_index, active.plan.scene)];
            for slot in &mut self.recording.joined_slots {
                if slot.active.boundary_stamp == Some(queued)
                    && slot.active.plan.start_frame == active.plan.start_frame
                    && slot.capture().is_some_and(Capture::unplaced) == unplaced
                {
                    slot.active.boundary_stamp = None;
                    slots.push((slot.active.plan.track_index, slot.active.plan.scene));
                }
            }
            self.playback
                .cancel_recording_boundaries(active.plan, queued, !unplaced, &slots);
        }
        if let Some(active) = &mut self.recording.active_slot
            && matches_track(active.plan.track)
        {
            active.suppress_landing |= suppress_landing;
            if let Phase::Capturing(capture) = &mut self.recording.phase {
                active.cancel_waiting(&mut self.playback, capture);
                capture.request_stop();
            }
        }
        for slot in &mut self.recording.joined_slots {
            if matches_track(slot.active.plan.track) {
                slot.active.suppress_landing |= suppress_landing;
                slot.active.cancelled |= awaiting;
                if let JoinPhase::Capturing(capture) = &mut slot.phase {
                    slot.active.cancel_waiting(&mut self.playback, capture);
                    capture.request_stop();
                }
            }
        }
    }

    pub(super) fn finish_slot_recording(
        &mut self,
        ctx: &Context,
        active: Active,
        finished: Finished,
        journal: &std::path::Path,
    ) {
        if active.cancelled {
            self.recording.take_settled(journal);
            self.recording.message =
                Some("Session recording canceled. Its recovery journal was retained.".into());
            return;
        }
        let mut recording = match finished.recording {
            Ok(recording) if finished.report.problem.is_none() => recording,
            Ok(recording) => {
                self.recording.message = Some(format!(
                    "Session take was not applied. {} Recovery journal: {}",
                    finished.report.problem.unwrap_or_default(),
                    recording.directory().display(),
                ));
                return;
            }
            Err(error) => {
                self.recording.message = Some(format!(
                    "Session take could not be finalized: {error}. Recovery journal: {}",
                    journal.display()
                ));
                return;
            }
        };
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let before = workspace.session.stamp();
        let mut origin = finished.origin;
        origin.follow(&workspace.session);
        origin.place_tracks(&mut recording);
        match recording.commit_session_slot_lane(
            &mut workspace.session,
            &active.plan,
            self.recording.previous_slot_landing,
        ) {
            Ok((stamp, follow)) => {
                self.studio.keep_selection_after_slot_landing(
                    before,
                    &workspace.session,
                    active.plan.track,
                    active.plan.scene,
                );
                self.recording.previous_slot_landing = Some(stamp);
                self.recording.take_settled(journal);
                if let Some(primary) = &mut self.recording.active_slot {
                    primary.plan.stamp = stamp;
                }
                for slot in &mut self.recording.joined_slots {
                    slot.active.plan.stamp = stamp;
                }
                for landing in &mut self.recording.slot_landings {
                    landing.stamp = stamp;
                }
                // EngineRecordingMidi.cpp:281-289: an overdubbed clip is already playing.
                // Any other take starts as a clip now.
                if !active.suppress_landing && active.plan.overdub_length().is_none() {
                    self.recording.slot_landings.push(Landing {
                        stamp,
                        track: active.plan.track,
                        scene: active.plan.scene,
                        follow,
                        launched: None,
                        until: Instant::now() + Duration::from_secs(5),
                    });
                }
                let recorded = "Recorded Session slot. Undo removes the take.";
                self.recording.message =
                    Some(match super::lost_input::describe(&origin, &recording) {
                        Some(lost) => format!("{recorded} {lost}"),
                        None => recorded.into(),
                    });
                self.revision_changed_for_graph(ctx, crate::playback::GraphChange::Edit);
            }
            Err(error) => {
                if matches!(error, RecordingError::Empty) {
                    self.recording.take_settled(journal);
                    if active.plan.overdub_length().is_some() {
                        // Nothing was played over the clip, which plays on as it was.
                        self.recording.message = None;
                        return;
                    }
                }
                self.recording.message = Some(format!(
                    "Session take was not applied: {error}. Recovery journal: {}",
                    recording.directory().display(),
                ))
            }
        }
    }

    pub(super) fn tick_slot_landing(&mut self) {
        let Some(workspace) = &self.workspace else {
            self.recording.slot_landings.clear();
            return;
        };
        self.recording.slot_landings.retain_mut(|landing| {
            if workspace.session.stamp() != landing.stamp || !self.playback.playing {
                return false;
            }
            if Instant::now() >= landing.until {
                self.recording.message =
                    Some("Take recorded, but the Session audio graph did not become ready.".into());
                return false;
            }
            let Some(clock) = self.playback.slot_recording_clock(&workspace.session) else {
                return true;
            };
            match landing.launched {
                None => match self.playback.relaunch_recorded_slot(
                    &workspace.session,
                    landing.track,
                    landing.scene,
                ) {
                    // A new graph drops launches the callback has not taken yet.
                    Ok(frame)
                        if landing.follow.is_some() || self.recording.tapped_tempo.is_some() =>
                    {
                        landing.launched = Some(frame);
                        true
                    }
                    Ok(_) => false,
                    Err(error) => {
                        self.recording.message =
                            Some(format!("Take recorded; could not launch it. {error}"));
                        false
                    }
                },
                Some(frame) if clock.position + clock.looped_frames > frame => {
                    if let Some(follow) = landing.follow
                        && let Err(error) = self
                            .playback
                            .follow_recorded_slot(&workspace.session, follow)
                    {
                        self.recording.message = Some(format!(
                            "Take recorded; could not queue its follow scene. {error}"
                        ));
                    }
                    false
                }
                Some(_) => true,
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Action, Workspace,
        record::{RecordingAction, stepped::SteppedClock},
    };
    use ndms_project::ProjectDocument;
    use serde_json::json;
    use std::cell::RefCell;

    #[test]
    fn f0694_live_session_midi_starts_at_count_in_boundary_and_stays_in_its_slot() {
        use crate::record::live_midi::{
            MidiTake,
            tests::{TRACK_MENU, await_take, event, frame, setup},
        };
        use crate::studio::{SessionSelection, StudioLaunch, StudioRuntime, StudioSlots};
        use crate::theme;

        let ctx = Context::default();
        let mut desktop = setup(&ctx);
        let temp = tempfile::tempdir().unwrap();
        let workspace = desktop.workspace.as_ref().unwrap();
        let session = &workspace.session;
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        let other = session.track_id(1).unwrap();
        let color = theme::track_color(workspace.song.track(track).unwrap().color);
        let plan = SessionTakePlan::from_stop(session, track, 1, 48_000, 96_000, 48_000).unwrap();
        let opening = plan.start_frame + plan.count_in_frames;
        let span = ndms_recording::RecordingSpan {
            start: plan.capture_frame,
            punch_in: Some(opening),
            punch_out: None,
            loop_frames: None,
            project_loop: None,
        };
        let (mut capture, mut input) =
            Capture::synthetic_midi_preview(temp.path(), session, span, &[0], false);
        assert_eq!(
            input.push(stamp.generation, opening - 1, &[event(0, false)]),
            0
        );
        assert_eq!(
            input.push(
                stamp.generation,
                opening,
                &[event(0, false), event(1, false)]
            ),
            1
        );
        capture.preview_test_clock(opening - 1);
        desktop.recording.active_slot = Some(Active {
            plan,
            cancelled: false,
            boundary_stamp: None,
            clip_launch: None,
            launch: None,
            retry_boundary: None,
            count_in_clock: None,
            suppress_landing: false,
            frame: plan.capture_frame,
        });
        desktop.recording.phase = Phase::Capturing(Box::new(capture));

        let paint = |desktop: &mut Desktop, takes: Vec<MidiTake>| {
            let workspace = desktop.workspace.as_mut().unwrap();
            let runtime = StudioRuntime {
                launch: Ok(StudioLaunch {
                    slots: Some(StudioSlots::default()),
                    recording_slots: desktop.recording.slot_indicators().collect(),
                    recording_midi: takes,
                    ..StudioLaunch::default()
                }),
                session_recording: true,
                connectable: false,
            };
            frame(&ctx, color, |ui| {
                desktop.studio.show_session_with_layout(
                    ui,
                    &workspace.session,
                    &runtime,
                    TRACK_MENU,
                    Default::default(),
                    &crate::mixer::CueOutput::Disabled,
                );
            })
        };
        let pending = desktop
            .recording
            .midi_takes(&desktop.workspace.as_ref().unwrap().session);
        assert!(pending.is_empty());
        let headers = paint(&mut desktop, pending);
        let paint_notes = |desktop: &mut Desktop, takes| {
            let mut visible = paint(desktop, takes);
            visible.retain(|rect| !headers.contains(rect));
            visible
        };

        let Phase::Capturing(capture) = &mut desktop.recording.phase else {
            panic!()
        };
        capture.preview_test_clock(opening + 12_000);
        let takes = await_take(&desktop, |takes| {
            takes.len() == 1 && takes[0].has_midi_notes()
        });
        assert_eq!(takes[0].start, 0.0);
        assert_eq!(takes[0].now, 0.5);
        let selected = SessionSelection::Slot { track, scene: 1 };
        assert!(MidiTake::editor_target(&takes, Some(selected), None).is_some());
        for (track, scene) in [(track, 0), (other, 1)] {
            assert!(
                MidiTake::editor_target(
                    &takes,
                    Some(SessionSelection::Slot { track, scene }),
                    None
                )
                .is_none()
            );
        }
        let small = paint_notes(&mut desktop, takes);
        assert_eq!(small.len(), 1, "{small:?}");
        let small = small[0];
        let Phase::Capturing(capture) = &mut desktop.recording.phase else {
            panic!()
        };
        capture.preview_test_clock(opening + 24_000);
        let takes = desktop
            .recording
            .midi_takes(&desktop.workspace.as_ref().unwrap().session);
        let wide = paint_notes(&mut desktop, takes);
        assert_eq!(wide.len(), 1, "{wide:?}");
        assert_eq!(wide[0].min, small.min);
        assert!(wide[0].width() > small.width());
        desktop.recording.active_slot.as_mut().unwrap().cancelled = true;
        let cancelled = desktop
            .recording
            .midi_takes(&desktop.workspace.as_ref().unwrap().session);
        assert!(cancelled.is_empty());
        assert!(paint_notes(&mut desktop, cancelled).is_empty());
    }

    #[test]
    fn f0152_retry_restarts_all_live_slots_at_one_quantum_and_lands_only_the_new_take() {
        retry_mixed_slots(StopAt::Recording);
    }

    #[test]
    fn f0152_stop_while_retry_waits_for_the_quantum_discards_every_pending_lane() {
        retry_mixed_slots(StopAt::BeforeQuantum);
    }

    #[test]
    fn f0152_stop_after_the_quantum_without_a_receipt_cannot_land_half_a_retry() {
        retry_mixed_slots(StopAt::BeforeReceipt);
    }

    enum StopAt {
        BeforeQuantum,
        BeforeReceipt,
        Recording,
    }

    fn retry_mixed_slots(stop: StopAt) {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let root = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new().with_manifest(json!({
            "formatVersion":39,"transport":{"bpm":120},"sceneCount":2,"session":{"launchQuant":2},
            "tracks":[
                {"type":1,"armed":true,"instrument":{"kind":0},
                 "automation":[{"target":7,"paramIndex":1,"points":[]}]},
                {"type":0,"armed":true,"inputFirst":1,"inputWidth":1},
                {"type":1,"armed":true,"instrument":{"kind":0}}
            ]
        })).unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.show_welcome = false;
        app.workspace = Some(Workspace::new(document.clone(), &ctx, false));
        app.recording.recovery_root = Some(root.path().to_owned());
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let plans = [0, 1, 2].map(|index| {
            SessionTakePlan::new(
                session,
                session.track_id(index).unwrap(),
                index % 2,
                48_000,
                0,
            )
            .unwrap()
        });
        let mut clock = SteppedClock::connect(&mut app);
        app.playback.play_recording_test_clock();
        clock.step();
        app.start_slot_plan(stamp, plans[0], None, None, Capture::synthetic_slot)
            .unwrap();
        for &plan in &plans[1..] {
            app.start_slot_join(plan, Capture::synthetic_slot).unwrap();
        }
        let old: Vec<_> = app
            .recording
            .live_slot_takes()
            .map(|take| take.directory().to_owned())
            .collect();
        assert!(app.recording.can_retry_take());
        crate::record::retry_shortcut_tests::press_retry(&mut app, &ctx);
        let mut retired = Vec::new();
        app.recording_tick_with(&ctx, Capture::synthetic_slot, |finalize, _| {
            let (send, receive) = mpsc::channel();
            retired.push((send, finalize));
            receive
        });
        assert_eq!(retired.len(), 3);
        let start = app.recording.active_slot.as_ref().unwrap().plan.start_frame;
        let new: Vec<_> = app
            .recording
            .live_slot_takes()
            .map(|take| {
                assert_eq!(take.plan.start_frame, start);
                assert_eq!(start, take.plan.capture_frame.div_ceil(48_000) * 48_000);
                assert!(!old.contains(&take.directory().to_owned()));
                take.directory().to_owned()
            })
            .collect();
        assert_eq!(new.len(), 3);
        assert!(
            app.recording
                .slot_indicators()
                .all(|(_, _, pending)| pending)
        );
        let mut view = ndms_mcp::SessionRuntimeView {
            stamp,
            position_beats: 0.5,
            active_slots: vec![],
        };
        let session = &app.workspace.as_ref().unwrap().session;
        app.recording.share_slot_capture(session, &mut view);
        assert_eq!(view.active_slots.len(), 3);
        assert!(
            view.active_slots
                .iter()
                .all(|s| matches!(s.state, ndms_mcp::SessionSlotState::RecordPending))
        );
        if matches!(stop, StopAt::BeforeQuantum) {
            clock.run_until(&mut app, "the reserved quantum", |app| {
                app.playback.poll_recording_test_receipts();
                app.recording_tick(&ctx);
                !app.recording.awaiting_slot_retry()
            });
            assert!(
                app.recording
                    .slot_indicators()
                    .all(|(_, _, pending)| pending)
            );
            app.stop_slot_capture(None);
        } else if matches!(stop, StopAt::BeforeReceipt) {
            // Advance the transport beyond the quantum but leave the receipt in the queue.
            clock.run_until(&mut app, "the unacknowledged quantum", |app| {
                app.recording_tick(&ctx);
                app.recording.active_slot.as_ref().unwrap().frame >= start
            });
            assert!(app.recording.awaiting_slot_retry());
            assert!(
                app.recording
                    .slot_indicators()
                    .all(|(_, _, pending)| pending)
            );
            app.stop_slot_capture(None);
        }
        for (send, finalize) in retired {
            assert!(send.send(finalize.finish()).is_ok());
        }
        if !matches!(stop, StopAt::Recording) {
            clock.run_until(&mut app, "the discarded lanes", |app| {
                app.playback.poll_recording_test_receipts();
                app.recording_tick(&ctx);
                !app.recording.capturing()
            });
            let session = &app.workspace.as_ref().unwrap().session;
            assert_eq!(session.stamp(), stamp);
            assert!(!session.can_undo());
            assert_eq!(session.document().manifest(), document.manifest());
            return;
        }
        clock.run_until(&mut app, "the restarted lanes", |app| {
            app.playback.poll_recording_test_receipts();
            app.recording_tick(&ctx);
            app.recording.can_retry_take()
                && app
                    .recording
                    .slot_indicators()
                    .all(|(_, _, pending)| !pending)
        });
        assert!(app.playback.playing);
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        for path in old {
            assert_eq!(
                ndms_recording::recover(&path).unwrap().takes()[0].start_frame,
                0
            );
        }
        app.stop_slot_capture(None);
        clock.run_until(&mut app, "the landed lanes", |app| {
            app.recording_tick(&ctx);
            !app.recording.capturing()
        });
        let session = &mut app.workspace.as_mut().unwrap().session;
        let recorded = session.document().manifest().clone();
        for index in [0, 2] {
            let notes = &recorded["tracks"][index]["sessionSlots"][0]["notes"];
            assert_eq!(notes.as_array().unwrap().len(), 1);
            assert_eq!(notes[0]["pitch"], 73);
            let pressure = &notes[0]["mpe"]["pressure"];
            assert_eq!(pressure.as_array().unwrap().len(), 2);
            assert_eq!(pressure[1], 0.75);
            let controllers = recorded["tracks"][index]["sessionSlots"][0]["controllers"]
                .as_array()
                .unwrap();
            let cc = controllers.iter().find(|c| c["ctl"] == 11).unwrap();
            assert_eq!(cc["values"], json!([1.0]));
            assert_eq!(controllers.len(), if index == 0 { 1 } else { 2 });
        }
        let lane = &recorded["tracks"][0]["automation"][0];
        assert!(
            lane["points"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["value"] == 1.0)
        );
        let slot = &recorded["tracks"][1]["sessionSlots"][0];
        assert_eq!(slot["scene"], 1);
        let sample = Path::new(slot["audio"]["sample"].as_str().unwrap());
        assert!(sample.starts_with(&new[1]));
        assert_eq!(
            ndms_media::Audio::read_with_channels(sample)
                .unwrap()
                .0
                .frames,
            vec![[0.25; 2]; 2_048]
        );
        let saved = root.path().join("retry.nota");
        ndms_storage::save_as(session.document(), &saved).unwrap();
        let reopened = ProjectDocument::open(&saved).unwrap();
        for index in [0, 2] {
            let track = &reopened.manifest()["tracks"][index];
            assert_eq!(
                track["sessionSlots"],
                recorded["tracks"][index]["sessionSlots"]
            );
            assert_eq!(track["automation"], recorded["tracks"][index]["automation"]);
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), document.manifest());
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &recorded);
    }

    thread_local! {
        // The transport, and the blocks it plays while each of the next inputs opens.
        static OPENING: RefCell<Option<(SteppedClock, Vec<usize>)>> = const { RefCell::new(None) };
    }

    fn slow_slot(
        root: &Path,
        origin: Origin,
        session: &ndms_session::ProjectSession,
        settings: &Settings,
        monitor_rate: Option<u32>,
        target: Target,
    ) -> Result<(Capture, Option<Vec<ndms_io::OutputMonitor>>), String> {
        OPENING.with_borrow_mut(|opening| {
            let (clock, blocks) = opening.as_mut().unwrap();
            clock.render(blocks.pop().expect("each input opens once"));
        });
        Capture::synthetic_slot(root, origin, session, settings, monitor_rate, target)
    }

    /// Two slots record with a launch quantum of 24,000 frames. Retry reopens both inputs while
    /// the transport plays on for `opening` blocks each.
    fn retake_two_slots(
        opening: Vec<usize>,
        check: impl FnOnce(&mut Desktop, &Context, SteppedClock),
    ) {
        retake_two_slots_in(json!({"bpm":120}), 1, opening, check);
    }

    fn retake_two_slots_in(
        transport: serde_json::Value,
        quantum: u32,
        opening: Vec<usize>,
        check: impl FnOnce(&mut Desktop, &Context, SteppedClock),
    ) {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let root = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"transport":transport,"sceneCount":1,
                "session":{"launchQuant":quantum},
                "tracks":[
                    {"type":1,"armed":true,"instrument":{"kind":0}},
                    {"type":0,"armed":true,"inputFirst":1,"inputWidth":1}
                ]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.show_welcome = false;
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.recording.recovery_root = Some(root.path().to_owned());
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let plans = [0, 1].map(|index| {
            SessionTakePlan::new(session, session.track_id(index).unwrap(), 0, 48_000, 0).unwrap()
        });
        let mut clock = SteppedClock::connect(&mut app);
        app.playback.play_recording_test_clock();
        clock.step();
        app.start_slot_plan(stamp, plans[0], None, None, Capture::synthetic_slot)
            .unwrap();
        app.start_slot_join(plans[1], Capture::synthetic_slot)
            .unwrap();
        crate::record::retry_shortcut_tests::press_retry(&mut app, &ctx);
        OPENING.set(Some((clock, opening)));
        app.recording_tick_with(&ctx, slow_slot, |finalize, _| {
            let (send, receive) = mpsc::channel();
            send.send(finalize.finish()).ok().unwrap();
            receive
        });
        let (clock, unopened) = OPENING.take().unwrap();
        assert!(unopened.is_empty(), "each input opens once");
        check(&mut app, &ctx, clock);
    }

    fn land_both_retakes(app: &mut Desktop, ctx: &Context, mut clock: SteppedClock, start: u64) {
        let lanes = |app: &Desktop| {
            app.recording
                .live_slot_takes()
                .map(|take| (take.plan.start_frame, take.pending))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            lanes(app),
            [(start, true); 2],
            "{:?}",
            app.recording.message
        );
        clock.run_until(app, "both restarted takes", |app| {
            app.playback.poll_recording_test_receipts();
            app.recording_tick(ctx);
            lanes(app) == [(start, false); 2]
        });
        app.stop_slot_capture(None);
        clock.run_until(app, "both landings", |app| {
            app.recording_tick(ctx);
            !app.recording.capturing()
        });
        let session = &mut app.workspace.as_mut().unwrap().session;
        let tracks = &session.document().manifest()["tracks"];
        assert_eq!(tracks[0]["sessionSlots"][0]["notes"][0]["pitch"], 73);
        let sample = tracks[1]["sessionSlots"][0]["audio"]["sample"].as_str();
        let (audio, _) = ndms_media::Audio::read_with_channels(Path::new(sample.unwrap())).unwrap();
        assert_eq!(audio.frames, vec![[0.25; 2]; 2_048]);
        session.undo(session.stamp()).unwrap();
        assert!(!session.can_undo());
    }

    #[test]
    fn f0152_retake_whose_inputs_open_past_the_quantum_records_from_the_next_one() {
        for (opening, start) in [
            (vec![0, 0], 24_000),
            // The first input alone, or both together, outlast the 23,488 frames left.
            (vec![0, 50], 48_000),
            (vec![25, 25], 48_000),
            // Each input alone outlasts a whole quantum.
            (vec![60, 60], 72_000),
            (vec![200, 200], 216_000),
        ] {
            retake_two_slots(opening, |app, ctx, clock| {
                land_both_retakes(app, ctx, clock, start);
            });
        }
    }

    #[test]
    fn f0152_retake_in_a_song_loop_records_from_the_next_seam() {
        // The song wraps after 24,000 frames and never reaches the four-beat quantum.
        // SessionPlayer.cpp:47 starts a waiting slot at the seam.
        let transport = json!({"bpm":120,"loopOn":true,"loopStart":0,"loopEnd":1});
        for (opening, laps) in [(vec![0, 0], 0), (vec![0, 50], 1), (vec![0, 100], 2)] {
            // The inputs stay open, so the frames count on from the lap where they opened.
            let seam = (laps + 1) * 24_000;
            retake_two_slots_in(transport.clone(), 4, opening, |app, ctx, clock| {
                for take in app.recording.live_slot_takes() {
                    assert_eq!(take.plan.looped_frames, 0);
                }
                land_both_retakes(app, ctx, clock, seam);
            });
        }
    }

    /// A block can pass the quantum after the UI read the transport and before the request
    /// arrives. The callback then launches at the next one and reports its frame.
    #[test]
    fn f0152_retake_follows_the_quantum_that_the_callback_reports() {
        retake_two_slots(vec![0, 0], |app, ctx, mut clock| {
            let journals = journals(app);
            clock.render(50);
            let late = app.playback.launch_empty_test_slots(&[(0, 0), (1, 0)]);
            let active = app.recording.active_slot.as_mut().unwrap();
            active.retry_boundary.as_mut().unwrap().request = late;
            clock.step();
            app.playback.poll_recording_test_receipts();
            app.recording_tick_with(ctx, slow_slot, |_, _| panic!("no take has finished"));
            assert_eq!(self::journals(app), journals);
            land_both_retakes(app, ctx, clock, 48_000);
        });
    }

    fn journals(app: &Desktop) -> Vec<std::path::PathBuf> {
        app.recording
            .live_slot_takes()
            .map(|take| take.directory().to_owned())
            .collect()
    }

    /// Record into empty slots while their inputs take `opening` blocks to open. The first track
    /// already plays a clip when `playing` is set. The launch quantum is 24,000 frames.
    #[test]
    fn f0885_slot_take_whose_input_opens_past_the_quantum_records_from_the_next_one() {
        for playing in [false, true] {
            for (opening, start) in [(0, 24_000), (50, 48_000), (120, 72_000)] {
                let ctx = Context::default();
                crate::theme::install_offscreen(&ctx, false);
                let root = tempfile::tempdir().unwrap();
                let document = ProjectDocument::new()
                    .with_manifest(json!({
                        "formatVersion":39,"transport":{"bpm":120},"sceneCount":2,
                        "session":{"launchQuant":1},
                        "tracks":[
                            {"type":1,"armed":true,"instrument":{"kind":0},
                             "sessionSlots":[{"scene":1,"lengthBeats":4,"notes":[]}]},
                            {"type":1,"armed":true,"instrument":{"kind":0},
                             "sessionSlots":[{"scene":1,"lengthBeats":4,"notes":[]}]}
                        ]
                    }))
                    .unwrap();
                let mut app = Desktop::empty(None, vec![]);
                app.show_welcome = false;
                app.workspace = Some(Workspace::new(document, &ctx, false));
                app.recording.recovery_root = Some(root.path().to_owned());
                let session = &app.workspace.as_ref().unwrap().session;
                let stamp = session.stamp();
                let tracks = [0, 1].map(|index| session.track_id(index).unwrap());
                let mut clock = SteppedClock::connect(&mut app);
                app.playback.play_recording_test_clock();
                if playing {
                    app.playback.play_test_slots(&[(0, 1), (1, 1)]);
                }
                clock.step();

                // The first lane, then a second one that joins it.
                let (plan, _) = app.plan_slot(tracks[0], 0).unwrap();
                OPENING.set(Some((clock, vec![opening])));
                app.start_slot_plan(stamp, plan, None, None, slow_slot)
                    .unwrap();
                let (mut clock, _) = OPENING.take().unwrap();
                let lanes = |app: &Desktop| {
                    app.recording
                        .live_slot_takes()
                        .map(|take| (take.plan.start_frame, take.pending))
                        .collect::<Vec<_>>()
                };
                clock.run_until(&mut app, "the first lane", |app| {
                    app.playback.poll_recording_test_receipts();
                    app.recording_tick(&ctx);
                    lanes(app) == [(start, false)]
                });
                let plan = app.plan_slot_join(tracks[1], 0).unwrap();
                OPENING.set(Some((clock, vec![opening])));
                app.start_slot_join(plan, slow_slot).unwrap();
                let (mut clock, _) = OPENING.take().unwrap();
                clock.run_until(&mut app, "the joined lane", |app| {
                    app.playback.poll_recording_test_receipts();
                    app.recording_tick(&ctx);
                    lanes(app).len() == 2 && lanes(app).iter().all(|(_, pending)| !pending)
                });
                assert_eq!(lanes(&app), [(start, false), (2 * start, false)]);
                app.stop_slot_capture(None);
                clock.run_until(&mut app, "both landings", |app| {
                    app.recording_tick(&ctx);
                    !app.recording.capturing()
                });
                let session = &app.workspace.as_ref().unwrap().session;
                for track in session.document().manifest()["tracks"].as_array().unwrap() {
                    let slots = track["sessionSlots"].as_array().unwrap();
                    let take = slots.iter().find(|slot| slot["scene"] == 0).unwrap();
                    assert_eq!(take["notes"].as_array().unwrap().len(), 1);
                    let onset = take["notes"][0]["start"].as_f64().unwrap();
                    assert!((onset - 0.005).abs() < 1e-12);
                }
            }
        }
    }

    #[test]
    fn f0885_targeted_stop_keeps_other_slots_live_and_toolbar_lands_them_in_one_undo() {
        verify_take(false);
    }

    #[test]
    fn f0885_revoking_a_remote_slot_keeps_local_slots_and_the_recovery_journal() {
        verify_take(true);
    }

    fn two_midi_tracks() -> ndms_session::ProjectSession {
        ndms_session::ProjectSession::new(ProjectDocument::new().with_manifest(json!({
            "formatVersion":39,"transport":{"bpm":120},"sceneCount":2,"session":{"launchQuant":4},
            "tracks":[
                {"type":1,"armed":true,"instrument":{"kind":0},
                 "sessionSlots":[{"scene":0,"lengthBeats":1,"notes":[{"pitch":60,"length":0.5}]}]},
                {"type":1,"armed":true,"instrument":{"kind":0}}
            ]
        })).unwrap())
    }

    #[test]
    fn f0885_worker_disconnect_releases_only_that_tracks_remote_ownership() {
        let ctx = Context::default();
        let session = two_midi_tracks();
        let make_active = |index| Active {
            plan: SessionTakePlan::new(&session, session.track_id(index).unwrap(), 1, 48000, 0)
                .unwrap(),
            cancelled: false,
            boundary_stamp: None,
            clip_launch: None,
            launch: None,
            retry_boundary: None,
            count_in_clock: None,
            suppress_landing: false,
            frame: 0,
        };
        for primary_fails in [true, false] {
            let mut app = Desktop::empty(None, vec![]);
            let (pending, receiver) = mpsc::channel();
            let failed = mpsc::channel().1;
            let (primary, joined) = if primary_fails {
                (failed, receiver)
            } else {
                (receiver, failed)
            };
            app.recording.active_slot = Some(make_active(0));
            app.recording.phase = Phase::Finishing(primary, "first".into());
            app.recording.joined_slots.push(Joined {
                active: make_active(1),
                phase: JoinPhase::Finishing(joined, "second".into()),
            });
            app.recording
                .mcp_slots
                .extend([session.track_id(0).unwrap(), session.track_id(1).unwrap()]);
            app.recording_tick(&ctx);
            assert_eq!(
                app.recording.mcp_slots,
                [session.track_id(usize::from(primary_fails)).unwrap()]
            );
            assert!(
                app.recording
                    .message
                    .as_ref()
                    .is_some_and(|msg| msg.contains("Recovery journal"))
            );
            drop(pending);
        }
    }

    #[test]
    fn f0885_final_landing_survives_the_arrangement_end_until_launch() {
        let ctx = Context::default();
        let session = two_midi_tracks();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(session.document().clone(), &ctx, false));
        let workspace = app.workspace.as_mut().unwrap();
        let session = &mut workspace.session;
        app.playback.connect_recording_test_clock(session);
        app.playback.play_recording_test_clock();
        app.playback.hold_slot_recording_transport();
        let until = Instant::now() + Duration::from_secs(3);
        while app
            .playback
            .slot_recording_clock(session)
            .is_none_or(|clock| clock.position <= 128)
        {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        }
        app.recording.slot_landings.push(Landing {
            stamp: session.stamp(),
            track: session.track_id(0).unwrap(),
            scene: 0,
            follow: None,
            launched: None,
            until,
        });
        app.playback.tick(
            &ctx,
            session,
            &workspace.song.tempo,
            0.001,
            crate::playback::RecordingActivity {
                transport: app.recording.holds_transport(),
                strata: false,
            },
            |_| {},
        );
        assert!(app.playback.playing);
        app.tick_slot_landing();
        assert!(app.recording.slot_landings.is_empty());
        assert_eq!(app.recording.message, None);
        let session = &app.workspace.as_ref().unwrap().session;
        while !app
            .playback
            .slot_recording_clock(session)
            .is_some_and(|clock| clock.session_slots_active)
        {
            assert!(Instant::now() < until, "the recorded slot did not start");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn f0140_a_tapped_tempo_waits_until_the_recorded_slots_land_and_relaunch() {
        let ctx = Context::default();
        let root = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm":120},
                "session": {"launchQuant":0}, "sceneCount": 1,
                "tracks": [
                    {"type":0,"armed":true,"inputFirst":1,"inputWidth":1},
                    {"type":1,"armed":true,"instrument":{"kind":0}}
                ]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document.clone(), &ctx, false));
        app.recording.recovery_root = Some(root.path().to_owned());
        let session = &app.workspace.as_ref().unwrap().session;
        let tracks = [session.track_id(0).unwrap(), session.track_id(1).unwrap()];
        let stamp = session.stamp();
        app.playback.connect_recording_test_clock(session);
        app.playback.play_recording_test_clock();
        let until = Instant::now() + Duration::from_secs(12);
        let tick = |app: &mut Desktop| {
            assert!(Instant::now() < until, "{:?}", app.recording.message);
            let workspace = app.workspace.as_mut().unwrap();
            let end = workspace.end_beat();
            app.playback.tick(
                &ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                end,
                crate::playback::RecordingActivity {
                    transport: app.recording.holds_transport(),
                    strata: false,
                },
                |_| {},
            );
            app.recording_tick(&ctx);
            std::thread::sleep(Duration::from_millis(1));
        };
        let bpm = |app: &Desktop| app.workspace.as_ref().unwrap().song.base_bpm;
        while app
            .plan_slot(tracks[0], 0)
            .map_or(true, |(_, count)| count.is_some())
        {
            tick(&mut app);
        }
        let (audio, _) = app.plan_slot(tracks[0], 0).unwrap();
        app.start_slot_plan(stamp, audio, None, None, Capture::synthetic_slot)
            .unwrap();
        let midi = loop {
            let plan = app.plan_slot_join(tracks[1], 0).unwrap();
            if plan.start_frame > audio.start_frame {
                break plan;
            }
            tick(&mut app);
        };
        app.start_slot_join(midi, Capture::synthetic_slot).unwrap();

        app.dispatch(
            Action::Recording(RecordingAction::StopSlot(tracks[0])),
            &ctx,
        );
        while app.recording.active_slot.is_some() {
            tick(&mut app);
        }
        assert!(app.recording.busy());
        assert_eq!(bpm(&app), 120.0);
        app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
        let stopped = app.workspace.as_ref().unwrap().session.stamp();
        app.dispatch(Action::TapTempo(10.0), &ctx);
        app.dispatch(Action::TapTempo(10.4), &ctx);
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stopped);
        let mut waited = false;
        while bpm(&app) == 120.0 {
            waited |= app
                .recording
                .slot_landings
                .iter()
                .any(|landing| landing.launched.is_some());
            tick(&mut app);
        }
        assert!(waited, "the tempo did not wait for the slot to launch");
        assert_eq!(bpm(&app), 150.0);
        assert!(!app.recording.busy() && app.recording.slot_landings.is_empty());
        while !app
            .playback
            .slot_recording_clock(&app.workspace.as_ref().unwrap().session)
            .is_some_and(|clock| clock.session_slots_active)
        {
            tick(&mut app);
        }

        let rows = |app: &Desktop| {
            let session = &app.workspace.as_ref().unwrap().session;
            session.document().manifest()["tracks"].clone()
        };
        let recorded = rows(&app);
        let sample = Path::new(
            recorded[0]["sessionSlots"][0]["audio"]["sample"]
                .as_str()
                .unwrap(),
        );
        let (wav, _) = ndms_media::Audio::read_with_channels(sample).unwrap();
        assert_eq!(wav.frames, vec![[0.25; 2]; 2_048]);
        let onset = &recorded[1]["sessionSlots"][0]["notes"][0]["start"];
        assert!((onset.as_f64().unwrap() - 0.005).abs() < 1e-12);

        app.dispatch(Action::Undo, &ctx);
        assert_eq!(bpm(&app), 120.0);
        assert_eq!(rows(&app), recorded);
        app.dispatch(Action::Undo, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), document.manifest());
        assert!(!session.can_undo());
    }

    #[test]
    fn f0885_an_audio_slot_records_at_once_while_a_midi_slot_waits_for_its_quantum() {
        // EngineSession.cpp:491-513 opens the audio capture on the press and stops the playing
        // slot at that moment. Only the MIDI branch at :586 goes through the quantized launch.
        let ctx = Context::default();
        for kind in [SessionTakeKind::Audio, SessionTakeKind::Midi] {
            let root = tempfile::tempdir().unwrap();
            let mut app = Desktop::empty(None, Vec::new());
            app.workspace = Some(Workspace::new(
                ProjectDocument::new()
                    .with_manifest(json!({
                        "formatVersion":39,"transport":{"bpm":120},"sceneCount":1,
                        "session":{"launchQuant":4},
                        "tracks":[
                            {"type":0,"armed":true,"inputFirst":1,"inputWidth":1},
                            {"type":1,"armed":true,"instrument":{"kind":0}}
                        ]
                    }))
                    .unwrap(),
                &ctx,
                false,
            ));
            app.recording.recovery_root = Some(root.path().to_owned());
            let session = &app.workspace.as_ref().unwrap().session;
            let (stamp, index) = (session.stamp(), usize::from(kind == SessionTakeKind::Midi));
            let track = session.track_id(index).unwrap();
            let mut clock = SteppedClock::connect(&mut app);
            app.playback.play_recording_test_clock();
            clock.step();
            let session = &app.workspace.as_ref().unwrap().session;
            let pressed = app.playback.slot_recording_clock(session).unwrap().position;
            assert!((1..96_000).contains(&pressed));
            let (plan, count_in) = app.plan_slot(track, 0).unwrap();
            assert!(count_in.is_none());
            assert_eq!(plan.kind, kind);
            let start = if kind == SessionTakeKind::Audio {
                pressed
            } else {
                96_000
            };
            assert_eq!((plan.capture_frame, plan.start_frame), (pressed, start));
            app.start_slot_plan(stamp, plan, None, None, Capture::synthetic_slot)
                .unwrap();
            clock.step();
            app.recording_tick(&ctx);
            assert_eq!(
                app.recording.slot_indicators().collect::<Vec<_>>(),
                [(track, 0, kind == SessionTakeKind::Midi)]
            );
        }
    }

    #[test]
    fn f2228_an_unarmed_slot_records_and_hears_the_typing_keyboard() {
        // EngineSession.cpp:442-590 and RenderSessionAndMonitor.cpp:39-53.
        use eframe::egui::{Event, Key, RawInput};
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let root = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"transport":{"bpm":120},"sceneCount":1,
                "session":{"launchQuant":0},
                "tracks":[
                    {"type":1,"instrument":{"kind":0}},
                    {"type":1,"instrument":{"kind":0}}
                ]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        app.show_welcome = false;
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.recording.recovery_root = Some(root.path().to_owned());
        let mut clock = SteppedClock::connect(&mut app);
        app.playback.play_recording_test_clock();
        clock.step();
        let session = &app.workspace.as_ref().unwrap().session;
        let (stamp, track) = (session.stamp(), session.track_id(0).unwrap());
        app.start_slot_recording(stamp, track, 0).unwrap();
        assert_eq!(
            app.recording
                .slot_tracks(&app.workspace.as_ref().unwrap().session),
            [0]
        );
        let mut key = |app: &mut Desktop, pressed| {
            app.playback.observe_test_clock();
            let _ = ctx.run(
                RawInput {
                    events: vec![Event::Key {
                        key: Key::A,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: Default::default(),
                    }],
                    ..Default::default()
                },
                |ctx| app.typing_input(ctx),
            );
            for _ in 0..4 {
                clock.step();
                app.recording_tick(&ctx);
            }
        };
        key(&mut app, true);
        assert_eq!(app.playback.test_pressed_pitches(0), 1 << 60);
        assert_eq!(app.playback.test_pressed_pitches(1), 0);
        key(&mut app, false);
        assert_eq!(app.playback.test_pressed_pitches(0), 0);
        app.stop_slot_capture(None);
        clock.run_until(&mut app, "the unarmed take", |app| {
            app.recording_tick(&ctx);
            !app.recording.capturing()
        });
        let session = &app.workspace.as_ref().unwrap().session;
        let tracks = &session.document().manifest()["tracks"];
        assert_eq!(tracks[0]["sessionSlots"][0]["notes"][0]["pitch"], 60);
        assert_ne!(tracks[0]["armed"], true);
        assert!(tracks[1]["sessionSlots"].is_null());
    }

    #[test]
    fn f2228_an_overdub_plays_the_clip_and_lands_without_restarting_it() {
        // EngineSession.cpp:538-589 launches the clip from an idle track, and
        // EngineRecordingMidi.cpp:267-277 lets it play on when the take stops.
        use eframe::egui::{Event, Key, RawInput};
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let root = tempfile::tempdir().unwrap();
        let held = json!({"pitch":48,"start":0.0,"length":0.5,"velocity":0.5});
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"transport":{"bpm":120},"sceneCount":2,
                "session":{"launchQuant":0},
                "tracks":[{
                    "type":1,"armed":true,"instrument":{"kind":0},
                    "sessionLandingRules":[{"scene":0,"action":1}],
                    "sessionSlots":[{"scene":0,"name":"Loop","lengthBeats":1,"notes":[held]}]
                }]
            }))
            .unwrap();
        for played in [true, false] {
            let mut app = Desktop::empty(None, Vec::new());
            app.show_welcome = false;
            app.workspace = Some(Workspace::new(document.clone(), &ctx, false));
            app.recording.recovery_root = Some(root.path().join(played.to_string()));
            let mut clock = SteppedClock::connect(&mut app);
            app.playback.play_recording_test_clock();
            clock.step();
            let session = &app.workspace.as_ref().unwrap().session;
            let (stamp, track) = (session.stamp(), session.track_id(0).unwrap());
            assert_eq!(
                over_clip_notice(session, track, 0),
                " The take adds notes to the clip in this slot."
            );
            assert_eq!(over_clip_notice(session, track, 1), "");
            app.start_slot_recording(stamp, track, 0).unwrap();
            let active = |app: &mut Desktop| {
                let session = &app.workspace.as_ref().unwrap().session;
                app.playback
                    .slot_recording_clock(session)
                    .is_some_and(|clock| clock.session_slots_active)
            };
            clock.run_until(&mut app, "the overdubbed clip", |app| {
                app.recording_tick(&ctx);
                active(app)
            });
            // Past the first lap of 24,000 frames.
            clock.run_until(&mut app, "the second lap", |app| {
                app.recording_tick(&ctx);
                let session = &app.workspace.as_ref().unwrap().session;
                app.playback
                    .slot_recording_clock(session)
                    .is_some_and(|clock| clock.position > 30_000)
            });
            for pressed in [true, false] {
                if !played {
                    break;
                }
                app.playback.observe_test_clock();
                let _ = ctx.run(
                    RawInput {
                        events: vec![Event::Key {
                            key: Key::A,
                            physical_key: None,
                            pressed,
                            repeat: false,
                            modifiers: Default::default(),
                        }],
                        ..Default::default()
                    },
                    |ctx| app.typing_input(ctx),
                );
                for _ in 0..4 {
                    clock.step();
                    app.recording_tick(&ctx);
                }
            }
            if played {
                // The journal's writer hands the note to the preview from its own thread.
                clock.run_until(&mut app, "the live note", |app| {
                    app.recording_tick(&ctx);
                    let session = &app.workspace.as_ref().unwrap().session;
                    let takes = app.recording.midi_takes(session);
                    takes.iter().any(|take| take.has_midi_notes())
                });
            }
            let session = &app.workspace.as_ref().unwrap().session;
            let takes = app.recording.midi_takes(session);
            let [take] = takes.as_slice() else {
                panic!("one live take");
            };
            assert_eq!(take.has_midi_notes(), played);
            assert_eq!(take.end, 1.0);
            assert!((0.0..1.0).contains(&take.now));
            app.stop_slot_capture(None);
            clock.run_until(&mut app, "the overdub", |app| {
                app.recording_tick(&ctx);
                !app.recording.capturing()
            });
            // Nothing waits to launch the slot again, and it sounds once the graph is ready.
            assert!(app.recording.slot_landings.is_empty());
            clock.run_until(&mut app, "the clip after the take", |app| {
                let workspace = app.workspace.as_mut().unwrap();
                let end = workspace.end_beat();
                app.playback.tick(
                    &ctx,
                    &mut workspace.session,
                    &workspace.song.tempo,
                    end,
                    crate::playback::RecordingActivity {
                        transport: app.recording.holds_transport(),
                        strata: false,
                    },
                    |_| {},
                );
                active(app)
            });
            let session = &app.workspace.as_ref().unwrap().session;
            let slot = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
            let notes = slot["notes"].as_array().unwrap();
            assert_eq!(
                (slot["name"].as_str(), slot["lengthBeats"].as_f64()),
                (Some("Loop"), Some(1.0))
            );
            assert_eq!(notes[0], held);
            if played {
                assert_eq!(notes.len(), 2);
                assert_eq!(notes[1]["pitch"], 60);
                assert!((0.0..1.0).contains(&notes[1]["start"].as_f64().unwrap()));
            } else {
                assert_eq!(notes.len(), 1);
                assert_eq!(app.recording.message, None);
                assert_eq!(session.stamp(), stamp);
                assert!(!session.can_undo());
            }
        }
    }

    /// EngineSession.cpp 538-600: a take into a MIDI clip plays the clip, adds to its loop, and
    /// leaves it playing when it stops.
    #[test]
    fn f2228_a_take_into_a_midi_clip_adds_to_it_while_it_plays() {
        for (quant, playing) in [(1.0, true), (0.0, true), (0.0, false)] {
            let ctx = Context::default();
            let root = tempfile::tempdir().unwrap();
            let note = json!({"pitch":36,"start":0.5,"length":0.25,"velocity":0.5});
            let document = ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "transport":{"bpm":120}, "sceneCount":2,
                    "session":{"launchQuant":quant},
                    "tracks":[{"type":1,"armed":true,"instrument":{"kind":0},
                        "sessionLandingRules":[{"scene":0,"action":1}],
                        "sessionSlots":[{"scene":0,"lengthBeats":2,"loop":true,"name":"Riff",
                            "notes":[note]}]}]
                }))
                .unwrap();
            let mut app = Desktop::empty(None, Vec::new());
            app.workspace = Some(Workspace::new(document.clone(), &ctx, false));
            app.recording.recovery_root = Some(root.path().to_owned());
            app.recording.set_test_count_in(0);
            let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
            let mut clock = SteppedClock::connect(&mut app);
            if playing {
                app.playback.play_recording_test_clock();
            }
            clock.step();
            app.tick(&ctx);
            let case = format!("quantum {quant}, playing {playing}");
            // The transport moves on while the inputs open, so the clip starts after the take.
            let late = quant == 0.0 && playing;
            if late {
                let (plan, count_in) = app.plan_slot(track, 0).unwrap();
                assert!(count_in.is_none());
                clock.render(3);
                app.start_slot_plan(plan.stamp, plan, None, None, Capture::start)
                    .unwrap();
            } else {
                app.dispatch(
                    Action::Recording(RecordingAction::RecordSlot { track, scene: 0 }),
                    &ctx,
                );
            }
            assert!(
                app.recording.capturing(),
                "{case}: {:?}",
                app.recording.message
            );
            // The key stays down for longer than the clip.
            let press = eframe::egui::RawInput {
                focused: true,
                events: vec![eframe::egui::Event::Key {
                    key: eframe::egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: eframe::egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            let _ = ctx.run(press, |ctx| app.typing_input(ctx));
            clock.run_until(&mut app, "the clip under the take", |app| {
                app.tick(&ctx);
                app.playback.recording_test_snapshot().session_slots_active
            });
            let plan = |app: &Desktop| app.recording.active_slot.as_ref().unwrap().plan;
            let position = |app: &mut Desktop| app.playback.recording_test_snapshot().position;
            let started = late.then(|| plan(&app).start_frame + 3 * 512);
            assert_eq!(plan(&app).overdub_start, started, "{case}");
            let end = plan(&app).start_frame + 3 * 24_000;
            clock.run_until(&mut app, "beat 3 of the take", |app| {
                app.tick(&ctx);
                assert!(app.playback.recording_test_snapshot().session_slots_active);
                position(app) >= end
            });
            app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
            clock.run_until(&mut app, "the landed take", |app| {
                app.tick(&ctx);
                assert!(
                    app.playback.recording_test_snapshot().session_slots_active,
                    "{case}"
                );
                !app.recording.busy()
            });
            // Neither the landing rule nor a second launch interrupts the clip.
            assert!(app.recording.slot_landings.is_empty());
            let landed = position(&mut app);
            clock.run_until(&mut app, "another bar", |app| {
                app.tick(&ctx);
                let snapshot = app.playback.recording_test_snapshot();
                assert!(snapshot.session_slots_active && !snapshot.faulted, "{case}");
                snapshot.position >= landed + 96_000
            });
            assert_eq!(app.playback.error, None, "{case}");
            let session = &mut app.workspace.as_mut().unwrap().session;
            let slots = &session.document().manifest()["tracks"][0]["sessionSlots"];
            assert_eq!(slots.as_array().unwrap().len(), 1);
            assert_eq!(
                (&slots[0]["name"], &slots[0]["lengthBeats"]),
                (&json!("Riff"), &json!(2))
            );
            let notes = slots[0]["notes"].as_array().unwrap();
            let landed = &app.recording.message;
            assert_eq!((notes.len(), &notes[0]), (2, &note), "{case}: {landed:?}");
            let start = notes[1]["start"].as_f64().unwrap();
            assert!((0.0..0.1).contains(&start), "{case}: {start}");
            assert_eq!(notes[1]["length"], 2.0, "{case}");
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), document.manifest());
        }
    }

    /// Nota ea4778c2 EngineSessionScenes.cpp 342-360: a MIDI slot reports the beats that it played,
    /// and an audio slot those from its start to the playhead.
    #[test]
    fn f2228_a_midi_slot_counts_on_while_the_song_loops() {
        let ctx = Context::default();
        let root = tempfile::tempdir().unwrap();
        let manifest = json!({
            "formatVersion": 39,
            "transport": {"bpm":120,"loopOn":true,"loopStart":0.0,"loopEnd":2.0},
            "session": {"launchQuant":0},
            "sceneCount": 1,
            "master": {"automation": [{"target":6,"points":[
                {"beat":0.0,"value":120.0},{"beat":1.0,"value":120.0},{"beat":1.0,"value":60.0}
            ]}]},
            "tracks": [
                {"type":1,"armed":true,"instrument":{"kind":0}},
                {"type":0,"armed":true,"inputFirst":1,"inputWidth":1}
            ]
        });
        let mut app = Desktop::empty(None, Vec::new());
        let document = ProjectDocument::new().with_manifest(manifest).unwrap();
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.recording.recovery_root = Some(root.path().to_owned());
        let session = &app.workspace.as_ref().unwrap().session;
        let tracks = [0, 1].map(|index| session.track_id(index).unwrap());
        let mut clock = SteppedClock::connect(&mut app);
        app.playback.play_recording_test_clock();
        clock.step();

        for (track, counted) in [(tracks[0], 5.5), (tracks[1], 0.25)] {
            let (mut plan, _) = app.plan_slot(track, 0).unwrap();
            // Opened on the first frame, so that the laps can be counted by hand.
            (plan.capture_frame, plan.start_frame, plan.start_beat) = (0, 0, 0.0);
            app.start_slot_plan(plan.stamp, plan, None, None, Capture::synthetic_slot)
                .unwrap();
            let Phase::Capturing(capture) = &mut app.recording.phase else {
                unreachable!("a live slot");
            };
            // Each lap plays a beat of 24,000 frames and one of 48,000.
            capture.preview_test_clock(2 * 72_000 + 48_000);
            let session = &app.workspace.as_ref().unwrap().session;
            let mut view = ndms_mcp::SessionRuntimeView {
                stamp: session.stamp(),
                position_beats: 0.25,
                active_slots: Vec::new(),
            };
            app.recording.share_slot_capture(session, &mut view);
            let position = view.active_slots[0].position_beats;
            assert!((position - counted).abs() < 1e-9, "{position}");
            app.recording.phase = Phase::default();
            app.recording.active_slot = None;
        }
    }

    fn verify_take(revoke_midi: bool) {
        let ctx = Context::default();
        let root = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm":120},
                "session": {"launchQuant":0},
                "sceneCount": 2,
                "tracks": [
                    {"type":0,"armed":true,"inputFirst":1,"inputWidth":1},
                    {"type":0,"armed":true,"inputFirst":2,"inputWidth":1},
                    {"type":1,"armed":true,"instrument":{"kind":0}},
                    {"type":0,"armed":false,"inputFirst":1,"inputWidth":1}
                ]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document.clone(), &ctx, false));
        app.recording.recovery_root = Some(root.path().to_owned());
        let session = &app.workspace.as_ref().unwrap().session;
        let tracks: Vec<_> = (0..4)
            .map(|index| session.track_id(index).unwrap())
            .collect();
        let stamp = session.stamp();
        let mut clock = SteppedClock::connect(&mut app);
        app.playback.play_recording_test_clock();
        clock.step();

        let tick = |app: &mut Desktop| {
            let workspace = app.workspace.as_mut().unwrap();
            let end = workspace.end_beat();
            app.playback.tick(
                &ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                end,
                crate::playback::RecordingActivity {
                    transport: app.recording.holds_transport(),
                    strata: false,
                },
                |_| {},
            );
            app.recording_tick(&ctx);
        };
        let (first, count_in) = app.plan_slot(tracks[0], 0).unwrap();
        assert!(count_in.is_none());
        app.studio.select_slot_for_test(stamp, tracks[0], 0);
        app.start_slot_plan(stamp, first, None, None, Capture::synthetic_slot)
            .unwrap();
        assert!(!app.recording.can_join_slot(tracks[0]));
        // Nota's EngineSession.cpp:450-465 lets any other track join, armed or not.
        assert!(app.plan_slot_join(tracks[3], 0).is_ok());

        clock.step();
        let second = app.plan_slot_join(tracks[1], 1).unwrap();
        assert!(second.start_frame > first.start_frame);
        app.start_slot_join(second, Capture::synthetic_slot)
            .unwrap();
        let midi = app.plan_slot_join(tracks[2], 0).unwrap();
        app.start_slot_join(midi, Capture::synthetic_slot).unwrap();
        let midi_journal = app.recording.joined_slots[1]
            .capture()
            .unwrap()
            .directory()
            .to_owned();
        let mut mcp_view = ndms_mcp::SessionRuntimeView {
            stamp,
            position_beats: second.start_beat + 1.0,
            active_slots: Vec::new(),
        };
        let session = &app.workspace.as_ref().unwrap().session;
        app.recording.share_slot_capture(session, &mut mcp_view);
        assert_eq!(
            mcp_view
                .active_slots
                .iter()
                .map(|slot| (slot.track, slot.scene))
                .collect::<Vec<_>>(),
            vec![(tracks[0], 0), (tracks[1], 1), (tracks[2], 0)]
        );
        assert!(
            mcp_view
                .active_slots
                .iter()
                .all(|slot| matches!(slot.state, ndms_mcp::SessionSlotState::Recording))
        );

        app.dispatch(
            Action::Recording(RecordingAction::StopSlot(tracks[0])),
            &ctx,
        );
        clock.run_until(&mut app, "the first audio slot", |app| {
            tick(app);
            app.recording.active_slot.is_none()
        });
        assert_eq!(
            app.recording.slot_indicators().collect::<Vec<_>>(),
            vec![(tracks[1], 1, false), (tracks[2], 0, false)]
        );
        assert!(app.playback.playing);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(app.studio.selected_clip_slot(session), Some((tracks[0], 0)));
        assert_eq!(
            session.document().manifest()["tracks"][0]["sessionSlots"][0]["scene"],
            0
        );
        assert!(session.document().manifest()["tracks"][1]["sessionSlots"].is_null());
        assert!(session.document().manifest()["tracks"][2]["sessionSlots"].is_null());

        if revoke_midi {
            app.recording.mcp_slots.push(tracks[2]);
            app.revoke_mcp_recording();
            assert_eq!(
                app.recording.slot_indicators().collect::<Vec<_>>(),
                vec![(tracks[1], 1, false)]
            );
        }
        app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
        clock.run_until(&mut app, "landing and launching the other slots", |app| {
            tick(app);
            !app.recording.busy() && app.recording.slot_landings.is_empty()
        });
        let session = &mut app.workspace.as_mut().unwrap().session;
        assert_eq!(app.studio.selected_clip_slot(session), Some((tracks[0], 0)));
        let rows = session.document().manifest()["tracks"].as_array().unwrap();
        for (index, scene, signal) in [(0, 0, 0.25), (1, 1, -0.5)] {
            let slot = &rows[index]["sessionSlots"][0];
            assert_eq!(slot["scene"], scene);
            assert_eq!(slot["loop"], true);
            let sample = Path::new(slot["audio"]["sample"].as_str().unwrap());
            let (wav, channels) = ndms_media::Audio::read_with_channels(sample).unwrap();
            assert_eq!(channels, 1);
            assert_eq!(wav.sample_rate, 48_000);
            assert_eq!(wav.frames, vec![[signal; 2]; 2_048]);
        }
        if revoke_midi {
            assert!(rows[2]["sessionSlots"].is_null());
            assert_eq!(
                ndms_recording::recover(&midi_journal).unwrap().takes()[0].frame_count,
                1_024
            );
        } else {
            assert_eq!(rows[2]["sessionSlots"][0]["notes"][0]["pitch"], 73);
            let onset = rows[2]["sessionSlots"][0]["notes"][0]["start"]
                .as_f64()
                .unwrap();
            assert!((onset - 0.005).abs() < 1e-12);
        }
        assert!(rows[3]["sessionSlots"].is_null());
        let recorded = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), document.manifest());
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &recorded);
    }

    fn two_midi_slots(ctx: &Context, root: &Path) -> (Desktop, [TrackId; 2]) {
        let lane = json!({"type":1, "armed":true, "instrument":{"kind":0}});
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "sceneCount":1, "transport":{"bpm":120},
                "session":{"launchQuant":4}, "tracks":[lane, lane]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document, ctx, false));
        app.recording.recovery_root = Some(root.to_owned());
        let session = &app.workspace.as_ref().unwrap().session;
        let tracks = [0, 1].map(|index| session.track_id(index).unwrap());
        (app, tracks)
    }

    #[test]
    fn f0885_a_second_midi_slot_joins_while_the_first_waits_for_its_launch() {
        let ctx = Context::default();
        let root = tempfile::tempdir().unwrap();
        let (mut app, tracks) = two_midi_slots(&ctx, root.path());
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        let mut clock = SteppedClock::connect(&mut app);
        app.playback.play_recording_test_clock();
        clock.step();
        let (first, _) = app.plan_slot(tracks[0], 0).unwrap();
        app.start_slot_plan(stamp, first, None, None, Capture::synthetic_slot)
            .unwrap();
        clock.step();
        app.recording_tick(&ctx);
        let indicators = |app: &Desktop| app.recording.slot_indicators().collect::<Vec<_>>();
        assert_eq!(indicators(&app), [(tracks[0], 0, true)]);
        assert!(!app.recording.can_join_slot(tracks[0]));
        assert!(app.recording.can_join_slot(tracks[1]));
        let second = app.plan_slot_join(tracks[1], 0).unwrap();
        assert!(second.capture_frame > first.capture_frame);
        assert_eq!(second.start_frame, first.start_frame);
        app.start_slot_join(second, Capture::synthetic_slot)
            .unwrap();
        assert_eq!(
            indicators(&app),
            [(tracks[0], 0, true), (tracks[1], 0, true)]
        );
        clock.run_until(&mut app, "both launches", |app| {
            app.recording_tick(&ctx);
            indicators(app) == [(tracks[0], 0, false), (tracks[1], 0, false)]
        });
        app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
        clock.run_until(&mut app, "both landings", |app| {
            app.recording_tick(&ctx);
            !app.recording.capturing()
        });
        let rows = app.workspace.as_ref().unwrap().session.document();
        for index in 0..2 {
            let note = &rows.manifest()["tracks"][index]["sessionSlots"][0]["notes"][0];
            assert_eq!(note["pitch"], 73);
            assert!((note["start"].as_f64().unwrap() - 0.005).abs() < 1e-12);
        }
    }

    #[test]
    fn f0885_no_slot_joins_during_the_count_in() {
        let ctx = Context::default();
        let root = tempfile::tempdir().unwrap();
        let (mut app, tracks) = two_midi_slots(&ctx, root.path());
        app.recording.settings.count_in_bars = 1;
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        let mut clock = SteppedClock::connect(&mut app);
        let (first, count_in) = app.plan_slot(tracks[0], 0).unwrap();
        assert!(count_in.is_some());
        app.start_slot_plan(stamp, first, count_in, None, Capture::synthetic_slot)
            .unwrap();
        clock.step();
        app.recording_tick(&ctx);
        assert_eq!(app.recording.slot_indicator(), Some((tracks[0], 0, true)));
        assert!(!app.recording.can_join_slot(tracks[1]));
    }

    #[test]
    fn f0885_a_slot_take_runs_on_while_the_song_loops() {
        // EngineSession.cpp:442-587 records a slot whatever the song loop does: the take follows
        // the slot's own clock, and SessionPlayer.cpp:47 starts a waiting MIDI slot at the seam.
        for (kind, quantum) in [(0, 0.0), (1, 0.0), (0, 4.0), (1, 4.0)] {
            let ctx = Context::default();
            let root = tempfile::tempdir().unwrap();
            let document = ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39, "sceneCount": 1,
                    "transport": {"bpm": 120, "loopOn": true, "loopStart": 0.5, "loopEnd": 1.0},
                    "session": {"launchQuant": quantum},
                    "tracks": [{"type": kind, "armed": true, "inputFirst": 1, "inputWidth": 1}]
                }))
                .unwrap();
            let mut app = Desktop::empty(None, Vec::new());
            app.workspace = Some(Workspace::new(document, &ctx, false));
            app.recording.recovery_root = Some(root.path().to_owned());
            let session = &app.workspace.as_ref().unwrap().session;
            let (stamp, track) = (session.stamp(), session.track_id(0).unwrap());
            app.playback.connect_recording_test_clock(session);
            app.playback.play_recording_test_clock();
            let until = Instant::now() + Duration::from_secs(8);
            let mut last = 0;
            let mut laps = 0;
            let mut step = |app: &mut Desktop| {
                assert!(Instant::now() < until, "{:?}", app.recording.message);
                app.recording_tick(&ctx);
                let session = &app.workspace.as_ref().unwrap().session;
                if let Some(clock) = app.playback.slot_recording_clock(session) {
                    laps += usize::from(clock.position < last);
                    last = clock.position;
                }
                std::thread::sleep(Duration::from_millis(1));
                (laps, last)
            };
            // Start in the second lap, so the take cannot assume that nothing has looped yet.
            while step(&mut app).0 < 1 {}
            let (plan, count) = app.plan_slot(track, 0).unwrap();
            assert!(count.is_none());
            if quantum == 0.0 || plan.kind == SessionTakeKind::Audio {
                assert_eq!(plan.start_frame, plan.capture_frame);
            } else {
                assert_eq!((plan.start_beat, plan.start_frame), (1.0, 24_000));
            }
            app.start_slot_plan(stamp, plan, None, None, Capture::synthetic_slot)
                .unwrap();
            while step(&mut app).0 < 4 {
                assert!(app.recording.capturing(), "{:?}", app.recording.message);
            }
            assert_eq!(app.recording.message, None);
            assert_eq!(
                app.recording.slot_indicators().collect::<Vec<_>>(),
                [(track, 0, false)]
            );
            app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
            while app.recording.busy() {
                step(&mut app);
            }
            let session = &app.workspace.as_ref().unwrap().session;
            let slots = &session.document().manifest()["tracks"][0]["sessionSlots"];
            assert_eq!(slots.as_array().map(Vec::len), Some(1), "{slots}");
            if kind == 0 {
                let sample = Path::new(slots[0]["audio"]["sample"].as_str().unwrap());
                let (wav, _) = ndms_media::Audio::read_with_channels(sample).unwrap();
                assert_eq!(wav.frames, vec![[0.25; 2]; 2_048]);
            } else {
                assert_eq!(slots[0]["notes"].as_array().unwrap().len(), 1);
            }
        }
    }

    #[test]
    fn f0901_internal_bus_records_into_a_session_slot_from_stop_and_while_playing() {
        // Nota ea4778c2 records an internal bus into a Session slot through the same
        // capture path (recording/EngineRecording.cpp 467).
        for (rolling, record_input) in [(false, -1), (true, 2)] {
            let ctx = Context::default();
            let root = tempfile::tempdir().unwrap();
            let source_frames: Vec<[f32; 2]> = (0..96_000)
                .map(|i| {
                    let s = ((i as f32) * 0.017).sin() * 0.4;
                    [s, -s * 0.5]
                })
                .collect();
            ndms_media::Audio {
                sample_rate: 48_000,
                frames: source_frames.clone(),
            }
            .write_wav(&root.path().join("src.wav"))
            .unwrap();
            let document = ProjectDocument::new()
                .with_asset_roots(&[root.path().to_owned()])
                .unwrap()
                .with_manifest(json!({
                    "formatVersion": 39,
                    "sceneCount": 1,
                    "transport": {"bpm": 120.0},
                    "session": {"launchQuant": 0.0},
                    "tracks": [
                        {"type": 0, "audioClips": [{"sample": "src.wav", "lengthFrames": 96_000}]},
                        {"type": 0, "armed": true, "recordInput": record_input},
                        {"type": 0, "armed": true, "inputFirst": 1, "inputWidth": 1}
                    ]
                }))
                .unwrap();
            let mut app = Desktop::empty(None, Vec::new());
            app.workspace = Some(Workspace::new(document, &ctx, false));
            app.recording.recovery_root = Some(root.path().to_owned());
            let mut clock = super::super::stepped::SteppedClock::connect(&mut app);
            let session = &app.workspace.as_ref().unwrap().session;
            let original = session.document().manifest().clone();
            let target = session.track_id(1).unwrap();
            let physical = session.track_id(2).unwrap();
            if rolling {
                app.playback.play_recording_test_clock();
                for _ in 0..4 {
                    clock.step();
                }
            }
            // No microphone permission is needed for an internal bus Session slot.
            app.recording_action(
                RecordingAction::RecordSlot {
                    track: target,
                    scene: 0,
                },
                &ctx,
            );
            clock.run_until(&mut app, "bus slot capture", |app| {
                app.recording_tick(&ctx);
                app.recording.capturing()
            });
            assert_eq!(app.recording.message, None);
            // A hardware audio slot cannot join an internal-bus Session take (EngineRecordingAudio.cpp 176).
            assert!(app.authorize_slot(&ctx, physical, 0).is_err());

            for _ in 0..16 {
                clock.step();
                app.recording_tick(&ctx);
            }
            app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
            clock.run_until(&mut app, "bus slot landing", |app| {
                app.recording_tick(&ctx);
                !app.recording.busy()
            });
            let session = &app.workspace.as_ref().unwrap().session;
            let slots = &session.document().manifest()["tracks"][1]["sessionSlots"];
            assert_eq!(slots.as_array().map(Vec::len), Some(1), "{slots}");
            let sample = Path::new(slots[0]["audio"]["sample"].as_str().unwrap());
            let (wav, channels) = ndms_media::Audio::read_with_channels(sample).unwrap();
            assert_eq!((wav.sample_rate, channels), (48_000, 2));
            assert!(wav.frames.len() >= 4_096, "len={}", wav.frames.len());
            assert!(
                wav.frames
                    .iter()
                    .any(|f| f[0].abs() > 0.05 && f[1].abs() > 0.02),
                "expected non-silent bus audio"
            );
            app.dispatch(Action::Undo, &ctx);
            assert_eq!(
                app.workspace
                    .as_ref()
                    .unwrap()
                    .session
                    .document()
                    .manifest(),
                &original
            );
            app.dispatch(Action::Redo, &ctx);
            assert_eq!(
                app.workspace
                    .as_ref()
                    .unwrap()
                    .session
                    .document()
                    .manifest()["tracks"][1]["sessionSlots"]
                    .as_array()
                    .map(Vec::len),
                Some(1)
            );
        }
    }
}
