// SPDX-License-Identifier: AGPL-3.0-only
// Per-target mix gestures adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::sync::Arc;

use serde_json::Value;

use crate::{
    AutomationTarget, Command, History, ManualTarget, ProjectSession, SessionError, Snapshot,
    Stamp, TrackId, UNDO_LIMIT,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fader {
    Track(TrackId),
    Master,
}

impl Fader {
    fn automation(self) -> AutomationTarget {
        match self {
            Self::Track(track) => AutomationTarget::Volume { track },
            Self::Master => AutomationTarget::MasterVolume,
        }
    }

    fn path(self, snapshot: &Snapshot) -> Result<(Option<usize>, &'static str), SessionError> {
        Ok(match self {
            Self::Track(track) => (
                Some(
                    snapshot
                        .ids
                        .track_index(track)
                        .ok_or(SessionError::UnknownTrack(track))?,
                ),
                "volume",
            ),
            Self::Master => (None, "masterVolume"),
        })
    }

    fn value(self, snapshot: &Snapshot) -> Result<Option<&Value>, SessionError> {
        let (track, key) = self.path(snapshot)?;
        let manifest = snapshot.document.manifest();
        Ok(track
            .map_or(&manifest["transport"], |index| &manifest["tracks"][index])
            .get(key))
    }

    fn replace(self, snapshot: &Snapshot, value: Option<&Value>) -> Result<Snapshot, SessionError> {
        let (track, key) = self.path(snapshot)?;
        let mut manifest = snapshot.document.manifest().clone();
        let node = match track {
            Some(index) => &mut manifest["tracks"][index],
            None => &mut manifest["transport"],
        };
        let object = crate::edit::object(node, key)?;
        if let Some(value) = value {
            object.insert(key.into(), value.clone());
        } else {
            object.remove(key);
        }
        Ok(Snapshot {
            document: Arc::new(snapshot.document.with_same_audio_order(manifest)?),
            ids: snapshot.ids.clone(),
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct FaderHistory {
    target: Fader,
    previous: Option<Value>,
    last_move: Option<(Stamp, Option<Value>)>,
}

impl FaderHistory {
    pub(super) fn is_open(&self) -> bool {
        self.last_move.is_some()
    }

    pub(super) fn restore(&self, snapshot: &Snapshot) -> Result<Snapshot, SessionError> {
        self.target.replace(snapshot, self.previous.as_ref())
    }

    pub(super) fn exchange(&mut self, snapshot: &mut Snapshot) -> Result<(), SessionError> {
        let previous = self.target.value(snapshot)?.cloned();
        *snapshot = self.restore(snapshot)?;
        self.previous = previous;
        self.last_move = None;
        Ok(())
    }
}

impl ProjectSession {
    /// Close faders no longer held by the originating surface movement.
    pub fn finish_manual_faders(&mut self, mut held: impl FnMut(AutomationTarget, Stamp) -> bool) {
        let mut closed = false;
        for entry in &mut self.undo {
            if let History::Fader(edit) = entry
                && let Some((stamp, _)) = edit.last_move.as_ref()
                && !held(edit.target.automation(), *stamp)
            {
                edit.last_move = None;
                closed = true;
            }
        }
        if closed {
            History::trim(&mut self.undo, UNDO_LIMIT);
            self.redo.clear();
        }
    }

    /// Each touched fader keeps its own undo step while its gain is unchanged by other edits.
    pub fn apply_manual_fader(
        &mut self,
        expected: Stamp,
        command: &Command,
        previous: Option<Stamp>,
    ) -> Result<Stamp, SessionError> {
        let (target, automation) = match *command {
            Command::SetVolume { track, .. } => {
                (Fader::Track(track), Some(ManualTarget::Volume(track)))
            }
            Command::SetMasterVolume { .. } => (Fader::Master, None),
            _ => return Err(SessionError::InvalidEdit("expected a volume fader move")),
        };
        let mut preview = self.preview(expected, std::slice::from_ref(command))?;
        let before = target.value(&self.current)?.cloned();
        let continuing = previous.and_then(|stamp| {
            self.undo
                .iter()
                .rposition(|entry| match entry {
                    History::Fader(edit) => edit.target == target,
                    History::Snapshot(snapshot, ..) => {
                        target.value(snapshot).ok() != Some(before.as_ref())
                    }
                    History::NoteStarts(_) => false,
                })
                .filter(|&index| match &self.undo[index] {
                    History::Fader(edit) => edit
                        .last_move
                        .as_ref()
                        .is_some_and(|(last, value)| *last == stamp && value == &before),
                    _ => false,
                })
        });
        let mut after = target.value(&preview.snapshot)?.cloned();
        let mut updates = Vec::new();
        let mut returned_to_start = false;
        if let Some(index) = continuing
            && let History::Fader(edit) = &self.undo[index]
            && after != before
        {
            let gain = |value: Option<&Value>| value.and_then(Value::as_f64).unwrap_or(1.0);
            returned_to_start = gain(after.as_ref()) == gain(edit.previous.as_ref());
            if returned_to_start && after != edit.previous {
                after = edit.previous.clone();
                preview.snapshot = target.replace(&preview.snapshot, after.as_ref())?;
            }
            // Snapshots newer than this gesture must retain its latest gain on an unrelated undo.
            for (index, entry) in self.undo.iter().enumerate().skip(index + 1) {
                if let History::Snapshot(snapshot, ..) = entry {
                    updates.push((index, target.replace(snapshot, after.as_ref())?));
                }
            }
        }

        let stamp = self.apply_with_overrides(expected, automation.into_iter(), |session| {
            session.commit_preview_with_history(preview, true)
        })?;
        for (index, snapshot) in updates {
            if let History::Snapshot(previous, ..) = &mut self.undo[index] {
                *previous = snapshot;
            }
        }
        if let Some(index) = continuing {
            if returned_to_start {
                self.undo.remove(index);
            } else if stamp != expected
                && let History::Fader(edit) = &mut self.undo[index]
            {
                edit.last_move = Some((stamp, after));
            }
        } else if after != before {
            self.finish_manual_faders(|candidate, _| candidate != target.automation());
            // Two MCU units can hold nine faders each. Bound provisional history even for
            // callers that never report release.
            if self.undo.iter().filter(|entry| entry.open_fader()).count() >= 18
                && let Some(History::Fader(oldest)) =
                    self.undo.iter_mut().find(|entry| entry.open_fader())
            {
                oldest.last_move = None;
                History::trim(&mut self.undo, UNDO_LIMIT);
                self.redo.clear();
            }
            self.undo.push_back(History::Fader(FaderHistory {
                target,
                previous: before,
                last_move: Some((stamp, after)),
            }));
        }
        Ok(stamp)
    }
}

#[cfg(test)]
mod tests {
    use ndms_project::ProjectDocument;
    use serde_json::json;

    use super::*;

    #[test]
    fn zero_net_touches_keep_full_history_and_redo() {
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({ "formatVersion": 39, "tracks": [{"type": 0}]}))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        for i in 0..128 {
            session
                .apply(
                    session.stamp(),
                    &[Command::SetMasterVolume {
                        volume: if i % 2 == 0 { 0.25 } else { 0.5 },
                    }],
                )
                .unwrap();
        }
        let track_move = |value| Command::SetVolume { track, value };
        let master_move = |volume| Command::SetMasterVolume { volume };
        let first = session
            .apply_manual_fader(session.stamp(), &track_move(0.25), None)
            .unwrap();
        let second = session
            .apply_manual_fader(session.stamp(), &master_move(0.75), None)
            .unwrap();
        session
            .apply_manual_fader(session.stamp(), &track_move(1.0), Some(first))
            .unwrap();
        session
            .apply_manual_fader(session.stamp(), &master_move(0.5), Some(second))
            .unwrap();

        for _ in 0..128 {
            session.undo(session.stamp()).unwrap();
        }
        assert!(!session.can_undo());
        assert_eq!(
            session.document().manifest()["transport"]["masterVolume"],
            1.0
        );
        let first = session
            .apply_manual_fader(session.stamp(), &track_move(0.25), None)
            .unwrap();
        assert!(!session.can_redo());
        session
            .apply_manual_fader(session.stamp(), &track_move(1.0), Some(first))
            .unwrap();
        assert!(session.can_redo());
        for _ in 0..128 {
            session.redo(session.stamp()).unwrap();
        }
        assert_eq!(
            session.document().manifest()["transport"]["masterVolume"],
            0.5
        );
        assert!(!session.can_redo());
    }

    #[test]
    fn fader_history_keeps_unrelated_entries_and_preserves_missing_gain() {
        let document = ProjectDocument::new()
            .with_manifest(json!({ "formatVersion": 39, "tracks": [{"type": 0}]}))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let first = session
            .apply_manual_fader(
                session.stamp(),
                &Command::SetVolume { track, value: 0.25 },
                None,
            )
            .unwrap();
        session
            .apply_manual_fader(
                session.stamp(),
                &Command::SetMasterVolume { volume: 0.5 },
                None,
            )
            .unwrap();
        session
            .apply_manual_fader(
                session.stamp(),
                &Command::SetVolume { track, value: 1.0 },
                Some(first),
            )
            .unwrap();
        session.undo(session.stamp()).unwrap();
        assert!(
            session.document().manifest()["tracks"][0]
                .get("volume")
                .is_none()
        );
        assert_eq!(
            session.document().manifest()["transport"]["masterVolume"],
            1.0
        );
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(
            session.document().manifest()["transport"]["masterVolume"],
            0.5
        );
    }

    #[test]
    fn fader_history_keeps_same_target_edits_and_bounds_distinct_touches() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let apply = |session: &mut ProjectSession, volume, previous| {
            session
                .apply_manual_fader(
                    session.stamp(),
                    &Command::SetMasterVolume { volume },
                    previous,
                )
                .unwrap()
        };
        let initial = apply(&mut session, 0.25, None);
        session
            .apply(session.stamp(), &[Command::SetMasterVolume { volume: 0.5 }])
            .unwrap();
        apply(&mut session, 0.75, Some(initial));
        for volume in [0.5, 0.25, 1.0] {
            session.undo(session.stamp()).unwrap();
            assert_eq!(
                session.document().manifest()["transport"]["masterVolume"],
                volume
            );
        }
        for index in 0..130 {
            apply(&mut session, if index % 2 == 0 { 0.25 } else { 0.5 }, None);
        }
        for _ in 0..128 {
            session.undo(session.stamp()).unwrap();
        }
        assert!(!session.can_undo());
        assert_eq!(
            session.document().manifest()["transport"]["masterVolume"],
            0.5
        );
    }
}
