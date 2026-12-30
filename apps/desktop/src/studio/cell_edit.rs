// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota SessionView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui;
use ndms_session::{ClipKind, Command, ProjectSession, TrackId};

use super::{
    MAX_SCENES, StudioState,
    authoring::{SlotAddress, Target},
    launcher::ancestors,
    project_tracks, scene_count,
};
use crate::clip_transfer::{ClipTransfer, PASTE_MISMATCH};
use crate::settings::Shortcut::{self, *};

const KEYS: [Shortcut; 7] = [
    Rename,
    EditCopyAcross,
    EditCopy,
    EditCut,
    EditPaste,
    EditDuplicate,
    EditDelete,
];

/// What one of [`KEYS`] changes at `target`. Renaming, copying and cutting change nothing yet.
pub(super) fn commands(
    session: &ProjectSession,
    clipboard: Option<&ClipTransfer>,
    target: Target,
    id: Shortcut,
    beat: f64,
) -> Result<Vec<Command>, &'static str> {
    if id == EditPaste
        && let Some(clipboard) = clipboard.filter(|clipboard| clipboard.holds_block())
    {
        return paste_block(session, clipboard, target, beat);
    }
    match target {
        Target::Slot { track, scene } => {
            slot_commands(session, clipboard, (track, scene), id, beat)
        }
        Target::Scene(scene) => scene_commands(session, scene, id, beat),
        Target::Settings => Err("Select a scene or slot first."),
    }
}

/// Clips copied in the Arrangement: their top track lands on the selected slot's column, or
/// each clip on its own track for a scene. A clip its track cannot hold stays out.
fn paste_block(
    session: &ProjectSession,
    clipboard: &ClipTransfer,
    target: Target,
    playhead: f64,
) -> Result<Vec<Command>, &'static str> {
    let (column, scene) = match target {
        Target::Slot { track, scene } => (session.track_index(track), scene),
        Target::Scene(scene) => (None, scene),
        Target::Settings => return Err("Select a scene or slot first."),
    };
    let clips: Vec<_> = clipboard
        .block
        .iter()
        .filter_map(|clip| {
            let index = match column {
                Some(column) => column + clip.row_offset,
                None => session.track_index(clip.snapshot.source_track())?,
            };
            let kind = match clip.snapshot.kind() {
                ClipKind::Audio => 0,
                ClipKind::Midi => 1,
            };
            let track = project_tracks(session).get(index)?;
            if track["type"].as_u64().unwrap_or(0) != kind {
                return None;
            }
            Some((session.track_id(index)?, clip.snapshot.clone()))
        })
        .collect();
    if clips.is_empty() {
        return Err(PASTE_MISMATCH);
    }
    let bpm = session
        .playing_bpm(playhead)
        .map_err(|_| "The project tempo is invalid.")?;
    Ok(vec![Command::PasteClipsToSession { clips, scene, bpm }])
}

fn slot_commands(
    session: &ProjectSession,
    clipboard: Option<&ClipTransfer>,
    (track, scene): (TrackId, usize),
    id: Shortcut,
    beat: f64,
) -> Result<Vec<Command>, &'static str> {
    let cell = SlotAddress { track, scene };
    if id == EditPaste {
        let slot = clipboard
            .and_then(|clipboard| clipboard.slot(session))
            .ok_or("Copy a clip before pasting.")?;
        let source = SlotAddress {
            track: slot.track,
            scene: slot.scene,
        };
        if source == cell || !accepts(session, source, track) {
            return Err("Paste onto another slot of the same kind of track.");
        }
        return Ok(source.transfer(session, cell, slot.cut));
    }
    if id == EditCopyAcross {
        return copy_across(session, members(session, track), scene, beat)
            .ok_or("Select a Session clip first.");
    }
    if session.session_clip_id(track, scene).is_none() {
        return Err("Select a Session clip first.");
    }
    Ok(match id {
        EditDelete => vec![Command::ClearSessionSlot { track, scene }],
        EditDuplicate => {
            let below = SlotAddress {
                track,
                scene: scene + 1,
            };
            if below.scene >= scene_count(session)
                || session.session_clip_id(track, below.scene).is_some()
            {
                return Err("The slot below is taken.");
            }
            cell.transfer(session, below, false)
        }
        _ => Vec::new(),
    })
}

fn accepts(session: &ProjectSession, source: SlotAddress, track: TrackId) -> bool {
    let kind = |track| {
        session
            .track_index(track)
            .map(|index| project_tracks(session)[index]["type"].as_u64().unwrap_or(0))
    };
    matches!(kind(track), Some(0 | 1)) && kind(source.track) == kind(track)
}

