// SPDX-License-Identifier: AGPL-3.0-only
// Undo and Redo during a recording follow Nota's MainWindow.Menu.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::Context;

use super::Phase;
use crate::{Action, Desktop};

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
            || !capture.survives_mixer_history()
            || !capture.belongs_to(before)
            || !matches!(session.history_moves_only_the_mixer(redo), Ok(true))
        {
            return false;
        }
        self.assistant.cancel_turn();
        self.edit(ctx, |session| {
            if redo {
                session.redo(before)
            } else {
                session.undo(before)
            }
        });
        if let (Phase::Capturing(capture), Some(workspace)) =
            (&mut self.recording.phase, &self.workspace)
            && workspace.session.stamp() != before
        {
            capture.follow_history(&workspace.session);
        }
        true
    }
}
