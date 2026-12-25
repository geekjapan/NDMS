// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Ui};
use ndms_racks::{MacroMapping, RackKind, RackState};
use ndms_session::{RackEdit, RackMappingCurve, RackMappingTarget, RackMixParameter};

use super::super::collapse_title;
use super::{RackEditor, edit_name, scalar};
use crate::{mixer, theme};

const MAPPING_LIMIT: usize = 8192;

pub(super) struct Macros {
    names: [String; 8],
    values: [f32; 8],
    mappings: Vec<MacroMapping>,
    targets: Vec<Target>,
}

struct Target {
    label: String,
    address: (i32, i32, i32),
    edit: RackMappingTarget,
    min: f32,
    max: f32,
}

impl Macros {
    pub(super) fn from_state(rack: &RackState) -> Self {
        let mut targets = Vec::new();
        if matches!(rack.kind, RackKind::Audio | RackKind::Midi) {
            targets.push(Target {
                label: "Rack selector".into(),
                address: (-1, -3, 0),
                edit: RackMappingTarget::Selector,
                min: 0.0,
                max: 1.0,
            });
        }
        for (chain, row) in rack.chains.iter().enumerate() {
            let label = if row.name.is_empty() {
                format!("Chain {}", chain + 1)
            } else {
                row.name.clone()
            };
            if rack.kind != RackKind::Midi {
                for (title, parameter, min, max) in [
                    ("Gain", RackMixParameter::Gain, 0.0, 4.0),
                    ("Pan", RackMixParameter::Pan, -1.0, 1.0),
                ] {
                    targets.push(Target {
                        label: format!("{label} • {title}"),
                        address: (chain as i32, -2, parameter as i32),
                        edit: RackMappingTarget::ChainMix { chain, parameter },
                        min,
                        max,
                    });
                }
            }
            if rack.kind == RackKind::Drum {
                for (title, parameter, min, max) in [
                    ("Pad tune", RackMixParameter::Tune, -48.0, 48.0),
                    ("Pad decay", RackMixParameter::Decay, 0.0, 1.0),
                ] {
                    targets.push(Target {
                        label: format!("{label} • {title}"),
                        address: (chain as i32, -2, parameter as i32),
                        edit: RackMappingTarget::ChainMix { chain, parameter },
                        min,
                        max,
                    });
                }
            }

            let instrument = &row.instrument;
            if instrument.plugin_id.is_empty() {
                if let Some(nested) = instrument.payload.rack() {
                    targets.extend(nested.macro_names.iter().enumerate().map(
                        |(parameter, name)| Target {
                            label: if name.is_empty() {
                                format!("{label} • Drum Rack • Macro {}", parameter + 1)
                            } else {
                                format!("{label} • Drum Rack • {name}")
                            },
                            address: (chain as i32, -1, parameter as i32),
                            edit: RackMappingTarget::Instrument { chain, parameter },
                            min: 0.0,
                            max: 1.0,
                        },
                    ));
                } else if matches!(instrument.kind, 0 | 6 | 7)
                    && let Some(registered) = ndms_instruments::REGISTRATIONS
                        .iter()
                        .find(|entry| entry.kind == instrument.kind)
                    && ndms_instruments::parameter_values(
                        instrument.kind,
                        instrument.payload.bytes(),
                    )
                    .is_ok()
                {
                    targets.extend(registered.parameters.iter().enumerate().map(
                        |(parameter, info)| Target {
                            label: format!(
                                "{label} • Instrument • {}",
                                super::device_name(info.id)
                            ),
                            address: (chain as i32, -1, parameter as i32),
                            edit: RackMappingTarget::Instrument { chain, parameter },
                            min: 0.0,
                            max: 1.0,
                        },
                    ));
                }
            }

            for (slot, child) in row.effects.iter().enumerate() {
                if targets.len() >= MAPPING_LIMIT {
                    break;
                }
                if !child.plugin_id.is_empty() || child.payload.rack().is_some() {
                    continue;
                }
                let Ok(kind) = u32::try_from(child.kind) else {
                    continue;
                };
                let Some((slug, parameters)) = ndms_effects::builtin_id(kind)
                    .zip(ndms_effects::builtin_parameters(kind))
                    .filter(|_| ndms_effects::builtin_is_supported(kind))
                else {
                    continue;
                };
                for (parameter, info) in parameters
                    .iter()
                    .enumerate()
                    .filter(|(_, info)| info.flags & ndms_effects::ParameterInfo::CONFIG == 0)
                    .take(MAPPING_LIMIT - targets.len())
                {
                    targets.push(Target {
                        label: format!(
                            "{label} • {} {} • {}",
                            super::device_name(slug),
                            slot + 1,
                            info.name
                        ),
                        address: (chain as i32, slot as i32, parameter as i32),
                        edit: RackMappingTarget::Audio {
                            chain,
                            slot,
                            parameter,
                        },
                        min: info.minimum,
                        max: info.maximum,
                    });
                }
            }

            for (slot, child) in row.midi.iter().enumerate() {
                if targets.len() >= MAPPING_LIMIT {
                    break;
                }
                if child.payload.bytes().is_none_or(|bytes| !bytes.is_empty()) {
                    continue;
                }
                let Some(kind) = super::super::super::midi_kind(child.kind) else {
                    continue;
                };
                for (parameter, info) in (0..kind.param_count())
                    .filter_map(|parameter| kind.param(parameter).map(|info| (parameter, info)))
                    .take(MAPPING_LIMIT - targets.len())
                {
                    targets.push(Target {
                        label: format!(
                            "{label} • {} {} • {}",
                            super::device_name(kind.slug()),
                            slot + 1,
                            info.name
                        ),
                        address: (chain as i32, -1000 - slot as i32, parameter as i32),
                        edit: RackMappingTarget::Midi {
                            chain,
                            slot,
                            parameter,
                        },
                        min: info.min,
                        max: info.max,
                    });
                }
            }
            if targets.len() >= MAPPING_LIMIT {
                break;
            }
        }
        targets.truncate(MAPPING_LIMIT);
        Self {
            names: rack.macro_names.clone(),
            values: rack.macro_values,
            mappings: rack.mappings.clone(),
            targets,
        }
    }

