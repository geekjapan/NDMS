// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Instant;

use ndms_mcp::{HostOutcome, HostRequestError, TakeRetryResult};
use ndms_session::{SessionTakePlan, Stamp, TrackId};

use super::{Finished, Phase, RECORDING_STOP_GRACE, RecordingState, Review, slot::OpenSlotCapture};
use crate::Desktop;

#[derive(Clone, Copy)]
enum Destination {
    Arrangement { beat: f64, rolling: bool },
    Slot { track: TrackId, scene: usize },
    LiveSlot(SessionTakePlan),
}

pub(super) struct Retry {
    target: Destination,
    stamp: Stamp,
    request: Option<super::mcp::Request>,
    cancelled: bool,
    expected_transport: Option<(u64, bool)>,
    output_stop_deadline: Option<Instant>,
}

impl Retry {
    pub(super) fn live_slot(&self) -> bool {
        matches!(self.target, Destination::LiveSlot(_))
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancelled
            || self
                .request
                .as_ref()
                .is_some_and(super::mcp::Request::is_cancelled)
    }

    pub(super) fn pin_transport(&mut self, playback: &crate::playback::Playback) {
        if matches!(self.request, Some(super::mcp::Request::Script(_))) {
            self.expected_transport = Some((playback.transport_command_epoch, playback.playing));
        }
    }

