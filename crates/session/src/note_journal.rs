// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::sync::Arc;

use ndms_project::{NoteSpanReader, NoteStartValue, NoteStarts, ProjectDocument};

use crate::command::note_moves;
use crate::edit::{source_id, validate_span};
use crate::identity::{ClipPosition, Identities, items};
use crate::{Command, NoteId, SessionError};

#[derive(Debug)]
pub(crate) enum Saved {
    Unsaved,
    FirstNoteChange(Arc<NoteStarts>),
    NoteChanges(BTreeMap<(usize, usize), SavedNotes>),
    Document(Arc<ProjectDocument>),
}

#[derive(Debug)]
pub(crate) struct SavedNotes {
    starts: Vec<Option<NoteStartValue>>,
    count: usize,
}

impl Saved {
    pub fn current() -> Self {
        Self::NoteChanges(BTreeMap::new())
    }

    pub fn is_dirty(&self, document: &Arc<ProjectDocument>) -> bool {
        match self {
            Self::Unsaved | Self::FirstNoteChange(_) => true,
            Self::NoteChanges(changed) => !changed.is_empty(),
            Self::Document(saved) => {
                !Arc::ptr_eq(document, saved)
                    && (document.manifest() != saved.manifest()
                        || !document.same_script_edits(saved)
                        || !document.same_track_sidecars(saved))
            }
        }
    }

    pub fn captures(&self, patch: &Arc<NoteStarts>) -> bool {
        matches!(self, Self::FirstNoteChange(saved) if Arc::ptr_eq(saved, patch))
    }

    fn note_preimages(&mut self, document: &ProjectDocument) {
        let Self::FirstNoteChange(patch) = self else {
            return;
        };
        let (track, clip) = patch.clip_position();
        let notes = items(&document.manifest()["tracks"][track]["midiClips"][clip]["notes"]);
        let mut starts = vec![None; notes.len()];
        for (index, value) in patch.preimages() {
            starts[*index] = Some(value.clone());
        }
        *self = Self::NoteChanges(BTreeMap::from([(
            (track, clip),
            SavedNotes {
                starts,
                count: patch.preimages().len(),
            },
        )]));
    }

    pub fn consolidate(&mut self, document: &Arc<ProjectDocument>) -> Result<(), SessionError> {
        if let Self::FirstNoteChange(patch) = self {
            let mut saved = document.as_ref().clone();
            saved.exchange_note_starts(&mut patch.as_ref().clone())?;
            *self = Self::Document(Arc::new(saved));
            return Ok(());
        }
        let Self::NoteChanges(changed) = self else {
            return Ok(());
        };
        if changed.is_empty() {
            *self = Self::Document(document.clone());
            return Ok(());
        }
        let mut saved = document.as_ref().clone();
        for (&(track, clip), original) in changed {
            let values = original
                .starts
                .iter()
                .enumerate()
                .filter_map(|(index, value)| value.clone().map(|value| (index, value)))
                .collect();
            saved.exchange_note_starts(&mut NoteStarts::from_preimages(track, clip, values))?;
        }
        *self = Self::Document(Arc::new(saved));
        Ok(())
    }

    pub fn updated(&mut self, document: &ProjectDocument, delta: &Arc<NoteStarts>) {
        if matches!(self, Self::NoteChanges(changed) if changed.is_empty()) {
            *self = Self::FirstNoteChange(delta.clone());
            return;
        }
        self.note_preimages(document);
        let Self::NoteChanges(changed) = self else {
            return;
        };
        let key = delta.clip_position();
        let (track, clip) = key;
        let notes = items(&document.manifest()["tracks"][track]["midiClips"][clip]["notes"]);
        let clip = changed.entry(key).or_insert_with(|| SavedNotes {
            starts: vec![None; notes.len()],
            count: 0,
        });
        for (index, previous) in delta.preimages() {
            let before = &mut clip.starts[*index];
            match before {
                Some(old) if old.matches(notes[*index].get("start")) => {
                    *before = None;
                    clip.count -= 1;
                }
                None => {
                    *before = Some(previous.clone());
                    clip.count += 1;
                }
                _ => {}
            }
        }
        if clip.count == 0 {
            changed.remove(&key);
        }
    }
}

pub(crate) struct PlannedStarts {
    pub track: usize,
    pub clip: usize,
    pub values: Vec<(usize, f64)>,
}

/// Return None for other command types, multiple clips, linked clips or duplicate targets.
/// Those operations keep their ordered, existing snapshot transaction path.
pub(crate) fn plan(
    document: &ProjectDocument,
    ids: &Identities,
    commands: &[Command],
) -> Option<PlannedStarts> {
    let mut moves = note_moves(commands).peekable();
    let (note, _) = (*moves.peek()?)?;
    let (position, index) = ids.note_position(note)?;
    let capacity = match commands {
        [Command::MoveNotes { moves }] => moves.len(),
        _ => commands.len(),
    };
    let ClipPosition {
        track,
        index: clip_index,
        ..
    } = position;
    let clip = &document.manifest()["tracks"][track]["midiClips"][clip_index];
    if !matches!(source_id(clip), Ok(None)) {
        return None;
    }
    let ids = &ids.clip(position).notes;
    let values = if let Some(geometry) = document.cached_arrangement_midi_notes(track, clip_index) {
        plan_starts(ids, index, moves, capacity, |index| {
            let row = geometry.get(index)?;
            Some((row.start, row.length?))
        })
    } else {
        let notes = items(&clip["notes"]);
        let mut raw_spans = NoteSpanReader::default();
        plan_starts(ids, index, moves, capacity, |index| {
            let note = notes.get(index)?;
            if !note.is_object() {
                return None;
            }
            let (start, length) = raw_spans.read(note);
            Some((start, length?))
        })
    }?;
    Some(PlannedStarts {
        track,
        clip: clip_index,
        values,
    })
}

fn plan_starts(
    ids: &[NoteId],
    mut next: usize,
    moves: impl Iterator<Item = Option<(NoteId, f64)>>,
    capacity: usize,
    mut span: impl FnMut(usize) -> Option<(Option<f64>, f64)>,
) -> Option<Vec<(usize, f64)>> {
    let mut values = Vec::with_capacity(capacity);
    let mut unchanged = Vec::new();
    let mut ascending = true;
    for step in moves {
        let (note, start) = step?;
        let index = if ids.get(next) == Some(&note) {
            next
        } else {
            let found = ids.binary_search(&note).ok()?;
            ascending &= found >= next;
            found
        };
        next = index + 1;
        // Defer errors to the general path if the batch might contain other command kinds.
        let (before, length) = span(index)?;
        if validate_span(start, length).is_err() {
            return None;
        }
        if before == Some(start) {
            unchanged.push(index);
        } else {
            values.push((index, start));
        }
    }
    if !ascending {
        values.sort_unstable_by_key(|(index, _)| *index);
        unchanged.sort_unstable();
        if values.windows(2).any(|pair| pair[0].0 == pair[1].0)
            || unchanged.windows(2).any(|pair| pair[0] == pair[1])
            || unchanged.iter().any(|index| {
                values
                    .binary_search_by_key(index, |(index, _)| *index)
                    .is_ok()
            })
        {
            return None;
        }
    }
    Some(values)
}
