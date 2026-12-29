// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement MIDI auto expansion follows Nota PianoRollView.cs and MainWindow.Detail.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use std::collections::BTreeMap;

impl ClipSet<'_> {
    // Trim first so retained notes, controllers and envelopes stay on the
    // arrangement timeline. Rebase authored starts only in their own clip.
    pub(super) fn grow_for_notes(&self, edits: &mut Vec<Command>) {
        if edits.is_empty() || !self.expand {
            return;
        }
        let active = self.active.target.id;
        let mut spans = BTreeMap::new();
        let mut include = |clip: ClipId, start: f64, length: f64| {
            let span = spans.entry(clip).or_insert(0.0_f64..0.0_f64);
            span.start = span.start.min(start);
            span.end = span.end.max(start + length);
        };
        let mut changed = BTreeMap::new();
        for edit in edits.iter() {
            match edit {
                Command::CreateNote {
                    clip,
                    start,
                    length,
                    ..
                } => include(*clip, *start, *length),
                Command::AppendMidiNotes { notes, .. } => {
                    for note in notes {
                        include(active, note.start, note.length);
                    }
                }
                Command::PasteNotes { clip, notes, .. } => {
                    for note in notes {
                        include(*clip, note.start, note.length);
                    }
                }
                Command::TransformMidiNotes { clip, changes, .. } => {
                    for note in changes.iter().filter_map(|(_, note)| note.as_ref()) {
                        include(*clip, note.start, note.length);
                    }
                }
                Command::MoveNote { note, start } | Command::DuplicateNote { note, start } => {
                    changed.entry(*note).or_insert((None, None)).0 = Some(*start);
                }
                Command::SetNoteLength { note, length } => {
                    changed.entry(*note).or_insert((None, None)).1 = Some(*length);
                }
                Command::TrimMidiClipStart { .. } | Command::ResizeMidiClip { .. } => return,
                _ => {}
            }
        }
        // Dragging the left handle changes both fields. Only the final span counts.
        for (id, (start, length)) in changed {
            if let Some(n) = self.note(id) {
                include(
                    n.clip.target.id,
                    start.unwrap_or(n.note.start),
                    length.unwrap_or(n.note.end - n.note.start),
                );
            }
        }
        let mut edges = Vec::new();
        for owner in &self.clips {
            let clip = owner.target.id;
            let Some(span) = spans.get_mut(&clip) else {
                continue;
            };
            let original = owner.target.clip;
            span.start = span.start.max(-original.start);
            if span.start < 0. {
                edges.push(Command::TrimMidiClipStart {
                    clip,
                    start_beat: original.start + span.start,
                });
            }
            if span.end > original.end - original.start + 1e-9 {
                edges.push(Command::ResizeMidiClip {
                    clip,
                    length_beats: span.end - span.start,
                });
            }
        }
        if edges.is_empty() {
            return;
        }
        for edit in edits.iter_mut() {
            match edit {
                Command::CreateNote { clip, start, .. } => *start -= spans[clip].start,
                Command::AppendMidiNotes { notes, .. } => {
                    for note in notes {
                        note.start -= spans[&active].start;
                    }
                }
                Command::PasteNotes { clip, notes, .. } => {
                    for note in notes {
                        note.start -= spans[clip].start;
                    }
                }
                Command::TransformMidiNotes { clip, changes, .. } => {
                    for note in changes.iter_mut().filter_map(|(_, note)| note.as_mut()) {
                        note.start -= spans[clip].start;
                    }
                }
                Command::MoveNote { note, start } | Command::DuplicateNote { note, start } => {
                    if let Some(n) = self.note(*note) {
                        *start -= spans[&n.clip.target.id].start;
                    }
                }
                _ => {}
            }
        }
        edits.splice(..0, edges);
    }
}
