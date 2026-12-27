// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;
use std::time::Instant;

use ndms_mcp::{HostOutcome, HostRequest, HostRequestError, TakeRetryResult};
use ndms_session::{Stamp, TrackId};

use super::{Finished, Phase, RECORDING_STOP_GRACE, RecordingState, Review};
use crate::Desktop;

#[derive(Clone, Copy)]
enum Destination {
    Arrangement { beat: f64 },
    Slot { track: TrackId, scene: usize },
}

pub(super) struct Retry {
    target: Destination,
    stamp: Stamp,
    request: Option<HostRequest>,
    cancelled: bool,
    output_stop_deadline: Option<Instant>,
}

impl Retry {
    pub(super) fn await_output_stop(&mut self) {
        self.output_stop_deadline = Some(Instant::now() + RECORDING_STOP_GRACE);
    }

    pub(super) fn defers_restart(
        &self,
        now: Instant,
        callback_playing: impl FnOnce() -> bool,
    ) -> bool {
        self.output_stop_deadline
            .is_some_and(|deadline| now < deadline)
            && !self.cancelled
            && !self.request.as_ref().is_some_and(HostRequest::is_cancelled)
            && callback_playing()
    }

    pub(super) fn finish_failed(self) {
        let stamp = self.stamp;
        self.finish(TakeRetryResult::Failed, stamp);
    }

    fn finish(self, result: TakeRetryResult, stamp: Stamp) {
        if let Some(request) = self.request {
            request.finish(Ok(HostOutcome::TakeRetried(result)), stamp);
        }
    }
}

impl RecordingState {
    pub(crate) fn active_take_journal(&self) -> Option<&Path> {
        match &self.phase {
            Phase::Capturing(capture) if !capture.stopping() => Some(capture.directory()),
            _ => None,
        }
    }

    pub(crate) fn restore_loop_record_mode(&mut self, storage: Option<&dyn eframe::Storage>) {
        if let Some(replace) =
            storage.and_then(|storage| eframe::get_value(storage, "loop_record_replace"))
        {
            let _ = self.set_loop_record_mode(replace);
        }
    }

    pub(crate) fn loop_record_replace(&self) -> bool {
        self.settings.midi_replace
    }

    pub(crate) fn set_loop_record_mode(
        &mut self,
        replace: bool,
    ) -> Result<(), ndms_recording::RecordingError> {
        if self.settings.midi_replace == replace {
            return Ok(());
        }
        if let Phase::Capturing(capture) = &mut self.phase
            && !capture.stopping()
        {
            capture.set_loop_record_mode(replace)?;
        }
        self.settings.midi_replace = replace;
        Ok(())
    }
}

impl Desktop {
    pub(super) fn retry_take(&mut self, request: Option<HostRequest>) {
        let Phase::Capturing(capture) = &self.recording.phase else {
            if let Some(request) = request {
                let result = if self.recording.retry.is_some() {
                    Err(HostRequestError::Unavailable)
                } else {
                    Ok(HostOutcome::TakeRetried(TakeRetryResult::None))
                };
                let stamp = request.expected_stamp();
                request.finish(result, stamp);
            }
            return;
        };
        if capture.stopping() {
            if let Some(request) = request {
                let stamp = request.expected_stamp();
                request.finish(Err(HostRequestError::Unavailable), stamp);
            }
            return;
        }
        let target = if let Some(active) = &self.recording.active_slot {
            Some(Destination::Slot {
                track: active.plan.track,
                scene: active.plan.scene,
            })
        } else {
            capture
                .arrangement_beat()
                .map(|beat| Destination::Arrangement { beat })
        };
        let Some(target) = target else {
            if let Some(request) = request {
                let stamp = request.expected_stamp();
                request.finish(Err(HostRequestError::Unavailable), stamp);
            }
            return;
        };
        let Some(workspace) = &self.workspace else {
            return;
        };
        self.recording.retry = Some(Retry {
            target,
            stamp: workspace.session.stamp(),
            request,
            cancelled: false,
            output_stop_deadline: None,
        });
        if let Some(active) = &mut self.recording.active_slot {
            active.cancel_waiting(&mut self.playback, capture);
        }
        let Phase::Capturing(capture) = &mut self.recording.phase else {
            unreachable!("take is still capturing");
        };
        capture.poll_arrangement_count_in(&mut self.playback);
        capture.cancel_arrangement_count_in(&mut self.playback);
        capture.request_stop();
        self.recording.message = Some("Restarting take…".into());
    }