    pub(super) fn show(&self, ui: &mut Ui, edit: &mut RackEditor<'_>) {
        ui.collapsing("Macros", |ui| {
            for (index, name) in self.names.iter().enumerate() {
                let title = if name.is_empty() {
                    format!("Macro {}", index + 1)
                } else {
                    name.clone()
                };
                egui::CollapsingHeader::new(collapse_title(ui, &title))
                    .id_salt(index)
                    .show(ui, |ui| {
                        if let Some(name) = edit_name(ui, "Macro name", name, edit.stamp) {
                            edit.apply(RackEdit::SetMacro {
                                index,
                                value: None,
                                name: Some(name),
                            });
                        }
                        scalar(ui, "Macro value", self.values[index], 0.0..=1.0, |value| {
                            edit.apply(RackEdit::SetMacro {
                                index,
                                value: Some(value),
                                name: None,
                            });
                        });
                        self.add_mapping(ui, index, edit);
                        for (id, mapping) in self
                            .mappings
                            .iter()
                            .enumerate()
                            .filter(|(_, mapping)| mapping.macro_index == index as i32)
                        {
                            self.mapping(ui, id, mapping, edit);
                        }
                    });
            }
        });
    }

    fn add_mapping(&self, ui: &mut Ui, index: usize, edit: &mut RackEditor<'_>) {
        if self.mappings.len() >= MAPPING_LIMIT {
            return;
        }
        ui.menu_button("Map macro", |ui| {
            let key = ui.id().with("target-filter");
            let mut search = ui
                .data(|data| data.get_temp::<String>(key))
                .unwrap_or_default();
            let heading = ui.label("Filter targets");
            ui.text_edit_singleline(&mut search).labelled_by(heading.id);
            let filter = search.to_lowercase();
            ui.data_mut(|data| data.insert_temp(key, search));
            let choices: Vec<_> = self
                .targets
                .iter()
                .filter(|target| target.label.to_lowercase().contains(&filter))
                .collect();
            let row_height = ui.spacing().interact_size.y;
            egui::ScrollArea::vertical().max_height(230.0).show_rows(
                ui,
                row_height,
                choices.len(),
                |ui, rows| {
                    for target in &choices[rows] {
                        let existing = self.mappings.iter().find(|entry| {
                            (entry.chain, entry.device, entry.parameter) == target.address
                        });
                        let same_macro =
                            existing.is_some_and(|map| map.macro_index == index as i32);
                        if ui
                            .add_enabled(!same_macro, egui::Button::new(&target.label).truncate())
                            .clicked()
                        {
                            let request = RackEdit::AddMapping {
                                macro_index: index,
                                target: target.edit,
                                min: f64::from(target.min),
                                max: f64::from(target.max),
                            };
                            if existing.is_some() {
                                edit.confirm("Reassign", target.label.clone(), request);
                            } else {
                                edit.apply(request);
                            }
                            ui.close();
                        }
                    }
                },
            );
        });
    }

