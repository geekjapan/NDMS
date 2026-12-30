// SPDX-License-Identifier: AGPL-3.0-only
// Colour grid and shade order follow Nota MenuKit.Rows.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{
    Align, Align2, Color32, Layout, Sense, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo,
    WidgetType, vec2,
};

use crate::settings::Language;

use super::{AMBER, INK, LINE, MUTED, TRACKS, color, readable};

pub(crate) const SHADES: usize = 3;
pub(crate) const SIZE: usize = TRACKS.len() * SHADES;
pub(super) const SHADE_UP: Color32 = Color32::WHITE;
pub(super) const SHADE_DOWN: Color32 = Color32::from_rgb(23, 24, 26);
pub(super) const RETURN_A: Color32 = Color32::from_rgb(142, 157, 176);
pub(super) const RETURN_B: Color32 = Color32::from_rgb(122, 136, 154);

pub(super) fn paint(index: usize) -> Color32 {
    if index >= SIZE {
        return color([RETURN_A, RETURN_B][(index - SIZE) % 2]);
    }
    let base = color(TRACKS[index / SHADES]);
    let (toward, amount) = match index % SHADES {
        1 => (color(SHADE_UP), 0.24),
        2 => (color(SHADE_DOWN), 0.30),
        _ => return base,
    };
    let channel = |a, b| (f64::from(a) + (f64::from(b) - f64::from(a)) * amount) as u8;
    Color32::from_rgb(
        channel(base.r(), toward.r()),
        channel(base.g(), toward.g()),
        channel(base.b(), toward.b()),
    )
}

pub(crate) fn pick(ui: &mut Ui, language: Language, current: Option<i64>) -> Option<i32> {
    let mut choice = None;
    let auto_below = ui.available_width() < 206.0;
    let layout = if auto_below {
        Layout::top_down(Align::Min)
    } else {
        Layout::left_to_right(Align::Min)
    };
    ui.scope_builder(UiBuilder::new().layout(layout), |ui| {
        ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
        choice = swatches(ui, language, current, SHADES);
        if !auto_below {
            ui.add_space(4.0);
        }
        let label = language.text("Automatic");
        let caption = match language {
            Language::English => "Auto",
            Language::Japanese => label,
        };
        let font = readable(11.0);
        let width = ui
            .painter()
            .layout_no_wrap(caption.to_owned(), font.clone(), color(INK))
            .size()
            .x;
        let (rect, response) = ui.allocate_exact_size(
            vec2(
                (width + 10.0).max(40.0),
                if auto_below { 20.0 } else { 52.0 },
            ),
            Sense::click(),
        );
        let selected = current == Some(-1);
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::SelectableLabel,
                response.enabled(),
                selected,
                label,
            )
        });
        let ink = if response.has_focus() || response.hovered() {
            AMBER
        } else if selected {
            INK
        } else {
            LINE
        };
        ui.painter()
            .rect_stroke(rect, 3.0, Stroke::new(1.0, color(ink)), StrokeKind::Inside);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            caption,
            font,
            color(INK),
        );
        if response.clicked() {
            choice = Some(-1);
        }
    });
    choice
}

pub(crate) fn pick_inherited(ui: &mut Ui, language: Language, current: Option<i64>) -> Option<i32> {
    ui.label(match language {
        // "Color" is also the name of a device, which keeps its name.
        Language::English => "Color",
        Language::Japanese => "色",
    });
    swatches(ui, language, current, 2).map(|index| {
        if current == Some(i64::from(index)) {
            -1
        } else {
            index
        }
    })
}

fn swatches(ui: &mut Ui, language: Language, current: Option<i64>, shades: usize) -> Option<i32> {
    let mut choice = None;
    let cell = ((ui.available_width() - 16.0) / TRACKS.len() as f32).clamp(12.0, 16.0);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
        // Three 16 px rows with 2 px gaps match the 52 px Automatic button beside them.
        ui.spacing_mut().interact_size.y = 16.0;
        for shade in 0..shades {
            ui.horizontal(|ui| {
                for base in 0..TRACKS.len() {
                    let index = base * SHADES + shade;
                    let label = match (language, shade) {
                        (Language::English, 0) => format!("Color {}", base + 1),
                        (Language::English, 1) => format!("Color {} (Light)", base + 1),
                        (Language::English, _) => format!("Color {} (Dark)", base + 1),
                        (Language::Japanese, 0) => format!("色 {}", base + 1),
                        (Language::Japanese, 1) => format!("色 {}（明）", base + 1),
                        (Language::Japanese, _) => format!("色 {}（暗）", base + 1),
                    };
                    let selected = current == Some(index as i64);
                    let (rect, response) = ui.allocate_exact_size(vec2(cell, 16.0), Sense::click());
                    let response = if selected && shades < SHADES {
                        response
                            .on_hover_text(language.text("Choose again to use the inherited color"))
                    } else {
                        response.on_hover_text(&label)
                    };
                    response.widget_info(|| {
                        WidgetInfo::selected(
                            WidgetType::SelectableLabel,
                            response.enabled(),
                            selected,
                            label.as_str(),
                        )
                    });
                    let focused = response.hovered() || response.has_focus();
                    if focused || selected {
                        let ink = if selected && focused {
                            AMBER
                        } else if selected {
                            INK
                        } else {
                            MUTED
                        };
                        ui.painter().rect_stroke(
                            rect,
                            3.0,
                            Stroke::new(1.0, color(ink)),
                            StrokeKind::Inside,
                        );
                    }
                    ui.painter()
                        .rect_filled(rect.shrink(2.0), 2.0, paint(index));
                    if response.clicked() {
                        choice = Some(index as i32);
                    }
                }
            });
        }
    });
    choice
}

#[cfg(test)]
#[test]
fn f1933_saved_shades_follow_the_active_theme() {
    use crate::theme::{Appearance, ColorMode, Palette, apply_appearance, track_color};

    let ctx = eframe::egui::Context::default();
    let appearance = Appearance {
        dark: Some(Palette::StudioDark),
        ..Appearance::default()
    };
    apply_appearance(&ctx, false, appearance);
    assert_eq!(track_color(0), Color32::from_rgb(127, 184, 122));
    assert_eq!(track_color(1), Color32::from_rgb(157, 201, 153));

    let appearance = Appearance {
        color_mode: ColorMode::Light,
        ..appearance
    };
    apply_appearance(&ctx, false, appearance);
    assert_eq!(track_color(2), Color32::from_rgb(58, 95, 56));
    assert_eq!(track_color(28), Color32::from_rgb(78, 91, 109));
}
