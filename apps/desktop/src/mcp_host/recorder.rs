// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context};
use ndms_mcp::{HostAction, HostRequest, HostRequestError, RecorderAction};
use ndms_session::{ProjectSession, Stamp};

#[derive(Default)]
pub(super) struct Review(Option<HostRequest>);

impl Review {
    pub(super) fn submit(&mut self, request: HostRequest, stamp: Stamp) {
        if self.0.is_some() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
        } else {
            self.0 = Some(request);
        }
    }

    pub(super) fn revoke(&mut self, stamp: Stamp) {
        if let Some(request) = self.0.take() {
            request.finish(Err(HostRequestError::Denied), stamp);
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
    ) -> (bool, Option<HostRequest>) {
        let stamp = session.stamp();
        let Some(request) = self.0.take() else {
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
            ui.heading(if capture { "Review local MCP scene capture" } else { "Review local MCP Session recording" });
            ui.label(prompt);
            if starting {
                ui.small("Recording uses the audio or MIDI input selected in the Recorder. The client receives only an operation result.");
            }
            ui.horizontal(|ui| {
                if ui.button("Decline").clicked() {
                    return Some(false);
                }
                ui.button(if capture { "Capture scene" } else if starting { "Approve recording" } else { "Approve stop" })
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
            self.0 = Some(request);
        }
        (true, None)
    }
}
