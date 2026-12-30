// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::sync::mpsc;

use eframe::egui::{self, Context, Ui};
use ndms_mcp::{HostAction, HostRequest, HostRequestError, PreparedFactoryKitLoad};
use ndms_session::{FactoryKitDestination, ProjectSession, Stamp};

#[derive(Default)]
pub(super) struct Reviews {
    allowed: bool,
    pending: Option<HostRequest>,
    staging: Option<mpsc::Receiver<PreparedFactoryKitLoad>>,
}

impl Reviews {
    pub(super) fn enabled(&self) -> bool {
        self.allowed
    }

    pub(super) fn controls(&mut self, ui: &mut Ui) {
        ui.checkbox(
            &mut self.allowed,
            loc("Review requests to load factory drum kits"),
        );
    }

    pub(super) fn submit(&mut self, request: HostRequest, stamp: Stamp) {
        if !self.allowed || self.pending.is_some() || self.staging.is_some() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
        } else {
            self.pending = Some(request);
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        session: &mut ProjectSession,
        recording_busy: bool,
    ) -> (bool, bool) {
        let stamp = session.stamp();
        let allowed = self.allowed && !recording_busy;
        if let Some(job) = self.staging.take() {
            return match job.try_recv() {
                Ok(edit) if allowed => {
                    let changed = edit
                        .commit(session)
                        .is_ok_and(|new_stamp| new_stamp != stamp);
                    (true, changed)
                }
                Ok(edit) => {
                    edit.reject(HostRequestError::Disconnected);
                    (true, false)
                }
                Err(mpsc::TryRecvError::Empty) if allowed => {
                    self.staging = Some(job);
                    (true, false)
                }
                Err(_) => (true, false),
            };
        }
        let Some(request) = self.pending.take() else {
            return (false, false);
        };
        let HostAction::FactoryKit(kit) = request.action() else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return (true, false);
        };
        if !allowed || request.is_cancelled() || request.expected_stamp() != stamp {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return (true, false);
        }
        let target = match kit.destination {
            FactoryKitDestination::NewDrumRack => "Add a Drum Rack track.".into(),
            FactoryKitDestination::NewRhythm => "Add a Rhythm instrument track.".into(),
            FactoryKitDestination::Existing(track) => {
                let name = session
                    .track_index(track)
                    .and_then(|index| {
                        session.document().manifest()["tracks"][index]["name"].as_str()
                    })
                    .unwrap_or("Unknown track");
                format!("Replace the current sounds on {name}.")
            }
        };
        let response = egui::Modal::new("mcp-factory-kit-approval".into()).show(ctx, |ui| {
            ui.heading(loc("Load a factory kit for the local MCP client?"));
            ui.label(&kit.name);
            ui.label(&target);
            ui.horizontal(|ui| {
                if ui.button(loc("Load kit")).clicked() {
                    Some(true)
                } else if ui.button(loc("Decline")).clicked() {
                    Some(false)
                } else {
                    None
                }
            })
            .inner
        });
        match response.inner {
            Some(true) => {
                if let Ok(work) = request.prepare_factory_kit(session) {
                    let (sender, receiver) = mpsc::channel();
                    let ctx = ctx.clone();
                    let handle = std::thread::Builder::new()
                        .name("ndms-mcp-factory-kit".into())
                        .spawn(move || {
                            if let Ok(prepared) = work.prepare() {
                                let _ = sender.send(prepared);
                            }
                            ctx.request_repaint();
                        });
                    if handle.is_ok() {
                        self.staging = Some(receiver);
                    }
                }
            }
            Some(false) => request.finish(Err(HostRequestError::Denied), stamp),
            None if response.should_close() => request.finish(Err(HostRequestError::Denied), stamp),
            None => self.pending = Some(request),
        }
        (true, false)
    }
}
