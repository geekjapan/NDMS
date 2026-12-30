// SPDX-License-Identifier: AGPL-3.0-only
// Theme cards and actions follow Nota DAW at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

use eframe::egui::{self, Rect, Stroke, StrokeKind, pos2, vec2};

use super::{Preferences, Translation};
use crate::theme::{self, Accent, Appearance, ClipStyle, ColorMode, Palette, WaveformStyle};

impl Preferences {
    pub(super) fn base_appearance(&self) -> Appearance {
        let mut base = self.appearance;
        if self.user_dark_theme.is_some() || base.dark.is_none() {
            base.dark = Some(Palette::StudioDark);
        }
        if self.user_light_theme.is_some() {
            base.light = Palette::StudioLight;
        }
        base
    }
}

#[derive(Default)]
pub(super) struct Editor {
    picker: Option<AccentPicker>,
    themes: Option<(PathBuf, theme::user::UserThemes)>,
    refreshed: bool,
    catalog_reload: bool,
    theme_status: Option<String>,
    pub(super) submission: Option<ndms_mcp::ThemeDraft>,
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

    pub(super) fn take_catalog_reload(&mut self) -> bool {
        std::mem::take(&mut self.catalog_reload)
    }

    pub(super) fn reset_accent(&mut self) {
        self.picker = None;
    }

    /// The custom colour is worn while its picker is open, and kept when it closes.
    pub(super) fn picking(&self) -> bool {
        self.picker.is_some()
    }

