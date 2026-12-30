// SPDX-License-Identifier: AGPL-3.0-only
// Undo and Redo during a recording follow Nota's MainWindow.Menu.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::Context;
use ndms_session::ProjectSession;

use super::Phase;
use crate::{Action, Desktop, GraphChange};

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;

impl Desktop {
    /// Undo or redo a mixer step without disturbing the running take. Returns false, and changes
    /// nothing, for a step that could move, reroute or end the take.
    pub(crate) fn mixer_history_during_take(&mut self, action: &Action, ctx: &Context) -> bool {
        let redo = match action {
            Action::Undo => false,
            Action::Redo => true,
            _ => return false,
        };
        let recording = &self.recording;
        let (Phase::Capturing(capture), Some(workspace)) = (&recording.phase, &self.workspace)
        else {
            return false;
        };
        let session = &workspace.session;
        let before = session.stamp();
        if recording.active_slot.is_some()
            || !recording.joined_slots.is_empty()
            || recording.joining_slot.is_some()
            || recording.retry.is_some()
            || self.parameter_recording_pending()
            || self.strata_busy()
            || !capture.survives_mixer_history()
            || !capture.belongs_to(before)
        {
            return false;
        }
        let Ok(Some(step)) = session.next_mixer_step(redo) else {
            return false;
        };
        let follows = capture.follows_playback();
        if follows && (step.reroutes || !self.playback.can_hold_mix(session)) {
            return false;
        }
        self.assistant.cancel_turn();
        let restore = |session: &mut ProjectSession| {
            if redo {
                session.redo(before)
            } else {
                session.undo(before)
            }
        };
        if !follows {
            self.edit(ctx, restore);
        } else if let Some(workspace) = &mut self.workspace {
            // A new graph would end the take, so the running one takes the new values.
            match restore(&mut workspace.session) {
                Ok(_) => {
                    self.playback.hold_mix(step.faders);
                    self.revision_changed_for_graph(ctx, GraphChange::PreserveRender);
                }
                Err(error) => self.error("Could not edit project", error),
            }
        }
        if let (Phase::Capturing(capture), Some(workspace)) =
            (&mut self.recording.phase, &self.workspace)
            && workspace.session.stamp() != before
        {
            capture.follow_history(&workspace.session);
            self.report_history_step(redo, true);
        }
        true
    }
}
