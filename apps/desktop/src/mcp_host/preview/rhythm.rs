// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, mpsc};

use eframe::egui::{self, Context};
use ndms_mcp::{HostAction, HostRequest, HostRequestError};
use ndms_media::Audio;
use ndms_session::{ProjectSession, Stamp};

use crate::playback::Playback;

use super::{Playing, Reviews};

pub(super) struct Staging {
    request: HostRequest,
    pcm: mpsc::Receiver<Result<Audio, ndms_instruments::InstrumentError>>,
}

impl Staging {
    pub(super) fn cancel(self, stamp: Stamp) {
        self.request.finish(Err(HostRequestError::Denied), stamp);
    }
}

impl Reviews {
    pub(super) fn show_rhythm(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        request: HostRequest,
    ) -> bool {
        let HostAction::RhythmAudition(action) = request.action() else {
            unreachable!("Rhythm audition review")
        };
        let action = *action;
        let stamp = session.stamp();
        let Some(index) = session.track_index(action.track) else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return false;
        };
        let track = &session.document().manifest()["tracks"][index];
        if track["instrument"]["kind"] != 12
            || track["instrument"]["bypassed"] == true
            || track["instrument"]["pluginId"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
        {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return false;
        }
        let response = egui::Modal::new("mcp-rhythm-audition".into()).show(ctx, |ui| {
            ui.heading("Audition a Rhythm voice for the local MCP client?");
            ui.label(format!(
                "{} · {} · {:.0}% velocity",
                track["name"].as_str().unwrap_or("Rhythm"),
                action.voice_name(),
                action.velocity * 100.0,
            ));
            ui.label("The voice will play through the active audio output.");
            ui.horizontal(|ui| {
                if ui.button("Audition").clicked() {
                    Some(true)
                } else if ui.button("Decline").clicked() {
                    Some(false)
                } else {
                    None
                }
            })
            .inner
        });
        match response.inner {
            Some(true) => {
                let document = session.document().clone();
                let (sender, pcm) = mpsc::channel();
                let ctx = ctx.clone();
                let spawned = std::thread::Builder::new()
                    .name("ndms-mcp-rhythm-preview".into())
                    .spawn(move || {
                        let track = &document.manifest()["tracks"][index];
                        let result = ndms_instruments::render_rhythm_voice(
                            &document,
                            track,
                            action.voice,
                            action.velocity,
                        );
                        let _ = sender.send(result);
                        ctx.request_repaint();
                    });
                if spawned.is_ok() {
                    self.rhythm = Some(Staging { request, pcm });
                } else {
                    request.finish(Err(HostRequestError::Failed), stamp);
                }
            }
            Some(false) => request.finish(Err(HostRequestError::Denied), stamp),
            None if response.should_close() => request.finish(Err(HostRequestError::Denied), stamp),
            None => self.pending = Some(request),
        }
        true
    }

    pub(super) fn poll_rhythm(
        &mut self,
        playback: &mut Playback,
        session: &ProjectSession,
        recording: bool,
    ) -> bool {
        let Some(job) = self.rhythm.take() else {
            return false;
        };
        let stamp = session.stamp();
        if recording
            || !self.allow_audition
            || !playback.can_mcp_audition()
            || job.request.is_cancelled()
            || job.request.expected_stamp() != stamp
        {
            job.request
                .finish(Err(HostRequestError::Disconnected), stamp);
            return true;
        }
        match job.pcm.try_recv() {
            Ok(Ok(audio)) => {
                let _ = job.request.commit_rhythm_audition(session, |_| {
                    if !playback.play_mcp_preview_frames(Arc::new(audio.frames), audio.sample_rate)
                    {
                        return Err(HostRequestError::Failed);
                    }
                    self.playing = Some(Playing::Rhythm(stamp));
                    Ok(())
                });
            }
            Err(mpsc::TryRecvError::Empty) => self.rhythm = Some(job),
            _ => job.request.finish(Err(HostRequestError::Failed), stamp),
        }
        true
    }
}
