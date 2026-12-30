// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ArrangementView.Sections.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::theme::menu::{self, Glyph};

#[derive(Clone, Copy)]
pub(super) enum Target {
    Marker(usize),
    Empty(f64),
}

impl Arrangement {
    pub(super) fn section_menu(
        &mut self,
        response: &egui::Response,
        stamp: Stamp,
        sections: &[Section],
        scale: Scale<'_>,
        song: &Song,
        result: &mut ArrangementInput,
    ) {
        if response.secondary_clicked()
            && let Some(pos) = response.interact_pointer_pos()
        {
            let target = match hit(sections, scale, pos.x) {
                Some((index, _)) => Target::Marker(index),
                None => Target::Empty(song.bars.snap_beat_to_bar(scale.beat(pos.x))),
            };
            self.sections.menu = Some((stamp, target));
            self.sections.rename = None;
            self.sections.drag = None;
        }
        response.context_menu(|ui| {
            let Some((_, target)) = self.sections.menu.filter(|(opened, _)| *opened == stamp)
            else {
                ui.close();
                return;
            };
            let index = match target {
                Target::Empty(start) => {
                    menu::dense(ui);
                    if menu::item(ui, Glyph::Plus, "Add section here", true, "") {
                        let mut sections = sections.to_vec();
                        sections.push(Section {
                            start_beat: start,
                            length_beats: 8. * song.bars.at_beat(start).marker.beats_per_bar(),
                            name: String::new(),
                            automatic: true,
                        });
                        result.commands.push(Command::SetSections { sections });
                    }
                    if !sections.is_empty() {
                        ui.separator();
                        if menu::danger(ui, "Delete all sections", true) {
                            result.commands.push(Command::SetSections {
                                sections: Vec::new(),
                            });
                        }
                    }
                    return;
                }
                Target::Marker(index) => index,
            };
            let section = &sections[index];
            let free = !overlaps(sections, index);
            let bar = song.bars.at_beat(section.start_beat).marker.beats_per_bar();
            let bars = (section.length_beats / bar).round() as usize;
            let unit = if bars == 1 { "bar" } else { "bars" };
            let name = display_name(section, index);
            menu::header(ui, &name, None, &format!("{bars} {unit}"));
            if menu::item(ui, Glyph::Edit, "Rename", true, "") {
                self.sections.rename(stamp, index, section);
            }
            let named = !section.automatic;
            if menu::item(ui, Glyph::Cycle, "Reset to default name", named, "") {
                result
                    .commands
                    .extend(rename::rename_command(section, index, ""));
            }
            ui.separator();
            if menu::item(ui, Glyph::Cycle, "Loop section", true, "") {
                result.commands.push(
                    loop_brace::LoopRegion::from_span(
                        self.edit_grid(song),
                        section.start_beat,
                        section.end_beat(),
                    )
                    .command(),
                );
            }
            let tracks = !song.tracks.is_empty();
            if menu::item(ui, Glyph::Grid, "Select section", tracks, "") {
                self.select(song.tracks[0].id);
                self.time_range = Some(TimeRange {
                    rows: (0..song.tracks.len()).collect(),
                    beats: [section.start_beat, section.end_beat()],
                    bypass: false,
                    stamp,
                });
                self.paste_cursor = section.end_beat();
                response.request_focus();
            }
            ui.separator();
            let mut content = |command| {
                self.sections.pending = Some(stamp);
                result.commands.push(command);
            };
            if menu::item(ui, Glyph::Back, "Move earlier", free && index > 0, "") {
                content(Command::MoveSectionWithContent {
                    index,
                    to_boundary: index - 1,
                });
            }
            let later = free && index + 1 < sections.len();
            if menu::item(ui, Glyph::Arrow, "Move later", later, "") {
                content(Command::MoveSectionWithContent {
                    index,
                    to_boundary: index + 2,
                });
            }
            ui.separator();
            if menu::item(ui, Glyph::Duplicate, "Duplicate", true, "") {
                if free {
                    content(Command::DuplicateEmptySection { index });
                } else {
                    let mut sections = sections.to_vec();
                    sections.push(Section {
                        start_beat: section.end_beat(),
                        length_beats: section.length_beats.max(bar),
                        ..section.clone()
                    });
                    result.commands.push(Command::SetSections { sections });
                    return;
                }
            }
            if menu::item(ui, Glyph::Duplicate, "Duplicate with content", free, "") {
                content(Command::DuplicateSectionWithContent { index });
            }
            ui.separator();
            if menu::danger(ui, "Delete", true) {
                result.commands.push(Command::DeleteSectionMarker { index });
            } else if menu::danger(ui, "Delete with content", free) {
                content(Command::DeleteSectionWithContent { index });
            }
        });
    }
}
