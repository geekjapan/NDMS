// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 accepts edits, Undo and Redo while it records (MainWindow.Commands.cs:52-74).

use std::sync::mpsc;

use eframe::egui::Context;
use ndms_session::{SessionError, TakeImpact};
use ndms_transport::TempoMap;

use super::{Finished, Phase};
use crate::{Action, Desktop, arrangement::ClipClipboardAction, playback::GraphChange};

#[cfg(test)]
#[path = "history_tests.rs"]
mod history_tests;

impl Desktop {
    /// Whether a take is running that edits may change the project under. Takes into Session
    /// slots do so once they all record.
    /// A new graph starts its hosted plug-ins again, which would cut a hole into a take of them.
    pub(crate) fn take_allows_edits(&self) -> bool {
        let restarts = self.playback.plays_hosted_plugins();
        let follows = if self.recording.slot_take_in_progress() {
            self.recording.slots_take_edits()
        } else {
            matches!(&self.recording.phase, Phase::Capturing(capture)
                if !(capture.stopping() || restarts && capture.records_playback()))
        };
        follows
            && self.recording.joining_slot.is_none()
            && self.recording.slot_landings.is_empty()
            && self.recording.retry.is_none()
            && !self.strata_busy()
    }

    /// Whether a recording keeps every panel from editing the project.
    pub(crate) fn recording_locks_panels(&self) -> bool {
        self.recording.busy() && !self.take_allows_edits()
    }

    /// Whether the running take continues through `action`.
    pub(crate) fn take_follows(&self, action: &Action) -> bool {
        if matches!(action, Action::ClipClipboard(ClipClipboardAction::Copy)) {
            return true;
        }
        let Some(workspace) = self.workspace.as_ref().filter(|_| self.take_allows_edits()) else {
            return false;
        };
        let session = &workspace.session;
        let commands = |commands: &[_]| self.take_continues(session.take_impact(commands));
        match action {
            Action::Commands(edit) | Action::ControllerCommands(edit) => commands(edit),
            // The handler reports a panel that shows an older project.
            Action::PanelCommands(stamp, edit) => *stamp != session.stamp() || commands(edit),
            Action::Undo | Action::Redo => {
                let redo = matches!(action, Action::Redo);
                self.take_keeps_automation(session.history_depth(), redo)
                    && (session.history_take_impact(redo).transpose())
                        .is_some_and(|impact| self.take_continues(impact))
            }
            Action::ReenableAutomation => !session.tempo_overridden(),
            Action::ControlAutomation(_, request) => {
                use crate::control_automation::Request;
                match request {
                    Request::Reset(command) | Request::Delete(command) => {
                        commands(std::slice::from_ref(command))
                    }
                    _ => true,
                }
            }
            // These name what is selected. The commands they make come back through this check.
            Action::ClipEdit(..) | Action::SessionEdit(..) | Action::ClipClipboard(_) => true,
            // None of these reaches the clock, the rows or the inputs.
            Action::TrackEdit(..)
            | Action::AddTrack(..)
            | Action::CommitArticulation(_)
            | Action::DeviceEditorEdit(_)
            | Action::MetronomePreset { .. } => true,
            _ => false,
        }
    }

    /// An edit that fails changes nothing, and its handler shows why.
    fn take_continues(&self, impact: Result<TakeImpact, SessionError>) -> bool {
        impact.map_or(true, |impact| {
            !impact.loop_region
                && !impact.scenes
                && !impact.inputs
                && !self.recording.records_into(&impact.changed_slots)
                && (!impact.tempo || !impact.tempo_lane && self.take_follows_tempo())
        })
    }

    fn take_keeps_automation(&self, history: (usize, usize), redo: bool) -> bool {
        // A slot take records no automation of the controls.
        self.recording.slot_take_in_progress()
            || matches!(&self.recording.phase, Phase::Capturing(capture)
                if capture.keeps_automation(history, redo))
    }

    /// Continue the running take on the tempo that was just committed. `before` led until now.
    /// Returns how the graph follows, unless the take does not play through the output.
    pub(crate) fn carry_take_tempo(&mut self, before: TempoMap) -> Option<GraphChange> {
        let workspace = self.workspace.as_ref()?;
        let loss = self.playback.recording_session_loss();
        if self.recording.slot_take_in_progress() {
            (self.recording).slots_follow_tempo(&workspace.session, &before, loss);
            return Some(GraphChange::TakeTempo);
        }
        let Phase::Capturing(capture) = &mut self.recording.phase else {
            return None;
        };
        capture.follow_tempo(&workspace.session, before, None, loss);
        capture.follows_graph().then_some(GraphChange::TakeTempo)
    }

    /// Keep the running take through the edit that was just committed. An edit that moves its
    /// clock without `Capture::follow_tempo` still ends it.
    pub(crate) fn carry_take_edit(&mut self) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        if self.recording.slot_take_in_progress() {
            for track in self.recording.slots_follow_edit(&workspace.session) {
                self.stop_slot_capture(Some(track));
                self.recording.cancel_slot_materialization(track);
            }
        } else if let Phase::Capturing(capture) = &mut self.recording.phase
            && !capture.follow_project(&workspace.session)
        {
            self.playback.leave_take();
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
