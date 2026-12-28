// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Path, PathBuf};

use eframe::egui::{self, Rect, Stroke, StrokeKind, pos2, vec2};

use super::{Language, Preferences};
use crate::theme::{self, Accent, Appearance, ClipStyle, ColorMode, Palette, WaveformStyle};

#[derive(Default)]
pub(super) struct Editor {
    hex: Option<String>,
    error: Option<&'static str>,
    themes: Option<(PathBuf, theme::user::UserThemes)>,
    refreshed: bool,
}

impl Editor {
    pub(super) fn new(root: Option<&Path>) -> Self {
        Self {
            themes: root.map(|path| (path.to_owned(), theme::user::UserThemes::scan(path))),
            refreshed: root.is_some(),
            ..Self::default()
        }
    }

    pub(super) fn catalog(&self) -> Option<&theme::user::UserThemes> {
        self.themes.as_ref().map(|(_, catalog)| catalog)
    }

    pub(super) fn take_catalog(&mut self) -> Option<theme::user::UserThemes> {
        self.themes.take().map(|(_, catalog)| catalog)
    }

    pub(super) fn take_refreshed(&mut self) -> bool {
        std::mem::take(&mut self.refreshed)
    }

    pub(super) fn reset_accent(&mut self) {
        self.hex = None;
        self.error = None;
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, draft: &mut Preferences) {
        let lang = draft.language;
        let tr = |s: &'static str| lang.text(s);
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Look"));
            for (classic, label) in [(false, tr("Current")), (true, tr("Classic"))] {
                let selected = draft.classic == classic;
                let choice = ui.selectable_value(&mut draft.classic, classic, label);
                choice.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        choice.enabled(),
                        selected,
                        label,
                    )
                });
            }
        });
        ui.horizontal_wrapped(|ui| {
            let label = ui.label(tr("Detail panel tabs"));
            for (text, caption) in [(false, "Icons"), (true, "Text")] {
                ui.selectable_value(&mut draft.detail_tab_text, text, tr(caption))
                    .labelled_by(label.id);
            }
        });
        if crate::workspace_ui::app_menu::enabled(ui.ctx()) {
            ui.horizontal_wrapped(|ui| {
                let label = ui.label(tr("Menu bar"));
                for (shown, caption) in [(false, "Hidden"), (true, "Shown")] {
                    ui.selectable_value(&mut draft.show_menu_bar, shown, tr(caption))
                        .labelled_by(label.id);
                }
            });
        }
        let appearance = &mut draft.appearance;
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Clips"));
            for (style, label) in [
                (ClipStyle::FollowLook, "Follow look"),
                (ClipStyle::Solid, "Solid"),
                (ClipStyle::Tinted, "Tinted"),
            ] {
                ui.selectable_value(&mut appearance.clip_style, style, tr(label));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Waveform"));
            for (style, label) in [
                (WaveformStyle::Smooth, "Smooth"),
                (WaveformStyle::Solid, "Solid waveform"),
                (WaveformStyle::Bars, "Bars"),
            ] {
                ui.selectable_value(&mut appearance.waveform_style, style, tr(label));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Colour theme"));
            for (mode, label) in [
                (ColorMode::Dark, "Dark"),
                (ColorMode::Light, "Light"),
                (ColorMode::System, "Follow system"),
            ] {
                ui.selectable_value(&mut appearance.color_mode, mode, tr(label));
            }
        });
        for (mode, palettes) in [
            (ColorMode::Dark, Palette::DARK),
            (ColorMode::Light, Palette::LIGHT),
        ] {
            ui.horizontal_wrapped(|ui| {
                for palette in palettes {
                    let pick = if palette.is_light() {
                        appearance.light
                    } else {
                        appearance.dark.unwrap_or(Palette::StudioDark)
                    };
                    let user_theme = if palette.is_light() {
                        &mut draft.user_light_theme
                    } else {
                        &mut draft.user_dark_theme
                    };
                    let selected = pick == palette
                        && user_theme.is_none()
                        && (appearance.color_mode == ColorMode::System
                            || appearance.color_mode == mode);
                    if palette_card(ui, palette, draft.classic, selected).clicked() {
                        *user_theme = None;
                        if palette.is_light() {
                            appearance.light = palette;
                        } else {
                            appearance.dark = Some(palette);
                        }
                        if appearance.color_mode != ColorMode::System {
                            appearance.color_mode = mode;
                        }
                    }
                }
            });
        }
        self.user_themes(ui, draft);
        let appearance = &mut draft.appearance;
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Accent"));
            for (value, label) in Accent::OPTIONS {
                ui.selectable_value(&mut appearance.accent, value, tr(label));
            }
        });
        if appearance.accent == Accent::Custom {
            self.custom_color(ui, appearance, lang);
        }
        ui.horizontal_wrapped(|ui| {
            let label = ui.label(tr("Phrase lines"));
            egui::ComboBox::from_id_salt("arrangement-phrase-lines")
                .selected_text(tr(draft.phrase_bars.label()))
                .show_ui(ui, |ui| {
                    for (bars, name) in crate::edit_grid::PhraseBars::OPTIONS {
                        ui.selectable_value(&mut draft.phrase_bars, bars, tr(name));
                    }
                })
                .response
                .labelled_by(label.id);
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Interface scale"));
            for scale in theme::SCALES {
                ui.selectable_value(&mut appearance.scale, scale, format!("{scale}%"));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Text size"));
            for (step, label) in theme::TEXT_STEPS {
                ui.selectable_value(&mut appearance.text_step, step, tr(label));
            }
        });
    }

    fn user_themes(&mut self, ui: &mut egui::Ui, draft: &mut Preferences) {
        let Some((path, catalog)) = &mut self.themes else {
            return;
        };
        let tr = |s| draft.language.text(s);
        ui.horizontal(|ui| {
            ui.label(tr("User themes"));
            if ui.button(tr("Reload themes")).clicked() {
                *catalog = theme::user::UserThemes::scan(path);
                self.refreshed = true;
            }
        });
        ui.small(tr(
            "Theme files go in the Themes folder in NDMS’s data directory.",
        ));
        ui.horizontal_wrapped(|ui| {
            for theme in &catalog.choices {
                let (mode, slot) = if theme::user::is_light(theme) {
                    (ColorMode::Light, &mut draft.user_light_theme)
                } else {
                    (ColorMode::Dark, &mut draft.user_dark_theme)
                };
                let active_mode = draft.appearance.color_mode;
                let selected = slot.as_deref() == Some(theme.id())
                    && (active_mode == mode || active_mode == ColorMode::System);
                let name = theme::user::label(theme.data()["name"].as_str().unwrap_or(theme.id()));
                if ui
                    .push_id(theme.id(), |ui| ui.selectable_label(selected, name))
                    .inner
                    .clicked()
                {
                    *slot = Some(theme.id().to_owned());
                    if active_mode != ColorMode::System {
                        draft.appearance.color_mode = mode;
                    }
                }
            }
        });
        for (mode, light, id) in [
            (ColorMode::Dark, false, draft.user_dark_theme.as_deref()),
            (ColorMode::Light, true, draft.user_light_theme.as_deref()),
        ] {
            if (draft.appearance.color_mode == ColorMode::System
                || draft.appearance.color_mode == mode)
                && let Some(id) = id
                && catalog.find(id, light).is_none()
            {
                ui.small(format!(
                    "{} ({})",
                    tr("Using the built-in theme because this user theme is unavailable"),
                    theme::user::label(id)
                ));
            }
        }
        if !catalog.problems.is_empty() {
            ui.label(tr("Some theme files could not be loaded"));
            for (file, reason) in &catalog.problems {
                ui.small(format!("{file} • {reason}"));
            }
        }
    }

    fn custom_color(&mut self, ui: &mut egui::Ui, appearance: &mut Appearance, lang: Language) {
        ui.horizontal(|ui| {
            let label = ui.label(lang.text("Hex colour"));
            let mut color = appearance.custom_accent;
            if ui
                .color_edit_button_srgb(&mut color)
                .labelled_by(label.id)
                .changed()
            {
                self.apply_color(appearance, color);
                self.hex = None;
            }
            let current = appearance.custom_accent;
            let hex = self.hex.get_or_insert_with(|| {
                format!("#{:02X}{:02X}{:02X}", current[0], current[1], current[2])
            });
            let input = theme::text_edit(ui, egui::TextEdit::singleline(hex).desired_width(68.))
                .labelled_by(label.id);
            if input.lost_focus() {
                if let Some(candidate) = parse_hex(hex) {
                    self.apply_color(appearance, candidate);
                } else {
                    self.error = Some("Use three or six hexadecimal digits.");
                }
            }
        });
        if let Some(error) = self.error {
            ui.label(lang.text(error));
        }
    }

    fn apply_color(&mut self, appearance: &mut Appearance, color: [u8; 3]) {
        self.error = theme::invalid_custom_accent(color);
        if self.error.is_none() {
            appearance.custom_accent = color;
        }
    }
}

