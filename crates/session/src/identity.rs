// SPDX-License-Identifier: AGPL-3.0-only

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{ClipKind, DeviceKind, Stamp};

pub(crate) fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("session identity space exhausted")
}

macro_rules! identity {
    ($type:ident) => {
        #[derive(
            Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
        )]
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
identity!(DeviceId);

impl TrackId {
    /// The Master audio chain address. Master is outside the project track list.
    pub const MASTER: Self = Self(0);
}

impl From<TrackId> for u64 {
    fn from(id: TrackId) -> Self {
        id.0
    }
}

impl From<DeviceId> for u64 {
    fn from(id: DeviceId) -> Self {
        id.0
    }
}

/// A track identity available for creation in one specific project revision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TrackReservation {
    pub(crate) stamp: Stamp,
    pub(crate) id: TrackId,
}

impl TrackReservation {
    pub fn id(self) -> TrackId {
        self.id
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Identities(
    pub Vec<TrackIdentity>,
    pub(crate) std::collections::HashMap<DeviceId, crate::rack_edit::hosted::Identities>,
    Vec<DeviceId>,
    pub(crate) crate::rack_edit::children::Layouts,
);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TrackIdentity {
    pub id: TrackId,
    pub midi: Vec<ClipIdentity>,
    pub audio: Vec<ClipIdentity>,
    pub slots: Vec<ClipIdentity>,
    pub audio_devices: Vec<DeviceId>,
    pub midi_devices: Vec<DeviceId>,
    pub instrument: Option<DeviceId>,
    pub instrument_part_layout: u64,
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
    pub session: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DevicePosition {
    pub track: usize,
    pub kind: DeviceKind,
    pub index: usize,
}

impl Identities {
    pub(crate) fn master_audio_device_id(&self, index: usize) -> Option<DeviceId> {
        self.2.get(index).copied()
    }

    pub(crate) fn master_audio_device_index(&self, device: DeviceId) -> Option<usize> {
        self.2.iter().position(|id| *id == device)
    }

    pub(crate) fn master_audio_devices_mut(&mut self) -> &mut Vec<DeviceId> {
        &mut self.2
    }

    pub fn device_position(&self, id: DeviceId) -> Option<DevicePosition> {
        for (track, identity) in self.0.iter().enumerate() {
            for kind in [DeviceKind::Audio, DeviceKind::Midi, DeviceKind::Instrument] {
                if let Some(index) = identity
                    .devices(kind)
                    .iter()
                    .position(|device| *device == id)
                {
                    return Some(DevicePosition { track, kind, index });
                }
            }
        }
        None
    }

    pub fn new(manifest: &Value) -> Self {
        Self(
            items(&manifest["tracks"])
                .iter()
                .map(TrackIdentity::from_track)
                .collect(),
            Default::default(),
            items(&manifest["master"]["devices"])
                .iter()
                .map(|_| DeviceId::new())
                .collect(),
            Default::default(),
        )
    }

    pub(crate) fn same_audio_order(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
            || (self.0.len() == other.0.len()
                && self.0.iter().zip(&other.0).all(|(a, b)| {
                    a.id == b.id
                        && a.audio
                            .iter()
                            .map(|clip| clip.id)
                            .eq(b.audio.iter().map(|clip| clip.id))
                }))
    }

    pub fn track_index(&self, id: TrackId) -> Option<usize> {
        self.0.iter().position(|track| track.id == id)
    }

    pub fn clip_position(&self, id: ClipId) -> Option<ClipPosition> {
        for (track, identity) in self.0.iter().enumerate() {
            for kind in [ClipKind::Midi, ClipKind::Audio] {
                if let Some(index) = identity.clips(kind).iter().position(|clip| clip.id == id) {
                    return Some(ClipPosition {
                        track,
                        kind,
                        index,
                        session: false,
                    });
                }
            }
        }
        None
    }

    pub fn session_clip(
        &self,
        manifest: &Value,
        track: TrackId,
        scene: usize,
    ) -> Option<(ClipPosition, &ClipIdentity)> {
        let track = self.track_index(track)?;
        let slots = items(&manifest["tracks"][track]["sessionSlots"]);
        let mut matches = slots.iter().enumerate().filter(|(_, row)| {
            row.is_object()
                && row["scene"]
                    .as_u64()
                    .or_else(|| row["scene"].is_null().then_some(0))
                    == Some(scene as u64)
        });
        let (index, slot) = matches.next()?;
        let kind = match (manifest["tracks"][track]["type"].as_u64(), &slot["audio"]) {
            (None | Some(0), Value::Object(_)) => ClipKind::Audio,
            (Some(1), Value::Null) => ClipKind::Midi,
            _ => return None,
        };
        if matches.next().is_some() {
            return None;
        }
        Some((
            ClipPosition {
                track,
                kind,
                index,
                session: true,
            },
            self.0[track].slots.get(index)?,
        ))
    }

    pub fn note_position(&self, id: NoteId) -> Option<(ClipPosition, usize)> {
        self.note_position_in(id, false)
    }

    pub fn note_position_in(&self, id: NoteId, session: bool) -> Option<(ClipPosition, usize)> {
        for (track, identity) in self.0.iter().enumerate() {
            let clips = if session {
                &identity.slots
            } else {
                &identity.midi
            };
            for (index, clip) in clips.iter().enumerate() {
                // The note list and the IDs share this ascending identity order.
                if let Ok(note) = clip.notes.binary_search(&id) {
                    return Some((
                        ClipPosition {
                            track,
                            kind: ClipKind::Midi,
                            index,
                            session,
                        },
                        note,
                    ));
                }
            }
        }
        None
    }

    pub fn clip(&self, position: ClipPosition) -> &ClipIdentity {
        let track = &self.0[position.track];
        if position.session {
            &track.slots[position.index]
        } else {
            &track.clips(position.kind)[position.index]
        }
    }

    pub fn clip_mut(&mut self, position: ClipPosition) -> &mut ClipIdentity {
        let track = &mut self.0[position.track];
        if position.session {
            &mut track.slots[position.index]
        } else {
            &mut track.clips_mut(position.kind)[position.index]
        }
    }
}

impl TrackIdentity {
    pub fn devices(&self, kind: DeviceKind) -> &[DeviceId] {
        match kind {
            DeviceKind::Audio => &self.audio_devices,
            DeviceKind::Midi => &self.midi_devices,
            DeviceKind::Instrument => self.instrument.as_slice(),
        }
    }

    pub fn device_chain_mut(&mut self, kind: DeviceKind) -> &mut Vec<DeviceId> {
        match kind {
            DeviceKind::Audio => &mut self.audio_devices,
            DeviceKind::Midi => &mut self.midi_devices,
            DeviceKind::Instrument => unreachable!("instrument has a single slot"),
        }
    }

    pub fn from_track(track: &Value) -> Self {
        Self::with_id(track, TrackId::new())
    }

    pub(crate) fn with_id(track: &Value, id: TrackId) -> Self {
        Self {
            id,
            audio_devices: items(&track["devices"])
                .iter()
                .map(|_| DeviceId::new())
                .collect(),
            midi_devices: items(&track["midiEffects"])
                .iter()
                .map(|_| DeviceId::new())
                .collect(),
            instrument: ((track["instrument"].is_object()
                || track["instrument"].is_null() && track["type"].as_u64() == Some(1))
                && track["instrument"]["kind"].as_i64() != Some(-2))
            .then(DeviceId::new),
            instrument_part_layout: 0,
            midi: items(&track["midiClips"])
                .iter()
                .map(ClipIdentity::from_clip)
                .collect(),
            audio: items(&track["audioClips"])
                .iter()
                .map(ClipIdentity::from_clip)
                .collect(),
            slots: items(&track["sessionSlots"])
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
