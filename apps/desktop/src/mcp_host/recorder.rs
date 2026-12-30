// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::path::PathBuf;

use eframe::egui::{self, Context};
use ndms_mcp::{HostAction, HostRequest, HostRequestError, RecorderAction, SessionAction};
use ndms_session::{ProjectSession, SessionTakeKind, SessionTakePlan, Stamp};

use crate::{Desktop, card_actions::StrataTake, record::ScriptRecorderSnapshot};

pub(super) fn allows_playback(
    recording: &crate::record::RecordingState,
    session: &ProjectSession,
    action: SessionAction,
) -> bool {
    // Nota launches at any time, SessionTools.cs lines 307 to 321.
    if !recording.busy() || recording.session_capture() || recording.only_writing_slot_takes() {
        return true;
    }
    // Keep authorization, count-in and non-Session recordings isolated.
    let mut takes = recording.slot_indicators().peekable();
    if takes.peek().is_none() || takes.any(|(_, _, pending)| pending) {
        return false;
    }
    match action {
        // Changing the beat-to-frame mapping would invalidate a running take.
        SessionAction::LaunchScene { scene } => !session.document().manifest()["session"]["scenes"]
            .as_array()
            .is_some_and(|rows| {
                rows.iter().any(|row| {
                    row["index"].as_u64().unwrap_or(0) == scene as u64
                        && row["tempo"].as_f64().is_some_and(|bpm| bpm > 0.)
                })
            }),
        SessionAction::StopSlot { track }
        | SessionAction::LaunchSlot { track, .. }
        | SessionAction::ReleaseSlot { track, .. }
        | SessionAction::CancelSlot { track, .. }
        | SessionAction::BackToArrangement { track: Some(track) } => !recording
            .slot_indicators()
            .any(|(armed, _, _)| armed == track),
        SessionAction::StopAll | SessionAction::BackToArrangement { track: None } => false,
        SessionAction::StopScene { .. } | SessionAction::CancelScene { .. } => true,
    }
}

