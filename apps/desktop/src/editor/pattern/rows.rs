// SPDX-License-Identifier: AGPL-3.0-only
// Row editing follows Nota's PatternRowStore and PatternView, Copyright (c) 2026 Nota DAW Team and contributors.

use super::super::{NOTES, scale::MODES};
use super::{
    DEFAULT_RESOLUTION, Hit, MutedStarts, RESOLUTIONS, Resolution, RowMenu, TOLERANCE, note_name,
};
use crate::settings::loc;
use eframe::egui::{self, ComboBox, Ui};
use ndms_session::{Command, PatternRow, PatternRowEdit, PatternScale, PatternTrack, TrackId};
use std::collections::BTreeMap;

pub(super) struct Rows {
    pub all: Vec<PatternRow>,
    pub scale: Option<PatternScale>,
    track: TrackId,
    pads: bool,
    seeded: bool,
}

impl Rows {
    pub fn new(
        track: TrackId,
        metadata: &mut PatternTrack,
        pads: Option<&[(u8, String)]>,
        hits: &BTreeMap<u8, Vec<Hit>>,
        seeds: &mut BTreeMap<TrackId, std::ops::RangeInclusive<u8>>,
    ) -> Self {
        let seeded = metadata.rows.is_none() && pads.is_none();
        let all = if let Some(pads) = pads {
            pads.iter()
                .map(|(pitch, name)| PatternRow {
                    pitch: *pitch,
                    name: Some(metadata.names.get(pitch).unwrap_or(name).clone()),
                })
                .collect()
        } else {
            metadata.rows.take().unwrap_or_else(|| {
                let range = seeds.entry(track).or_insert_with(|| {
                    let low = hits
                        .first_key_value()
                        .map_or(36, |(&pitch, _)| pitch / 12 * 12);
                    let high = hits
                        .last_key_value()
                        .map_or(47, |(&pitch, _)| (pitch / 12 * 12 + 11).min(127));
                    low..=high
                });
                range
                    .clone()
                    .map(|pitch| PatternRow { pitch, name: None })
                    .collect()
            })
        };
        Self {
            all,
            scale: if pads.is_some() { None } else { metadata.scale },
            track,
            pads: pads.is_some(),
            seeded,
        }
    }

    pub fn visible(&self, pitch: u8) -> bool {
        self.scale.is_none_or(|s| {
            let mask = ndms_midi_effects::SCALE_MASKS[usize::from(s.mode)];
            mask & (1 << ((pitch + 12 - s.root) % 12)) != 0
        })
    }

    fn used(&self, pitch: u8) -> bool {
        self.all.iter().any(|r| r.pitch == pitch)
    }

    pub fn edit(&self, edit: PatternRowEdit, out: &mut Vec<Command>) {
        let track = self.track;
        if self.seeded
            && matches!(
                edit,
                PatternRowEdit::AddRow(_)
                    | PatternRowEdit::RemoveRow { .. }
                    | PatternRowEdit::Rename { .. }
                    | PatternRowEdit::Repitch { .. }
            )
            && !out.iter().any(|c| {
                matches!(
                    c,
                    Command::EditPatternRows {
                        edit: PatternRowEdit::SeedRows(_),
                        ..
                    }
                )
            })
        {
            out.push(Command::EditPatternRows {
                track,
                edit: PatternRowEdit::SeedRows(self.all.clone()),
            });
        }
        out.push(Command::EditPatternRows { track, edit });
    }

    pub fn set_step(&self, pitch: u8, res: Resolution, out: &mut Vec<Command>) {
        self.edit(
            PatternRowEdit::SetResolution {
                pitch,
                resolution: res.label.into(),
            },
            out,
        );
    }

    pub fn header(
        &self,
        ui: &mut Ui,
        hits: &BTreeMap<u8, Vec<Hit>>,
        last_scale: &mut Option<PatternScale>,
        out: &mut Vec<Command>,
    ) {
        let unmapped: Vec<_> = hits.keys().copied().filter(|&p| !self.used(p)).collect();
        if !self.pads {
            let start = self.all.last().map_or(36, |row| (row.pitch + 1) % 128);
            let free = (start..128)
                .chain(0..start)
                .find(|&p| !self.used(p) && self.visible(p));
            if ui
                .add_enabled(free.is_some(), egui::Button::new(loc("+ Row")))
                .clicked()
                && let Some(pitch) = free
            {
                self.edit(
                    PatternRowEdit::AddRow(PatternRow { pitch, name: None }),
                    out,
                );
            }
            let mut enabled = self.scale.is_some();
            let mut scale = self
                .scale
                .or(*last_scale)
                .unwrap_or(PatternScale { root: 0, mode: 0 });
            ui.toggle_value(&mut enabled, loc("Scale"));
            if enabled {
                let mut root = usize::from(scale.root);
                let mut mode = usize::from(scale.mode);
                ComboBox::from_id_salt("pattern-key")
                    .width(45.0)
                    .show_index(ui, &mut root, NOTES.len(), |i| NOTES[i]);
                ComboBox::from_id_salt("pattern-mode").show_index(
                    ui,
                    &mut mode,
                    MODES.len(),
                    |i| MODES[i],
                );
                scale = PatternScale {
                    root: root as u8,
                    mode: mode as u8,
                };
            }
            if enabled.then_some(scale) != self.scale {
                if enabled {
                    *last_scale = Some(scale);
                }
                self.edit(PatternRowEdit::SetScale(enabled.then_some(scale)), out);
            }
        }
        if !unmapped.is_empty() {
            ui.label(format!("{} unmapped", unmapped.len()))
                .on_hover_text(
                    unmapped
                        .iter()
                        .map(|&p| note_name(p))
                        .collect::<Vec<_>>()
                        .join(", "),
                );
            if !self.pads && ui.button(loc("Add unmapped rows")).clicked() {
                for pitch in unmapped {
                    self.edit(
                        PatternRowEdit::AddRow(PatternRow { pitch, name: None }),
                        out,
                    );
                }
            }
        }
    }