    pub(super) fn transport_current(&self, playback: &crate::playback::Playback) -> bool {
        self.expected_transport
            .is_none_or(|expected| expected == (playback.transport_command_epoch, playback.playing))
    }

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
            && !self.cancelled()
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

pub(super) struct RetiredSlotTake {
    pub(super) journal: PathBuf,
    pub(super) receiver: mpsc::Receiver<Finished>,
}

fn previous_issue(finished: &Finished) -> String {
    [
        finished.report.problem.clone(),
        finished.report.parameter_recovery_note.clone(),
        finished.recording.as_ref().err().map(ToString::to_string),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(". ")
}

impl RecordingState {
    pub(super) fn poll_retired_slot_takes(&mut self) {
        self.retired_slot_takes.retain(|take| {
            let problem = match take.receiver.try_recv() {
                Ok(finished) => previous_issue(&finished),
                Err(mpsc::TryRecvError::Disconnected) => "The recording worker stopped.".into(),
                Err(mpsc::TryRecvError::Empty) => return true,
            };
            if !problem.is_empty()
                && let Some(message) = &mut self.message
                && message.ends_with(&format!(
                    "Previous recovery journal: {}",
                    take.journal.display()
                ))
            {
                message.push_str(&format!(
                    " Previous take could not be finalized cleanly. {problem}"
                ));
            }
            false
        });
    }

    pub(crate) fn active_take_journal(&self) -> Option<&Path> {
        match &self.phase {
            Phase::Capturing(capture) if !capture.stopping() => Some(capture.directory()),
            _ => None,
        }
    }

    pub(crate) fn active_take_journals(&self) -> impl Iterator<Item = &Path> {
        self.active_take_journal().into_iter().chain(
            self.joined_slots
                .iter()
                .filter_map(super::slot::Joined::capture)
                .filter(|capture| !capture.stopping())
                .map(super::Capture::directory),
        )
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
    pub(super) fn retry_take(&mut self, request: Option<super::mcp::Request>) {
        if !self.recording.can_retry_take() {
            if let Some(request) = request {
                let result = if self.recording.retry.is_some()
                    || self.recording.slot_take_in_progress()
                    || matches!(self.recording.phase, Phase::Capturing(_))
                {
                    Err(HostRequestError::Unavailable)
                } else {
                    Ok(HostOutcome::TakeRetried(TakeRetryResult::None))
                };
                let stamp = request.expected_stamp();
                request.finish(result, stamp);
            }
            return;
        };
        self.recording.promote_remaining_slot();
        let Phase::Capturing(capture) = &self.recording.phase else {
            unreachable!("a retry has a live input")
        };
        let target = if let Some(active) = &self.recording.active_slot {
            let (track, scene) = (active.plan.track, active.plan.scene);
            if active.count_in_clock.is_some() && self.playback.slot_count_pending() {
                Some(Destination::Slot { track, scene })
            } else {
                match self.plan_slot(track, scene) {
                    Ok((plan, None)) => Some(Destination::LiveSlot(plan)),
                    Ok((_, Some(_))) => {
                        self.recording.message = Some(
                            "Playback stopped before the Session recording could restart.".into(),
                        );
                        None
                    }
                    Err(error) => {
                        self.recording.message = Some(error);
                        None
                    }
                }
            }
        } else {
            capture
                .arrangement_retry_beat(self.playback.arrangement_play_anchor())
                .map(|beat| Destination::Arrangement {
                    beat,
                    rolling: capture.rolling(),
                })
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
            expected_transport: None,
            output_stop_deadline: None,
        });
        if self.recording.active_slot.is_some() {
            self.stop_attempt_inputs();
        } else if let Phase::Capturing(capture) = &mut self.recording.phase {
            capture.poll_arrangement_count_in(&mut self.playback);
            capture.cancel_arrangement_count_in(&mut self.playback);
            capture.request_stop();
        }
        if let Some(retry) = &mut self.recording.retry {
            retry.pin_transport(&self.playback);
        }
        self.recording.message = Some("Restarting take…".into());
    }

    pub(super) fn cancel_retry(&mut self) {
        if let Some(retry) = &mut self.recording.retry {
            retry.cancelled = true;
        }
    }

    pub(super) fn restart_live_slot(
        &mut self,
        retry: Retry,
        receiver: mpsc::Receiver<Finished>,
        journal: PathBuf,
        open_slot: OpenSlotCapture,
    ) {
        let Destination::LiveSlot(plan) = retry.target else {
            unreachable!("only live Session retries start before journal finalization");
        };
        self.recording.active_slot = None;
        let others = self.recording.retire_joined_slots();
        let stamp = self
            .workspace
            .as_ref()
            .map(|workspace| workspace.session.stamp());
        let outcome = if retry.cancelled()
            || retry.request.as_ref().is_some_and(|request| {
                !request.inputs_current(&self.recording, &self.settings.current)
                    || self
                        .workspace
                        .as_ref()
                        .is_none_or(|workspace| !request.current(&workspace.session))
            }) {
            Err("The restart was canceled.".into())
        } else if !retry.transport_current(&self.playback) {
            Err("Playback changed before the take could restart.".into())
        } else if stamp != Some(retry.stamp) {
            Err("The recording's project changed before the restart.".into())
        } else {
            self.start_slot_retry(plan, others, open_slot)
        };
        let status = format!("Previous recovery journal: {}", journal.display());
        self.recording
            .retired_slot_takes
            .push(RetiredSlotTake { journal, receiver });
        match outcome {
            Ok(()) => {
                self.recording.message = Some(format!("Take restarted. {status}"));
                if let Some(boundary) = self
                    .recording
                    .active_slot
                    .as_mut()
                    .and_then(|active| active.retry_boundary.as_mut())
                {
                    boundary.host = retry.request;
                }
            }
            Err(error) => {
                self.recording.mcp_slots.clear();
                self.recording.clear_finished_slot_take();
                self.recording.message = Some(format!("Take could not restart. {error} {status}"));
                let stamp = stamp.unwrap_or(retry.stamp);
                retry.finish(TakeRetryResult::Failed, stamp);
            }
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
                Destination::Arrangement {
                    beat,
                    rolling: true,
                } => {
                    if !app.playback.playing {
                        return Err(
                            "Playback stopped before retrying the Arrangement recording.".into(),
                        );
                    }
                    app.start_recording(stamp, beat, true)?;
                    Ok(TakeRetryResult::Arrangement)
                }
                Destination::Arrangement {
                    beat,
                    rolling: false,
                } => app.start_recording(stamp, beat, false).map(|()| {
                    app.playback.beat = beat;
                    TakeRetryResult::Arrangement
                }),
                Destination::Slot { track, scene } => app
                    .start_slot_recording(stamp, track, scene)
                    .map(|()| TakeRetryResult::Session),
                Destination::LiveSlot(_) => {
                    unreachable!("live slot retries restart before finalization")
                }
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
        let mcp_slots = std::mem::take(&mut self.recording.mcp_slots);
        let stamp = self
            .workspace
            .as_ref()
            .map(|workspace| workspace.session.stamp());
        let previous_issue = previous_issue(&finished);
        let outcome = if retry.cancelled()
            || retry.request.as_ref().is_some_and(|request| {
                !request.inputs_current(&self.recording, &self.settings.current)
                    || self
                        .workspace
                        .as_ref()
                        .is_none_or(|workspace| !request.current(&workspace.session))
            }) {
            Err("The restart was canceled.".into())
        } else if !retry.transport_current(&self.playback) {
            Err("Playback changed before the take could restart.".into())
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
                if result == TakeRetryResult::Session {
                    self.recording.mcp_slots = mcp_slots;
                }
                self.recording.message = Some(format!("Take restarted. {status}"));
                result
            }
            Err(error) => {
                if matches!(retry.target, Destination::Arrangement { .. })
                    && let Ok(recording) = finished.recording
                    && !recording.takes().is_empty()
                {
                    self.recording.phase = Phase::Review(Box::new(Review {
                        applied: None,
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
    fn session_retake_crosses_the_first_quantum_while_the_old_journal_is_finalizing() {
        use crate::{
            Action, Workspace,
            record::{Capture, RecordingAction},
        };
        use ndms_project::ProjectDocument;
        use serde_json::json;
        use std::time::Duration;

        let ctx = Context::default();
        let root = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm":120},
                "session": {"launchQuant":1},
                "sceneCount": 2,
                "tracks": [{
                    "type":1, "armed":true, "instrument":{"kind":0}, "midiInputUid":"offline",
                    "sessionSlots":[{"scene":1,"lengthBeats":4,"notes":[]}]
                }]
            }))
            .unwrap();
        let original_slot = document.manifest()["tracks"][0]["sessionSlots"][0].clone();
        for mode in ["restart", "stop", "project change", "no input"] {
            let mut app = Desktop::empty(None, Vec::new());
            app.workspace = Some(Workspace::new(document.clone(), &ctx, false));
            app.recording.recovery_root = Some(root.path().to_owned());
            let session = &app.workspace.as_ref().unwrap().session;
            let stamp = session.stamp();
            let track = session.track_id(0).unwrap();
            let plan = SessionTakePlan::new(session, track, 0, 48_000, 0).unwrap();
            app.playback.connect_recording_test_clock(session);
            app.playback.play_recording_test_clock();
            let until = Instant::now() + Duration::from_secs(2);
            let wait_for_callback = |app: &mut Desktop, frame| {
                loop {
                    let session = &app.workspace.as_ref().unwrap().session;
                    if app
                        .playback
                        .slot_recording_clock(session)
                        .is_some_and(|clock| clock.position > frame)
                    {
                        break;
                    }
                    assert!(
                        Instant::now() < until,
                        "software callback did not reach {frame}"
                    );
                    std::thread::sleep(Duration::from_millis(1));
                }
            };
            wait_for_callback(&mut app, 0);
            app.start_slot_plan(stamp, plan, None, None, Capture::synthetic_slot)
                .unwrap();
            let old_journal = app.recording.active_take_journal().unwrap().to_owned();
            app.dispatch(Action::Recording(RecordingAction::RetryTake), &ctx);
            if mode == "stop" {
                app.dispatch(Action::Stop, &ctx);
            } else if mode == "project change" {
                app.workspace = Some(Workspace::new(document.clone(), &ctx, false));
            }

            let (sender, receiver) = mpsc::channel();
            let mut receiver = Some(receiver);
            let mut old_finalizer = None;
            let open_slot = if mode == "no input" {
                Capture::start
            } else {
                Capture::synthetic_slot
            };
            app.recording_tick_with(&ctx, open_slot, |finalize, _| {
                old_finalizer = Some(finalize);
                receiver.take().expect("one retired Session slot")
            });
            let old_finalizer = old_finalizer.expect("the old capture should begin finalization");
            assert!(!old_journal.join("stop.json").exists());
            if mode == "restart" {
                assert_ne!(
                    app.recording.active_take_journal(),
                    Some(old_journal.as_path())
                );
                wait_for_callback(&mut app, 24_000);
                app.playback.poll_recording_test_receipts();
                app.recording_tick(&ctx);
                assert!(app.recording.can_retry_take());
                assert_eq!(
                    app.recording.active_slot.as_ref().unwrap().plan.start_frame,
                    24_000
                );
                assert!(!old_journal.join("stop.json").exists());

                app.stop_slot_capture(Some(track));
                while app.recording.capturing() && Instant::now() < until {
                    app.recording_tick(&ctx);
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert!(!app.recording.capturing());
            } else {
                assert!(!app.recording.capturing());
                assert!(
                    app.recording
                        .message
                        .as_deref()
                        .unwrap()
                        .contains(match mode {
                            "stop" => "canceled",
                            "project change" => "project changed",
                            "no input" => "MIDI source",
                            _ => unreachable!(),
                        })
                );
            }
            let finished = old_finalizer.finish();
            assert_eq!(
                finished.recording.as_ref().unwrap().takes()[0].start_frame,
                0
            );
            assert!(old_journal.join("stop.json").is_file());
            sender
                .send(finished)
                .unwrap_or_else(|_| panic!("discarded journal receipt was lost"));
            app.recording_tick(&ctx);
            let current = app
                .workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest();
            let slots = current["tracks"][0]["sessionSlots"].as_array().unwrap();
            assert!(slots.contains(&original_slot));
            if mode == "restart" {
                let recorded = slots.iter().find(|slot| slot["scene"] == 0).unwrap();
                assert_eq!(recorded["notes"][0]["pitch"], 73);
                assert_eq!(slots.len(), 2);
            } else {
                assert_eq!(slots.len(), 1);
            }
        }
    }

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
            target: Destination::Arrangement {
                beat: 0.0,
                rolling: false,
            },
            stamp,
            request: None,
            cancelled: false,
            expected_transport: None,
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
            prepared: None,
            origin,
            recording,
            report: super::super::CaptureReport {
                problem: Some("Input disconnected".into()),
                ..Default::default()
            },
        };
        let retry = Retry {
            target: Destination::Arrangement {
                beat: 0.0,
                rolling: false,
            },
            stamp,
            request: None,
            cancelled: false,
            expected_transport: None,
            output_stop_deadline: None,
        };
        app.finish_retry_with(retry, finished, &journal, |app, seen, target| {
            assert_eq!(seen, stamp);
            assert!(matches!(
                target,
                Destination::Arrangement {
                    beat: 0.0,
                    rolling: false
                }
            ));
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