    /// The colours of the theme on screen.
    fn worn<'a>(
        &'a self,
        draft: &Preferences,
        installed: &'a theme::user::CatalogThemes,
        system: Option<egui::Theme>,
    ) -> &'a serde_json::Value {
        let active = draft.base_appearance().active(system);
        let light = active.is_some_and(Palette::is_light);
        draft
            .user_theme_id(light)
            .zip(self.catalog())
            .and_then(|(id, manual)| {
                manual
                    .find(id, light)
                    .or_else(|| installed.find(manual, id, light))
            })
            .map_or_else(
                || active.unwrap_or(Palette::StudioDark).data(draft.classic),
                |theme| theme.data(),
            )
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Preferences,
        installed: &theme::user::CatalogThemes,
    ) {
        let translation = draft.translation();
        let tr = |s: &'static str| translation.text(s);
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Look"));
            for (classic, label) in [(false, new_look(&translation)), (true, tr("Classic"))] {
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
        self.theme_cards(ui, draft, &translation, installed);
        let wear = |appearance| {
            let colors = self.worn(draft, installed, ui.ctx().system_theme());
            theme::CardPreview::new(colors, appearance, draft.classic).accent
        };
        let base = draft.appearance;
        let fills = Accent::PRESETS.map(|(accent, _)| wear(Appearance { accent, ..base }));
        let chip = base.has_custom_accent.then(|| {
            wear(Appearance {
                accent: Accent::Custom,
                ..base
            })
        });
        let appearance = &mut draft.appearance;
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Accent"));
            ui.spacing_mut().item_spacing.x = 4.;
            let mut index = 0;
            let presets = Accent::PRESETS.map(|(value, name)| {
                let chosen = appearance.accent == value;
                let swatch = swatch(ui, tr(name), fills[index], chosen);
                index += 1;
                if swatch.clicked() {
                    appearance.accent = value;
                }
                swatch
            });
            theme::move_card_focus(&presets, false);
            ui.add_space(6.);
            let custom = custom_button(ui, &translation, chip, appearance.accent == Accent::Custom);
            ui.add_space(6.);
            // The name of the accent, or the custom colour itself.
            let name = Accent::PRESETS
                .into_iter()
                .find_map(|(value, name)| (value == appearance.accent).then_some(name));
            let readout = name.map_or_else(
                || {
                    let [r, g, b] = appearance.custom_accent;
                    format!("{} · #{r:02X}{g:02X}{b:02X}", custom_accent(&translation))
                },
                |name| tr(name).to_owned(),
            );
            ui.label(theme::secondary(readout).size(12.));
            let popup = egui::Popup::from_toggle_button_response(&custom)
                .width(282.)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    let opening = self.picker.is_none();
                    let picker = self
                        .picker
                        .get_or_insert_with(|| AccentPicker::new(appearance));
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                        (
                            appearance.accent,
                            appearance.custom_accent,
                            appearance.has_custom_accent,
                        ) = picker.before;
                        custom.request_focus();
                        ui.close();
                    } else if picker.show(ui, appearance, draft.classic, &translation, opening) {
                        custom.request_focus();
                        ui.close();
                    }
                });
            if popup.is_none_or(|popup| popup.response.should_close()) {
                self.reset_accent();
            }
        });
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

    fn theme_cards(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Preferences,
        translation: &Translation,
        installed: &theme::user::CatalogThemes,
    ) {
        let tr = |s| translation.text(s);
        let mut copy = None;
        let mut submission = None;
        let appearance = draft.base_appearance();
        let can_duplicate = self.themes.is_some();
        let catalog = self.catalog();
        let mut reveal = None;
        theme::list_card_fonts(
            ui.ctx(),
            catalog.into_iter().flat_map(|catalog| {
                let downloaded = installed.visible(catalog).map(|theme| &theme.draft);
                let themes = catalog.choices.iter().chain(downloaded);
                themes.filter_map(card_family)
            }),
        );
        for (mode, palettes) in [
            (ColorMode::Dark, Palette::DARK),
            (ColorMode::Light, Palette::LIGHT),
        ] {
            let light = mode == ColorMode::Light;
            let active =
                appearance.color_mode == mode || appearance.color_mode == ColorMode::System;
            let slot = if light {
                &mut draft.user_light_theme
            } else {
                &mut draft.user_dark_theme
            };
            ui.horizontal_wrapped(|ui| {
                let mut cards = Vec::new();
                let mut user_ids = Vec::new();
                let selected_user = slot.as_deref().filter(|id| {
                    catalog.is_some_and(|manual| {
                        manual.find(id, light).is_some()
                            || installed.find(manual, id, light).is_some()
                    })
                });
                for palette in palettes {
                    let pick = if light {
                        appearance.light
                    } else {
                        appearance.dark.unwrap_or(Palette::StudioDark)
                    };
                    let data = palette.data(draft.classic);
                    let sample = theme::CardPreview::new(data, appearance, draft.classic);
                    let card = theme_card(
                        ui,
                        palette.label(),
                        sample,
                        active && pick == palette && selected_user.is_none(),
                        None,
                        None,
                    );
                    if can_duplicate
                        && matches!(
                            card_menu(&card, translation, CardKind::BuiltIn),
                            Some(CardAction::Duplicate)
                        )
                    {
                        copy = Some((mode, data));
                    }
                    cards.push(card);
                }
                let manual = catalog
                    .into_iter()
                    .flat_map(|catalog| catalog.choices.iter().zip(catalog.files.iter()))
                    .map(|(user, file)| (user.id(), user, Err(file.as_os_str())));
                let downloaded = catalog
                    .into_iter()
                    .flat_map(|catalog| installed.visible(catalog))
                    .map(|theme| (theme.selector.as_str(), &theme.draft, Ok(&theme.receipt)));
                for (id, user, origin) in manual
                    .chain(downloaded)
                    .filter(|(_, user, _)| theme::user::is_light(user) == light)
                {
                    let receipt: Option<_> = origin.ok();
                    let data = user.data();
                    let name = theme::user::label(data["name"].as_str().unwrap_or(user.id()));
                    let sample = theme::CardPreview::new(data, appearance, draft.classic);
                    let warnings = user.validation()["warnings"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default();
                    let source = receipt.map_or_else(
                        || tr("User theme").to_owned(),
                        |item| {
                            format!(
                                "{} · {} · {}",
                                tr("Installed"),
                                theme::user::label(&item.author),
                                item.license
                            )
                        },
                    );
                    let caption = if warnings.is_empty() {
                        source
                    } else {
                        let word = if warnings.len() == 1 {
                            tr("warning")
                        } else {
                            tr("warnings")
                        };
                        format!("{source} · {} {word}", warnings.len())
                    };
                    let selected = active && selected_user == Some(id);
                    let card = ui
                        .push_id(id, |ui| {
                            let font = card_family(user);
                            theme_card(ui, &name, sample, selected, Some(&caption), font)
                        })
                        .inner;
                    if receipt.is_some() || !warnings.is_empty() {
                        let mut tip: Vec<_> = warnings
                            .iter()
                            .take(5)
                            .filter_map(|warning| warning["message"].as_str())
                            .collect();
                        let more = format!("+{}", warnings.len().saturating_sub(5));
                        if warnings.len() > 5 {
                            tip.push(&more);
                        }
                        if let Some(item) = receipt {
                            let source = theme::user::label(&item.publisher_source);
                            let attribution = theme::user::label(&item.attribution);
                            tip.splice(0..0, [caption.as_str(), source.as_str()]);
                            if !attribution.is_empty() {
                                tip.insert(2, &attribution);
                            }
                            let description = tip.join("\n");
                            ui.ctx().accesskit_node_builder(card.id, |node| {
                                node.set_description(description.as_str());
                            });
                            card.clone().on_hover_text(description);
                        } else {
                            card.clone().on_hover_text(tip.join("\n"));
                        }
                    }
                    let kind = match origin {
                        Ok(_) => CardKind::Installed,
                        Err(file) => CardKind::File(file),
                    };
                    match card_menu(&card, translation, kind) {
                        Some(CardAction::Duplicate) => copy = Some((mode, data)),
                        Some(CardAction::Reveal) => reveal = origin.err().map(OsStr::to_owned),
                        Some(CardAction::Submit) => submission = Some(user.clone()),
                        None => {}
                    }
                    cards.push(card);
                    user_ids.push(id);
                }
                if let Some(index) = theme::move_card_focus(&cards, false)
                    .or_else(|| cards.iter().position(egui::Response::clicked))
                {
                    if let Some(&palette) = palettes.get(index) {
                        *slot = None;
                        if light {
                            draft.appearance.light = palette;
                        } else {
                            draft.appearance.dark = Some(palette);
                        }
                    } else {
                        *slot = Some(user_ids[index - palettes.len()].to_owned());
                    }
                    if appearance.color_mode != ColorMode::System {
                        draft.appearance.color_mode = mode;
                    }
                }
            });
        }
        let copy = copy.map(|(mode, data)| (mode, data.clone()));
        self.submission = submission;
        let Some((path, catalog)) = &mut self.themes else {
            return;
        };
        if let Some(file) = reveal {
            self.theme_status = crate::file_reveal::reveal(&path.join(file)).err();
        }
        if let Some((mode, data)) = copy {
            let source_name = data["name"].as_str().expect("validated theme name");
            let name = if !translation.uses_japanese() {
                format!("{source_name} copy")
            } else {
                format!("{source_name} のコピー")
            };
            match theme::user::duplicate(path, data, &name) {
                Ok(id) => {
                    *catalog = theme::user::UserThemes::scan(path);
                    self.refreshed = true;
                    self.theme_status = None;
                    let light = mode == ColorMode::Light;
                    if catalog.find(&id, light).is_some() {
                        let slot = if light {
                            &mut draft.user_light_theme
                        } else {
                            &mut draft.user_dark_theme
                        };
                        *slot = Some(id);
                        if appearance.color_mode != ColorMode::System {
                            draft.appearance.color_mode = mode;
                        }
                    } else {
                        self.theme_status =
                            Some(tr("The theme copy was saved but could not be loaded").to_owned());
                    }
                }
                Err(error) => {
                    self.theme_status =
                        Some(format!("{} ({error})", tr("Could not duplicate theme")))
                }
            }
        }

        ui.horizontal_wrapped(|ui| {
            if ui.button(tr("Open themes folder")).clicked() {
                self.theme_status = theme::user::open_folder(path, |mut command| {
                    let mut child = command.spawn()?;
                    std::thread::spawn(move || child.wait());
                    Ok(())
                })
                .err()
                .map(|error| format!("{} ({error})", tr("Could not open themes folder")));
            }
            if ui.button(tr("Reload themes")).clicked() {
                self.catalog_reload = true;
                *catalog = theme::user::UserThemes::scan(path);
                self.refreshed = true;
                self.theme_status = None;
            }
        });
        if let Some(status) = &self.theme_status {
            ui.colored_label(theme::color(theme::WARNING), status);
        } else {
            ui.small(tr(
                "Theme files go in the Themes folder in NDMS’s data directory.",
            ));
        }
        for (mode, light, id) in [
            (ColorMode::Dark, false, draft.user_dark_theme.as_deref()),
            (ColorMode::Light, true, draft.user_light_theme.as_deref()),
        ] {
            if (draft.appearance.color_mode == ColorMode::System
                || draft.appearance.color_mode == mode)
                && let Some(id) = id
                && catalog.find(id, light).is_none()
                && installed.find(catalog, id, light).is_none()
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
}

/// A short name whose English also labels something else has its own entry in the tables.
fn named<'a>(translation: &'a Translation, entry: &'static str, english: &'static str) -> &'a str {
    let text = translation.text(entry);
    if text == entry { english } else { text }
}

