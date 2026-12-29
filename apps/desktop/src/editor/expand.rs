// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement MIDI auto expansion follows Nota PianoRollView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

impl Editor {
    pub(super) fn can_expand(clips: &ClipSet<'_>) -> bool {
        let c = clips.active;
        !clips.multi()
            && !c.locked
            && c.target.session_slot.is_none()
            && c.source.is_none()
            && c.target.data["loop"].is_null()
    }

    pub(super) fn expanding(&self, clips: &ClipSet<'_>) -> bool {
        self.clip_panel.expand_notes && Self::can_expand(clips)
    }

    // Work on the original local beat axis until the gesture is complete.
    // Trimming the left edge shifts all existing notes, controllers and envelopes
    // together. Only the newly authored positions need the same correction here.
    pub(super) fn grow_for_notes(&self, clips: &ClipSet<'_>, edits: &mut Vec<Command>) {
        if edits.is_empty() || !self.expanding(clips) {
            return;
        }
        let active = clips.active;
        let clip = active.target.id;
        let mut left = 0_f64;
        let mut right = clips.length;
        for edit in edits.iter() {
            match edit {
                Command::CreateNote {
                    clip: id,
                    start,
                    length,
                    ..
                } if *id == clip => {
                    left = left.min(*start);
                    right = right.max(*start + length);
                }
                Command::AppendMidiNotes { notes, .. } => {
                    for note in notes {
                        left = left.min(note.start);
                        right = right.max(note.start + note.length);
                    }
                }
                Command::PasteNotes { notes, .. } => {
                    for note in notes {
                        right = right.max(note.start + note.length);
                    }
                }
                Command::SetNoteLength { note, length } => {
                    if let Some(n) = clips.note(*note) {
                        right = right.max(n.note.start + length);
                    }
                }
                Command::TrimMidiClipStart { .. } | Command::ResizeMidiClip { .. } => return,
                _ => {}
            }
        }
        if left < 0. {
            for edit in edits.iter_mut() {
                match edit {
                    Command::CreateNote { start, .. } => *start -= left,
                    Command::AppendMidiNotes { notes, .. } => {
                        for note in notes {
                            note.start -= left;
                        }
                    }
                    _ => {}
                }
            }
            edits.insert(
                0,
                Command::TrimMidiClipStart {
                    clip,
                    start_beat: (active.target.clip.start + left).max(0.),
                },
            );
        }
        if right > clips.length + 1e-9 {
            edits.insert(
                usize::from(left < 0.),
                Command::ResizeMidiClip {
                    clip,
                    length_beats: right - left,
                },
            );
        }
    }
}
