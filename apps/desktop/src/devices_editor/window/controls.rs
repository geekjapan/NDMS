// SPDX-License-Identifier: AGPL-3.0-only
// Device window chrome follows Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Ui};
use ndms_session::{
    Command, DeviceKind,
    preset::{self, FactoryPreset, PresetPatch, PresetTarget, factory_catalog},
};

use super::{Card, Chain, kind};
use crate::{settings::Language, theme};

#[derive(Clone, Copy)]
pub(in crate::devices_editor) enum Choice {
    Init,
    Preset(usize),
}

pub(in crate::devices_editor) fn track_preset(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
) -> Option<Command> {
    let builtin = kind(card)?;
    let tag = preset::state(chain.session, chain.track, card.stage, card.slot);
    let caption = if tag.name.is_empty() {
        "Init".into()
    } else if tag.modified {
        format!("{} *", tag.name)
    } else {
        tag.name
    };
    let presets = factory_presets(card.stage, builtin);
    let own_init = presets.iter().position(|preset| preset.name() == "Init");
    let selected = if tag.id.is_empty() {
        own_init
    } else {
        presets.iter().position(|preset| preset.id == tag.id)
    };
    let choice = picker(
        ui,
        chain.language,
        &names(&presets),
        selected,
        own_init.is_none(),
        false,
        &caption,
    )?;
    let (patch, tag) = match choice {
        Choice::Init => (
            PresetPatch::factory(card.stage, builtin, &Default::default(), true)?,
            Default::default(),
        ),
        Choice::Preset(index) => {
            let preset = presets[index];
            let tag = if preset.name() == "Init" {
                Default::default()
            } else {
                (preset.id.clone(), preset.name().to_owned())
            };
            (preset.patch(true)?, tag)
        }
    };
    Some(Command::ApplyDevicePreset {
        target: PresetTarget::InPlace {
            track: chain.track,
            index: card.slot,
        },
        patch,
        tag: Some(tag),
    })
}

pub(super) fn child_preset(
    ui: &mut Ui,
    language: Language,
    stage: DeviceKind,
    builtin: i32,
    current: Option<&str>,
) -> Option<&'static FactoryPreset> {
    let caption = current
        .and_then(|id| id.split_once('/'))
        .map_or("Init", |(_, name)| name);
    let presets = factory_presets(stage, builtin);
    let selected = presets
        .iter()
        .position(|preset| Some(preset.id.as_str()) == current);
    match picker(
        ui,
        language,
        &names(&presets),
        selected,
        false,
        false,
        caption,
    )? {
        Choice::Preset(index) => Some(presets[index]),
        Choice::Init => None,
    }
}

fn factory_presets(stage: DeviceKind, builtin: i32) -> Vec<&'static FactoryPreset> {
    factory_catalog()
        .iter()
        .filter(|preset| preset.kind == stage && preset.builtin_kind == builtin)
        .collect()
}

fn names<'a>(presets: &[&'a FactoryPreset]) -> Vec<&'a str> {
    presets.iter().map(|preset| preset.name()).collect()
}

/// The preset list with its step buttons. `add_init` puts an Init entry before the presets;
/// stepping past either end then stops there. A `compact` list has the steps in its menu, as on
/// Nota's small cards (`DeviceCardKit.PresetKey`).
pub(in crate::devices_editor) fn picker(
    ui: &mut Ui,
    language: Language,
    presets: &[&str],
    selected: Option<usize>,
    add_init: bool,
    compact: bool,
    caption: &str,
) -> Option<Choice> {
    let last = presets.len().checked_sub(1)?;
    let steps = [
        (
            "‹",
            localized(language, "Previous preset", "前のプリセット"),
            match selected {
                Some(0) if add_init => Choice::Init,
                Some(i) if i > 0 => Choice::Preset(i - 1),
                _ => Choice::Preset(last),
            },
        ),
        (
            "›",
            localized(language, "Next preset", "次のプリセット"),
            match selected {
                Some(i) if i < last => Choice::Preset(i + 1),
                Some(_) if add_init => Choice::Init,
                _ => Choice::Preset(0),
            },
        ),
    ];
    ui.scope(|ui| {
        let mut choice = None;
        ui.horizontal(|ui| {
            let [previous, next] = &steps;
            if !compact && named_button(ui, previous.0, previous.1).clicked() {
                choice = Some(previous.2);
            }
            let button_room = if compact {
                0.0
            } else {
                ui.spacing().interact_size.x
                    + ui.spacing().item_spacing.x
                    + ui.spacing().button_padding.x * 2.0
            };
            egui::ComboBox::from_id_salt("window-preset")
                .selected_text(caption)
                .height(if compact { 340.0 } else { 260.0 })
                .width((ui.available_width() - button_room).clamp(12.0, 156.0))
                .truncate()
                .show_ui(ui, |ui| {
                    let mut row = |ui: &mut Ui, selected, text: &str, value| {
                        if ui.selectable_label(selected, text).clicked() {
                            choice = Some(value);
                            ui.close();
                        }
                    };
                    if compact {
                        for (_, name, value) in steps {
                            row(ui, false, name, value);
                        }
                        ui.separator();
                    }
                    if add_init {
                        let init = selected.is_none() && caption == "Init";
                        row(ui, init, "Init", Choice::Init);
                        ui.separator();
                    }
                    for (index, preset) in presets.iter().enumerate() {
                        row(ui, selected == Some(index), preset, Choice::Preset(index));
                    }
                })
                .response
                .on_hover_text(localized(
                    language,
                    "Factory presets",
                    "ファクトリープリセット",
                ));
            if !compact && named_button(ui, next.0, next.1).clicked() {
                choice = Some(next.2);
            }
        });
        choice
    })
    .inner
}

