// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ClipTransfer.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{ClipId, ClipSnapshot, Command, ProjectSession, TrackId};

pub(crate) const PASTE_MISMATCH: &str =
    "Paste a MIDI clip onto an instrument track, or an audio clip onto an audio track.";

/// The clip clipboard of the Arrangement and the Session view. The last copy or cut in
/// either view is what both of them paste.
#[derive(Default)]
pub(crate) struct ClipTransfer {
    /// Copied in the Arrangement: snapshots, so a cut or deleted source still pastes.
    pub(crate) block: Vec<BlockClip>,
    pub(crate) range: bool,
    /// Copied in the Session view, after `block`.
    slot: Option<CopiedSlot>,
}

pub(crate) struct BlockClip {
    pub(crate) source: Option<ClipId>,
    pub(crate) snapshot: ClipSnapshot,
    pub(crate) row_offset: usize,
    pub(crate) beat_offset: f64,
}

/// A reference to a slot. A cut moves the slot when it is pasted.
#[derive(Clone, Copy)]
pub(crate) struct CopiedSlot {
    pub(crate) track: TrackId,
    pub(crate) scene: usize,
    clip: ClipId,
    pub(crate) cut: bool,
}

impl ClipTransfer {
    pub(crate) fn take_block(&mut self, block: Vec<BlockClip>, range: bool) {
        *self = Self {
            block,
            range,
            slot: None,
        };
    }

    pub(crate) fn take_slot(
        &mut self,
        session: &ProjectSession,
        (track, scene): (TrackId, usize),
        cut: bool,
    ) {
        self.slot = session
            .session_clip_id(track, scene)
            .map(|clip| CopiedSlot {
                track,
                scene,
                clip,
                cut,
            });
    }

    /// Whether Paste takes a slot, which may have changed since.
    pub(crate) fn holds_slot(&self) -> bool {
        self.slot.is_some()
    }

    pub(crate) fn holds_block(&self) -> bool {
        self.slot.is_none() && !self.block.is_empty()
    }

    /// The copied slot while it still holds the copied clip.
    pub(crate) fn slot(&self, session: &ProjectSession) -> Option<CopiedSlot> {
        self.slot
            .filter(|slot| session.session_clip_id(slot.track, slot.scene) == Some(slot.clip))
    }

    /// After a cut slot was pasted into another one, Paste copies it from there.
    pub(crate) fn follow_moved_slot(&mut self, session: &ProjectSession, commands: &[Command]) {
        if let Some(Command::CopySessionSlot {
            source_track,
            source_scene,
            track,
            scene,
            move_slot: true,
        }) = commands.last()
            && self
                .slot
                .is_some_and(|slot| (slot.track, slot.scene) == (*source_track, *source_scene))
        {
            self.take_slot(session, (*track, *scene), false);
        }
    }
}

#[cfg(test)]
mod tests;