fn new_look(translation: &Translation) -> &str {
    named(translation, "New look", "New")
}

fn custom_accent(translation: &Translation) -> &str {
    named(translation, "Custom accent", "Custom")
}

fn card_family(theme: &ndms_mcp::ThemeDraft) -> Option<&str> {
    theme.data()["font"]["family"].as_str()
}

/// A 14 px chip in a 22 px slot. Its ring says that it is chosen, or under the pointer.
fn swatch(ui: &mut egui::Ui, name: &str, fill: egui::Color32, chosen: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(22., 22.), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            response.enabled(),
            chosen,
            name,
        )
    });
    let chip = Rect::from_center_size(rect.center(), vec2(14., 14.));
    ui.painter().rect_filled(chip, 2., fill);
    ring(ui, rect, &response, chosen);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(name)
}

fn ring(ui: &egui::Ui, rect: Rect, response: &egui::Response, chosen: bool) {
    let ink = if chosen {
        theme::INK
    } else if response.hovered() || response.has_focus() {
        theme::LINE
    } else {
        return;
    };
    let stroke = Stroke::new(2., theme::color(ink));
    ui.painter()
        .rect_stroke(rect, 4., stroke, StrokeKind::Inside);
}

fn custom_button(
    ui: &mut egui::Ui,
    translation: &Translation,
    chip: Option<egui::Color32>,
    chosen: bool,
) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(
        custom_accent(translation).to_owned(),
        theme::readable(12.),
        theme::color(theme::INK),
    );
    let size = vec2(galley.size().x + 54., 28.);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let name = translation.text("Custom colour");
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            response.enabled(),
            chosen,
            name,
        )
    });
    let button = rect.shrink(3.);
    let fill = ui.style().interact(&response).weak_bg_fill;
    ui.painter().rect_filled(button, 4., fill);
    let square = Rect::from_min_size(button.min + vec2(4., 4.), vec2(14., 14.));
    let chip = chip.unwrap_or_else(|| theme::color(theme::SELECTED));
    ui.painter().rect_filled(square, 2., chip);
    let text = pos2(
        square.right() + 6.,
        button.center().y - galley.size().y / 2.,
    );
    let edit = pos2(text.x + galley.size().x + 6., button.center().y - 5.);
    ui.painter().galley(text, galley, theme::color(theme::INK));
    theme::glyph::paint(
        ui.painter(),
        Rect::from_min_size(edit, vec2(10., 10.)),
        theme::glyph::Glyph::Edit,
        theme::color(theme::MUTED),
    );
    ring(ui, rect, &response, chosen);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(name)
}

