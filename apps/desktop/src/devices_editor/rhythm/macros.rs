// SPDX-License-Identifier: AGPL-3.0-only
// RhythmInstrumentCard and MacroPanel, Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use eframe::egui::{self, Ui};
use ndms_effects::ParameterInfo;
use ndms_session::{
    RhythmEdit, RhythmMacro, RhythmMacroDestination as Destination, RhythmMacroEditor,
    RhythmMacroTarget, RhythmState, Stamp,
};

use super::{Card, KIT_CONTROLS, Machine, VOICE_CONTROLS, VOICES, device_name, normalized_number};
use crate::devices_editor::range_bar::{Scale, Unit, swept};
use crate::{mixer, theme};

/// The parameter of the first macro. The others follow it.
pub(super) const PARAMETER: usize = 85;

#[derive(Clone, Copy, PartialEq)]
enum Group {
    Kit,
    All,
    Voice(usize),
}

impl Group {
    fn label(self) -> String {
        match self {
            Self::Kit => "Kit".into(),
            Self::All => "All voices".into(),
            Self::Voice(v) => format!("Voice · {}", VOICES[v]),
        }
    }
}

pub(super) fn show(
    ui: &mut Ui,
    (card, chain): (Card<'_>, Machine<'_>),
    state: &RhythmState,
    params: &[ndms_instruments::Parameter],
    sampled: [bool; VOICES.len()],
    editor: &RhythmMacroEditor,
    edit: &mut impl FnMut(RhythmEdit),
) {
    let id = ui.id().with("selected-macro");
    let mut selected = ui
        .data(|data| data.get_temp::<usize>(id))
        .unwrap_or_default();
    ui.horizontal_wrapped(|ui| {
        for (index, slot) in editor.macros.iter().enumerate() {
            let label = format!("{} · {}", slot.name, slot.targets.len());
            if ui
                .add(egui::Button::selectable(index == selected, &label).truncate())
                .on_hover_text(format!(
                    "Macro {} · {} mappings",
                    index + 1,
                    slot.targets.len()
                ))
                .clicked()
            {
                selected = index;
            }
        }
    });
    ui.data_mut(|data| data.insert_temp(id, selected));
    let slot = &editor.macros[selected];
    let stamp = chain.session.stamp();
    let knob = format!("macro{}", selected + 1);
    ui.push_id(selected, |ui| {
        if let Some(index) = params.iter().position(|p| p.id == knob)
            && let Some(change) = normalized_number(
                ui,
                (card, chain),
                (index, &slot.name),
                f64::from(slot.value),
                |value| RhythmEdit::SetMacro {
                    index: slot.index,
                    name: None,
                    value: Some(value),
                },
            )
        {
            edit(change);
        }
        let layout = if ui.available_width() < 314. {
            egui::Layout::top_down(egui::Align::Min)
        } else {
            egui::Layout::left_to_right(egui::Align::Center)
        };
        ui.with_layout(layout, |ui| {
            let id = ui.id().with("group");
            let mut group = ui
                .data(|data| data.get_temp::<Group>(id))
                .unwrap_or(Group::Voice(usize::from(state.selected_voice)));
            egui::ComboBox::from_id_salt("scope")
                .selected_text(group.label())
                .width(150.)
                .height(340.)
                .truncate()
                .show_ui(ui, |ui| {
                    for item in [Group::Kit, Group::All]
                        .into_iter()
                        .chain((0..VOICES.len()).map(Group::Voice))
                    {
                        ui.selectable_value(&mut group, item, item.label());
                    }
                });
            ui.data_mut(|data| data.insert_temp(id, group));
            egui::ComboBox::from_id_salt(("map", group.label()))
                .selected_text(loc("Add mapping"))
                .width(150.)
                .height(340.)
                .truncate()
                .show_ui(ui, |ui| {
                    map_menu(ui, group, editor, slot, params, edit);
                });
        });
        ui.horizontal_wrapped(|ui| {
            rename(ui, stamp, slot, edit);
            if !slot.targets.is_empty() && ui.button(loc("Clear mappings")).clicked() {
                edit(RhythmEdit::ClearMacroMappings { index: slot.index });
            }
        });
        if slot.targets.is_empty() {
            ui.label(theme::secondary("No mappings"));
            return;
        }
        let mut rows: Vec<_> = slot.targets.iter().collect();
        rows.sort_by_key(|m| (m.voice, m.device, m.parameter));
        egui::ScrollArea::vertical()
            .id_salt("receivers")
            .max_height(174.)
            .show(ui, |ui| {
                for row in rows {
                    ui.push_id((stamp.revision, row.mapping), |ui| {
                        let target = receiver(row, editor, params, sampled, state);
                        ui.horizontal(|ui| {
                            if ui.button("Remove").clicked() {
                                edit(RhythmEdit::UnmapMacro {
                                    mapping: row.mapping,
                                });
                            }
                            if let Some(target) = &target {
                                ui.label(theme::secondary(format!("{:.3}", target.value)));
                                ui.add(egui::Label::new(&target.label).truncate())
                                    .on_hover_text(&target.label);
                            } else {
                                ui.add(
                                    egui::Label::new(theme::secondary(format!(
                                        "Unavailable target {}",
                                        row.mapping + 1
                                    )))
                                    .truncate(),
                                );
                            }
                        });
                        if let Some(target) = target {
                            sweep(ui, stamp, row, slot.value, &target, edit);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.;
                                range(ui, row, &target, edit);
                            });
                        }
                    });
                }
            });
    });
}

