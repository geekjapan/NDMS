// SPDX-License-Identifier: AGPL-3.0-only
// Object menu groups adapted from Nota MenuKit at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{
    self, Atom, AtomExt as _, AtomLayout, Button, Color32, Rect, RichText, Ui, Vec2,
};

pub(crate) use super::glyph::Glyph;
use super::{DANGER, SUBTLE, color, digits, glyph, readable, strong};
use crate::settings::{Shortcut, default_key, shown_key};

const ICON: f32 = 11.0;
const CHIP: f32 = 8.0;

/// The object a menu acts on: its colour, its name and, at the right edge, what it is.
pub(crate) fn header(ui: &mut Ui, name: &str, chip: Option<Color32>, badge: &str) {
    dense(ui);
    let chip_id = egui::Id::new("menu-header-chip");
    let mut row = AtomLayout::new(()).min_size(egui::vec2(0.0, 28.0));
    if chip.is_some() {
        row.push_right(Atom::custom(chip_id, Vec2::splat(CHIP)));
    }
    row.push_right(strong(name, 12.0).atom_shrink(true));
    if !badge.is_empty() {
        row.push_right(Atom::grow());
        row.push_right(digits(badge, 11.0).color(color(SUBTLE)));
    }
    let row = row.wrap_mode(egui::TextWrapMode::Truncate).show(ui);
    if let Some(rect) = row.rect(chip_id)
        && let Some(chip) = chip
    {
        ui.painter().rect_filled(rect, 2.0, chip);
    }
    row.response.widget_info(|| {
        let label = [name, badge].map(str::trim);
        let label = label.into_iter().filter(|part| !part.is_empty());
        egui::WidgetInfo::labeled(
            egui::WidgetType::Label,
            true,
            label.collect::<Vec<_>>().join(" · "),
        )
    });
    row.response.on_hover_text(name);
    ui.separator();
}

/// The row height and type of object menus, for one that has no header.
pub(crate) fn dense(ui: &mut Ui) {
    ui.set_min_width(154.0);
    ui.spacing_mut().item_spacing.y = 2.0;
    ui.spacing_mut().interact_size.y = 24.0;
    ui.style_mut()
        .text_styles
        .insert(egui::TextStyle::Button, readable(11.0));
}

/// A button that shows the current choice and opens the others.
///
/// egui remembers one open popup per window, so a combo box closes the popup that holds it.
/// In a popup the choices open as a submenu instead.
pub(crate) fn choices(
    ui: &mut Ui,
    salt: impl std::hash::Hash,
    current: &str,
    width: f32,
    content: impl FnOnce(&mut Ui),
) -> egui::Response {
    let close = egui::PopupCloseBehavior::CloseOnClick;
    choices_with(ui, salt, current, width, close, content)
}

/// Like `choices`, for one field among others: the popup that holds it stays open.
pub(crate) fn choice_field(
    ui: &mut Ui,
    salt: impl std::hash::Hash,
    current: &str,
    width: f32,
    content: impl FnOnce(&mut Ui),
) -> egui::Response {
    use egui::containers::menu;
    let in_menu = menu::is_in_menu(ui);
    let mut chosen = false;
    let close = egui::PopupCloseBehavior::CloseOnClickOutside;
    let field = choices_with(ui, salt, current, width, close, |ui| {
        if !in_menu {
            return content(ui);
        }
        // A submenu passes its own close on to the popup.
        let builder = egui::UiBuilder::new().closable();
        chosen = ui.scope_builder(builder, content).response.should_close();
    });
    if chosen {
        menu::MenuState::from_ui(ui, |state, _| state.open_item = None);
    }
    field
}