/// What the picker says about a colour (PreferencesWindow.Accent.cs:306-345).
pub(super) fn accent_note(color: [u8; 3], translation: &Translation) -> (String, bool) {
    type AccentOutcome = Result<(egui::Color32, bool), theme::Refusal>;
    let results = theme::custom_accent(color);
    let names = |keep: &dyn Fn(&AccentOutcome) -> bool| {
        let named = results.iter().filter(|(_, result)| keep(result));
        named
            .map(|(palette, _)| palette.label())
            .collect::<Vec<_>>()
    };
    let refused = names(&|result| result.is_err()).join(", ");
    let note = match results.iter().find_map(|(_, result)| result.err()) {
        None => {
            let moved = names(&|result| result.is_ok_and(|(_, moved)| moved));
            return if moved.is_empty() {
                (translation.text("Worn as is in every theme.").to_owned(), true)
            } else if moved.len() == results.len() {
                let all = "Lightness adjusted slightly in every theme so it stays readable.";
                (translation.text(all).to_owned(), true)
            } else {
                let some = "Lightness adjusted in {0} to stay readable.";
                let note = translation.text(some).replace("{0}", &moved.join(", "));
                (note, true)
            };
        }
        Some(theme::Refusal::Grey) => translation
            .text("Pick a colour, not a grey — the accent has to read as a colour.")
            .to_owned(),
        Some(theme::Refusal::Clash(state)) => {
            let state = match state {
                "Record" => "the record red",
                "Mute" => "mute",
                "Solo" => "solo",
                _ => "the meter green",
            };
            translation
                .text("Too close to {0} in {1} — pick another colour. The accent stays as it was.")
                .replace("{0}", translation.text(state))
                .replace("{1}", &refused)
        }
        Some(theme::Refusal::Unreadable) => translation
            .text(
                "No lightness keeps this readable in {0} — pick another colour. The accent stays as it was.",
            )
            .replace("{0}", &refused),
    };
    (note, false)
}