    fn mapping(
        &self,
        ui: &mut Ui,
        index: usize,
        mapping: &MacroMapping,
        edit: &mut RackEditor<'_>,
    ) {
        let address = (mapping.chain, mapping.device, mapping.parameter);
        let target = self.targets.iter().find(|target| target.address == address);
        let title = target
            .map(|target| target.label.clone())
            .unwrap_or_else(|| {
                format!(
                    "Saved target ({}, {}, {})",
                    mapping.chain, mapping.device, mapping.parameter
                )
            });
        egui::CollapsingHeader::new(collapse_title(ui, &title))
            .id_salt(index)
            .show(ui, |ui| {
                if let Some(target) = target {
                    let mut range_changed = false;
                    let mut min = f64::from(mapping.min);
                    let mut max = f64::from(mapping.max);
                    for (name, value) in
                        [("Mapping minimum", &mut min), ("Mapping maximum", &mut max)]
                    {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(theme::secondary(name));
                            let bounds = f64::from(target.min)..=f64::from(target.max);
                            if let Some(changed) = mixer::number(ui, *value, bounds, 0.01, 3, name)
                            {
                                *value = changed;
                                range_changed = true;
                            }
                        });
                    }
                    let curve = mapping_curve(ui, mapping.curve);
                    if range_changed || curve.is_some() {
                        edit.apply(RackEdit::SetMapping {
                            index,
                            min: range_changed.then_some(min),
                            max: range_changed.then_some(max),
                            curve,
                        });
                    }
                } else {
                    ui.label(theme::secondary("Saved target is read-only."));
                }
                if ui.button("Remove mapping").clicked() {
                    edit.remove(title, RackEdit::RemoveMapping { index });
                }
            });
    }
}

fn mapping_curve(ui: &mut Ui, current: i32) -> Option<RackMappingCurve> {
    use RackMappingCurve::{Exponential, Linear, Logarithmic, Smooth};
    let options = [
        (Linear, "Linear"),
        (Exponential, "Exponential"),
        (Logarithmic, "Logarithmic"),
        (Smooth, "Smooth"),
    ];
    let title = options
        .iter()
        .find(|(curve, _)| *curve as i32 == current)
        .map_or("Unknown", |(_, title)| *title);
    let mut selected = None;
    ui.horizontal_wrapped(|ui| {
        let label = ui.label("Mapping curve");
        egui::ComboBox::from_id_salt("mapping-curve")
            .selected_text(title)
            .show_ui(ui, |ui| {
                for (curve, title) in options {
                    if ui
                        .selectable_label(curve as i32 == current, title)
                        .clicked()
                    {
                        selected = Some(curve);
                    }
                }
            })
            .response
            .labelled_by(label.id);
    });
    selected
}
