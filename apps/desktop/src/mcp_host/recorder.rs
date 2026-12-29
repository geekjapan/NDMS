// SPDX-License-Identifier: AGPL-3.0-only

use std::path::PathBuf;

use eframe::egui::{self, Context};
use ndms_mcp::{HostAction, HostRequest, HostRequestError, RecorderAction, SessionAction};
use ndms_session::{ProjectSession, Stamp};

use crate::{Desktop, record::ScriptRecorderSnapshot};

pub(super) fn allows_playback(
    recording: &crate::record::RecordingState,
    session: &ProjectSession,
    action: SessionAction,
) -> bool {
    if !recording.busy() || recording.session_capture() {
        return true;
    }
    // Keep authorization, count-in, take finalization and non-Session recordings isolated.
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

#[derive(PartialEq)]
pub(super) enum TakeGuard {
    Retry(Option<PathBuf>),
    Stop(Box<ScriptRecorderSnapshot>),
}

impl TakeGuard {
    fn for_request(app: &Desktop, request: &HostRequest) -> Option<Self> {
        match request.action() {
            HostAction::Recorder(RecorderAction::RetryTake) => Some(Self::Retry(
                app.recording.active_take_journal().map(PathBuf::from),
            )),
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
            _ => (),
        }
    }

    pub(super) fn submit_recording_review(&mut self, request: HostRequest, stamp: Stamp) {
        if self.mcp.host.recorder.0.is_some() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
        } else {
            let take = TakeGuard::for_request(self, &request);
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
        if take != expected_take {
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
