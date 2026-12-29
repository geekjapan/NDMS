// SPDX-License-Identifier: AGPL-3.0-only
// Object menu groups adapted from Nota MenuKit at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Button, Key, Modifiers, Ui};

use super::{DANGER, SUBTLE, color, digits, readable, strong};

pub(crate) fn header(ui: &mut Ui, name: &str, badge: &str) {
    ui.set_min_width(154.0);
    ui.spacing_mut().item_spacing.y = 2.0;
    ui.spacing_mut().interact_size.y = 24.0;
    ui.style_mut()
        .text_styles
        .insert(egui::TextStyle::Button, readable(11.0));
    ui.horizontal(|ui| {
        ui.set_min_height(28.0);
        ui.add(egui::Label::new(strong(name, 12.0)).truncate());
        if !badge.is_empty() {
            ui.label(digits(badge, 11.0).color(color(SUBTLE)));
        }
    });
    ui.separator();
}

#[derive(Clone, Copy)]
pub(crate) enum Clipboard {
    Copy,
    Cut,
    Paste,
    PasteLinked,
    Duplicate,
}

pub(crate) enum Object {
    Device,
    Clip,
    Selection,
}

pub(crate) fn clipboard(
    ui: &mut Ui,
    object: Object,
    can_copy: bool,
    can_paste: bool,
    paste_linked: Option<bool>,
    duplicate: Option<bool>,
) -> Option<Clipboard> {
    let (copy, cut, dup) = match object {
        Object::Device => ("Copy", "Cut", "Duplicate"),
        Object::Clip => ("Copy clip", "Cut clip", "Duplicate clip"),
        Object::Selection => ("Copy selection", "Cut selection", "Duplicate selection"),
    };
    let duplicate_key = (!matches!(object, Object::Clip)).then_some(Key::D);
    let mut selected = None;
    for (action, label, enabled, key) in [
        (Clipboard::Copy, copy, Some(can_copy), Some(Key::C)),
        (Clipboard::Cut, cut, Some(can_copy), Some(Key::X)),
        (Clipboard::Paste, "Paste", Some(can_paste), Some(Key::V)),
        (Clipboard::PasteLinked, "Paste linked", paste_linked, None),
        (Clipboard::Duplicate, dup, duplicate, duplicate_key),
    ] {
        let Some(enabled) = enabled else { continue };
        if command(
            ui,
            label.into(),
            enabled,
            key.map(|key| (Modifiers::COMMAND, key)),
        ) {
            selected = Some(action);
        }
    }
    selected
}

pub(crate) fn delete(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    ui.separator();
    let key = if cfg!(target_os = "macos") {
        Key::Backspace
    } else {
        Key::Delete
    };
    command(
        ui,
        egui::RichText::new(label).color(color(DANGER)),
        enabled,
        Some((Modifiers::NONE, key)),
    )
}

fn command(
    ui: &mut Ui,
    label: egui::RichText,
    enabled: bool,
    key: Option<(Modifiers, Key)>,
) -> bool {
    let shortcut = key.map(|(mods, key)| {
        ui.ctx()
            .format_shortcut(&egui::KeyboardShortcut::new(mods, key))
    });
    let mut button = Button::new(label.clone());
    if let Some(shortcut) = &shortcut {
        button = button.shortcut_text(digits(shortcut, 10.0).color(color(super::MUTED)));
    }
    let row = ui.add_enabled(enabled, button);
    row.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, row.enabled(), label.text())
    });
    if let Some(shortcut) = shortcut {
        ui.ctx()
            .accesskit_node_builder(row.id, |node| node.set_keyboard_shortcut(shortcut));
    }
    if row.clicked() {
        ui.close();
    }
    row.clicked()
}