// The Studio stop commands finish any affected slot takes and suppress their landing rules.
// Require the recording grant and a separate owner confirmation before doing that over MCP.
pub(super) fn recording_stop(action: SessionAction) -> Option<RecorderAction> {
    match action {
        SessionAction::StopSlot { track } => Some(RecorderAction::StopSlot { track }),
        SessionAction::StopAll | SessionAction::BackToArrangement { track: None } => {
            Some(RecorderAction::Stop)
        }
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Review(Option<Pending>);

struct Pending {
    request: HostRequest,
    take: Option<TakeGuard>,
}

/// The owner approves these for the take on screen, never for a later one.
#[derive(PartialEq)]
pub(super) enum TakeGuard {
    Retry(Vec<PathBuf>),
    Stop(Box<ScriptRecorderSnapshot>),
    /// The takes and Strata loop a transport stop would finish, or `None` once nothing is left.
    Transport(Option<(Vec<PathBuf>, Option<StrataTake>)>),
}

impl TakeGuard {
    fn for_request(app: &Desktop, request: &HostRequest) -> Option<Self> {
        let journals = || {
            app.recording
                .active_take_journals()
                .map(PathBuf::from)
                .collect()
        };
        match request.action() {
            HostAction::Recorder(RecorderAction::RetryTake) => Some(Self::Retry(journals())),
            HostAction::Recorder(RecorderAction::StopTransport) => {
                let strata = app.strata_take();
                let live = app.recording.can_stop() || strata.is_some();
                Some(Self::Transport(live.then(|| (journals(), strata))))
            }
            HostAction::Session(_)
            | HostAction::Recorder(RecorderAction::Stop | RecorderAction::StopSlot { .. }) => {
                // Include pending authorization attempts and all joined takes, even on a reused track.
                Some(Self::Stop(Box::new(app.script_recorder_snapshot())))
            }
            _ => None,
        }
    }
}

impl Desktop {
    pub(super) fn stop_session_landing(&mut self, action: SessionAction) {
        match recording_stop(action) {
            Some(RecorderAction::StopSlot { track }) => self.stop_slot_capture(Some(track)),
            Some(RecorderAction::Stop) => self.stop_slot_capture(None),
            _ => match action {
                SessionAction::LaunchSlot { track, .. } => {
                    self.recording.supersede_landings(Some(track));
                }
                SessionAction::LaunchScene { .. } => self.recording.supersede_landings(None),
                _ => (),
            },
        }
    }

    pub(super) fn submit_recording_review(&mut self, request: HostRequest, stamp: Stamp) {
        if self.mcp.host.recorder.0.is_some() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
        } else {
            let take = TakeGuard::for_request(self, &request);
            request.begin_review();
            self.mcp.host.recorder.0 = Some(Pending { request, take });
        }
    }
}

impl Review {
    pub(super) fn current_take(&self, app: &Desktop) -> Option<TakeGuard> {
        TakeGuard::for_request(app, &self.0.as_ref()?.request)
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
        take: Option<TakeGuard>,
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
        let action = match *request.action() {
            HostAction::Recorder(action) => Some(action),
            HostAction::Session(action) => recording_stop(action),
            _ => None,
        };
        let Some(action) = action.as_ref() else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return (false, None);
        };
        if take != expected_take || matches!(take, Some(TakeGuard::Transport(None))) {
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
        let group_size = match &expected_take {
            Some(TakeGuard::Retry(paths)) => paths.len(),
            _ => 0,
        };
        let prompt = match action {
            RecorderAction::RecordSlot { track, scene } => {
                let (number, label) = (scene + 1, track_label(*track));
                match SessionTakePlan::changes_clip(session, *track, *scene) {
                    None => format!("Record scene {number} on {label}?"),
                    Some(SessionTakeKind::Midi) => {
                        format!("Overdub into the MIDI clip in scene {number} on {label}?")
                    }
                    Some(SessionTakeKind::Audio) => {
                        format!(
                            "Replace the audio clip in scene {number} on {label} with a new take?"
                        )
                    }
                }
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
            RecorderAction::StopTransport
                if matches!(
                    &expected_take,
                    Some(TakeGuard::Transport(Some((_, Some(_)))))
                ) =>
            {
                "Stop playback and store the Strata loop in the project?".into()
            }
            RecorderAction::StopTransport => {
                "Stop playback and add the current recording to the project?".into()
            }
            RecorderAction::RetryTake if group_size > 1 => {
                format!(
                    "Restart all {} recording slots? Their recovery journals will be kept.",
                    group_size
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
            if let HostAction::Session(action) = request.action() {
                ui.small(match action {
                    SessionAction::BackToArrangement { .. } => "Return to Arrangement without launching the recorded slots or their landing scenes.",
                    _ => "Stop Session playback on the affected tracks without launching the recorded slots or their landing scenes.",
                });
            }
            if starting {
                ui.small(loc("Recording uses the track’s configured input and the Recorder’s device selection. The client receives only an operation result."));
            }
            ui.horizontal(|ui| {
                if ui.button(loc("Decline")).clicked() {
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
        use crate::{
            Desktop,
            record::{
                RecordingAction,
                stepped::{SteppedClock, host_time},
            },
        };
        use ndms_midi::MidiEventKind;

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
        let mut clock = SteppedClock::connect(&mut app);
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
                .record_gamepad_notes(host_time(), vec![], false);
            app.recording_tick(&ctx);
        };
        let wait = |clock: &mut SteppedClock,
                    app: &mut Desktop,
                    expected: &str,
                    ready: fn(&mut Desktop) -> bool| {
            clock.run_until(app, expected, |app| {
                tick(app);
                ready(app)
            });
        };
        let rolling = |app: &mut Desktop| {
            app.playback
                .slot_recording_clock(&app.workspace.as_ref().unwrap().session)
                .is_some()
        };
        wait(&mut clock, &mut app, "playback", rolling);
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
                .map(PathBuf::from)
                .collect::<Vec<_>>()
        };
        let first = journals(&app);
        assert_eq!(first.len(), 2);
        let stale = http_tests::call(&mut app, &ctx, "retry_take", json!({}), |app| {
            if app.mcp.host.recorder.0.is_some() {
                add(app, 2);
                let _ = ctx.run(Default::default(), |ctx| {
                    let take = app.mcp.host.recorder.current_take(app);
                    let (shown, approved) = app.mcp.host.recorder.show(
                        ctx,
                        &app.workspace.as_ref().unwrap().session,
                        take,
                    );
                    assert!(!shown && approved.is_none());
                });
            }
        });
        assert_eq!(stale["result"]["isError"], true);
        assert!(journals(&app).starts_with(&first));
        let play = |clock: &mut SteppedClock, app: &mut Desktop, pitch| {
            wait(clock, app, "the start of every take", |app| {
                app.recording
                    .slot_indicators()
                    .all(|(_, _, pending)| !pending)
            });
            // The takes can have started within the block that has just been rendered.
            clock.step();
            tick(app);
            let now = host_time();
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
            clock.step();
            tick(app);
        };
        let retry = |clock: &mut SteppedClock, app: &mut Desktop, count| {
            let old = journals(app);
            assert_eq!(old.len(), count);
            let reply = http_tests::call(app, &ctx, "retry_take", json!({}), |app| {
                if let Some(pending) = app.mcp.host.recorder.0.take() {
                    assert!(pending.take == Some(TakeGuard::Retry(old.clone())));
                    app.approve_mcp_recording(&ctx, pending.request);
                }
                clock.step();
                tick(app);
            });
            assert_eq!(http_tests::result(&reply), json!({"result":"session"}));
            assert_eq!(journals(app).len(), count);
            assert!(journals(app).iter().all(|path| !old.contains(path)));
        };
        play(&mut clock, &mut app, 48);
        retry(&mut clock, &mut app, 3);
        play(&mut clock, &mut app, 57);
        app.recording_action(RecordingAction::StopSlot(tracks[0]), &ctx);
        wait(
            &mut clock,
            &mut app,
            "the landing of the stopped take",
            |app| {
                app.recording.can_retry_take() && app.workspace.as_ref().unwrap().session.can_undo()
            },
        );
        wait(&mut clock, &mut app, "playback", rolling);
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
        retry(&mut clock, &mut app, 2);
        play(&mut clock, &mut app, 65);
        app.recording_action(RecordingAction::Stop, &ctx);
        wait(&mut clock, &mut app, "the end of recording", |app| {
            !app.recording.capturing()
        });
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
mod session;
#[cfg(all(
    test,
    any(
        target_os = "macos",
        all(target_os = "linux", target_pointer_width = "64")
    )
))]
mod strata_tests;
#[cfg(all(
    test,
    any(
        target_os = "macos",
        all(target_os = "linux", target_pointer_width = "64")
    )
))]
mod transport_tests;
