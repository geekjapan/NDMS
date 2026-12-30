// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use eframe::egui::Context;
use ndms_session::{Command, ProjectSession, Stamp, TrackId};

use super::{Origin, Phase, RecordingAction, RecordingState};
use crate::Desktop;
use crate::mixer::group_link::GroupLinks;

pub(super) struct PendingArms {
    generation: u64,
    tracks: BTreeMap<TrackId, bool>,
}

impl RecordingState {
    pub(crate) fn pending_arms(
        &self,
        session: &ProjectSession,
    ) -> Option<&BTreeMap<TrackId, bool>> {
        self.pending_arms
            .as_ref()
            .filter(|pending| pending.generation == session.stamp().generation)
            .map(|pending| &pending.tracks)
    }
}

impl Desktop {
    fn arm_panel_available(&self) -> bool {
        self.recording.accepts_live_input()
            && self.modal.is_none()
            && self.pending_project_save.is_none()
            && !self.settings.is_open()
            && !self.show_welcome
    }

    pub(crate) fn publish_recording_arms(&self, ctx: &Context) {
        let session = self
            .workspace
            .as_ref()
            .filter(|_| self.arm_panel_available())
            .map(|w| &w.session);
        GroupLinks::publish_recording(ctx, session.map(|s| (s, self.recording.pending_arms(s))));
    }

    pub(crate) fn stage_recording_arms(
        &mut self,
        stamp: Stamp,
        commands: &[Command],
        ctx: &Context,
    ) -> bool {
        if !self.arm_panel_available() || commands.is_empty() {
            return false;
        }
        let Some(session) = self
            .workspace
            .as_ref()
            .map(|w| &w.session)
            .filter(|s| s.stamp() == stamp)
        else {
            return false;
        };
        let rows = &session.document().manifest()["tracks"];
        let mut updates = Vec::new();
        for command in commands {
            let Command::SetArmed { track, value } = *command else {
                return false;
            };
            let Some(index) = session.track_index(track) else {
                return false;
            };
            let kind = rows[index]["type"].as_u64().unwrap_or(0);
            if !matches!(kind, 0 | 1 | 3) {
                return false;
            }
            updates.push((track, index, kind, value));
        }
        let can_land_now = self.take_allows_edits();
        let slot_take = self.recording.slot_take_in_progress();
        let mut stop = false;
        let mut stop_slots = Vec::new();
        let mut land_now = Vec::new();
        {
            let pending = self
                .recording
                .pending_arms
                .get_or_insert_with(|| PendingArms {
                    generation: stamp.generation,
                    tracks: BTreeMap::new(),
                });
            for (track, index, kind, value) in updates {
                if !value {
                    if slot_take {
                        if kind == 0 {
                            stop_slots.push(track);
                        }
                    } else if let Phase::Capturing(capture) = &mut self.recording.phase {
                        if kind == 1 {
                            stop |= capture.disarm_midi(track);
                        } else if kind == 0 {
                            match capture.disarm_audio(track, can_land_now) {
                                super::capture::DisarmAudio::StopTake => stop = true,
                                super::capture::DisarmAudio::Land(take, manual_bpm) => {
                                    land_now.push((*take, manual_bpm));
                                }
                                super::capture::DisarmAudio::Ignored => {}
                            }
                        }
                    }
                }
                if value == (rows[index]["armed"] == true) {
                    pending.tracks.remove(&track);
                } else {
                    pending.tracks.insert(track, value);
                }
            }
        }
        for track in stop_slots {
            self.end_slot_captures(Some(track), false);
        }
        for (take, manual_bpm) in land_now {
            self.land_disarmed_audio(ctx, take, manual_bpm);
        }
        if stop {
            self.recording_action(RecordingAction::Stop, ctx);
        }
        ctx.request_repaint();
        true
    }

    /// Land one disarmed audio lane immediately into the open project while the rest of the take
    /// keeps recording (Nota ea4778c2 recording/EngineRecordingAudio.cpp 126-170).
    fn land_disarmed_audio(
        &mut self,
        ctx: &Context,
        recording: ndms_recording::Recording,
        manual_bpm: Option<f64>,
    ) {
        let result = (|| -> Result<(), String> {
            let workspace = self
                .workspace
                .as_mut()
                .ok_or("The original project is no longer open.")?;
            let mut origin = Origin::from_session(&workspace.session);
            origin.manual_bpm = manual_bpm;
            let (edit, _pass) = origin
                .prepare_edit(&recording)
                .map_err(|error| error.to_string())?;
            origin
                .parameter_snapshot
                .commit_recording(&mut workspace.session, edit, None)
                .map_err(|error| error.to_string())?;
            workspace.assets.refresh(workspace.session.document(), ctx);
            workspace.refresh();
            Ok(())
        })();
        match result {
            Ok(()) => self.revision_changed(ctx),
            Err(error) => {
                self.recording.message = Some(format!(
                    "Disarmed track could not be applied. {error} Recovery journal: {}",
                    recording.directory().display()
                ));
            }
        }
    }

    pub(super) fn commit_recording_arms(&mut self, ctx: &Context, stopped: Option<&mut Origin>) {
        if self.recording.capturing() {
            return;
        }
        let Some(pending) = self.recording.pending_arms.take() else {
            return;
        };
        let Some(workspace) = &self.workspace else {
            return;
        };
        let stamp = workspace.session.stamp();
        if pending.generation != stamp.generation || pending.tracks.is_empty() {
            return;
        }
        let commands = pending
            .tracks
            .into_iter()
            .map(|(track, value)| Command::SetArmed { track, value })
            .collect::<Vec<_>>();
        self.edit(ctx, |session| session.apply_manual(stamp, &commands));
        // Prepare the take against the armed project so that Undo removes only the take.
        let origin = stopped.or_else(|| match &mut self.recording.phase {
            Phase::Review(review) if review.applied.is_none() => Some(&mut review.origin),
            _ => None,
        });
        if let Some(origin) = origin
            && origin.stamp == stamp
            && let Some(workspace) = &self.workspace
        {
            origin.follow(&workspace.session);
        }
    }
}
