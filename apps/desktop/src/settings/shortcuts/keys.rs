// SPDX-License-Identifier: AGPL-3.0-only
// Key caps follow Nota PreferencesWindow.cs 1405-1425 and PreferencesWindow.Shortcuts.cs 361-404.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{
    Align2, Color32, FontId, KeyboardShortcut, Modifiers, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, pos2, vec2,
};

use crate::theme::{self, RadiusStep, color, radius, role_color};

const HEIGHT: f32 = 20.0;
const GAP: f32 = 4.0;
const PADDING: f32 = 6.0;

/// One text for each modifier and for the key, in the order of Shortcut.ToKeyCaps.
fn caps(ui: &Ui, shortcut: KeyboardShortcut) -> Vec<String> {
    let KeyboardShortcut {
        modifiers,
        logical_key,
    } = shortcut;
    let ctx = ui.ctx();
    let mac = ctx.os().is_mac();
    let command = modifiers.mac_cmd || modifiers.command;
    [
        // Outside macOS, Control is the Command key.
        (modifiers.ctrl || command && !mac, Modifiers::CTRL),
        (modifiers.alt, Modifiers::ALT),
        (command && mac, Modifiers::MAC_CMD),
        (modifiers.shift, Modifiers::SHIFT),
    ]
    .into_iter()
    .filter(|(held, _)| *held)
    .map(|(_, modifier)| ctx.format_modifiers(modifier))
    .chain([ctx.format_shortcut(&KeyboardShortcut::new(Modifiers::NONE, logical_key))])
    .collect()
}

/// Draws a cap for each key. Without a shortcut it draws `empty` in quiet text.
pub(super) fn show(
    ui: &mut Ui,
    shortcut: Option<KeyboardShortcut>,
    empty: &str,
    sense: Sense,
) -> Response {
    let ink = match shortcut {
        Some(_) => role_color("TextPrimary", color(theme::INK)),
        None => role_color("TextTertiary", color(theme::SUBTLE)),
    };
    let texts = shortcut.map_or_else(|| vec![empty.to_owned()], |shortcut| caps(ui, shortcut));
    let font = FontId::proportional(if shortcut.is_some() { 10.0 } else { 11.0 });
    let texts: Vec<_> = texts
        .into_iter()
        .map(|text| ui.painter().layout_no_wrap(text, font.clone(), ink))
        .collect();
    let width =
        |text: &std::sync::Arc<eframe::egui::Galley>| (text.size().x + 2.0 * PADDING).max(HEIGHT);
    let total = texts.iter().map(width).sum::<f32>() + GAP * (texts.len() - 1) as f32;
    let (rect, response) = ui.allocate_exact_size(vec2(total + 6.0, HEIGHT + 4.0), sense);
    if !ui.is_rect_visible(rect) {
        return response;
    }
    if response.has_focus() || response.hovered() && sense.senses_click() {
        let visuals = ui.style().interact(&response);
        ui.painter().rect(
            rect,
            radius(RadiusStep::Field, 4),
            if response.hovered() {
                visuals.weak_bg_fill
            } else {
                Color32::TRANSPARENT
            },
            if response.has_focus() {
                ui.visuals().selection.stroke
            } else {
                Stroke::NONE
            },
            StrokeKind::Inside,
        );
    }
    let mut left = rect.left() + 3.0;
    for text in texts {
        let cap = Rect::from_min_size(pos2(left, rect.top() + 2.0), vec2(width(&text), HEIGHT));
        if shortcut.is_some() {
            let painter = ui.painter();
            painter.rect(
                cap,
                radius(RadiusStep::Field, 4),
                role_color("BorderStrong", color(theme::SUBTLE)),
                Stroke::new(1.0, role_color("BorderDefault", color(theme::LINE))),
                StrokeKind::Inside,
            );
            let face = Rect::from_min_max(cap.min + vec2(1.0, 1.0), cap.max - vec2(1.0, 2.0));
            painter.rect_filled(
                face,
                radius(RadiusStep::Cell, 3),
                role_color("SurfaceRaised", color(theme::CONTROL)),
            );
        }
        let at = Align2::CENTER_CENTER
            .anchor_size(cap.center(), text.size())
            .min;
        ui.painter().galley(at, text, ink);
        left = cap.right() + GAP;
    }
    response
}