fn rename(ui: &mut Ui, stamp: Stamp, slot: &RhythmMacro, edit: &mut impl FnMut(RhythmEdit)) {
    let id = ui.id().with(("rename", stamp.revision));
    let Some(mut name) = ui.data(|data| data.get_temp::<String>(id)) else {
        if ui.button(loc("Rename")).clicked() {
            ui.data_mut(|data| data.insert_temp(id, slot.name.clone()));
        }
        return;
    };
    let response = ui.add(
        egui::TextEdit::singleline(&mut name)
            .desired_width(112.)
            .hint_text(loc("Macro name")),
    );
    let valid = name.trim().len() <= 32;
    let commit = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter))
        || ui
            .add_enabled(valid, egui::Button::new(loc("Apply name")))
            .clicked();
    let cancel = ui.button(loc("Cancel")).clicked()
        || ui.input(|input| input.key_pressed(egui::Key::Escape));
    if !valid {
        ui.label(theme::secondary(loc("Use at most 32 UTF-8 bytes")));
    }
    if cancel || commit && valid {
        ui.data_mut(|data| data.remove::<String>(id));
        if !cancel && name.trim() != slot.name {
            edit(RhythmEdit::SetMacro {
                index: slot.index,
                name: Some(name.trim().into()),
                value: None,
            });
        }
    } else {
        ui.data_mut(|data| data.insert_temp(id, name));
    }
}

fn map_menu(
    ui: &mut Ui,
    group: Group,
    editor: &RhythmMacroEditor,
    slot: &RhythmMacro,
    params: &[ndms_instruments::Parameter],
    edit: &mut impl FnMut(RhythmEdit),
) {
    let mut option = |label: &str, targets: Vec<Destination>, minimum, maximum| {
        let matches = |row: &&RhythmMacroTarget| {
            row.destination()
                .is_some_and(|dest| targets.contains(&dest))
        };
        let mapped = slot.targets.iter().filter(matches).count();
        if ui.selectable_label(mapped != 0, label).clicked() {
            // Removing in reverse keeps the remaining global mapping indices valid.
            for row in slot.targets.iter().rev().filter(matches) {
                edit(RhythmEdit::UnmapMacro {
                    mapping: row.mapping,
                });
            }
            for target in targets {
                edit(RhythmEdit::MapMacro {
                    index: slot.index,
                    target,
                    minimum,
                    maximum,
                });
            }
            ui.close();
        }
    };
    let parameter = |id: &str| {
        let index = params.iter().position(|param| param.id == id)?;
        Some(Destination::Parameter { index })
    };
    if group == Group::Kit {
        for (id, label) in KIT_CONTROLS {
            if let Some(target) = parameter(id) {
                option(label, vec![target], 0., 1.);
            }
        }
        return;
    }
    let voices = match group {
        Group::Voice(v) => v..v + 1,
        _ => 0..VOICES.len(),
    };
    for (id, label) in VOICE_CONTROLS {
        let targets = voices
            .clone()
            .filter_map(|v| parameter(&format!("v{v}_{id}")))
            .collect();
        option(label, targets, 0., 1.);
    }
    let mut seen = Vec::new();
    for v in voices {
        for (device, fx) in editor.effects[v].iter().enumerate() {
            let Some(fx) = fx else { continue };
            let kind = fx.kind;
            if !ndms_effects::builtin_is_supported(kind)
                || group == Group::All && seen.contains(&kind)
            {
                continue;
            }
            seen.push(kind);
            let Some(slug) = ndms_effects::builtin_id(kind) else {
                continue;
            };
            let name = device_name(slug);
            let (prefix, holders) = if group == Group::All {
                let holders: Vec<_> = editor
                    .effects
                    .iter()
                    .enumerate()
                    .filter_map(|(v, chain)| {
                        let d = chain
                            .iter()
                            .position(|fx| fx.as_ref().is_some_and(|fx| fx.kind == kind))?;
                        Some((v, d))
                    })
                    .collect();
                (format!("Every {name} ({})", holders.len()), holders)
            } else {
                (format!("{name} {}", device + 1), vec![(v, device)])
            };
            for (parameter, info) in ndms_effects::builtin_parameters(kind)
                .unwrap_or_default()
                .iter()
                .enumerate()
            {
                if !mappable(info) {
                    continue;
                }
                let targets = holders
                    .iter()
                    .map(|&(v, d)| Destination::VoiceEffect {
                        voice: v as u8,
                        device: d as u8,
                        parameter,
                    })
                    .collect();
                option(
                    &format!("{prefix} · {}", info.name),
                    targets,
                    info.minimum,
                    info.maximum,
                );
            }
        }
    }
}

