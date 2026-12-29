// SPDX-License-Identifier: AGPL-3.0-only
// Based on Nota's BrowserView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::Arc;

use eframe::egui::{self, Rect, Ui, vec2};

use crate::{settings::Translation, theme};

pub(super) const NO_MATCHES: (&str, &str) =
    ("No matches", "Try a different search or clear the filters.");

pub(super) fn menu_header(ui: &mut Ui, name: &str, kind: &str) {
    let tr = Translation::shared(ui.ctx());
    let kind = tr.text(kind);
    ui.add(egui::Label::new(theme::secondary(format!("{name} · {kind}"))).truncate())
        .on_hover_text(name);
    ui.separator();
}

/// The menu entry that shows a file or folder in the file manager of this system.
pub(super) fn show_in(tr: &Translation) -> String {
    let manager = tr.text(crate::file_reveal::manager_name());
    tr.format("Show in {0}", &[manager])
}

/// The type at the right edge of a row, shortened to `width`. A row's name takes its room
/// first, so there may be none left for even one letter (IndexRowPanel in BrowserView.cs).
pub(super) fn type_tag(ui: &Ui, text: egui::RichText, width: f32) -> Option<Arc<egui::Galley>> {
    let tag = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        width.max(0.0),
        egui::TextStyle::Button,
    );
    let letters = tag.rows.first()?.glyphs.len() - usize::from(tag.elided);
    (letters > 0).then_some(tag)
}

/// The type, or the tempo and key, of a row in the room its name leaves.
pub(super) fn row_tag(
    ui: &Ui,
    name: &egui::RichText,
    tag: &str,
    width: f32,
) -> Option<Arc<egui::Galley>> {
    let name = egui::WidgetText::from(name.clone()).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Button,
    );
    let spacing = ui.spacing();
    let chrome = 2.0 * spacing.button_padding.x + spacing.icon_spacing;
    type_tag(ui, theme::secondary(tag), width - name.size().x - chrome)
}

const MENU_WIDTH: f32 = 44.0;

pub(super) fn search(
    ui: &mut Ui,
    edit: egui::TextEdit<'_>,
    hint: &str,
    menu: impl FnOnce(&mut Ui),
) -> (Rect, egui::Response) {
    ui.horizontal(|ui| {
        let found = search_field(ui, edit, hint);
        menu(ui);
        found
    })
    .inner
}

fn search_field(ui: &mut Ui, edit: egui::TextEdit<'_>, hint: &str) -> (Rect, egui::Response) {
    let tr = Translation::shared(ui.ctx());
    let hint = tr.text(hint);
    let width = ui.available_width() - MENU_WIDTH;
    let stroke = ui.visuals().widgets.inactive.bg_stroke;
    let mut field = egui::Frame::new()
        .fill(ui.visuals().extreme_bg_color)
        .corner_radius(ui.visuals().widgets.inactive.corner_radius)
        .stroke(stroke)
        .inner_margin(egui::Margin::symmetric(6, 0))
        .begin(ui);
    let (count, response) = field
        .content_ui
        .horizontal(|ui| {
            let count_width = 35.0;
            let edit_width = (width - 14.0 - count_width - ui.spacing().item_spacing.x).max(0.0);
            let response = theme::text_edit(
                ui,
                edit.desired_width(edit_width)
                    .hint_text(hint)
                    .frame(false)
                    .margin(egui::Margin::ZERO),
            );
            ui.ctx()
                .accesskit_node_builder(response.id, |node| node.set_label(hint));
            let (_, count) = ui.allocate_space(vec2(count_width, response.rect.height()));
            (count, response)
        })
        .inner;
    if response.has_focus() {
        field.frame.stroke = ui.visuals().widgets.active.bg_stroke;
    }
    field.end(ui);
    (count, response)
}

/// Put the keyboard in a field with its text selected, so that typing replaces it.
pub(super) fn focus_all(ui: &Ui, response: &egui::Response, text: &str) {
    use egui::text::{CCursor, CCursorRange};
    response.request_focus();
    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
        let end = CCursor::new(text.chars().count());
        let all = CCursorRange::two(CCursor::new(0), end);
        state.cursor.set_char_range(Some(all));
        state.store(ui.ctx(), response.id);
    }
}

pub(super) fn count(ui: &mut Ui, rect: Rect, count: usize, description: &str) {
    let tr = Translation::shared(ui.ctx());
    let description = tr.text(description);
    let response = ui
        .new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        )
        .label(theme::secondary(count.to_string()).size(11.0))
        .on_hover_text(description);
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_description(description));
}

pub(super) fn reserve_status(ui: &mut Ui) -> Ui {
    let size = vec2(
        ui.available_width(),
        ui.text_style_height(&egui::TextStyle::Body),
    );
    let (_, rect) = ui.allocate_space(size);
    ui.new_child(egui::UiBuilder::new().max_rect(rect))
}

/// How many rows a tab lists, such as `("{0} samples", "{0} sample")`, after what it is doing.
pub(super) fn status(ui: &mut Ui, count: usize, (many, one): (&str, &str), busy: Option<&str>) {
    let tr = Translation::shared(ui.ctx());
    let count = tr.count(many, one, count);
    ui.label(theme::secondary(match busy {
        Some(busy) => format!("{}  {count}", tr.text(busy)),
        None => count,
    }));
}

pub(super) fn height(ui: &Ui) -> f32 {
    ui.available_height()
        .min(ui.clip_rect().bottom() - ui.cursor().top())
        .max(0.0)
}

pub(super) fn controls(ui: &mut Ui, id: &str, show: impl FnOnce(&mut Ui)) {
    // Keep room for the status and a file hit under its folder in a short dock.
    egui::ScrollArea::vertical()
        .id_salt(id)
        .min_scrolled_height(0.0)
        .max_height((height(ui) - 96.0).max(0.0))
        .show(ui, show);
}

pub(super) fn empty(ui: &mut Ui, height: f32, (label, hint): (&str, &str)) {
    let tr = Translation::shared(ui.ctx());
    let (label, hint) = (tr.text(label), tr.text(hint));
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), height),
        egui::Layout::centered_and_justified(egui::Direction::TopDown).with_cross_justify(false),
        |ui| {
            let response = ui.add(
                egui::Label::new(theme::secondary(label).size(10.0))
                    .halign(egui::Align::Center)
                    .selectable(false),
            );
            ui.ctx()
                .accesskit_node_builder(response.id, |node| node.set_description(hint));
            if response.contains_pointer() {
                egui::Tooltip::for_widget(&response)
                    .at_pointer()
                    .show(|ui| {
                        ui.label(hint);
                    });
            }
        },
    );
}
