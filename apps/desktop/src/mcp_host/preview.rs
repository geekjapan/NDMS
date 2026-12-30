// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::{io, sync::Arc};

use eframe::egui::{self, Context, Ui};
use ndms_mcp::{FilePreviewAction, HostAction, HostRequest, HostRequestError, McpServer};
use ndms_session::{ProjectSession, Stamp};

mod rhythm;

use crate::{analysis::AnalysisPanel, playback::Playback};

#[derive(Default)]
pub(super) struct Reviews {
    allow_audition: bool,
    fonts: Option<Arc<[String]>>,
    #[cfg(target_os = "macos")]
    font_error: Option<io::Error>,
    pending: Option<HostRequest>,
    rhythm: Option<rhythm::Staging>,
    playing: Option<Playing>,
}

enum Playing {
    File(String),
    Rhythm(Stamp),
}

impl Reviews {
    pub(super) fn controls(&mut self, ui: &mut Ui, server: &McpServer) {
        if server.has_toolset("library") || server.has_toolset("instruments") {
            ui.checkbox(
                &mut self.allow_audition,
                loc("Review sample and Rhythm auditions on the active output"),
            );
        }
        #[cfg(target_os = "macos")]
        ui.horizontal_wrapped(|ui| {
            if self.fonts.is_some() {
                if ui.button(loc("Revoke installed font families")).clicked() {
                    self.fonts = None;
                }
            } else if ui.button(loc("Share installed font families")).clicked() {
                match system_fonts::read() {
                    Ok(fonts) => {
                        self.fonts = Some(fonts.into());
                        self.font_error = None;
                    }
                    Err(error) => self.font_error = Some(error),
                }
            }
            if let Some(error) = &self.font_error {
                ui.label(error.to_string());
            }
        });
    }

    pub(super) fn sync(
        &mut self,
        server: &mut McpServer,
        analysis: &AnalysisPanel,
        playback: &mut Playback,
        stamp: Stamp,
        recording: bool,
    ) -> io::Result<()> {
        server.set_system_fonts(self.fonts.clone())?;
        let allowed = self.allow_audition && playback.can_mcp_audition();
        server.set_rhythm_audition((allowed && !recording).then_some(stamp.generation));
        if self.playing.as_ref().is_some_and(|playing| {
            !allowed
                || recording
                || match playing {
                    Playing::File(reference) => {
                        analysis.mcp_audition_candidate(reference).is_none()
                    }
                    Playing::Rhythm(approved) => *approved != stamp,
                }
        }) {
            self.stop(playback);
        }
        let references = if allowed && server.has_toolset("library") {
            analysis.mcp_audition_references()
        } else {
            Vec::new()
        };
        server.set_file_preview_assets(stamp, &references)
    }

    pub(super) fn stop(&mut self, playback: &mut Playback) {
        playback.stop_mcp_audition();
        self.playing = None;
    }

    pub(super) fn submit(&mut self, request: HostRequest, playback: &mut Playback, stamp: Stamp) {
        match request.action() {
            HostAction::FilePreview(FilePreviewAction::Stop) => {
                if request
                    .commit_file_preview(stamp, |_| {
                        self.stop(playback);
                        Ok(())
                    })
                    .is_ok()
                {
                    if let Some(job) = self.rhythm.take() {
                        job.cancel(stamp);
                    }
                    if self.pending.as_ref().is_some_and(|request| {
                        matches!(request.action(), HostAction::RhythmAudition(_))
                    }) {
                        self.pending
                            .take()
                            .expect("pending Rhythm review")
                            .finish(Err(HostRequestError::Denied), stamp);
                    }
                }
            }
            HostAction::FilePreview(FilePreviewAction::Play { .. })
            | HostAction::RhythmAudition(_)
                if self.allow_audition && self.pending.is_none() && self.rhythm.is_none() =>
            {
                self.pending = Some(request)
            }
            _ => request.finish(Err(HostRequestError::Unavailable), stamp),
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        analysis: &AnalysisPanel,
        playback: &mut Playback,
        session: &ProjectSession,
        recording: bool,
    ) -> bool {
        if self.poll_rhythm(playback, session, recording) {
            return true;
        }
        let stamp = session.stamp();
        let Some(request) = self.pending.take() else {
            return false;
        };
        if request.is_cancelled() || request.expected_stamp() != stamp {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return false;
        }
        if matches!(request.action(), HostAction::RhythmAudition(_)) {
            if !self.allow_audition || recording || !playback.can_mcp_audition() {
                request.finish(Err(HostRequestError::Unavailable), stamp);
                return false;
            }
            return self.show_rhythm(ctx, session, request);
        }
        let HostAction::FilePreview(FilePreviewAction::Play { reference, name }) = request.action()
        else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return false;
        };
        let Some(sample) = analysis
            .mcp_audition_candidate(reference)
            .filter(|_| self.allow_audition && !recording && playback.can_mcp_audition())
        else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return false;
        };
        let response = egui::Modal::new("mcp-file-preview".into()).show(ctx, |ui| {
            ui.heading(loc("Audition a sample for the local MCP client?"));
            ui.label(format!("{name} · {}", sample.name));
            ui.label(loc("The sample will play through the active audio output."));
            ui.horizontal(|ui| {
                if ui.button(loc("Audition")).clicked() {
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
                let _ = request.commit_file_preview(stamp, |action| {
                    let FilePreviewAction::Play { reference, .. } = action else {
                        return Err(HostRequestError::Unavailable);
                    };
                    if !playback.play_mcp_audition(sample) {
                        return Err(HostRequestError::Failed);
                    }
                    self.playing = Some(Playing::File(reference.clone()));
                    Ok(())
                });
            }
            Some(false) => request.finish(Err(HostRequestError::Denied), stamp),
            None if response.should_close() => request.finish(Err(HostRequestError::Denied), stamp),
            None => self.pending = Some(request),
        }
        true
    }
}

#[cfg(target_os = "macos")]
mod system_fonts;