fn choices_with(
    ui: &mut Ui,
    salt: impl std::hash::Hash,
    current: &str,
    width: f32,
    close: egui::PopupCloseBehavior,
    content: impl FnOnce(&mut Ui),
) -> egui::Response {
    const HEIGHT: f32 = 220.0;
    if egui::containers::menu::is_in_menu(ui) {
        let button = Button::new(current)
            .truncate()
            .min_size(egui::vec2(width, 0.0));
        let config = egui::containers::menu::MenuConfig::new().close_behavior(close);
        return ui
            .push_id(salt, |ui| {
                ui.set_max_width(width);
                egui::containers::menu::SubMenuButton::from_button(button)
                    .config(config)
                    .ui(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(HEIGHT)
                            .show(ui, content);
                    })
                    .0
            })
            .inner;
    }
    egui::ComboBox::from_id_salt(salt)
        .selected_text(current)
        .width(width)
        .truncate()
        .height(HEIGHT)
        .show_ui(ui, content)
        .response
}

#[derive(Clone, Copy)]
pub(crate) enum Clipboard {
    Copy,
    Cut,
    Paste,
    PasteLinked,
    Duplicate,
}

#[derive(Clone, Copy)]
pub(crate) enum Object {
    Device,
    Clip,
    Selection,
}

impl Object {
    fn key(self, ctx: &egui::Context, id: Shortcut) -> String {
        match self {
            // The device chain reads the default keys only.
            Self::Device => default_key(ctx, id),
            Self::Clip | Self::Selection => shown_key(ctx, id),
        }
    }
}

pub(crate) fn clipboard(
    ui: &mut Ui,
    object: Object,
    can_copy: bool,
    can_paste: bool,
    paste_linked: Option<bool>,
    duplicate: Option<bool>,
) -> Option<Clipboard> {
    use Shortcut::{EditCopy, EditCut, EditDuplicate, EditPaste, EditPasteLinked};
    let (copy, cut, dup) = match object {
        Object::Device => ("Copy", "Cut", "Duplicate"),
        Object::Clip => ("Copy clip", "Cut clip", "Duplicate clip"),
        Object::Selection => ("Copy selection", "Cut selection", "Duplicate selection"),
    };
    let mut selected = None;
    for (action, icon, label, enabled, key) in [
        (Clipboard::Copy, Glyph::Copy, copy, Some(can_copy), EditCopy),
        (Clipboard::Cut, Glyph::Cut, cut, Some(can_copy), EditCut),
        (
            Clipboard::Paste,
            Glyph::Paste,
            "Paste",
            Some(can_paste),
            EditPaste,
        ),
        (
            Clipboard::PasteLinked,
            Glyph::Paste,
            "Paste linked",
            paste_linked,
            EditPasteLinked,
        ),
        (
            Clipboard::Duplicate,
            Glyph::Duplicate,
            dup,
            duplicate,
            EditDuplicate,
        ),
    ] {
        let key = object.key(ui.ctx(), key);
        if let Some(enabled) = enabled
            && item(ui, icon, label, enabled, &key)
        {
            selected = Some(action);
        }
    }
    selected
}

pub(crate) fn delete(ui: &mut Ui, object: Object, label: &str, enabled: bool) -> bool {
    ui.separator();
    let key = object.key(ui.ctx(), Shortcut::EditDelete);
    row(ui, Glyph::Trash, label, Some(color(DANGER)), enabled, &key).clicked()
}

/// A command with its icon. Give a `key` only where pressing it performs the same command.
pub(crate) fn item(ui: &mut Ui, icon: Glyph, label: &str, enabled: bool, key: &str) -> bool {
    row(ui, icon, label, None, enabled, key).clicked()
}

/// A command that is off while `blocked` holds the reason, which shows under the pointer.
pub(crate) fn item_unless(
    ui: &mut Ui,
    icon: Glyph,
    label: &str,
    blocked: Option<&str>,
    key: &str,
) -> bool {
    let row = row(ui, icon, label, None, blocked.is_none(), key);
    let clicked = row.clicked();
    if let Some(reason) = blocked {
        row.on_disabled_hover_text(reason);
    }
    clicked
}