    /// Returns a step size when the user asks to apply it to the entire track.
    #[expect(
        clippy::too_many_arguments,
        reason = "the menu edits the row, its notes and the pending solo together"
    )]
    pub fn menu(
        &self,
        ui: &mut Ui,
        menu: &mut RowMenu,
        row: &PatternRow,
        hits: &[Hit],
        (length, current_step): (f64, Resolution),
        solo_restore: &mut Option<MutedStarts>,
        out: &mut Vec<Command>,
    ) -> Option<Resolution> {
        let pitch = row.pitch;
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        let label = ui.label(format!("Row name · {}", note_name(pitch)));
        let mut input = egui::TextEdit::singleline(&mut menu.name)
            .hint_text(loc("New name"))
            .desired_width(144.0)
            .show(ui);
        input.response = input.response.labelled_by(label.id);
        if std::mem::take(&mut menu.focus_name) {
            use egui::text::{CCursor, CCursorRange};
            input.response.request_focus();
            input.state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(0),
                CCursor::new(menu.name.chars().count()),
            )));
            input.state.store(ui.ctx(), input.response.id);
        }
        let current = row.name.clone().unwrap_or_else(|| note_name(pitch));
        let changed = menu.name.trim() != current;
        if ui.button(loc("Rename")).clicked()
            || enter && input.response.has_focus()
            || input.response.lost_focus() && (enter || changed)
        {
            if changed {
                self.edit(
                    PatternRowEdit::Rename {
                        pitch,
                        name: Some(menu.name.clone()),
                        pad_row: self.pads,
                    },
                    out,
                );
            }
            ui.close();
            return None;
        }
        if ui.button(loc("Detect from notes")).clicked() {
            self.set_step(pitch, choose(hits, length, None, Some(current_step)), out);
            ui.close();
        }
        if ui.button(loc("Apply step size to all rows")).clicked() {
            ui.close();
            return Some(current_step);
        }
        if !self.pads {
            ui.separator();
            for (delta, label) in [
                (1, "Semitone up"),
                (-1, "Semitone down"),
                (12, "Octave up"),
                (-12, "Octave down"),
            ] {
                let to = pitch
                    .checked_add_signed(delta)
                    .filter(|&p| p < 128 && !self.used(p));
                if ui
                    .add_enabled(to.is_some(), egui::Button::new(label))
                    .clicked()
                    && let Some(to) = to
                {
                    self.edit(PatternRowEdit::Repitch { from: pitch, to }, out);
                    // The mutes a solo will put back follow their notes to the new pitch.
                    if let Some(keep) = solo_restore {
                        *keep = std::mem::take(keep)
                            .into_iter()
                            .map(|(p, start)| (if p == pitch { to } else { p }, start))
                            .collect();
                    }
                    out.extend(hits.iter().map(|hit| Command::SetNotePitch {
                        note: hit.id,
                        pitch: to,
                    }));
                    ui.close();
                }
            }
            ui.separator();
            if ui
                .button(format!("Remove row ({} notes)", hits.len()))
                .clicked()
            {
                self.edit(PatternRowEdit::RemoveRow { pitch }, out);
                out.extend(hits.iter().map(|hit| Command::DeleteNote { note: hit.id }));
                ui.close();
            }
        }
        None
    }
}

pub(super) fn choose(
    hits: &[Hit],
    length: f64,
    remembered: Option<Resolution>,
    last: Option<Resolution>,
) -> Resolution {
    let mut starts = hits
        .iter()
        .map(|hit| hit.beat)
        .filter(|beat| (-TOLERANCE..length).contains(beat))
        .peekable();
    if starts.peek().is_none() {
        return remembered.or(last).unwrap_or(DEFAULT_RESOLUTION);
    }
    remembered
        .into_iter()
        .chain(RESOLUTIONS)
        .find(|res| starts.clone().all(|beat| res.step(beat).1))
        .unwrap_or(DEFAULT_RESOLUTION)
}
