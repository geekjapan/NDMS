// SPDX-License-Identifier: AGPL-3.0-only

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::ClipKind;

pub(crate) fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("session identity space exhausted")
}

macro_rules! identity {
    ($type:ident) => {
        #[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
        #[serde(transparent)]
        pub struct $type(u64);

        impl $type {
            pub(crate) fn new() -> Self {
                Self(next_id())
            }
        }
    };
}

identity!(TrackId);
identity!(ClipId);
identity!(NoteId);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Identities(pub Vec<TrackIdentity>);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TrackIdentity {
    pub id: TrackId,
    pub midi: Vec<ClipIdentity>,
    pub audio: Vec<ClipIdentity>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ClipIdentity {
    pub id: ClipId,
    pub notes: Vec<NoteId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ClipPosition {
    pub track: usize,
    pub kind: ClipKind,
    pub index: usize,
}

impl Identities {
    pub fn new(manifest: &Value) -> Self {
        Self(
            items(&manifest["tracks"])
                .iter()
                .map(TrackIdentity::from_track)
                .collect(),
        )
    }

    pub fn track_index(&self, id: TrackId) -> Option<usize> {
        self.0.iter().position(|track| track.id == id)
    }

    pub fn clip_position(&self, id: ClipId) -> Option<ClipPosition> {
        for (track, identity) in self.0.iter().enumerate() {
            for kind in [ClipKind::Midi, ClipKind::Audio] {
                if let Some(index) = identity.clips(kind).iter().position(|clip| clip.id == id) {
                    return Some(ClipPosition { track, kind, index });
                }
            }
        }
        None
    }

    pub fn note_position(&self, id: NoteId) -> Option<(ClipPosition, usize)> {
        for (track, identity) in self.0.iter().enumerate() {
            for (index, clip) in identity.midi.iter().enumerate() {
                if let Some(note) = clip.notes.iter().position(|note| *note == id) {
                    return Some((
                        ClipPosition {
                            track,
                            kind: ClipKind::Midi,
                            index,
                        },
                        note,
                    ));
                }
            }
        }
        None
    }

    pub fn clip(&self, position: ClipPosition) -> &ClipIdentity {
        &self.0[position.track].clips(position.kind)[position.index]
    }

    pub fn clip_mut(&mut self, position: ClipPosition) -> &mut ClipIdentity {
        &mut self.0[position.track].clips_mut(position.kind)[position.index]
    }
}

impl TrackIdentity {
    pub fn from_track(track: &Value) -> Self {
        Self {
            id: TrackId::new(),
            midi: items(&track["midiClips"])
                .iter()
                .map(ClipIdentity::from_clip)
                .collect(),
            audio: items(&track["audioClips"])
                .iter()
                .map(ClipIdentity::from_clip)
                .collect(),
        }
    }

    pub fn clips(&self, kind: ClipKind) -> &[ClipIdentity] {
        match kind {
            ClipKind::Midi => &self.midi,
            ClipKind::Audio => &self.audio,
        }
    }

    pub fn clips_mut(&mut self, kind: ClipKind) -> &mut Vec<ClipIdentity> {
        match kind {
            ClipKind::Midi => &mut self.midi,
            ClipKind::Audio => &mut self.audio,
        }
    }
}

impl ClipIdentity {
    pub fn from_clip(clip: &Value) -> Self {
        Self {
            id: ClipId::new(),
            notes: items(&clip["notes"])
                .iter()
                .map(|_| NoteId::new())
                .collect(),
        }
    }
}

pub(crate) fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}
