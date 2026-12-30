// SPDX-License-Identifier: AGPL-3.0-only
// Note clipboard and quantize behavior follow Nota PianoRollView.cs at ea4778c2,
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::arrangement::ClipClipboardAction;
use crate::settings::loc;
use ndms_session::NoteSnapshot;

#[derive(Default)]
pub(in crate::editor) struct Clipboard {
    notes: Vec<(ClipId, NoteSnapshot)>,
    cut: bool,
}

/// Copy, Cut or Paste from the keys that the user gave them (PianoRollView.cs:3799).
fn clipboard_key(ui: &Ui) -> Option<ClipClipboardAction> {
    let mut action = None;
    for (key, event, next) in [
        (Key::C, egui::Event::Copy, ClipClipboardAction::Copy),
        (Key::X, egui::Event::Cut, ClipClipboardAction::Cut),
        (
            Key::V,
            egui::Event::Paste(String::new()),
            ClipClipboardAction::Paste,
        ),
    ] {
        let default = egui::KeyboardShortcut::new(Modifiers::COMMAND, key);
        let kept = editor_keys::bindings(ui.ctx(), Scope::Roll, default.modifiers, key)
            .contains(&Some(default));
        // The system's clipboard events stand for the default keys. One can arrive together with
        // its key press.
        let from_system = ui.input_mut(|input| {
            let count = input.events.len();
            let same = |other: &egui::Event| {
                std::mem::discriminant(other) == std::mem::discriminant(&event)
            };
            input.events.retain(|other| !same(other));
            input.events.len() < count
        });
        if shortcut_pressed(ui, default.modifiers, key) || from_system && kept {
            action = action.or(Some(next));
        }
    }
    action
}

impl Editor {
    pub(in crate::editor) fn note_shortcuts(
        &mut self,
        ui: &Ui,
        clips: &ClipSet<'_>,
        cursor: Option<f64>,
        out: &mut Vec<Command>,
    ) -> bool {
        if let Some(action) = clipboard_key(ui) {
            match action {
                ClipClipboardAction::Copy | ClipClipboardAction::Cut => {
                    let members = self.selected_roll_notes(clips, None);
                    if members.is_empty() {
                        return true;
                    }
                    let notes = members
                        .iter()
                        .map(|n| Ok((n.clip.target.id, n.clip.target.session.copy_note(n.id)?)))
                        .collect::<Result<Vec<_>, ndms_session::SessionError>>();
                    let Ok(notes) = notes else {
                        self.duplicate_feedback = Some(
                            "Cannot copy this selection. Check MIDI note data and linked clips.",
                        );
                        return true;
                    };
                    let cut = action == ClipClipboardAction::Cut;
                    // egui-winit consumes Ctrl+V without delivering any event if the
                    // system clipboard has no text. Publish only the count, keeping
                    // authored MIDI and linked-source metadata inside the project.
                    ui.ctx()
                        .copy_text(format!("NDMS piano roll ({})", notes.len()));
                    self.note_clipboard = Clipboard { notes, cut };
                    if cut {
                        out.extend(members.iter().map(|n| Command::DeleteNote { note: n.id }));
                        self.clear_notes();
                    }
                }
                ClipClipboardAction::Paste => self.paste_notes(clips, out),
                ClipClipboardAction::PasteLinked => {}
            }
            return true;
        }
        if shortcut_pressed(ui, Modifiers::NONE, Key::I) {
            if let Some(beat) = cursor {
                self.split_selection(clips, None, beat, out);
            }
            return true;
        }
        if shortcut_pressed(ui, Modifiers::NONE, Key::N) {
            if let Some(commands) = self.join_selection(clips) {
                out.extend(commands);
            }
            return true;
        }
        if shortcut_pressed(ui, Modifiers::NONE, Key::Q) {
            self.quantize_notes(clips, true);
            return true;
        }
        false
    }

