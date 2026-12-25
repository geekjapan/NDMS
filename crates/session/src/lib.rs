// SPDX-License-Identifier: AGPL-3.0-only

mod assets;
mod command;
mod edit;
mod identity;
mod routing;

pub use command::{ClipKind, Command, ExpressionDimension, TrackKind};
pub use identity::{ClipId, NoteId, TrackId};

use std::collections::VecDeque;
use std::sync::Arc;

use identity::{Identities, next_id};
use ndms_project::{ProjectDocument, ProjectError};
use serde::{Deserialize, Serialize};
use thiserror::Error;

const UNDO_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stamp {
    pub generation: u64,
    pub revision: u64,
}

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("stale session stamp: expected {expected:?}, current {current:?}")]
    Stale { expected: Stamp, current: Stamp },
    #[error("track {0:?} is not in this session")]
    UnknownTrack(TrackId),
    #[error("clip {0:?} is not in this session")]
    UnknownClip(ClipId),
    #[error("note {0:?} is not in this session")]
    UnknownNote(NoteId),
    #[error("invalid edit: {0}")]
    InvalidEdit(&'static str),
    #[error("cannot edit malformed project field {0}")]
    MalformedField(&'static str),
    #[error("no edit to undo")]
    NoUndo,
    #[error("no edit to redo")]
    NoRedo,
    #[error("session revision space exhausted")]
    RevisionExhausted,
    #[error("saved project does not match the current project")]
    SavedDocumentMismatch,
    #[error(transparent)]
    Project(#[from] ProjectError),
}

#[derive(Debug)]
pub struct ProjectSession {
    current: Snapshot,
    stamp: Stamp,
    saved: Arc<ProjectDocument>,
    undo: VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
}

#[derive(Clone, Debug)]
struct Snapshot {
    document: Arc<ProjectDocument>,
    ids: Arc<Identities>,
}

/// A candidate edit derived from a committed revision. Drop it to cancel.
#[derive(Debug)]
pub struct EditPreview {
    stamp: Stamp,
    snapshot: Snapshot,
}

impl EditPreview {
    pub fn document(&self) -> &ProjectDocument {
        &self.snapshot.document
    }

    pub fn stamp(&self) -> Stamp {
        self.stamp
    }
}

impl ProjectSession {
    pub fn new(document: ProjectDocument) -> Self {
        let current = Snapshot {
            ids: Arc::new(Identities::new(document.manifest())),
            document: Arc::new(document),
        };
        Self {
            saved: current.document.clone(),
            current,
            stamp: Stamp {
                generation: next_id(),
                revision: 0,
            },
            undo: VecDeque::new(),
            redo: Vec::new(),
        }
    }

    pub fn document(&self) -> &ProjectDocument {
        &self.current.document
    }

    pub fn stamp(&self) -> Stamp {
        self.stamp
    }

    pub fn track_id(&self, index: usize) -> Option<TrackId> {
        Some(self.current.ids.0.get(index)?.id)
    }

    pub fn track_index(&self, track: TrackId) -> Option<usize> {
        self.current.ids.track_index(track)
    }

    pub fn clip_id(&self, track: TrackId, kind: ClipKind, index: usize) -> Option<ClipId> {
        let track = self.track_index(track)?;
        Some(self.current.ids.0[track].clips(kind).get(index)?.id)
    }

    pub fn note_id(&self, clip: ClipId, index: usize) -> Option<NoteId> {
        let position = self.current.ids.clip_position(clip)?;
        self.current.ids.clip(position).notes.get(index).copied()
    }

    pub fn replace(&mut self, document: ProjectDocument) {
        *self = Self::new(document);
    }

    pub fn is_dirty(&self) -> bool {
        !Arc::ptr_eq(&self.current.document, &self.saved)
            && self.document().manifest() != self.saved.manifest()
    }

    pub fn mark_saved(&mut self) {
        self.saved = self.current.document.clone();
    }

    /// Rebase retained revisions after a successful Save As of the current project.
    pub fn mark_saved_as(&mut self, document: ProjectDocument) -> Result<(), SessionError> {
        let revision = self.next_revision()?;
        let rebase = assets::Rebase::new(self.document(), document)?;
        let map = |snapshot: &Snapshot| -> Result<Snapshot, SessionError> {
            Ok(Snapshot {
                document: Arc::new(rebase.apply(&snapshot.document)?),
                ids: snapshot.ids.clone(),
            })
        };
        let undo = self.undo.iter().map(map).collect::<Result<_, _>>()?;
        let redo = self.redo.iter().map(map).collect::<Result<_, _>>()?;
        self.undo = undo;
        self.redo = redo;
        self.current.document = Arc::new(rebase.finish());
        self.mark_saved();
        self.stamp.revision = revision;
        Ok(())
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Preview a batch against the committed snapshot. Each update starts from that snapshot.
    pub fn preview(
        &self,
        expected: Stamp,
        commands: &[Command],
    ) -> Result<EditPreview, SessionError> {
        self.check_stamp(expected)?;
        let snapshot = if commands.is_empty() {
            self.current.clone()
        } else {
            let mut candidate = edit::Candidate::new(self.document(), &self.current.ids);
            for command in commands {
                candidate.apply(command)?;
            }
            let (manifest, ids) = candidate.finish();
            if &manifest == self.document().manifest() && ids == *self.current.ids {
                self.current.clone()
            } else {
                Snapshot {
                    document: Arc::new(self.document().with_manifest(manifest)?),
                    ids: Arc::new(ids),
                }
            }
        };
        Ok(EditPreview {
            stamp: expected,
            snapshot,
        })
    }

    pub fn commit_preview(&mut self, preview: EditPreview) -> Result<Stamp, SessionError> {
        self.check_stamp(preview.stamp)?;
        if Arc::ptr_eq(&preview.snapshot.document, &self.current.document) {
            return Ok(self.stamp);
        }
        let revision = self.next_revision()?;
        self.undo
            .push_back(std::mem::replace(&mut self.current, preview.snapshot));
        if self.undo.len() > UNDO_LIMIT {
            self.undo.pop_front();
        }
        self.redo.clear();
        self.stamp.revision = revision;
        Ok(self.stamp)
    }

    pub fn apply(&mut self, expected: Stamp, commands: &[Command]) -> Result<Stamp, SessionError> {
        let preview = self.preview(expected, commands)?;
        self.commit_preview(preview)
    }

    pub fn undo(&mut self, expected: Stamp) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let revision = self.next_revision()?;
        let previous = self.undo.pop_back().ok_or(SessionError::NoUndo)?;
        self.redo
            .push(std::mem::replace(&mut self.current, previous));
        self.stamp.revision = revision;
        Ok(self.stamp)
    }

    pub fn redo(&mut self, expected: Stamp) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let revision = self.next_revision()?;
        let next = self.redo.pop().ok_or(SessionError::NoRedo)?;
        self.undo
            .push_back(std::mem::replace(&mut self.current, next));
        self.stamp.revision = revision;
        Ok(self.stamp)
    }

    fn check_stamp(&self, expected: Stamp) -> Result<(), SessionError> {
        if expected == self.stamp {
            Ok(())
        } else {
            Err(SessionError::Stale {
                expected,
                current: self.stamp,
            })
        }
    }

    fn next_revision(&self) -> Result<u64, SessionError> {
        self.stamp
            .revision
            .checked_add(1)
            .ok_or(SessionError::RevisionExhausted)
    }
}
