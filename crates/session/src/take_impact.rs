// SPDX-License-Identifier: AGPL-3.0-only

//! What an edit changes under a running recording.
//!
//! Nota ea4778c2 records through every edit (MainWindow.Commands.cs 52-74). A take here fixes its
//! clock, loop region and inputs when it starts, so an edit of those has to be known beforehand.

use std::collections::{BTreeMap, BTreeSet};

use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::Value;

use crate::identity::items;
use crate::session_take::clip_beats;
use crate::{ClipId, Command, MidiInputRouting, ProjectSession, SessionError, Snapshot, TrackId};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TakeImpact {
    pub tempo: bool,
    /// The tempo comes from a lane, before or after the edit.
    pub tempo_lane: bool,
    pub loop_region: bool,
    /// Session rows moved, so that a playing slot is on another one.
    pub scenes: bool,
    /// A track of both projects takes its recording from elsewhere.
    pub inputs: bool,
    /// Session slots that hold something else after the edit: another clip, another length, a
    /// clip where none was, or none where one was. A take records into its slot as it found it.
    pub changed_slots: Vec<(TrackId, usize)>,
}

impl TakeImpact {
    fn between(old: &Snapshot, new: &Snapshot) -> Self {
        let [before, after] = [old, new].map(|snapshot| snapshot.document.manifest());
        let [old_tempo, new_tempo] =
            [old, new].map(|snapshot| TempoMap::from_manifest(snapshot.document.manifest()).ok());
        let changed = |key: &str| before["transport"][key] != after["transport"][key];
        Self {
            tempo: changed("bpm") || old_tempo != new_tempo,
            tempo_lane: [old_tempo, new_tempo]
                .iter()
                .flatten()
                .any(TempoMap::has_tempo_lane),
            loop_region: ["loopOn", "loopStart", "loopEnd"].into_iter().any(changed),
            scenes: before["sceneCount"] != after["sceneCount"],
            inputs: inputs_changed(old, new),
            changed_slots: changed_slots(old, new),
        }
    }
}

/// A take ends with its track, so the slots of a deleted track do not count.
fn changed_slots(old: &Snapshot, new: &Snapshot) -> Vec<(TrackId, usize)> {
    let slots = |snapshot: &Snapshot| -> BTreeMap<(TrackId, usize), (ClipId, f64)> {
        let rows = items(&snapshot.document.manifest()["tracks"]);
        (snapshot.ids.0.iter().zip(rows))
            .flat_map(|(ids, row)| {
                let scene = |slot: &Value| slot["scene"].as_u64().unwrap_or(0) as usize;
                (items(&row["sessionSlots"]).iter().zip(&ids.slots))
                    .map(move |(slot, clip)| ((ids.id, scene(slot)), (clip.id, clip_beats(slot))))
            })
            .collect()
    };
    let (before, after) = (slots(old), slots(new));
    let kept = |track| [old, new].map(|side| side.ids.track_index(track).is_some()) == [true; 2];
    (before.keys().chain(after.keys()))
        .filter(|&key| kept(key.0) && before.get(key) != after.get(key))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .copied()
        .collect()
}

/// Whether `commands` put Session rows elsewhere. Rows without clips can trade places without
/// a trace in the slots, so a history step has to remember it.
pub(crate) fn moves_rows(commands: &[Command]) -> bool {
    commands.iter().any(|command| {
        matches!(
            command,
            Command::MoveSessionScene { .. }
                | Command::InsertSessionScene { .. }
                | Command::DeleteSessionScene { .. }
                | Command::DuplicateSessionScene { .. }
                | Command::CaptureSessionScene { .. }
        )
    })
}

fn inputs_changed(old: &Snapshot, new: &Snapshot) -> bool {
    let rows = |document: &ProjectDocument| -> Vec<Value> {
        items(&document.manifest()["tracks"]).to_vec()
    };
    let (old_rows, new_rows) = (rows(&old.document), rows(&new.document));
    // A saved source names its track by position.
    let source = |snapshot: &Snapshot, row: &Value| -> (Option<TrackId>, i64) {
        let saved = row["recordInput"].as_i64().unwrap_or(0);
        let track = usize::try_from(saved - 2)
            .ok()
            .and_then(|index| Some(snapshot.ids.0.get(index)?.id));
        (track, if track.is_some() { 2 } else { saved })
    };
    old.ids.0.iter().zip(&old_rows).any(|(ids, before)| {
        let Some(after) = new.ids.track_index(ids.id).map(|index| &new_rows[index]) else {
            return false;
        };
        let (old_source, new_source) = (source(old, before), source(new, after));
        // Deleting a source, or bringing it back, resets the tracks that record it.
        let lost = [(old_source.0, new), (new_source.0, old)]
            .iter()
            .any(|(track, other)| track.is_some_and(|id| other.ids.track_index(id).is_none()));
        let on = |row: &Value, key: &str| row[key].as_bool().unwrap_or(false);
        on(before, "armed") != on(after, "armed")
            || !lost && (old_source != new_source || on(before, "monitor") != on(after, "monitor"))
            || before["type"] == 1
                && MidiInputRouting::from_track(before) != MidiInputRouting::from_track(after)
    })
}

impl ProjectSession {
    /// How many steps Undo and Redo hold.
    pub fn history_depth(&self) -> (usize, usize) {
        (self.undo.len(), self.redo.len())
    }

    /// What `commands` would change under a running take. The project stays as it is.
    pub fn take_impact(&self, commands: &[Command]) -> Result<TakeImpact, SessionError> {
        let preview = self.preview(self.stamp, commands)?;
        let mut impact = TakeImpact::between(&self.current, &preview.snapshot);
        impact.scenes |= moves_rows(commands);
        Ok(impact)
    }

    /// What the next undo or redo would change under a running take, if there is one.
    pub fn history_take_impact(&self, redo: bool) -> Result<Option<TakeImpact>, SessionError> {
        let entry = if redo {
            self.redo.last().filter(|_| self.can_redo())
        } else {
            self.undo.back()
        };
        let Some(entry) = entry else { return Ok(None) };
        let next = self.restore_piano_folds(&entry.restore(&self.current)?)?;
        let mut impact = TakeImpact::between(&self.current, &next);
        impact.scenes |= entry.moves_rows();
        Ok(Some(impact))
    }
}
