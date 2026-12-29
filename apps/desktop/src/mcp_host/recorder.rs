// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Path, PathBuf};

use crate::record::RecordingState;
use eframe::egui::{self, Context};
use ndms_mcp::{HostAction, HostRequest, HostRequestError, RecorderAction};
use ndms_session::{ProjectSession, Stamp};

#[derive(Default)]
pub(super) struct Review(Option<Pending>);

struct Pending {
    request: HostRequest,
    take: Vec<PathBuf>,
}

/// The owner approves these for the take on screen, never for a later one.
fn bound_to_take(action: &HostAction) -> bool {
    matches!(
        action,
        HostAction::Recorder(RecorderAction::RetryTake | RecorderAction::StopTransport)
    )
}

impl Review {
    pub(super) fn submit(
        &mut self,
        request: HostRequest,
        stamp: Stamp,
        recording: &RecordingState,
    ) {
        if self.0.is_some() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
        } else {
            let take = if bound_to_take(request.action()) {
                recording
                    .active_take_journals()
                    .map(Path::to_owned)
                    .collect()
            } else {
                Vec::new()
            };
            self.0 = Some(Pending { request, take });
        }
    }

    pub(super) fn revoke(&mut self, stamp: Stamp) {
        if let Some(Pending { request, .. }) = self.0.take() {
            request.finish(Err(HostRequestError::Denied), stamp);
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        recording: &RecordingState,
    ) -> (bool, Option<HostRequest>) {
        let stamp = session.stamp();
        let Some(Pending {
            request,
            take: expected_take,
        }) = self.0.take()
        else {
            return (false, None);
        };
        if request.is_cancelled() || request.expected_stamp() != stamp {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return (false, None);
        }
        let HostAction::Recorder(action) = request.action() else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return (false, None);
        };
        if bound_to_take(request.action())
            && recording
                .active_take_journals()
                .ne(expected_take.iter().map(PathBuf::as_path))
            || matches!(action, RecorderAction::StopTransport) && !recording.can_stop()
        {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return (false, None);
        }
        let track_label = |track| {
            let Some(index) = session.track_index(track) else {
                return "unavailable track".into();
            };
            session.document().manifest()["tracks"][index]["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .map_or_else(|| format!("track {}", index + 1), ToOwned::to_owned)
        };
        let prompt = match action {
            RecorderAction::RecordSlot { track, scene } => {
                format!("Record scene {} on {}?", scene + 1, track_label(*track))
            }
            RecorderAction::RecordScene { scene } => {
                format!(
                    "Record scene {} on its first eligible armed track?",
                    scene + 1
                )
            }
            RecorderAction::StopSlot { track } => {
                format!("Stop Session recording on {}?", track_label(*track))
            }
            RecorderAction::Stop => "Stop Session recording?".into(),
            RecorderAction::StopTransport => {
                "Stop playback and add the current recording to the project?".into()
            }
            RecorderAction::RetryTake if expected_take.len() > 1 => {
                format!(
                    "Restart all {} recording slots? Their recovery journals will be kept.",
                    expected_take.len()
                )
            }
            RecorderAction::RetryTake => {
                "Restart the current take? Its recovery journal will be kept.".into()
            }
            RecorderAction::SetLoopRecordMode { replace } => if *replace {
                "Switch MIDI loop recording to Replace?"
            } else {
                "Switch MIDI loop recording to Overdub?"
            }
            .into(),
            RecorderAction::CaptureScene { at } => {
                format!(
                    "Insert scene {} with the currently playing Session clips?",
                    at + 1
                )
            }
        };
        let starting = matches!(
            action,
            RecorderAction::RecordSlot { .. } | RecorderAction::RecordScene { .. }
        );
        let modal = egui::Modal::new("mcp-session-recording-approval".into()).show(ctx, |ui| {
            let capture = matches!(action, RecorderAction::CaptureScene { .. });
            ui.heading(if capture { "Review local MCP scene capture" } else { "Review local MCP recording request" });
            ui.label(prompt);
            if starting {
                ui.small("Recording uses the track’s configured input and the Recorder’s device selection. The client receives only an operation result.");
            }
            ui.horizontal(|ui| {
                if ui.button("Decline").clicked() {
                    return Some(false);
                }
                let approve = match action {
                    RecorderAction::CaptureScene { .. } => "Capture scene",
                    RecorderAction::RetryTake => "Retry take",
                    RecorderAction::SetLoopRecordMode { .. } => "Change recording mode",
                    _ if starting => "Approve recording",
                    _ => "Approve stop",
                };
                ui.button(approve)
                    .clicked()
                    .then_some(true)
            }).inner
        });
        if modal.inner == Some(true) {
            return (true, Some(request));
        }
        if modal.inner == Some(false) || modal.should_close() {
            request.finish(Err(HostRequestError::Denied), stamp);
        } else {
            self.0 = Some(Pending {
                request,
                take: expected_take,
            });
        }
        (true, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_host::appearance::http_tests;
    use ndms_project::ProjectDocument;
    use serde_json::{Value, json};

    #[cfg(any(
        target_os = "macos",
        all(target_os = "linux", target_pointer_width = "64")
    ))]
    #[test]
    fn f0152_retry_take_reviews_the_whole_group_and_spares_already_landed_slots() {
        use crate::{Desktop, record::RecordingAction};
        use ndms_midi::MidiEventKind;
        use std::time::{Duration, Instant};

        let fixture = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let document = ProjectDocument::new().with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120}, "sceneCount":2, "session":{"launchQuant":0},
            "tracks":vec![json!({"type":1,"armed":true,"instrument":{"kind":0}}); 3]
        })).unwrap();
        let mut app = http_tests::start(&ctx, fixture.path(), "core", document.clone());
        app.mcp.host.allow_recorder = true;
        app.recording.use_test_recording_input(fixture.path());
        let session = &app.workspace.as_ref().unwrap().session;
        let tracks = [0, 1, 2].map(|index| session.track_id(index).unwrap());
        app.playback.connect_recording_test_clock(session);
        app.playback.play_recording_test_clock();
        let tick = |app: &mut Desktop| {
            let ws = app.workspace.as_mut().unwrap();
            let end = ws.end_beat();
            app.playback.tick(
                &ctx,
                &mut ws.session,
                &ws.song.tempo,
                end,
                crate::playback::RecordingActivity {
                    transport: true,
                    strata: false,
                },
                |_| {},
            );
            app.recording
                .record_gamepad_notes(ndms_io::midi_host_time(), vec![], false);
            app.recording_tick(&ctx);
        };
        let wait = |app: &mut Desktop, ready: fn(&mut Desktop) -> bool| {
            let until = Instant::now() + Duration::from_secs(5);
            while !ready(app) {
                assert!(Instant::now() < until);
                tick(app);
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let rolling = |app: &mut Desktop| {
            app.playback
                .slot_recording_clock(&app.workspace.as_ref().unwrap().session)
                .is_some()
        };
        wait(&mut app, rolling);
        let add = |app: &mut Desktop, index: usize| {
            app.recording_action(
                RecordingAction::RecordSlot {
                    track: tracks[index],
                    scene: index % 2,
                },
                &ctx,
            );
        };
        add(&mut app, 0);
        add(&mut app, 1);
        let journals = |app: &Desktop| {
            app.recording
                .active_take_journals()
                .map(Path::to_owned)
                .collect::<Vec<_>>()
        };
        let first = journals(&app);
        assert_eq!(first.len(), 2);
        let stale = http_tests::call(&mut app, &ctx, "retry_take", json!({}), |app| {
            if app.mcp.host.recorder.0.is_some() {
                add(app, 2);
                let _ = ctx.run(Default::default(), |ctx| {
                    let (shown, approved) = app.mcp.host.recorder.show(
                        ctx,
                        &app.workspace.as_ref().unwrap().session,
                        &app.recording,
                    );
                    assert!(!shown && approved.is_none());
                });
            }
        });
        assert_eq!(stale["result"]["isError"], true);
        assert!(journals(&app).starts_with(&first));
        let play = |app: &mut Desktop, pitch| {
            let now = ndms_io::midi_host_time();
            app.recording.record_gamepad_notes(
                now,
                vec![(
                    now,
                    MidiEventKind::NoteOn {
                        pitch,
                        velocity: 0.75,
                        note_id: 17,
                    },
                )],
                false,
            );
            std::thread::sleep(Duration::from_millis(4));
            tick(app);
        };
        let retry = |app: &mut Desktop, count| {
            let old = journals(app);
            assert_eq!(old.len(), count);
            let reply = http_tests::call(app, &ctx, "retry_take", json!({}), |app| {
                if let Some(pending) = app.mcp.host.recorder.0.take() {
                    assert_eq!(pending.take, old);
                    app.approve_mcp_recording(&ctx, pending.request);
                }
                tick(app);
            });
            assert_eq!(http_tests::result(&reply), json!({"result":"session"}));
            assert_eq!(journals(app).len(), count);
            assert!(journals(app).iter().all(|path| !old.contains(path)));
        };
        play(&mut app, 48);
        retry(&mut app, 3);
        play(&mut app, 57);
        app.recording_action(RecordingAction::StopSlot(tracks[0]), &ctx);
        wait(&mut app, |app| {
            app.recording.can_retry_take() && app.workspace.as_ref().unwrap().session.can_undo()
        });
        wait(&mut app, rolling);
        let kept = app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()
            .clone();
        assert_eq!(
            kept["tracks"][0]["sessionSlots"][0]["notes"][0]["pitch"],
            57
        );
        retry(&mut app, 2);
        play(&mut app, 65);
        app.recording_action(RecordingAction::Stop, &ctx);
        wait(&mut app, |app| !app.recording.capturing());
        let session = &mut app.workspace.as_mut().unwrap().session;
        let recorded = session.document().manifest().clone();
        for (index, pitch) in [57, 65, 65].into_iter().enumerate() {
            let notes = &recorded["tracks"][index]["sessionSlots"][0]["notes"];
            assert_eq!(notes.as_array().unwrap().len(), 1);
            assert_eq!(notes[0]["pitch"], pitch);
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &kept);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), document.manifest());
        assert!(!session.can_undo());
        for _ in 0..2 {
            session.redo(session.stamp()).unwrap();
        }
        assert_eq!(session.document().manifest(), &recorded);
    }

    #[test]
    fn loop_record_mode_http_waits_for_owner_and_keeps_the_project_clean() {
        let fixture = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let document = ProjectDocument::new();
        let manifest = document.manifest().clone();
        let mut app = http_tests::start(&ctx, fixture.path(), "core", document);
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        let tool = "set_loop_record_mode";
        let args = json!({"replace":true});
        let no_review = |app: &mut crate::Desktop| assert!(app.mcp.host.recorder.0.is_none());
        let transport = |app: &mut crate::Desktop| {
            http_tests::result(&http_tests::call(
                app,
                &ctx,
                "get_transport",
                json!({}),
                no_review,
            ))
        };

        assert!(!http_tests::publishes(&mut app, tool));
        http_tests::assert_disabled(&http_tests::call(
            &mut app,
            &ctx,
            tool,
            args.clone(),
            no_review,
        ));
        app.mcp.host.allow_recorder = true;
        assert!(http_tests::publishes(&mut app, tool));

        for approve in [false, true] {
            let mut reviewed = false;
            let reply = http_tests::call(&mut app, &ctx, tool, args.clone(), |app| {
                if let Some(pending) = app.mcp.host.recorder.0.take() {
                    assert!(!reviewed);
                    reviewed = true;
                    assert_eq!(
                        pending.request.action(),
                        &HostAction::Recorder(RecorderAction::SetLoopRecordMode { replace: true })
                    );
                    assert!(!app.recording.loop_record_replace());
                    if approve {
                        app.approve_mcp_recording(&ctx, pending.request);
                    } else {
                        pending.request.finish(Err(HostRequestError::Denied), stamp);
                    }
                }
            });
            assert!(reviewed);
            if approve {
                assert_eq!(http_tests::result(&reply), Value::Null);
            } else {
                http_tests::assert_declined(&reply);
            }
            let state = transport(&mut app);
            assert_eq!(state["loopRecordReplace"], approve);
            assert_eq!(state["playing"], false);
        }

        app.mcp.host.allow_recorder = false;
        assert!(!http_tests::publishes(&mut app, tool));
        assert_eq!(transport(&mut app)["loopRecordReplace"], true);
        assert!(!app.recording.busy());
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &manifest);
    }
}

#[cfg(all(
    test,
    any(
        target_os = "macos",
        all(target_os = "linux", target_pointer_width = "64")
    )
))]
mod transport_tests;