    pub(super) fn cancel_retry(&mut self) {
        if let Some(retry) = &mut self.recording.retry {
            retry.cancelled = true;
        }
    }

    pub(super) fn finish_retry(&mut self, retry: Retry, finished: Finished, journal: &Path) {
        let awaiting_stop = retry.output_stop_deadline.is_some();
        self.finish_retry_with(
            retry,
            finished,
            journal,
            |app, stamp, target| match target {
                Destination::Arrangement { .. }
                    if awaiting_stop && app.playback.arrangement_callback_playing() =>
                {
                    Err("The audio output did not acknowledge the transport stop.".into())
                }
                Destination::Arrangement { beat } => app.start_recording(stamp, beat).map(|()| {
                    app.playback.beat = beat;
                    TakeRetryResult::Arrangement
                }),
                Destination::Slot { track, scene } => app
                    .start_slot_recording(stamp, track, scene)
                    .map(|()| TakeRetryResult::Session),
            },
        );
    }

    fn finish_retry_with(
        &mut self,
        retry: Retry,
        finished: Finished,
        journal: &Path,
        restart: impl FnOnce(&mut Self, Stamp, Destination) -> Result<TakeRetryResult, String>,
    ) {
        self.recording.phase = Phase::Idle;
        self.recording.active_slot = None;
        let was_mcp_active = std::mem::take(&mut self.recording.mcp_active);
        let stamp = self
            .workspace
            .as_ref()
            .map(|workspace| workspace.session.stamp());
        let previous_issue = [
            finished.report.problem.clone(),
            finished.recording.as_ref().err().map(ToString::to_string),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(". ");
        let outcome = if retry.cancelled
            || retry
                .request
                .as_ref()
                .is_some_and(HostRequest::is_cancelled)
        {
            Err("The restart was canceled.".into())
        } else if stamp != Some(retry.stamp) || finished.origin.stamp != retry.stamp {
            Err("The recording's project changed before the restart.".into())
        } else {
            restart(self, retry.stamp, retry.target)
        };
        let status = if previous_issue.is_empty() {
            format!("Previous recovery journal: {}", journal.display())
        } else {
            format!(
                "Previous take could not be finalized cleanly. {previous_issue}. Journal retained at {}",
                journal.display()
            )
        };
        let result = match outcome {
            Ok(result) => {
                self.recording.mcp_active = was_mcp_active && result == TakeRetryResult::Session;
                self.recording.message = Some(format!("Take restarted. {status}"));
                result
            }
            Err(error) => {
                if matches!(retry.target, Destination::Arrangement { .. })
                    && let Ok(recording) = finished.recording
                    && !recording.takes().is_empty()
                {
                    self.recording.phase = Phase::Review(Box::new(Review {
                        origin: finished.origin,
                        recording,
                        report: finished.report,
                    }));
                }
                self.recording.message = Some(format!("Take could not restart. {error} {status}"));
                TakeRetryResult::Failed
            }
        };
        let stamp = stamp.unwrap_or(retry.stamp);
        retry.finish(result, stamp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Context;
    use ndms_midi::{MidiEvent, MidiEventKind};
    use ndms_recording::{MidiMode, MidiRoute, RecordingConfig, RecordingError};

    #[test]
    fn arrangement_bus_retry_waits_for_delayed_output_stop_with_a_deadline() {
        use ndms_engine::Renderer;
        use ndms_project::ProjectDocument;
        use ndms_realtime::{GraphStamp, connect};

        let document = ProjectDocument::new();
        let session = ndms_session::ProjectSession::new(document);
        let stamp = session.stamp();
        let (mut control, mut output) = connect(
            Renderer::prepare(session.document(), 48_000).unwrap(),
            GraphStamp {
                generation: stamp.generation,
                revision: stamp.revision,
            },
        );
        let mut retry = Retry {
            target: Destination::Arrangement { beat: 0.0 },
            stamp,
            request: None,
            cancelled: false,
            output_stop_deadline: None,
        };

        control.play();
        output.process(&mut [[0.0; 2]; 16]);
        control.stop_at(0);
        retry.await_output_stop();
        let deadline = retry.output_stop_deadline.unwrap();
        assert!(retry.defers_restart(deadline - RECORDING_STOP_GRACE, || {
            control.snapshot().playing
        }));
        assert!(control.snapshot().playing);
        assert!(!retry.defers_restart(deadline, || control.snapshot().playing));

        output.process(&mut []);
        assert!(!control.snapshot().playing);
        assert!(!retry.defers_restart(deadline - RECORDING_STOP_GRACE, || {
            control.snapshot().playing
        }));
    }

    #[test]
    fn successful_retry_reports_previous_event_loss_and_keeps_the_journal() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source.nota");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(
            path.join("project.json"),
            br#"{"formatVersion":39,"transport":{"bpm":120},"tracks":[{"type":1,"armed":false}]}"#,
        )
        .unwrap();
        let ctx = Context::default();
        let mut app = Desktop::initialize(&ctx, vec![], Some(path), None, Default::default());
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let origin = super::super::Origin::from_session(session);
        let plan = RecordingConfig {
            generation: stamp.generation,
            sample_rate: 48_000,
            start_frame: 0,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
            audio: vec![],
            midi: vec![MidiRoute {
                track: 0,
                mode: MidiMode::Overdub,
            }],
            session_slots: false,
            audio_queue_frames: 0,
            event_queue_capacity: 8,
        };
        let (mut input, recorder) = ndms_recording::open(root.path(), plan).unwrap();
        let lost = MidiEvent {
            track: 0,
            role: 0,
            channel: 16,
            frame_offset: 0,
            kind: MidiEventKind::NoteOn {
                note_id: 1,
                pitch: 61,
                velocity: ndms_midi::normalized_velocity(100),
            },
        };
        let admitted = MidiEvent { channel: 0, ..lost };
        assert_eq!(input.midi.push(stamp.generation, 1, &[admitted, lost]), 1);
        let journal = recorder.directory().to_owned();
        let recording = recorder.finish(2);
        assert!(matches!(recording, Err(RecordingError::EventLoss(_))));
        let event_log = journal.join("events.jsonl");
        let preserved_events = std::fs::read(&event_log).unwrap();
        assert!(!preserved_events.is_empty());
        let replacement_origin = super::super::Origin::from_session(session);
        let finished = Finished {
            origin,
            recording,
            report: super::super::CaptureReport {
                problem: Some("Input disconnected".into()),
                ..Default::default()
            },
        };
        let retry = Retry {
            target: Destination::Arrangement { beat: 0.0 },
            stamp,
            request: None,
            cancelled: false,
            output_stop_deadline: None,
        };
        app.finish_retry_with(retry, finished, &journal, |app, seen, target| {
            assert_eq!(seen, stamp);
            assert!(matches!(target, Destination::Arrangement { beat: 0.0 }));
            let replacement = super::super::Capture::start_session(
                root.path(),
                replacement_origin,
                48_000,
                0,
                0,
            )?;
            app.recording.phase = Phase::Capturing(Box::new(replacement));
            Ok(TakeRetryResult::Arrangement)
        });
        assert!(app.recording.capturing());
        assert_ne!(app.recording.active_take_journal(), Some(journal.as_path()));
        let message = app.recording.message.as_deref().unwrap();
        assert!(message.starts_with("Take restarted."));
        assert!(message.contains("Input disconnected"));
        assert!(message.contains("recording dropped MIDI or Session events"));
        assert!(message.contains(journal.to_str().unwrap()));
        assert_eq!(std::fs::read(event_log).unwrap(), preserved_events);
        assert!(matches!(
            ndms_recording::recover(&journal),
            Err(RecordingError::EventLoss(_))
        ));
    }
}