fn parse_hex(text: &str) -> Option<[u8; 3]> {
    let text = text.trim();
    let text = text.strip_prefix('#').unwrap_or(text);
    if !matches!(text.len(), 3 | 6) || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let color = u32::from_str_radix(text, 16).ok()?;
    if text.len() == 3 {
        Some([
            ((color >> 8) as u8 & 15) * 17,
            ((color >> 4) as u8 & 15) * 17,
            (color as u8 & 15) * 17,
        ])
    } else {
        Some([(color >> 16) as u8, (color >> 8) as u8, color as u8])
    }
}

fn palette_card(
    ui: &mut egui::Ui,
    palette: Palette,
    classic: bool,
    selected: bool,
) -> egui::Response {
    let response =
        ui.add(egui::Button::selectable(selected, palette.label()).min_size(vec2(142., 58.)));
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            response.enabled(),
            selected,
            palette.label(),
        )
    });
    let [base, canvas, panel, ink, accent, first, second] = palette.sample(classic);
    let art = response.rect.shrink(4.);
    let preview = Rect::from_min_max(art.min, pos2(art.right(), art.bottom() - 16.));
    let painter = ui.painter();
    painter.rect_filled(art, 3., base);
    let sidebar = preview.left() + preview.width() * 0.21;
    painter.rect_filled(
        Rect::from_min_max(pos2(sidebar, preview.top() + 7.), preview.max),
        0.,
        canvas,
    );
    painter.rect_filled(
        Rect::from_min_max(preview.min, pos2(sidebar, preview.bottom())),
        0.,
        panel,
    );
    let start = sidebar + 8.;
    let top = preview.top() + 9.;
    painter.rect_filled(
        Rect::from_min_size(pos2(start, top), vec2(42., 7.)),
        2.,
        first,
    );
    painter.rect_filled(
        Rect::from_min_size(pos2(start + 35., top + 9.), vec2(33., 7.)),
        2.,
        second,
    );
    painter.vline(start + 21., preview.y_range(), Stroke::new(1., accent));
    painter.text(
        pos2(art.center().x, art.bottom() - 7.),
        egui::Align2::CENTER_CENTER,
        palette.label(),
        theme::readable(11.),
        ink,
    );
    if selected || response.has_focus() {
        let color = if response.has_focus() {
            theme::color(theme::AMBER)
        } else {
            ui.visuals().selection.stroke.color
        };
        painter.rect_stroke(
            response.rect,
            4.,
            Stroke::new(1., color),
            StrokeKind::Inside,
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_preference_reopens_and_old_appearance_defaults_to_smooth() {
        let legacy: Appearance = serde_json::from_str(r#"{"clip_style":"Tinted"}"#).unwrap();
        assert_eq!(legacy.waveform_style, WaveformStyle::Smooth);
        let mut draft = Preferences {
            language: Language::English,
            appearance: legacy,
            ..Preferences::default()
        };
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut editor = Editor::default();
        let mut draw = |events| {
            ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(780.0, 400.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| editor.show(ui, &mut draft));
                },
            )
        };
        let output = draw(vec![]);
        let (bars, _) = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| node.label() == Some("Bars"))
            .expect("Appearance exposes the Bars choice");
        draw(vec![egui::Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target: bars,
                data: None,
            },
        )]);
        let encoded = serde_json::to_string(&draft.appearance).unwrap();
        let restored: Appearance = serde_json::from_str(&encoded).unwrap();
        assert_eq!(restored.waveform_style, WaveformStyle::Bars);
        assert_eq!(restored.clip_style, ClipStyle::Tinted);
    }

    #[test]
    fn custom_accent_accepts_hex_but_refuses_grey_and_state_colours() {
        let mut appearance = Appearance::default();
        let mut editor = Editor::default();
        editor.apply_color(&mut appearance, parse_hex("#a3f").unwrap());
        assert_eq!(appearance.custom_accent, [0xAA, 0x33, 0xFF]);
        assert!(editor.error.is_none());

        for invalid in ["#777777", "#F06A6E"] {
            editor.apply_color(&mut appearance, parse_hex(invalid).unwrap());
            assert!(editor.error.is_some());
            assert_eq!(appearance.custom_accent, [0xAA, 0x33, 0xFF]);
        }
        for malformed in ["#1234", "#１12", "orange"] {
            assert!(parse_hex(malformed).is_none());
        }
    }
}
