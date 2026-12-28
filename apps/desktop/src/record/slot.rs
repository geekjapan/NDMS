// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::Path,
    time::{Duration, Instant},
};

use eframe::egui::Context;
use ndms_mcp::{HostOutcome, HostRequest, TakeRetryResult};
use ndms_realtime::{SessionOutcome, SessionRequestId};
use ndms_session::{SessionTakeFollow, SessionTakePlan, Stamp, TrackId};

use super::{
    Capture, Finished, Origin, Phase, RecordingState,
    capture::{Settings, Target},
};

pub(super) type OpenSlotCapture = fn(
    &Path,
    Origin,
    &ndms_session::ProjectSession,
    &Settings,
    Option<u32>,
    Target,
) -> Result<(Capture, Option<ndms_io::OutputMonitor>), String>;
use crate::{
    Desktop,
    playback::{Playback, SlotCountIn},
};

pub(super) struct Active {
    pub(super) plan: SessionTakePlan,
    pub(super) cancelled: bool,
    boundary_queued: bool,
    pub(super) retry_boundary: Option<RetryBoundary>,
    pub(super) count_in_clock: Option<ndms_io::RecordingClock>,
    suppress_landing: bool,
    frame: u64,
}

pub(super) struct RetryBoundary {
    request: SessionRequestId,
    pub(super) host: Option<HostRequest>,
}

impl RetryBoundary {
    fn finish(self, stamp: Stamp, result: TakeRetryResult) {
        if let Some(host) = self.host {
            host.finish(Ok(HostOutcome::TakeRetried(result)), stamp);
        }
    }
}

impl Active {
    pub(super) fn cancel_waiting(&mut self, playback: &mut Playback, capture: &Capture) {
        if self.count_in_clock.is_some() && playback.slot_count_pending() {
            self.cancelled = true;
            playback.cancel_slot_count_in(self.plan);
        } else if capture.before_start() || self.retry_boundary.is_some() {
            self.cancelled = true;
            if self.boundary_queued {
                playback.cancel_recording_boundary(self.plan);
            }
        }
        if let Some(boundary) = self.retry_boundary.take() {
            boundary.finish(self.plan.stamp, TakeRetryResult::Failed);
        }
    }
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
    pub(crate) fn preview(&self) -> Option<(ndms_recording::TakePreview, u64)> {
        if self.pending {
            return None;
        }
        self.capture.take_preview()
    }
}

impl RecordingState {
    pub(crate) fn remote_slot_take(&self, generation: u64) -> Option<RemoteSlotTake<'_>> {
        let active = self.active_slot.as_ref()?;
        let Phase::Capturing(capture) = &self.phase else {
            return None;
        };
        if active.cancelled || capture.stopping() || active.plan.stamp.generation != generation {
            return None;
        }
        Some(RemoteSlotTake {
            plan: active.plan,
            pending: self.slot_indicator()?.2,
            capture,
        })
    }

    pub(crate) fn slot_indicator(&self) -> Option<(TrackId, usize, bool)> {
        let active = self.active_slot.as_ref()?;
        let waiting = active.count_in_clock.is_some()
            || matches!(&self.phase, Phase::Capturing(capture) if capture.before_start());
        Some((active.plan.track, active.plan.scene, waiting))
    }
}