/// What the two size buttons and the gap before them take up in the current style.
pub(in crate::devices_editor) fn size_width(ui: &Ui) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = |text: &str| {
        let ink = egui::Color32::PLACEHOLDER;
        let galley = ui.painter().layout_no_wrap(text.into(), font.clone(), ink);
        galley.size().x
    };
    let spacing = ui.spacing();
    text("S") + text("L") + 4.0 * spacing.button_padding.x + 2.0 * spacing.item_spacing.x
}

pub(in crate::devices_editor) fn size(ui: &mut Ui, language: Language, mini: bool) -> Option<bool> {
    let mut selected = mini;
    ui.horizontal(|ui| {
        for (text, value, help) in [
            (
                "S",
                true,
                localized(language, "Small device view", "小さいデバイス表示"),
            ),
            (
                "L",
                false,
                localized(language, "Large device view", "大きいデバイス表示"),
            ),
        ] {
            let response = ui
                .selectable_value(&mut selected, value, text)
                .on_hover_text(help);
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    response.enabled(),
                    selected == value,
                    help,
                )
            });
        }
    });
    (selected != mini).then_some(selected)
}

pub(super) fn child_bypass(
    ui: &mut Ui,
    language: Language,
    name: &str,
    (mut bypassed, may_activate): (bool, bool),
) -> Option<bool> {
    let label = localized(language, "Bypass", "バイパス");
    let response = ui.add_enabled(
        !bypassed || may_activate,
        egui::Checkbox::new(&mut bypassed, label),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Checkbox,
            response.enabled(),
            bypassed,
            format!("{label} {name}"),
        )
    });
    response.changed().then_some(bypassed)
}

pub(in crate::devices_editor) fn instrument_view(
    builtin: i32,
    values: Option<&[f32]>,
) -> Option<(usize, bool)> {
    let index = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == builtin)?
        .parameters
        .iter()
        .rposition(|parameter| parameter.id == "view")?;
    let value = *values?.get(index)?;
    Some((index, value >= 0.5))
}

pub(super) fn footer(
    ui: &mut Ui,
    language: Language,
    location: &str,
    voices: Option<u32>,
    badge: &str,
) {
    ui.separator();
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.label(theme::secondary(badge.to_uppercase()))
            .on_hover_text(badge);
        if let Some(count) = voices {
            let label = match language {
                Language::English if count == 1 => "voice",
                Language::English => "voices",
                Language::Japanese => "ボイス",
            };
            ui.label(theme::secondary(format!("{count} {label}")));
        }
        let response = ui
            .add(egui::Label::new(theme::secondary(location)).truncate())
            .on_hover_text(location);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, location));
    });
    if voices.is_some() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }
}

pub(super) fn stage_name(stage: DeviceKind) -> &'static str {
    match stage {
        DeviceKind::Midi => "MIDI Effect",
        DeviceKind::Instrument => "Instrument",
        DeviceKind::Audio => "Effect",
    }
}

pub(super) fn badge(stage: DeviceKind, builtin: i32) -> &'static str {
    match stage {
        DeviceKind::Midi => "MIDI Effect",
        DeviceKind::Instrument => [
            "Subtractive",
            "Built-in",
            "Modal",
            "Instrument Rack",
            "Drums",
            "Wavetable",
            "Subtractive",
            "Bass synth",
            "Gen keys",
            "FM",
            "Granular",
            "Vector",
            "Drum machine",
            "Mono · Model-D",
            "Analog poly",
            "Paraphonic",
            "Electric piano",
            "Multisample",
            "Morphing poly",
            "External MIDI",
        ]
        .get(builtin as usize)
        .copied()
        .unwrap_or("Instrument"),
        DeviceKind::Audio => [
            "Equalizer",
            "Dynamics",
            "Reverb",
            "Delay",
            "Utility",
            "Audio Effect Rack",
            "Amp sim",
            "Filter",
            "Character",
            "Panner",
            "Pitch",
            "Repeat",
            "Distortion",
            "Dynamic EQ",
            "Limiter",
            "Looper",
            "EQ",
            "Saturation",
            "Dynamics",
            "Gate",
            "Hybrid",
            "Multiband",
            "Analyzer",
            "Modulation",
            "Modulation",
            "Modulation",
            "Vocoder",
        ]
        .get(builtin as usize)
        .copied()
        .unwrap_or("Audio Effect"),
    }
}

fn named_button(ui: &mut Ui, text: &str, label: &str) -> egui::Response {
    let response = ui.small_button(text).on_hover_text(label);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label)
    });
    response
}

pub(in crate::devices_editor) fn localized(
    language: Language,
    en: &'static str,
    ja: &'static str,
) -> &'static str {
    match language {
        Language::English => language.text(en),
        Language::Japanese => ja,
    }
}
