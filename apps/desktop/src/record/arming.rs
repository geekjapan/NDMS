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
            if !value && rows[index]["armed"] == true && kind == 0 {
                self.status("Stop the audio recording before disarming its input.");
                return true;
            }
            updates.push((track, index, value));
        }
        let pending = self
            .recording
            .pending_arms
            .get_or_insert_with(|| PendingArms {
                generation: stamp.generation,
                tracks: BTreeMap::new(),
            });
        let mut stop = false;
        for (track, index, value) in updates {
            if !value && let Phase::Capturing(capture) = &mut self.recording.phase {
                stop |= capture.disarm_midi(index);
            }
            if value == (rows[index]["armed"] == true) {
                pending.tracks.remove(&track);
            } else {
                pending.tracks.insert(track, value);
            }
        }
        if stop {
            self.recording_action(RecordingAction::Stop, ctx);
        }
        ctx.request_repaint();
        true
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
            let mut armed = Origin::from_session(&workspace.session);
            armed.parameters = std::mem::take(&mut origin.parameters);
            *origin = armed;
        }
    }
}
