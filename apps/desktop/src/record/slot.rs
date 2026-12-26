// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_session::{SessionTakeFollow, SessionTakePlan, Stamp, TrackId};
use ndms_transport::TempoMap;

use super::{Capture, Finished, Origin, Phase, RecordingState};
use crate::Desktop;

pub(super) struct Active {
    pub(super) plan: SessionTakePlan,
    pub(super) cancelled: bool,
    pub(super) boundary_queued: bool,
    suppress_landing: bool,
    frame: u64,
}

pub(super) struct Landing {
    stamp: Stamp,
    track: TrackId,
    scene: usize,
    follow: Option<SessionTakeFollow>,
    launched: Option<u64>,
    until: Instant,
}

impl RecordingState {
    pub(crate) fn slot_indicator(&self) -> Option<(TrackId, usize, bool)> {
        let active = self.active_slot.as_ref()?;
        let waiting = matches!(&self.phase, Phase::Capturing(capture) if capture.before_start());
        Some((active.plan.track, active.plan.scene, waiting))
    }
}

impl Desktop {
    pub(super) fn plan_slot(
        &mut self,
        track: TrackId,
        scene: usize,
    ) -> Result<SessionTakePlan, String> {
        let workspace = self.workspace.as_ref().ok_or("Open a project first.")?;
        let session = &workspace.session;
        let clock = self.playback.slot_recording_clock(session).ok_or(
            "Start playback and wait for the current Session graph before recording a slot.",
        )?;
        let map = TempoMap::from_manifest(session.document().manifest())
            .map_err(|error| error.to_string())?;
        let beat = map.frame_to_beat(clock.position, clock.sample_rate);
        if (clock.session_beat - beat).abs() > 1e-4 {
            return Err("Return to the Arrangement clock before recording this slot.".into());
        }
        SessionTakePlan::new(session, track, scene, clock.sample_rate, clock.position)
            .map_err(|error| error.to_string())
    }

    pub(super) fn start_slot_recording(
        &mut self,
        expected: Stamp,
        track: TrackId,
        scene: usize,
    ) -> Result<(), String> {
        let plan = self.plan_slot(track, scene)?;
        if plan.stamp != expected {
            return Err("The recording target changed. Choose the slot again.".into());
        }
        let session = &self.workspace.as_ref().expect("validated session").session;
        let origin = Origin {
            stamp: plan.stamp,
            document: session.document().clone(),
        };
        let root = self
            .recording
            .recovery_root
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("ndms-recordings"));
        let (mut capture, monitor) = Capture::start_slot(
            &root,
            origin,
            session,
            plan,
            &self.recording.settings,
            self.playback.record_monitor_rate(),
        )?;
        let boundary_queued = self
            .playback
            .queue_recording_boundary(session, plan)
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
        let clock = self.workspace.as_ref().and_then(|workspace| {
            let session = &workspace.session;
            if session.stamp() != active.plan.stamp {
                return None;
            }
            let clock = self.playback.slot_recording_clock(session)?;
            let map = TempoMap::from_manifest(session.document().manifest()).ok()?;
            let beat = map.frame_to_beat(clock.position, clock.sample_rate);
            ((clock.session_beat - beat).abs() <= 1e-4).then_some(clock)
        });
        if let Some(clock) = clock
            && clock.position >= active.frame
            && clock.sample_rate == active.plan.rate
        {
            active.frame = clock.position;
        } else {
            active.suppress_landing = true;
            capture.fail_slot("Playback changed before the Session take finished.");
        }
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
            if capture.before_start() {
                active.cancelled = true;
                if active.boundary_queued {
                    self.playback.cancel_recording_boundary(active.plan);
                }
            }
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
                self.revision_changed_with_session(ctx, true);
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