struct AccentPicker {
    before: (Accent, [u8; 3], bool),
    original: egui::Color32,
    hex: String,
    /// What is said under the colour, and whether it can be worn.
    note: Option<(String, bool)>,
}

impl AccentPicker {
    fn new(appearance: &Appearance) -> Self {
        let original = theme::color(theme::AMBER);
        let [r, g, b] = if appearance.has_custom_accent || appearance.accent == Accent::Custom {
            appearance.custom_accent
        } else {
            [original.r(), original.g(), original.b()]
        };
        Self {
            before: (
                appearance.accent,
                appearance.custom_accent,
                appearance.has_custom_accent,
            ),
            original,
            hex: format!("#{r:02X}{g:02X}{b:02X}"),
            note: None,
        }
    }

    fn show(
        &mut self,
        ui: &mut egui::Ui,
        appearance: &mut Appearance,
        classic: bool,
        translation: &Translation,
        opening: bool,
    ) -> bool {
        use egui::color_picker::{Alpha, color_picker_color32};
        ui.spacing_mut().slider_width = 264.;
        let [r, g, b] = parse_hex(&self.hex).unwrap_or(appearance.custom_accent);
        let mut color = egui::Color32::from_rgb(r, g, b);
        if color_picker_color32(ui, &mut color, Alpha::Opaque) {
            let [r, g, b, _] = color.to_array();
            self.hex = format!("#{r:02X}{g:02X}{b:02X}");
            self.apply_color(appearance, [r, g, b], translation);
        }
        let field = ui
            .horizontal(|ui| {
                let (chip, _) = ui.allocate_exact_size(vec2(36., 22.), egui::Sense::hover());
                let (old, new) = chip.split_left_right_at_fraction(0.5);
                ui.painter().rect_filled(old, 0., self.original);
                ui.painter().rect_filled(new, 0., color);
                let label = ui.label(translation.text("Hex colour"));
                theme::text_edit(
                    ui,
                    egui::TextEdit::singleline(&mut self.hex).desired_width(88.),
                )
                .labelled_by(label.id)
            })
            .inner;
        if opening {
            field.request_focus();
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), field.id) {
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(self.hex.len()),
                    )));
                state.store(ui.ctx(), field.id);
            }
        }
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if field.changed() || enter {
            if let Some(rgb) = parse_hex(&self.hex) {
                self.apply_color(appearance, rgb, translation);
            } else {
                let note = translation.text("Use three or six hexadecimal digits.");
                self.note = Some((note.to_owned(), false));
            }
        }
        let shown = parse_hex(&self.hex).unwrap_or(appearance.custom_accent);
        ui.horizontal(|ui| {
            for (palette, worn) in theme::custom_accent(shown) {
                let sample = theme::CardPreview::new(palette.data(classic), *appearance, classic);
                let (rect, response) = ui.allocate_exact_size(vec2(60., 24.), egui::Sense::hover());
                ui.painter().rect_filled(rect, 3., sample.panel);
                if let Ok((accent, moved)) = worn {
                    ui.painter().rect_filled(rect.shrink(5.), 2., accent);
                    if moved {
                        ui.painter().circle_filled(
                            rect.right_top() + vec2(-4., 4.),
                            2.,
                            sample.text,
                        );
                    }
                }
                response.on_hover_text(palette.label());
            }
        });
        let (note, worn) = self.note.clone().unwrap_or_else(|| {
            // Nothing new is worn yet.
            if self.before.0 == Accent::Custom {
                accent_note(shown, translation)
            } else {
                let pick = translation.text("Drag in the spectrum or type a colour.");
                (pick.to_owned(), true)
            }
        });
        let ink = if worn { theme::MUTED } else { theme::DANGER };
        ui.colored_label(theme::color(ink), note);
        enter
    }

    fn apply_color(
        &mut self,
        appearance: &mut Appearance,
        color: [u8; 3],
        translation: &Translation,
    ) {
        let note = accent_note(color, translation);
        if note.1 {
            appearance.accent = Accent::Custom;
            appearance.custom_accent = color;
            appearance.has_custom_accent = true;
        }
        self.note = Some(note);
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

enum CardAction {
    Duplicate,
    Reveal,
    Submit,
}

#[derive(Clone, Copy)]
enum CardKind<'a> {
    BuiltIn,
    /// A file in the Themes folder.
    File(&'a OsStr),
    Installed,
}

fn card_menu(
    card: &egui::Response,
    translation: &Translation,
    kind: CardKind<'_>,
) -> Option<CardAction> {
    use egui::SetOpenCommand;

    card.ctx.accesskit_node_builder(card.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Menu)
    });
    let keyboard = card.has_focus()
        && card
            .ctx
            .input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    let command = if card.secondary_clicked() || keyboard {
        Some(SetOpenCommand::Bool(true))
    } else if card.clicked() {
        Some(SetOpenCommand::Bool(false))
    } else {
        None
    };
    let mut action = None;
    egui::Popup::menu(card).open_memory(command).show(|ui| {
        let button = ui.button(translation.text("Duplicate"));
        if keyboard {
            button.request_focus();
        }
        if button.clicked() {
            action = Some(CardAction::Duplicate);
            ui.close();
        }
        if let CardKind::File(file) = kind {
            let show = translation
                .text("Show in {manager}")
                .replace("{manager}", crate::file_reveal::manager_name());
            let reveal = ui.button(show).on_hover_text(file.to_string_lossy());
            if reveal.clicked() {
                action = Some(CardAction::Reveal);
                ui.close();
            }
            if ui.button(translation.text("Submit theme…")).clicked() {
                action = Some(CardAction::Submit);
                ui.close();
            }
        }
    });
    action
}

