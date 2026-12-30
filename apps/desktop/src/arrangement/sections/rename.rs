// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ArrangementView.Sections.cs and SectionNames.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::settings::loc;
use egui::text::{CCursor, CCursorRange};

pub(super) struct Rename {
    stamp: Stamp,
    index: usize,
    text: String,
    focus: bool,
}

pub(super) fn rename_command(section: &Section, index: usize, text: &str) -> Option<Command> {
    let name = text.trim();
    (section.name != name && !(section.automatic && name.is_empty())).then(|| {
        Command::UpdateSectionMarker {
            index,
            section: Section {
                name: name.into(),
                automatic: name.is_empty(),
                ..section.clone()
            },
        }
    })
}

impl Lane {
    pub(super) fn rename(&mut self, stamp: Stamp, index: usize, section: &Section) {
        self.drag = None;
        self.rename = Some(Rename {
            stamp,
            index,
            text: if section.automatic {
                String::new()
            } else {
                section.name.clone()
            },
            focus: true,
        });
    }

    pub(super) fn show_rename(
        &mut self,
        response: &egui::Response,
        stamp: Stamp,
        sections: &[Section],
        scale: Scale<'_>,
        result: &mut ArrangementInput,
    ) {
        let Some(mut edit) = self.rename.take() else {
            return;
        };
        let ctx = &response.ctx;
        if edit.stamp != stamp
            || ctx.input(|i| {
                !i.focused
                    || i.key_pressed(egui::Key::Escape)
                    || i.events.contains(&egui::Event::WindowFocused(false))
            })
        {
            return;
        }
        let index = edit.index;
        let section = &sections[index];
        let x = response.rect.x_range().clamp(scale.x(section.start_beat));
        let mut open = true;
        egui::Popup::new(
            response.id.with("rename"),
            ctx.clone(),
            pos2(x, response.rect.bottom()),
            response.layer_id,
        )
        .width(224.)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            let mut field = egui::TextEdit::singleline(&mut edit.text)
                .hint_text(format!("Section {}", index + 1))
                .desired_width(f32::INFINITY)
                .show(ui);
            if std::mem::take(&mut edit.focus) {
                field.response.request_focus();
                field.state.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(0),
                    CCursor::new(edit.text.chars().count()),
                )));
                field.state.store(ctx, field.response.id);
            }
            let reset = ui
                .horizontal(|ui| {
                    ui.small(if edit.text.trim().is_empty() {
                        "Automatic name"
                    } else {
                        "Custom name"
                    });
                    ui.add_enabled(!section.automatic, Button::new(loc("Reset to default")))
                        .clicked()
                })
                .inner;
            if reset || (enter && (field.response.has_focus() || field.response.lost_focus())) {
                result.commands.extend(rename_command(
                    section,
                    index,
                    if reset { "" } else { &edit.text },
                ));
                ui.close();
            }
        });
        if open {
            self.rename = Some(edit);
        }
    }
}
