// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::io;

use eframe::egui;
use ndms_mcp::{AudioInputView, McpServer, MeterView};
use ndms_session::ProjectSession;

use crate::{playback::Playback, record::RecordingState, settings::Preferences};

#[derive(Default)]
pub(super) struct Grants {
    project: Option<u64>,
    meters: bool,
    input: Option<String>,
    monitor: Option<u64>,
}

impl Grants {
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        recording: &RecordingState,
        playback: &Playback,
        preferences: &Preferences,
    ) {
        ui.checkbox(&mut self.meters, loc("Share live track and master levels"));
        ui.small(loc(
            "Approved local scripts can also read shared levels and channel names.",
        ));
        let input = recording.mcp_audio_inputs(playback, preferences);
        let mut share = self.input.as_deref().is_some_and(|approved| {
            input
                .as_ref()
                .is_some_and(|(selected, _)| *selected == approved)
        });
        if ui
            .add_enabled(
                input.is_some(),
                egui::Checkbox::new(&mut share, "Share selected audio input channels"),
            )
            .on_disabled_hover_text(loc("Select an available audio input in Recording."))
            .changed()
        {
            self.input = input.filter(|_| share).map(|(id, _)| id.to_owned());
            self.monitor = None;
        }
        let permission = self
            .project
            .filter(|_| share)
            .and_then(|project| recording.monitor_approval(project, playback, preferences));
        let mut control = self.monitor.is_some() && self.monitor == permission;
        if ui
            .add_enabled(
                permission.is_some(),
                egui::Checkbox::new(
                    &mut control,
                    "Allow MCP to switch input monitoring on shared channels",
                ),
            )
            .on_disabled_hover_text(loc(
                "Share the channels here and allow live input monitoring in Recording.",
            ))
            .changed()
        {
            self.monitor = permission.filter(|_| control);
        }
    }

    pub(super) fn sync(
        &mut self,
        server: &mut McpServer,
        playback: &mut Playback,
        recording: &RecordingState,
        preferences: &Preferences,
        session: Option<&ProjectSession>,
    ) -> io::Result<()> {
        let session = session.filter(|_| server.has_toolset("mixer"));
        let project = session.map(|session| session.stamp().generation);
        if self.project != project || project.is_none() {
            *self = Self {
                project,
                ..Self::default()
            };
        }
        playback.observe_mcp_meters(self.meters);

        let meters = session
            .filter(|_| self.meters)
            // Nothing sounds without an output, or until it takes up an edit.
            .map(|session| {
                playback
                    .mcp_mixer_levels(session)
                    .unwrap_or_else(|| MeterView::silent(session.stamp()))
            });
        server
            .set_meter_view(meters)
            .or_else(|_| server.set_meter_view(None))?;

        let mut inputs = None;
        if let Some(approved) = self.input.as_deref()
            && let Some(session) = session
        {
            inputs = recording
                .mcp_audio_inputs(playback, preferences)
                .filter(|(selected, _)| *selected == approved)
                .map(|(_, channels)| AudioInputView {
                    stamp: session.stamp(),
                    channels,
                });
            if inputs.is_none() {
                self.input = None;
            }
        }
        self.monitor = self.monitor.filter(|&approval| {
            inputs.as_ref().is_some_and(|view| {
                recording.monitor_approval(view.stamp.generation, playback, preferences)
                    == Some(approval)
            })
        });
        if server.set_audio_input_view(inputs).is_err() {
            self.monitor = None;
            server.set_audio_input_view(None)?;
        }
        server.enable_monitor_control(self.monitor.is_some());
        Ok(())
    }
}

#[cfg(test)]
mod tests;
