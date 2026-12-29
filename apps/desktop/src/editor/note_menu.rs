// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota PianoRollView.Articulations.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::settings::loc;

impl Editor {
    pub(super) fn note_context_menu(
        &mut self,
        response: &egui::Response,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        cancelled: bool,
        out: &mut Vec<Command>,
    ) {
        let stamp = clips.active.target.session.stamp();
        let open = if response.secondary_clicked() {
            self.note_menu = None;
            if !cancelled
                && let Some(pos) = response
                    .interact_pointer_pos()
                    .filter(|p| grid.canvas.contains(*p))
                && let Some(hit) = ClipSet::hit(&clips.visible(grid), pos)
            {
                self.pick_roll_note(clips, hit.note, false);
                let beat = grid.beat(pos.x);
                let beat = if response.ctx.input(|i| i.modifiers.alt) {
                    beat
                } else {
                    self.snap_roll(clips, beat)
                };
                self.note_menu = Some((stamp, hit.note.id, beat));
            }
            Some(egui::SetOpenCommand::Bool(self.note_menu.is_some()))
        } else {
            None
        };
        let Some((_, hit, beat)) = self
            .note_menu
            .filter(|(before, id, _)| *before == stamp && self.selected_notes.contains(id))
        else {
            return;
        };
        let Some(note) = clips.note(hit) else { return };
        let target = note.clip.target;
        egui::Popup::context_menu(response)
            .open_memory(open)
            .show(|ui| {
                let notes = self.track_selection(clips, target.track.id);
                let muted = notes.iter().any(|n| !tools::is_muted(n.data()));
                if ui
                    .button(if muted { "Mute notes" } else { "Unmute notes" })
                    .clicked()
                {
                    out.extend(
                        notes
                            .iter()
                            .filter(|n| tools::is_muted(n.data()) != muted)
                            .map(|n| Command::SetNoteMute { note: n.id, muted }),
                    );
                    ui.close();
                }
                let can_split = clips.local_in_clip(note.clip, beat).is_some_and(|at| {
                    at - note.note.start >= 1. / 1024. && note.note.end - at >= 1. / 1024.
                });
                if ui
                    .add_enabled(can_split, egui::Button::new(loc("Split note")))
                    .clicked()
                {
                    self.split_selection(clips, Some(hit), beat, out);
                    ui.close();
                }
                let join = self.join_selection(clips);
                if ui
                    .add_enabled(
                        join.is_some(),
                        egui::Button::new(loc("Join notes")).shortcut_text("N"),
                    )
                    .clicked()
                {
                    out.extend(join.into_iter().flatten());
                    ui.close();
                }
                if !target.track_data["articulationMap"].is_null() {
                    ui.menu_button(loc("Articulation"), |ui| {
                        self.articulation_choices(ui, clips, target, out)
                    });
                }
            });
    }

    fn track_selection<'a>(
        &self,
        clips: &ClipSet<'a>,
        track: TrackId,
    ) -> Vec<clip_set::RollNote<'a>> {
        ClipSet::unique_notes(
            self.selected_notes
                .iter()
                .filter_map(|&id| clips.note(id))
                .filter(|n| n.clip.target.track.id == track),
        )
        .collect()
    }

    pub(super) fn articulation_choices(
        &self,
        ui: &mut Ui,
        clips: &ClipSet<'_>,
        target: SelectedClip<'_>,
        out: &mut Vec<Command>,
    ) {
        let notes = self.track_selection(clips, target.track.id);
        let map = &target.track_data["articulationMap"];
        let choices = std::iter::once((None, "Default")).chain(
            array(&map["articulations"])
                .iter()
                .filter(|entry| articulation::enabled(entry))
                .filter_map(|entry| {
                    Some((
                        Some(u32::try_from(entry["id"].as_u64()?).ok()?),
                        entry["name"].as_str().unwrap_or("Articulation"),
                    ))
                }),
        );
        for (id, label) in choices {
            let matches = |n: &clip_set::RollNote<'_>| {
                n.data()["articulation"].as_u64().unwrap_or(0) == u64::from(id.unwrap_or(0))
            };
            if ui
                .selectable_label(notes.iter().all(matches), label)
                .clicked()
            {
                out.extend(notes.iter().filter(|n| !matches(n)).map(|n| {
                    Command::SetNoteArticulation {
                        note: n.id,
                        articulation: id,
                    }
                }));
                ui.close();
            }
        }
    }
}