fn theme_card(
    ui: &mut egui::Ui,
    name: &str,
    sample: theme::CardPreview,
    selected: bool,
    caption: Option<&str>,
    font: Option<&str>,
) -> egui::Response {
    let width = ui.max_rect().width().min(142.);
    let height = if caption.is_some() { 75. } else { 60. };
    let response = ui.add(egui::Button::selectable(selected, "").min_size(vec2(width, height)));
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            response.enabled(),
            selected,
            name,
        )
    });
    if let Some(caption) = caption {
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_description(caption));
    }
    let font = font.and_then(|family| theme::card_font(ui.ctx(), family));
    paint_theme_card(ui, response.rect, (name, font), sample, caption);
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    if selected || response.has_focus() {
        let color = if response.has_focus() {
            theme::color(theme::AMBER)
        } else {
            ui.visuals().selection.stroke.color
        };
        ui.painter().rect_stroke(
            response.rect,
            4.,
            Stroke::new(if response.has_focus() { 2. } else { 1. }, color),
            StrokeKind::Inside,
        );
    }
    response
}

pub(crate) fn catalog_theme_card(ui: &mut egui::Ui, draft: &ndms_mcp::ThemeDraft) {
    let width = ui.max_rect().width().min(142.);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 60.), egui::Sense::hover());
    let data = draft.data();
    let name = theme::user::label(data["name"].as_str().expect("validated theme name"));
    let sample = theme::CardPreview::new(data, Appearance::default(), false);
    paint_theme_card(ui, rect, (&name, None), sample, None);
}

