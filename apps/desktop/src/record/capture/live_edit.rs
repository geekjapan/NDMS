// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 publishes an edit without touching the recorder (EngineLifecycle.cpp:462). Every
// lane of the take holds a track ID (RecordingTypes.h:84).

use ndms_session::{ProjectSession, TrackId};

use super::{Capture, GraphStamp};

/// The track orders of edited graphs, as indices of the take's own tracks.
#[derive(Default)]
pub(super) struct LiveEdits {
    /// Edited revisions that the callback has not reached, oldest first.
    published: Vec<(u64, Vec<usize>)>,
    /// The graph that Session events refer to now, once it is not the one the take started on.
    heard: Option<Vec<usize>>,
    /// Initial track index in `origin.tracks` for each audio lane of this take.
    pub(super) audio_lanes: Vec<usize>,
    /// Audio lane indices already finalized and landed mid-take when their track was disarmed.
    pub(super) disarmed_audio: Vec<usize>,
}

impl LiveEdits {
    pub(super) fn with_audio_lanes(audio_lanes: Vec<usize>) -> Self {
        Self {
            audio_lanes,
            ..Self::default()
        }
    }

    pub(super) fn has_open_audio(&self) -> bool {
        (0..self.audio_lanes.len()).any(|lane| !self.disarmed_audio.contains(&lane))
    }

    pub(super) fn take_track(&self, track: usize) -> usize {
        match &self.heard {
            Some(order) => order[track],
            None => track,
        }
    }
}

impl Capture {
    /// Whether this slot take has started and can continue on an edited project.
    pub(in crate::record) fn slot_takes_edits(&self) -> bool {
        !self.stopping() && self.report.problem.is_none() && !self.before_start()
    }

    /// Continue on the committed project, or return false if this take cannot.
    pub(in crate::record) fn follow_project(&mut self, project: &ProjectSession) -> bool {
        if self.origin.stamp != project.stamp() {
            if !self.origin.same_clock(project) {
                return false;
            }
            self.follow_edit(project);
        }
        true
    }

    /// Continue the take on the edited project. Its tempo and loop region must be the same.
    pub(in crate::record) fn follow_edit(&mut self, project: &ProjectSession) {
        self.origin.follow(project);
        self.tempo.followed = true;
        if self.session.is_some() {
            let order = self.origin.take_order(project);
            (self.edits.published).push((self.origin.stamp.revision, order));
        }
    }

    /// The callback moved the take to `next`. Later events use the tracks of that graph.
    pub(super) fn reach_edit(&mut self, next: GraphStamp) {
        let count =
            (self.edits.published).partition_point(|(revision, _)| *revision <= next.revision);
        if let Some((_, order)) = self.edits.published.drain(..count).next_back() {
            self.edits.heard = Some(order);
        }
    }

    /// The take's index for a track of the graph that is playing.
    pub(super) fn take_track(&self, track: usize) -> usize {
        match &self.edits.heard {
            Some(order) => order[track],
            None => track,
        }
    }

    /// The project track that one of the take's tracks belongs to, unless it was deleted.
    pub(super) fn project_track(&self, project: &ProjectSession, track: usize) -> Option<usize> {
        project.track_index(self.track_id(track)?)
    }

    pub(super) fn track_id(&self, track: usize) -> Option<TrackId> {
        self.origin.tracks.get(track).copied()
    }
}