fn mappable(info: &ParameterInfo) -> bool {
    info.minimum < info.maximum
        && info.flags
            & (ParameterInfo::CONFIG | ParameterInfo::EDITOR_VIEW | ParameterInfo::DISPLAY_STATE)
            == 0
}

struct Receiver {
    label: String,
    value: f32,
    scale: Scale,
}

fn receiver(
    row: &RhythmMacroTarget,
    editor: &RhythmMacroEditor,
    params: &[ndms_instruments::Parameter],
    sampled: [bool; VOICES.len()],
    state: &RhythmState,
) -> Option<Receiver> {
    match row.destination()? {
        Destination::Parameter { index } => {
            let id = params.get(index)?.id;
            let (voice, key, sample) = match id.split_once('_') {
                Some((v, key)) => {
                    let v = v.strip_prefix('v')?.parse::<usize>().ok()?;
                    (*VOICES.get(v)?, key, sampled[v])
                }
                None => ("Kit", id, false),
            };
            let unit = if sample && key == "tune" {
                Unit::SampleTune
            } else {
                Unit::Percent
            };
            Some(Receiver {
                label: format!("{voice} · {}", device_name(key)),
                value: *state.parameters.get(index)?,
                scale: Scale::new(0., 1., unit),
            })
        }
        Destination::VoiceEffect {
            voice,
            device,
            parameter,
        } => {
            let v = usize::from(voice);
            let fx = editor.effects.get(v)?.get(usize::from(device))?.as_ref()?;
            let info = ndms_effects::builtin_parameters(fx.kind)?.get(parameter)?;
            if !mappable(info) {
                return None;
            }
            let name = device_name(ndms_effects::builtin_id(fx.kind)?);
            Some(Receiver {
                label: format!("{} · {name} {} · {}", VOICES[v], device + 1, info.name),
                value: *fx.parameters.get(parameter)?,
                scale: Scale::parameter(info.minimum, info.maximum),
            })
        }
    }
}

/// The part of the target that the macro sweeps, with a mark at the target's value.
fn sweep(
    ui: &mut Ui,
    stamp: Stamp,
    row: &RhythmMacroTarget,
    level: f32,
    target: &Receiver,
    edit: &mut impl FnMut(RhythmEdit),
) {
    let bounds = [row.minimum, row.maximum];
    let (bar, changed) = swept(ui, stamp, "Macro range", target.scale, bounds, |next| {
        if next == bounds {
            target.value
        } else {
            next[0] + level * (next[1] - next[0])
        }
    });
    bar.context_menu(|ui| {
        if ui.button("Remove this receiver").clicked() {
            edit(RhythmEdit::UnmapMacro {
                mapping: row.mapping,
            });
            ui.close();
        }
    });
    if let Some([minimum, maximum]) = changed {
        edit(RhythmEdit::SetMacroRange {
            mapping: row.mapping,
            minimum,
            maximum,
        });
    }
}

fn range(
    ui: &mut Ui,
    row: &RhythmMacroTarget,
    target: &Receiver,
    edit: &mut impl FnMut(RhythmEdit),
) {
    let mut number = |label: &str, value: f32| {
        ui.label(theme::secondary(label));
        mixer::number(
            ui,
            f64::from(value),
            f64::from(target.scale.minimum)..=f64::from(target.scale.maximum),
            f64::from(target.scale.maximum - target.scale.minimum) / 250.,
            3,
            label,
        )
        .map(|v| v as f32)
    };
    let minimum = number("Min", row.minimum);
    let maximum = number("Max", row.maximum);
    if minimum.is_some() || maximum.is_some() {
        edit(RhythmEdit::SetMacroRange {
            mapping: row.mapping,
            minimum: minimum.unwrap_or(row.minimum),
            maximum: maximum.unwrap_or(row.maximum),
        });
    }
}