fn scene_commands(
    session: &ProjectSession,
    scene: usize,
    id: Shortcut,
    beat: f64,
) -> Result<Vec<Command>, &'static str> {
    let scenes = scene_count(session);
    match id {
        Rename => Ok(Vec::new()),
        EditCopyAcross => {
            let tracks = (0..project_tracks(session).len())
                .filter_map(|index| session.track_id(index))
                .collect();
            copy_across(session, tracks, scene, beat).ok_or("This scene has no clips.")
        }
        EditDuplicate if scenes < MAX_SCENES => Ok(vec![Command::DuplicateSessionScene { scene }]),
        EditDuplicate => Err("The Session has no room for another scene."),
        EditDelete if scenes > 1 => Ok(vec![Command::DeleteSessionScene { scene }]),
        EditDelete => Err("A Session keeps at least one scene."),
        _ => Err("Select a Session clip first."),
    }
}

/// The tracks a cell stands for: its own, or every track below a group (SessionView.cs:726-732).
fn members(session: &ProjectSession, track: TrackId) -> Vec<TrackId> {
    let tracks = project_tracks(session);
    if session
        .track_index(track)
        .is_none_or(|index| tracks[index]["type"] != 3)
    {
        return vec![track];
    }
    (0..tracks.len())
        .filter(|&child| ancestors(session, tracks, child).contains(&track))
        .filter_map(|child| session.track_id(child))
        .collect()
}

/// Every clip of a scene on these tracks, pasted onto its own track so it never covers
/// an Arrangement clip (SessionView.cs:732-739).
fn copy_across(
    session: &ProjectSession,
    tracks: Vec<TrackId>,
    scene: usize,
    start_beat: f64,
) -> Option<Vec<Command>> {
    let slots: Vec<_> = tracks
        .into_iter()
        .filter(|&track| session.session_clip_id(track, scene).is_some())
        .map(|track| (track, scene, track))
        .collect();
    (!slots.is_empty()).then(|| {
        vec![Command::PasteSessionSlots {
            slots,
            start_beat,
            move_slots: false,
        }]
    })
}

fn focused_cell() -> egui::Id {
    egui::Id::new("session-focused-cell")
}

/// Notes which widget of a Session cell has keyboard focus.
pub(super) fn note_focus(ui: &egui::Ui, widget: egui::Id) {
    ui.data_mut(|data| data.insert_temp(focused_cell(), widget));
}

impl StudioState {
    fn selected_cell(&self, session: &ProjectSession) -> Option<Target> {
        self.session_selection(session)?;
        self.selection.map(|selection| selection.target)
    }

    /// The edit keys the selected cell takes now: none while another control has focus.
    pub(crate) fn edit_keys(
        &self,
        ctx: &egui::Context,
        session: &ProjectSession,
    ) -> &'static [Shortcut] {
        let focus = ctx.memory(|memory| memory.focused());
        let Some(target) = self
            .selected_cell(session)
            .filter(|_| focus.is_none() || focus == ctx.data(|data| data.get_temp(focused_cell())))
        else {
            return &[EditCopyAcross];
        };
        // With no clip or scene to rename, F2 still renames the track.
        if commands(session, None, target, Rename, 0.).is_ok() {
            &KEYS
        } else {
            &KEYS[1..]
        }
    }

    pub(crate) fn selection_edit(
        &self,
        session: &ProjectSession,
        clipboard: &ClipTransfer,
        id: Shortcut,
        beat: f64,
    ) -> Result<Vec<Command>, &'static str> {
        let target = self
            .selected_cell(session)
            .ok_or("Select a scene or slot first.")?;
        commands(session, Some(clipboard), target, id, beat)
    }

    /// Performs `id` on the selected cell and returns the project edits it needs.
    pub(crate) fn edit_selection(
        &mut self,
        session: &ProjectSession,
        clipboard: &mut ClipTransfer,
        id: Shortcut,
        beat: f64,
    ) -> Result<Vec<Command>, &'static str> {
        let commands = self.selection_edit(session, clipboard, id, beat)?;
        let Some(target) = self.selected_cell(session) else {
            return Ok(commands);
        };
        match (id, target) {
            (Rename, _) => self.authoring.open(session, target),
            (EditCopy | EditCut, Target::Slot { track, scene }) => {
                clipboard.take_slot(session, (track, scene), id == EditCut);
            }
            _ => {}
        }
        Ok(commands)
    }
}