impl Desktop {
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
                map.bpm_at(beat),
                rate,
                self.recording.settings.count_in_bars,
            )?)
        };
        let plan = if let Some(count) = count {
            SessionTakePlan::from_stop(session, track, scene, rate, clock.position, count.frames)
        } else {
            SessionTakePlan::new(session, track, scene, rate, clock.position)
        }
        .map_err(|error| error.to_string())?;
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

    pub(super) fn start_slot_retry(
        &mut self,
        mut plan: SessionTakePlan,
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
                clock.device_rate() == Some(plan.rate) && clock.position >= plan.capture_frame
            })
            .ok_or("Playback changed before the Session recording restarted.")?;
        let quantized = session.document().manifest()["session"]["launchQuant"]
            .as_f64()
            .unwrap_or(4.0)
            > 0.0;
        if quantized {
            if clock.position > plan.start_frame {
                return Err(
                    "The Session recording boundary passed while stopping the input.".into(),
                );
            }
            plan.capture_frame = clock.position;
        } else {
            plan = SessionTakePlan::new(session, plan.track, plan.scene, plan.rate, clock.position)
                .map_err(|error| error.to_string())?;
        }
        self.start_slot_plan(plan.stamp, plan, None, Some(quantized), open)
    }

    pub(super) fn start_slot_plan(
        &mut self,
        expected: Stamp,
        plan: SessionTakePlan,
        count_in: Option<SlotCountIn>,
        retry: Option<bool>,
        open: OpenSlotCapture,
    ) -> Result<(), String> {
        if plan.stamp != expected {
            return Err("The recording target changed. Choose the slot again.".into());
        }
        let session = &self.workspace.as_ref().expect("validated session").session;
        let origin = Origin::from_session(session);
        let root = self
            .recording
            .recovery_root
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("ndms-recordings"));
        let clock = count_in.map(|_| ndms_io::RecordingClock::default());
        let (mut capture, monitor) = open(
            &root,
            origin,
            session,
            &self.recording.input_settings(&self.settings.current),
            self.playback.record_monitor_rate(),
            Target::Slot(plan, clock.clone()),
        )?;
        let (boundary_queued, retry_boundary) = match (count_in.zip(clock.clone()), retry) {
            (Some((count, clock)), _) => self
                .playback
                .start_slot_count_in(session, plan, count, clock)
                .map(|()| (false, None)),
            (None, Some(quantized)) => self
                .playback
                .queue_retry_recording_boundary(session, plan, quantized)
                .map(|request| {
                    (
                        true,
                        Some(RetryBoundary {
                            request,
                            host: None,
                        }),
                    )
                }),
            (None, None) => self
                .playback
                .queue_recording_boundary(session, plan)
                .map(|queued| (queued, None)),
        }
        .map_err(|error| {
            format!(
                "{error} Recovery journal: {}",
                capture.directory().display()
            )
        })?;
        if let Some(monitor) = monitor {
            capture.monitor_result(self.playback.set_record_monitor(Some(monitor)));
        }
        self.recording.active_slot = Some(Active {
            plan,
            cancelled: false,
            boundary_queued,
            retry_boundary,
            count_in_clock: clock,
            suppress_landing: false,
            frame: plan.capture_frame,
        });
        self.recording.slot_landing = None;
        self.recording.phase = Phase::Capturing(Box::new(capture));
        Ok(())
    }

    pub(super) fn poll_slot_recording(&mut self) {
        let Some(active) = &mut self.recording.active_slot else {
            return;
        };
        let Phase::Capturing(capture) = &mut self.recording.phase else {
            return;
        };
        if capture.stopping() {
            return;
        }
        let retry_cancelled = active
            .retry_boundary
            .as_ref()
            .and_then(|boundary| boundary.host.as_ref())
            .is_some_and(HostRequest::is_cancelled);
        if retry_cancelled {
            active.cancel_waiting(&mut self.playback, capture);
            capture.request_stop();
            return;
        }
        let pending = active.count_in_clock.is_some() && self.playback.slot_count_pending();
        let clock = self.workspace.as_ref().and_then(|workspace| {
            let session = &workspace.session;
            if session.stamp() != active.plan.stamp {
                return None;
            }
            let clock = self.playback.slot_start_clock(session)?;
            let map = session.playback_tempo().ok()?;
            let beat = map.frame_to_beat(clock.position, clock.sample_rate);
            ((clock.session_beat - beat).abs() <= 1e-4).then_some(clock)
        });
        if let Some(clock) = clock
            && clock.position >= active.frame
            && clock.sample_rate == f64::from(active.plan.rate)
        {
            if clock.playing
                && active
                    .count_in_clock
                    .as_ref()
                    .is_none_or(|origin| origin.host_time().is_some())
            {
                active.count_in_clock = None;
                active.frame = clock.position;
                if let Some(boundary) = &active.retry_boundary
                    && let Some(outcome) = self
                        .playback
                        .retry_recording_boundary_outcome(boundary.request)
                {
                    let boundary = active
                        .retry_boundary
                        .take()
                        .expect("matching retry boundary");
                    if !matches!(outcome, SessionOutcome::SlotQueued { .. }) {
                        boundary.finish(active.plan.stamp, TakeRetryResult::Failed);
                        active.suppress_landing = true;
                        capture
                            .fail_slot("Playback did not accept the Session recording boundary.");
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
        }
        active.suppress_landing = true;
        capture.fail_slot("Playback changed before the Session take finished.");
    }

    pub(crate) fn stop_slot_capture(&mut self, target: Option<TrackId>) {
        if target.is_none() {
            self.recording.slot_landing = None;
        }
        let Some(active) = &mut self.recording.active_slot else {
            return;
        };
        if target.is_some_and(|track| track != active.plan.track) {
            return;
        }
        active.suppress_landing = true;
        if let Phase::Capturing(capture) = &mut self.recording.phase {
            active.cancel_waiting(&mut self.playback, capture);
            capture.request_stop();
        }
        self.cancel_retry();
    }

    pub(super) fn finish_slot_recording(
        &mut self,
        ctx: &Context,
        active: Active,
        finished: Finished,
        journal: &std::path::Path,
    ) {
        if active.cancelled {
            self.recording.message =
                Some("Session recording canceled. Its recovery journal was retained.".into());
            return;
        }
        let recording = match finished.recording {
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
        match recording.commit_session_slot(&mut workspace.session, &active.plan) {
            Ok((stamp, follow)) => {
                if !active.suppress_landing {
                    self.recording.slot_landing = Some(Landing {
                        stamp,
                        track: active.plan.track,
                        scene: active.plan.scene,
                        follow,
                        launched: None,
                        until: Instant::now() + Duration::from_secs(5),
                    });
                }
                self.recording.message =
                    Some("Recorded Session slot. Undo removes the take.".into());
                self.revision_changed_for_graph(ctx, crate::playback::GraphChange::SessionGates);
            }
            Err(error) => {
                self.recording.message = Some(format!(
                    "Session take was not applied: {error}. Recovery journal: {}",
                    recording.directory().display(),
                ))
            }
        }
    }

    pub(super) fn tick_slot_landing(&mut self) {
        let Some(landing) = &mut self.recording.slot_landing else {
            return;
        };
        let Some(workspace) = &self.workspace else {
            self.recording.slot_landing = None;
            return;
        };
        if workspace.session.stamp() != landing.stamp || !self.playback.playing {
            self.recording.slot_landing = None;
            return;
        }
        if Instant::now() >= landing.until {
            self.recording.slot_landing = None;
            self.recording.message =
                Some("Take recorded, but the Session audio graph did not become ready.".into());
            return;
        }
        let Some(clock) = self.playback.slot_recording_clock(&workspace.session) else {
            return;
        };
        match landing.launched {
            None => match self.playback.relaunch_recorded_slot(
                &workspace.session,
                landing.track,
                landing.scene,
            ) {
                Ok(frame) if landing.follow.is_some() => landing.launched = Some(frame),
                Ok(_) => self.recording.slot_landing = None,
                Err(error) => {
                    self.recording.slot_landing = None;
                    self.recording.message =
                        Some(format!("Take recorded; could not launch it. {error}"));
                }
            },
            Some(frame) if clock.position > frame => {
                if let Some(follow) = landing.follow
                    && let Err(error) = self
                        .playback
                        .follow_recorded_slot(&workspace.session, follow)
                {
                    self.recording.message = Some(format!(
                        "Take recorded; could not queue its follow scene. {error}"
                    ));
                }
                self.recording.slot_landing = None;
            }
            Some(_) => {}
        }
    }
}