fn paint_theme_card(
    ui: &egui::Ui,
    rect: Rect,
    (name, font): (&str, Option<egui::FontFamily>),
    sample: theme::CardPreview,
    caption: Option<&str>,
) {
    let art = rect.shrink(4.);
    let painter = ui.painter().with_clip_rect(art);
    let width = art.width();
    let at = |x: f32, y: f32, w: f32, h: f32| {
        Rect::from_min_size(art.min + vec2(x * width, y), vec2(w * width, h))
    };
    painter.rect_filled(art, 3., sample.background);
    painter.rect_filled(at(0., 4., 1., 8.), 0., sample.panel);
    for (x, fill) in [
        (0.03, sample.accent),
        (0.13, sample.control),
        (0.23, sample.control),
    ] {
        painter.rect_filled(at(x, 5., 0.08, 5.), sample.field_radius, fill);
    }
    painter.rect_filled(at(0., 13., 0.22, 20.), 0., sample.panel);
    painter.rect_filled(at(0.23, 13., 0.77, 20.), 0., sample.canvas);
    for (row, color) in sample.tracks.into_iter().enumerate() {
        let y = 14. + row as f32 * 5.;
        let x = [0.30, 0.42, 0.28, 0.59][row];
        painter.rect_filled(at(0.03, y + 1., 0.12, 1.), 0., sample.muted);
        painter.rect_filled(at(x, y, 0.25, 4.), sample.field_radius, color);
    }
    painter.rect_filled(at(0.54, 13., 0.008, 20.), 0., sample.accent);
    painter.rect_filled(at(0., 34., 1., 6.), 0., sample.panel);
    for x in [0.03, 0.51] {
        painter.rect_filled(at(x, 35., 0.46, 4.), sample.card_radius, sample.card);
    }
    let text = |label: &str, height, font: egui::FontId| {
        let galley = egui::WidgetText::from(egui::RichText::new(label).font(font)).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            art.width() - 4.,
            egui::TextStyle::Body,
        );
        let origin = pos2(art.center().x, art.min.y + height) - galley.size() / 2.;
        painter.galley(origin, galley, sample.text);
    };
    let mut own = theme::readable(11.);
    if let Some(family) = font {
        own.family = family;
    }
    text(name, 45., own);

    if let Some(caption) = caption {
        text(caption, 59., theme::readable(10.));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_preference_reopens_and_old_appearance_defaults_to_smooth() {
        let legacy: Appearance = serde_json::from_str(r#"{"clip_style":"Tinted"}"#).unwrap();
        assert_eq!(legacy.waveform_style, WaveformStyle::Smooth);
        let mut draft = Preferences {
            language: crate::settings::Language::English,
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
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.show(ui, &mut draft, &theme::user::CatalogThemes::default())
                    });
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
        let mut editor = AccentPicker::new(&appearance);
        let english = Preferences::default().translation();
        editor.apply_color(&mut appearance, parse_hex("#a3f").unwrap(), &english);
        assert_eq!(appearance.custom_accent, [0xAA, 0x33, 0xFF]);
        assert!(editor.note.as_ref().is_some_and(|(_, worn)| *worn));

        for invalid in ["#777777", "#F06A6E"] {
            editor.apply_color(&mut appearance, parse_hex(invalid).unwrap(), &english);
            assert!(editor.note.as_ref().is_some_and(|(_, worn)| !worn));
            assert_eq!(appearance.custom_accent, [0xAA, 0x33, 0xFF]);
        }
        for malformed in ["#1234", "#１12", "orange"] {
            assert!(parse_hex(malformed).is_none());
        }
    }
}
