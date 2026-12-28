// SPDX-License-Identifier: AGPL-3.0-only

use std::io;

use eframe::egui;
use ndms_mcp::{AudioInputView, McpServer};
use ndms_session::ProjectSession;

use crate::{playback::Playback, record::RecordingState, settings::Preferences};

#[derive(Default)]
pub(super) struct Grants {
    project: Option<u64>,
    meters: bool,
    input: Option<String>,
}

impl Grants {
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        recording: &RecordingState,
        playback: &Playback,
        preferences: &Preferences,
    ) {
        ui.checkbox(&mut self.meters, "Share live track and master levels");
        ui.small("Approved local scripts can also read shared levels and channel names.");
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
            .on_disabled_hover_text("Select an available audio input in Recording.")
            .changed()
        {
            self.input = input.filter(|_| share).map(|(id, _)| id.to_owned());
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
            .and_then(|session| playback.mcp_mixer_levels(session));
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
        server
            .set_audio_input_view(inputs)
            .or_else(|_| server.set_audio_input_view(None))
    }
}

#[cfg(test)]
mod tests;