    pub(in crate::editor) fn split_selection(
        &mut self,
        clips: &ClipSet<'_>,
        only: Option<NoteId>,
        beat: f64,
        out: &mut Vec<Command>,
    ) {
        let mut pending = BTreeMap::new();
        for member in self.selected_roll_notes(clips, only) {
            if only.is_some_and(|id| id != member.id) {
                continue;
            }
            let clip = member.clip;
            let Some(local) = clips.local_in_clip(clip, beat) else {
                continue;
            };
            if local - member.note.start < 1. / 1024. || member.note.end - local < 1. / 1024. {
                continue;
            }
            out.push(Command::SplitNote {
                note: member.id,
                beat: local,
            });
            let additions = pending
                .entry(clip.target.id)
                .or_insert_with(|| AppendedNotes::new(clip));
            additions.originals.push(member.id);
            additions.count += 1;
        }
        if !pending.is_empty() {
            self.tools.pending = Some(PendingSelection {
                stamp: clips.active.target.session.stamp(),
                clips: pending,
            });
        }
    }

    pub(in crate::editor) fn join_selection(&self, clips: &ClipSet<'_>) -> Option<Vec<Command>> {
        let mut members = self.selected_roll_notes(clips, None);
        if members.len() < 2 || members.len() != self.selected_notes.len() {
            return None;
        }
        members.sort_by(|a, b| a.note.start.total_cmp(&b.note.start));
        let first = members[0];
        let mut end = first.note.end;
        // Joining deletes all but the first note. Unknown extension fields must agree.
        let extensions = |data: &Value| {
            data.as_object()
                .into_iter()
                .flatten()
                .filter(|(name, _)| {
                    !matches!(
                        name.as_str(),
                        "start"
                            | "length"
                            | "pitch"
                            | "velocity"
                            | "articulation"
                            | "muted"
                            | "mpe"
                            | "ndmsAbiExprId"
                    )
                })
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect::<serde_json::Map<_, _>>()
        };
        let original = extensions(first.data());
        for n in &members {
            if n.clip.target.id != first.clip.target.id
                || extensions(n.data()) != original
                || n.note.pitch != first.note.pitch
                || n.note.start > end + 1e-8
                || number(&n.data()["velocity"], 1.) != number(&first.data()["velocity"], 1.)
                || n.data()["articulation"].as_u64().unwrap_or(0)
                    != first.data()["articulation"].as_u64().unwrap_or(0)
                || is_muted(n.data()) != is_muted(first.data())
                || !n.data()["mpe"].is_null()
                || n.data()["ndmsAbiExprId"].as_u64().unwrap_or(0) != 0
            {
                return None;
            }
            end = end.max(n.note.end);
        }
        let mut changes = Vec::new();
        if end > first.note.end {
            changes.push(Command::SetNoteLength {
                note: first.id,
                length: end - first.note.start,
            });
        }
        changes.extend(
            members[1..]
                .iter()
                .map(|member| Command::DeleteNote { note: member.id }),
        );
        Some(changes)
    }

    fn paste_notes(&mut self, clips: &ClipSet<'_>, out: &mut Vec<Command>) {
        let mut batches = BTreeMap::new();
        for (id, original) in &self.note_clipboard.notes {
            let dest = clips
                .clips
                .iter()
                .copied()
                .find(|c| c.target.id == *id && !c.locked)
                .unwrap_or(clips.active);
            let mut note = original.clone();
            let end = if clips.expand {
                f64::INFINITY
            } else {
                source_length(dest.target)
            };
            if note.start >= end - 1e-9 {
                continue;
            }
            note.length = note.length.min(end - note.start);
            let dest = clips.source_representative(dest);
            batches
                .entry(dest.target.id)
                .or_insert_with(|| (dest, Vec::new()))
                .1
                .push(note);
        }
        if batches.is_empty() {
            if !self.note_clipboard.notes.is_empty() {
                self.duplicate_feedback = Some("The copied notes start past the end of this clip.");
            }
            return;
        }
        self.insert_copies(clips, batches, !self.note_clipboard.cut, true, out);
        self.note_clipboard.cut = false;
    }

