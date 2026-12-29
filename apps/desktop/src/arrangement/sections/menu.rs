// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ArrangementView.Sections.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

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
                None => Target::Empty(song.meter.snap_beat_to_bar(scale.beat(pos.x))),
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
                    if ui.button("Add section here").clicked() {
                        let mut sections = sections.to_vec();
                        sections.push(Section {
                            start_beat: start,
                            length_beats: 8. * song.meter.at_beat(start).marker.beats_per_bar(),
                            name: String::new(),
                            automatic: true,
                        });
                        result.commands.push(Command::SetSections { sections });
                    }
                    if !sections.is_empty() {
                        ui.separator();
                        if ui.button("Delete all sections").clicked() {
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
            let bar = song
                .meter
                .at_beat(section.start_beat)
                .marker
                .beats_per_bar();
            let bars = (section.length_beats / bar).round() as usize;
            ui.strong(format!(
                "{} · {} {}",
                display_name(section, index),
                bars,
                if bars == 1 { "bar" } else { "bars" }
            ));
            ui.separator();
            if ui.button("Rename").clicked() {
                self.sections.rename(stamp, index, section);
            }
            if ui
                .add_enabled(!section.automatic, Button::new("Reset to default name"))
                .clicked()
            {
                result
                    .commands
                    .extend(rename::rename_command(section, index, ""));
            }
            ui.separator();
            if ui.button("Loop section").clicked() {
                result.commands.push(
                    loop_brace::LoopRegion::from_span(
                        self.edit_grid(song),
                        section.start_beat,
                        section.end_beat(),
                    )
                    .command(),
                );
            }
            if ui
                .add_enabled(!song.tracks.is_empty(), Button::new("Select section"))
                .clicked()
            {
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
            if ui
                .add_enabled(free && index > 0, Button::new("Move earlier"))
                .clicked()
            {
                content(Command::MoveSectionWithContent {
                    index,
                    to_boundary: index - 1,
                });
            }
            if ui
                .add_enabled(
                    free && index + 1 < sections.len(),
                    Button::new("Move later"),
                )
                .clicked()
            {
                content(Command::MoveSectionWithContent {
                    index,
                    to_boundary: index + 2,
                });
            }
            ui.separator();
            if ui.button("Duplicate").clicked() {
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
            if ui
                .add_enabled(free, Button::new("Duplicate with content"))
                .clicked()
            {
                content(Command::DuplicateSectionWithContent { index });
            }
            ui.separator();
            if ui.button("Delete").clicked() {
                result.commands.push(Command::DeleteSectionMarker { index });
            } else if ui
                .add_enabled(free, Button::new("Delete with content"))
                .clicked()
            {
                content(Command::DeleteSectionWithContent { index });
            }
        });
    }
}
