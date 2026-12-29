// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 accepts edits, Undo and Redo while it records (MainWindow.Commands.cs:52-74).

use std::sync::mpsc;

use eframe::egui::Context;

use super::{Finished, Phase};
use crate::Desktop;

impl Desktop {
    /// Keep the running take through the edit that was just committed. An edit that moves its
    /// clock without `Capture::follow_tempo` still ends it.
    pub(crate) fn carry_take_edit(&mut self) {
        let (Phase::Capturing(capture), Some(workspace)) =
            (&mut self.recording.phase, &self.workspace)
        else {
            return;
        };
        if self.recording.active_slot.is_none() && !capture.follow_project(&workspace.session) {
            self.playback.follow_take(None);
        }
    }

    /// Prepare the take again if the project was edited after it stopped.
    pub(super) fn land_on_edited_project(
        &mut self,
        ctx: &Context,
        mut finished: Finished,
    ) -> Option<Finished> {
        let Some(workspace) = &self.workspace else {
            return Some(finished);
        };
        let session = &workspace.session;
        if finished.prepared.is_none()
            || finished.origin.stamp == session.stamp()
            || !finished.origin.same_clock(session)
        {
            return Some(finished);
        }
        finished.origin.follow(session);
        let Phase::Finishing(_, journal) = &self.recording.phase else {
            return Some(finished);
        };
        let journal = journal.clone();
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Ok(take) = &mut finished.recording {
                finished.origin.place_tracks(take);
                finished.prepared = Some(finished.origin.prepare_edit(take));
            }
            let _ = send.send(finished);
            ctx.request_repaint();
        });
        self.recording.phase = Phase::Finishing(receive, journal);
        None
    }
}