    pub(in crate::editor) fn insert_copies(
        &mut self,
        clips: &ClipSet<'_>,
        batches: BTreeMap<ClipId, (OpenClip<'_>, Vec<NoteSnapshot>)>,
        duplicate: bool,
        commit: bool,
        out: &mut Vec<Command>,
    ) {
        let mut pending = BTreeMap::new();
        for (clip, (target, notes)) in batches {
            let mut appended = AppendedNotes::new(target);
            appended.count = notes.len();
            pending.insert(clip, appended);
            out.push(Command::PasteNotes {
                clip,
                notes,
                duplicate,
            });
        }
        if commit {
            self.tools.pending = Some(PendingSelection {
                stamp: clips.active.target.session.stamp(),
                clips: pending,
            });
        }
    }

    pub(in crate::editor) fn quantize_menu(&mut self, ui: &mut Ui, clips: &ClipSet<'_>) {
        ui.menu_button(loc("Quantize"), |ui| {
            let prefs = &mut self.clip_panel;
            ui.label(loc("Note starts · Q snaps fully"));
            ui.horizontal(|ui| {
                for (index, (_, label)) in STEPS.iter().enumerate() {
                    ui.selectable_value(&mut prefs.quantize_step, index, *label);
                }
            });
            ui.checkbox(&mut prefs.quantize_triplet, loc("Triplets"));
            ui.add(egui::Slider::new(&mut prefs.quantize_strength, 0..=100).text("Strength %"));
            if ui.button(loc("Quantize notes")).clicked() {
                self.quantize_notes(clips, false);
                ui.close();
            }
        });
    }

    fn quantize_notes(&mut self, clips: &ClipSet<'_>, selected_only: bool) {
        let moves = self.quantized_moves(clips, selected_only);
        self.placement.quantize = Some((
            clips.active.target.session.stamp(),
            clips.active.target.id,
            moves,
        ));
    }

    pub(in crate::editor) fn quantized_moves(
        &self,
        clips: &ClipSet<'_>,
        selected_only: bool,
    ) -> Vec<Command> {
        if selected_only && self.selected_notes.is_empty() {
            return Vec::new();
        }
        let mut moves = Vec::new();
        let prefs = self.clip_panel;
        let step = STEPS[prefs.quantize_step.min(STEPS.len() - 1)].0
            * if prefs.quantize_triplet { 2. / 3. } else { 1. };
        let strength = if selected_only {
            1.
        } else {
            f64::from(prefs.quantize_strength.min(100)) / 100.
        };
        let members = if !selected_only && self.selected_notes.is_empty() {
            (0..clips.active.notes.len())
                .filter_map(|i| clips.active.note(i))
                .collect()
        } else {
            self.selected_roll_notes(clips, None)
        };
        let bar = clips.bar_beats;
        for n in members {
            let (at, lo, hi) = if clips.multi() {
                let Some(onset) = n.clip.arrangement_onset(n.note) else {
                    continue;
                };
                let bounds = n.clip.source_bounds();
                let offset = onset - clips.origin - n.note.start;
                (
                    onset - clips.origin,
                    (offset + bounds.start).max(n.clip.target.clip.start - clips.origin),
                    (offset + bounds.end).min(n.clip.target.clip.end - clips.origin),
                )
            } else {
                (n.note.start, 0., clips.length)
            };
            let hi = hi - (n.note.end - n.note.start);
            if at < lo || at > hi {
                continue;
            }
            let start = if step >= bar {
                0.
            } else {
                (at / bar).floor() * bar
            };
            let end = if step >= bar {
                f64::INFINITY
            } else {
                start + bar
            };
            let index = (at - start) / step;
            let lower = start + index.floor() * step;
            let upper = (start + index.ceil() * step).min(end);
            // The last interval may be short. Its far end is a candidate even
            // before rounding would reach it, and an exact tie stays in this bar.
            let mut q = if upper == end {
                if end - at < at - lower { end } else { lower }
            } else {
                start + index.round_ties_even() * step
            };
            if selected_only && !(lo..=hi).contains(&q) {
                q = [lower, upper]
                    .into_iter()
                    .find(|b| (lo..=hi).contains(b))
                    .unwrap_or(at);
            }
            let delta = (at + (q - at) * strength).clamp(lo, hi) - at;
            if delta.abs() > 1e-9 {
                moves.push(Command::MoveNote {
                    note: n.id,
                    start: (n.note.start + delta).max(0.),
                });
            }
        }
        moves
    }
}