pub(crate) fn submenu<R>(
    ui: &mut Ui,
    icon: Glyph,
    label: &str,
    contents: impl FnOnce(&mut Ui) -> R,
) -> egui::Response {
    let button = ui.menu_button((slot(), label), contents).response;
    let left = button.rect.left_center() + egui::vec2(ui.spacing().button_padding.x, 0.0);
    let ink = ui.style().interact(&button).text_color();
    glyph::paint(
        ui.painter(),
        Rect::from_center_size(left + egui::vec2(ICON / 2.0, 0.0), Vec2::splat(ICON)),
        icon,
        ink,
    );
    button
}

/// A submenu that shows its current value beside its name.
pub(crate) fn value_submenu<R>(
    ui: &mut Ui,
    icon: Glyph,
    label: &str,
    value: &str,
    contents: impl FnOnce(&mut Ui) -> R,
) -> egui::Response {
    let value = digits(value, 10.0).color(color(super::MUTED));
    let button = ui
        .menu_button((slot(), label, Atom::grow(), value), contents)
        .response;
    let left = button.rect.left_center() + egui::vec2(ui.spacing().button_padding.x, 0.0);
    let ink = ui.style().interact(&button).text_color();
    let icon_rect = Rect::from_center_size(left + egui::vec2(ICON / 2.0, 0.0), Vec2::splat(ICON));
    glyph::paint(ui.painter(), icon_rect, icon, ink);
    button.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, button.enabled(), label)
    });
    button
}

/// One of a submenu's choices, ticked when it is the current one.
pub(crate) fn choice(ui: &mut Ui, label: &str, chosen: bool) -> bool {
    let row = Button::new((slot(), label)).atom_ui(ui);
    if chosen && let Some(rect) = row.rect(egui::Id::new("menu-icon")) {
        let ink = ui.style().interact(&row.response).text_color();
        glyph::paint(ui.painter(), rect, Glyph::Tick, ink);
    }
    let row = row.response;
    row.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, row.enabled(), chosen, label)
    });
    if row.clicked() {
        ui.close();
    }
    row.clicked()
}

fn slot() -> Atom<'static> {
    Atom::custom(egui::Id::new("menu-icon"), Vec2::splat(ICON))
}

/// A command at the end of a menu that removes something.
pub(crate) fn danger(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    row(ui, Glyph::Trash, label, Some(color(DANGER)), enabled, "").clicked()
}

fn row(
    ui: &mut Ui,
    icon: Glyph,
    label: &str,
    ink: Option<Color32>,
    enabled: bool,
    key: &str,
) -> egui::Response {
    let row = command(ui, icon, label, ink, enabled, key);
    if row.clicked() {
        ui.close();
    }
    row
}

/// The row of a command, for a menu that decides itself when to close.
pub(crate) fn command(
    ui: &mut Ui,
    icon: Glyph,
    label: &str,
    ink: Option<Color32>,
    enabled: bool,
    key: &str,
) -> egui::Response {
    let mut text = RichText::new(label);
    if let Some(ink) = ink {
        text = text.color(ink);
    }
    let mut button = Button::new((slot(), text));
    if !key.is_empty() {
        button = button.shortcut_text(digits(key, 10.0).color(color(super::MUTED)));
    }
    let row = ui.add_enabled(enabled, |ui: &mut Ui| {
        let row = button.atom_ui(ui);
        if let Some(rect) = row.rect(egui::Id::new("menu-icon")) {
            let ink = ink.unwrap_or_else(|| ui.style().interact(&row.response).text_color());
            glyph::paint(ui.painter(), rect, icon, ink);
        }
        row.response
    });
    row.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, row.enabled(), label));
    if !key.is_empty() {
        ui.ctx()
            .accesskit_node_builder(row.id, |node| node.set_keyboard_shortcut(key));
    }
    row
}
