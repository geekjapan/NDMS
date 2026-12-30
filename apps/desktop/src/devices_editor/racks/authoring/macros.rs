// SPDX-License-Identifier: AGPL-3.0-only
// Rack curve and mapping gestures follow Nota RackCard.MacroTab.cs and RackCard.Chains.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use eframe::egui::{self, Stroke, Ui};
use ndms_engine::RackControl;
use ndms_plugins::PluginId;
use ndms_racks::{MacroMapping, RackKind, RackState};
use ndms_session::{DeviceKind, RackEdit, RackMappingCurve, RackMappingTarget, RackMixParameter};

use super::super::super::parameters::parameter_groups;
use super::super::{ChainDetails, ChildAddress, ChildDetails, collapse_title};
use super::{
    ChainControls, RackControls, RackEditor, ask_rename, edit_name, indexed_scalar, keep_open,
    scalar, takes_rename,
};
use crate::devices_editor::Audition;
use crate::devices_editor::range_bar::{Bar, Scale, Unit, bar, swept};
use crate::{mixer, theme};

const MAPPING_LIMIT: usize = 8192;
const LOAD_HOSTED: &str = "Allow and load the plug-in to map its parameters.";

pub(super) struct Macros {
    kind: RackKind,
    names: [String; 8],
    values: [f32; 8],
    mappings: Vec<MacroMapping>,
    targets: Vec<Target>,
    groups: Vec<Group>,
    programmed: Vec<Programmed>,
}

/// The same control on several Drum Rack pads, by its place in the target list
/// (RackCardView.Drum.cs:1046-1091).
struct Group {
    label: String,
    targets: Vec<usize>,
}

/// A device that brings its own parameters: an external plug-in, or a Custom effect without a
/// plug-in. Only the loaded worker of the one and the saved source of the other name them.
struct Programmed {
    chain: usize,
    slot: Option<usize>,
    plugin: Option<PluginId>,
    chain_name: String,
}

impl Programmed {
    fn targets(&self, ctx: &egui::Context, edit: &RackEditor<'_>) -> Option<Vec<Target>> {
        let Self { chain, slot, .. } = *self;
        let Some(plugin) = self.plugin else {
            return self.custom_targets(ctx, edit, slot?);
        };
        let (name, parameters) = edit.hosted_parameters(chain, slot, plugin)?;
        let title = match slot {
            Some(slot) => format!("{} • {name} {}", self.chain_name, slot + 1),
            None => format!("{} • {name}", self.chain_name),
        };
        Some(
            parameters
                .iter()
                .enumerate()
                .filter(|(_, info)| info.min.is_finite() && info.max.is_finite())
                .map(|(parameter, info)| {
                    Target::new(
                        format!("{title} • {}", info.name),
                        (chain as i32, self.device(), parameter as i32),
                        RackMappingTarget::Hosted {
                            chain,
                            slot,
                            plugin_id: plugin,
                            parameter,
                            parameter_count: parameters.len(),
                        },
                        info.min,
                        info.max,
                    )
                })
                .collect(),
        )
    }

    /// The knobs of a Custom effect, approved or not (CustomAudioEffect.h:41-44).
    fn custom_targets(
        &self,
        ctx: &egui::Context,
        edit: &RackEditor<'_>,
        slot: usize,
    ) -> Option<Vec<Target>> {
        let review = edit.custom_review(ctx, self.chain, slot).ok()?;
        let program = review.validation.as_ref().ok()?;
        let knob = |parameter: &ndms_custom::Parameter| {
            let index = usize::from(parameter.slot);
            Target {
                current: Some(review.normalized(parameter) as f32),
                ..Target::new(
                    format!(
                        "{} • Custom Audio Effect {} • {}",
                        self.chain_name,
                        slot + 1,
                        parameter.name
                    ),
                    (self.chain as i32, slot as i32, index as i32),
                    RackMappingTarget::Audio {
                        chain: self.chain,
                        slot,
                        parameter: index,
                    },
                    0.0,
                    1.0,
                )
            }
        };
        Some(program.parameters.iter().map(knob).collect())
    }

    fn device(&self) -> i32 {
        self.slot.map_or(-1, |slot| slot as i32)
    }
}

struct Target {
    label: String,
    address: (i32, i32, i32),
    edit: RackMappingTarget,
    min: f32,
    max: f32,
    /// Shows an editor page and makes no sound, so the menu does not offer it.
    view: bool,
    /// The value that a Custom effect holds. Other devices show theirs beside the target.
    current: Option<f32>,
}

impl Target {
    fn new(
        label: String,
        address: (i32, i32, i32),
        edit: RackMappingTarget,
        min: f32,
        max: f32,
    ) -> Self {
        Self {
            label,
            address,
            edit,
            min,
            max,
            view: false,
            current: None,
        }
    }
}

/// Every pad's own controls, then each effect that a pad holds, on the pads that hold it.
fn pad_groups(rack: &RackState, targets: &[Target]) -> Vec<Group> {
    if rack.kind != RackKind::Drum {
        return Vec::new();
    }
    let mut pads: Vec<_> = (0..rack.chains.len())
        .filter(|&chain| rack.chains[chain].trigger >= 0)
        .collect();
    pads.sort_by_key(|&chain| rack.chains[chain].trigger);
    let count = |pads: usize| format!("{pads} pad{}", if pads == 1 { "" } else { "s" });
    let find = |address| targets.iter().position(|target| target.address == address);
    let mut groups = Vec::new();
    for (parameter, title) in ["Gain", "Pan", "Pad tune", "Pad decay"]
        .into_iter()
        .enumerate()
    {
        let targets: Vec<_> = pads
            .iter()
            .filter_map(|&chain| find((chain as i32, -2, parameter as i32)))
            .collect();
        if !targets.is_empty() {
            groups.push(Group {
                label: format!("All {} • {title}", count(targets.len())),
                targets,
            });
        }
    }
    let builtin = |child: &ndms_racks::Child| {
        child.plugin_id.is_empty() && child.payload.rack().is_none() && child.kind >= 0
    };
    let mut kinds = Vec::new();
    for child in pads.iter().flat_map(|&chain| &rack.chains[chain].effects) {
        if builtin(child) && !kinds.contains(&child.kind) {
            kinds.push(child.kind);
        }
    }
    for kind in kinds {
        let holders: Vec<_> = pads
            .iter()
            .filter_map(|&chain| {
                let slot = rack.chains[chain]
                    .effects
                    .iter()
                    .position(|child| builtin(child) && child.kind == kind)?;
                Some((chain as i32, slot as i32))
            })
            .collect();
        let Some((slug, parameters)) = u32::try_from(kind).ok().and_then(|kind| {
            ndms_effects::builtin_id(kind).zip(ndms_effects::builtin_parameters(kind))
        }) else {
            continue;
        };
        for (parameter, info) in parameters.iter().enumerate() {
            let targets: Vec<_> = holders
                .iter()
                .filter_map(|&(chain, slot)| find((chain, slot, parameter as i32)))
                .filter(|&index| !targets[index].view)
                .collect();
            if targets.len() == holders.len() {
                groups.push(Group {
                    label: format!(
                        "Every {} ({}) • {}",
                        super::device_name(slug),
                        count(holders.len()),
                        info.name
                    ),
                    targets,
                });
            }
        }
    }
    groups
}

impl Target {
    fn scale(&self, rack: RackKind) -> Scale {
        use RackMixParameter::{Decay, Gain, Pan, Tune};
        let RackMappingTarget::ChainMix { parameter, .. } = self.edit else {
            return if self.edit == RackMappingTarget::Selector {
                Scale::SELECTOR
            } else {
                Scale::parameter(self.min, self.max)
            };
        };
        // A pad's bar covers the musical part of what the pad can store.
        match parameter {
            Gain if rack == RackKind::Drum => Scale::new(0.0, 2.0, Unit::Decibels),
            Gain => Scale::new(self.min, self.max, Unit::Decibels),
            Pan => Scale::new(self.min, self.max, Unit::Pan),
            Tune => Scale::new(-24.0, 24.0, Unit::Semitones),
            Decay => Scale::PERCENT,
        }
    }

    /// The range of a new mapping.
    fn sweep(&self, rack: RackKind) -> (f32, f32) {
        match self.edit {
            RackMappingTarget::ChainMix {
                parameter: RackMixParameter::Gain,
                ..
            } if rack == RackKind::Drum => (0.0, 1.0),
            RackMappingTarget::ChainMix {
                parameter: RackMixParameter::Tune,
                ..
            } => (-12.0, 12.0),
            _ => (self.min, self.max),
        }
    }
}

impl RackControls {
    pub(in super::super) fn map_mix(
        &self,
        ui: &mut Ui,
        chain: usize,
        controls: &ChainControls,
        edit: &mut RackEditor<'_>,
    ) {
        for (name, parameter, current) in [
            ("Chain gain", RackMixParameter::Gain, controls.gain),
            ("Chain pan", RackMixParameter::Pan, controls.pan),
        ] {
            self.macros.pick_scalar(
                ui,
                edit,
                RackMappingTarget::ChainMix { chain, parameter },
                name,
                current,
            );
        }
    }

    pub(in super::super) fn map_child(
        &self,
        ui: &mut Ui,
        chain: usize,
        address: ChildAddress,
        child: &ChildDetails,
        edit: &mut RackEditor<'_>,
    ) {
        if address.kind == DeviceKind::Instrument
            && let Some(nested) = &child.rack
        {
            let macros = &nested.controls.macros;
            for (parameter, &value) in macros.values.iter().enumerate() {
                self.macros.pick_scalar(
                    ui,
                    edit,
                    RackMappingTarget::Instrument { chain, parameter },
                    &macros.title(parameter),
                    value,
                );
            }
            return;
        }
        if self.macros.map_programmed(ui, chain, address, edit) {
            return;
        }
        let Ok(params) = &child.parameters else {
            ui.label(theme::secondary("No available controls."));
            return;
        };
        let slot = address.slot;
        let mut available = false;
        for param in params {
            let parameter = param.index;
            let destination = match address.kind {
                DeviceKind::Instrument => RackMappingTarget::Instrument { chain, parameter },
                DeviceKind::Audio => RackMappingTarget::Audio {
                    chain,
                    slot,
                    parameter,
                },
                DeviceKind::Midi => RackMappingTarget::Midi {
                    chain,
                    slot,
                    parameter,
                },
            };
            if let Some(target) = self
                .macros
                .targets
                .iter()
                .find(|target| target.edit == destination)
            {
                available = true;
                self.macros
                    .pick_control(ui, edit, target, Some(param.value() as f32), |ui| {
                        parameter_groups(ui, std::slice::from_ref(param), None, None, |_, _| {});
                    });
            }
        }
        if !available {
            ui.label(theme::secondary(loc("No available controls.")));
        }
    }
}

impl Macros {
    fn title(&self, index: usize) -> String {
        if self.names[index].is_empty() {
            format!("Macro {}", index + 1)
        } else {
            self.names[index].clone()
        }
    }

    pub(super) fn from_state(rack: &RackState, chains: &[ChainDetails]) -> Self {
        let mut targets = Vec::new();
        let mut programmed = Vec::new();
        if matches!(rack.kind, RackKind::Audio | RackKind::Midi) {
            targets.push(Target::new(
                "Rack selector".into(),
                (-1, -3, 0),
                RackMappingTarget::Selector,
                0.0,
                1.0,
            ));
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
                    targets.push(Target::new(
                        format!("{label} • {title}"),
                        (chain as i32, -2, parameter as i32),
                        RackMappingTarget::ChainMix { chain, parameter },
                        min,
                        max,
                    ));
                }
            }
            if rack.kind == RackKind::Drum {
                for (title, parameter, min, max) in [
                    ("Pad tune", RackMixParameter::Tune, -48.0, 48.0),
                    ("Pad decay", RackMixParameter::Decay, 0.0, 1.0),
                ] {
                    targets.push(Target::new(
                        format!("{label} • {title}"),
                        (chain as i32, -2, parameter as i32),
                        RackMappingTarget::ChainMix { chain, parameter },
                        min,
                        max,
                    ));
                }
            }

            if rack.kind != RackKind::Midi {
                let effects = row.effects.iter().enumerate();
                programmed.extend(
                    std::iter::once((None, &row.instrument))
                        .chain(effects.map(|(slot, child)| (Some(slot), child)))
                        .filter_map(|(slot, child)| {
                            let custom = child.kind == 28 && child.plugin_id.is_empty();
                            let plugin = if child.is_hosted_effect() {
                                Some(child.plugin_id.parse().ok()?)
                            } else if slot.is_some() && custom {
                                None
                            } else {
                                return None;
                            };
                            Some(Programmed {
                                chain,
                                slot,
                                plugin,
                                chain_name: label.clone(),
                            })
                        }),
                );
            }

            let instrument = &row.instrument;
            if instrument.plugin_id.is_empty() {
                if let Some(nested) = instrument.payload.rack() {
                    targets.extend(nested.macro_names.iter().enumerate().map(
                        |(parameter, name)| {
                            Target::new(
                                if name.is_empty() {
                                    format!("{label} • Drum Rack • Macro {}", parameter + 1)
                                } else {
                                    format!("{label} • Drum Rack • {name}")
                                },
                                (chain as i32, -1, parameter as i32),
                                RackMappingTarget::Instrument { chain, parameter },
                                0.0,
                                1.0,
                            )
                        },
                    ));
                } else if let Some(params) = chains[chain]
                    .devices
                    .iter()
                    .find(|child| {
                        child
                            .address
                            .is_some_and(|a| a.kind == DeviceKind::Instrument)
                    })
                    .and_then(|child| child.parameters.as_ref().ok())
                {
                    for param in params {
                        let parameter = param.index;
                        targets.push(Target::new(
                            format!(
                                "{label} • Instrument • {}",
                                super::device_name(param.name())
                            ),
                            (chain as i32, -1, parameter as i32),
                            RackMappingTarget::Instrument { chain, parameter },
                            0.0,
                            1.0,
                        ));
                    }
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
                        view: info.flags & ndms_effects::ParameterInfo::EDITOR_VIEW != 0,
                        ..Target::new(
                            format!(
                                "{label} • {} {} • {}",
                                super::device_name(slug),
                                slot + 1,
                                info.name
                            ),
                            (chain as i32, slot as i32, parameter as i32),
                            RackMappingTarget::Audio {
                                chain,
                                slot,
                                parameter,
                            },
                            info.minimum,
                            info.maximum,
                        )
                    });
                }
            }

            for (slot, child) in row.midi.iter().enumerate() {
                if targets.len() >= MAPPING_LIMIT {
                    break;
                }
                if !child.plugin_id.is_empty()
                    || child.payload.bytes().is_none_or(|bytes| !bytes.is_empty())
                {
                    continue;
                }
                let Some(kind) = super::super::super::midi_kind(child.kind) else {
                    continue;
                };
                for (parameter, info) in (0..kind.param_count())
                    .filter_map(|parameter| kind.param(parameter).map(|info| (parameter, info)))
                    .take(MAPPING_LIMIT - targets.len())
                {
                    targets.push(Target::new(
                        format!(
                            "{label} • {} {} • {}",
                            super::device_name(kind.slug()),
                            slot + 1,
                            info.name
                        ),
                        (chain as i32, -1000 - slot as i32, parameter as i32),
                        RackMappingTarget::Midi {
                            chain,
                            slot,
                            parameter,
                        },
                        info.min,
                        info.max,
                    ));
                }
            }
            if targets.len() >= MAPPING_LIMIT {
                break;
            }
        }
        targets.truncate(MAPPING_LIMIT);
        Self {
            kind: rack.kind,
            names: rack.macro_names.clone(),
            values: rack.macro_values,
            mappings: rack.mappings.clone(),
            groups: pad_groups(rack, &targets),
            targets,
            programmed,
        }
    }

    pub(super) fn show_slots(&self, ui: &mut Ui, edit: &mut RackEditor<'_>, graphs: bool) {
        // RackCard.Macros.cs:62 and, for the pads' own view, MacroPanel.cs:152.
        let default = if graphs { 0. } else { 0.5 };
        for (index, name) in self.names.iter().enumerate() {
            let title = self.title(index);
            let row = ui.id().with(("macro-name", index));
            let header = egui::CollapsingHeader::new(collapse_title(ui, &title))
                .id_salt(index)
                .show(ui, |ui| {
                    let mut position = self.values[index];
                    if graphs {
                        let label = ui.label(theme::secondary("Macro level"));
                        let ink = theme::color(theme::AMBER);
                        let level = bar(
                            ui,
                            edit.stamp,
                            "Macro level",
                            Bar::Point(position),
                            0.001,
                            [ink, ink, theme::role("TextPrimary")],
                            Scale::PERCENT,
                        );
                        level.hold(edit.held(RackControl::Macro), index);
                        let response = level.response.labelled_by(label.id);
                        edit.macro_lane(ui, &response, index, default);
                        edit.press_macro(ui, &response, index);
                        if let Some(value) = level.committed {
                            edit.apply(RackEdit::SetMacro {
                                index,
                                value: Some(f64::from(value[0])),
                                name: None,
                            });
                        }
                        position = level.values[0];
                        self.curve(ui, index, position, edit);
                    }
                    if let Some(name) =
                        edit_name(ui, "Macro name", name, edit.stamp, takes_rename(ui, row))
                    {
                        edit.apply(RackEdit::SetMacro {
                            index,
                            value: None,
                            name: Some(name),
                        });
                    }
                    let held = (edit.held(RackControl::Macro), index);
                    let value = self.values[index];
                    let response =
                        indexed_scalar(ui, "Macro value", value, 0.0..=1.0, held, |value| {
                            edit.apply(RackEdit::SetMacro {
                                index,
                                value: Some(value),
                                name: None,
                            });
                        });
                    edit.macro_lane(ui, &response, index, default);
                    edit.press_macro(ui, &response, index);
                    ui.horizontal_wrapped(|ui| {
                        if graphs
                            && ui
                                .button("Map")
                                .on_hover_text(loc("Pick controls on the rack's devices"))
                                .clicked()
                        {
                            edit.mapping = Some(index);
                        }
                        self.add_mapping(ui, index, edit);
                    });
                    for (id, mapping) in self
                        .mappings
                        .iter()
                        .enumerate()
                        .filter(|(_, mapping)| mapping.macro_index == index as i32)
                    {
                        self.mapping(ui, id, mapping, edit, position);
                    }
                })
                .header_response;
            let mut rename = crate::workspace_ui::pointer_double_click(&header);
            header.context_menu(|ui| {
                if graphs && ui.button("Map").clicked() {
                    edit.mapping = Some(index);
                    ui.close();
                }
                if ui.button("Rename").clicked() {
                    rename = true;
                    ui.close();
                }
            });
            if rename {
                keep_open(ui, header.id);
                ask_rename(ui.ctx(), row);
            }
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            if edit.outer_chain.is_none() {
                crate::midi_monitor::marks::rack_macro(ui, &header, edit.rack, index);
            }
        }
    }

    fn targets_for(&self, index: usize) -> impl Iterator<Item = &MacroMapping> {
        self.mappings
            .iter()
            .filter(move |m| m.macro_index == index as i32)
    }

    fn common_curve(&self, index: usize) -> Option<MacroMapping> {
        let mut entries = self.targets_for(index);
        let first = entries.next()?;
        entries
            .all(|entry| entry.curve == first.curve)
            .then_some(MacroMapping {
                min: 0.0,
                max: 1.0,
                ..*first
            })
    }

    fn curve(&self, ui: &mut Ui, index: usize, position: f32, edit: &mut RackEditor<'_>) {
        let count = self.targets_for(index).count();
        let current = self.common_curve(index);
        ui.horizontal(|ui| {
            if current.is_some() || count == 0 {
                curve_preview(ui, current, position);
            }
            ui.label(theme::secondary(format!("Targets: {count}")));
        });
        if count > 0
            && let Some(curve) = mapping_curve(ui, "Macro curve", current.map_or(-1, |m| m.curve))
        {
            edit.apply(RackEdit::SetMacroCurve { index, curve });
        }
    }

    pub(super) fn map_selector(&self, ui: &mut Ui, edit: &mut RackEditor<'_>) {
        let Some(target) = self
            .targets
            .iter()
            .find(|target| target.edit == RackMappingTarget::Selector)
        else {
            return;
        };
        crate::theme::menu::header(ui, "Selector", None, "Map to a macro");
        for index in 0..self.names.len() {
            let title = self.title(index);
            self.map_target(ui, index, target, &title, edit);
        }
    }

    fn mapped(&self, target: &Target) -> Option<usize> {
        self.mappings
            .iter()
            .position(|entry| (entry.chain, entry.device, entry.parameter) == target.address)
    }

    fn assign(&self, index: usize, target: &Target, min: f32, max: f32, edit: &mut RackEditor<'_>) {
        let request = RackEdit::AddMapping {
            macro_index: index,
            target: target.edit,
            min: f64::from(min),
            max: f64::from(max),
        };
        if self.mapped(target).is_some() {
            edit.confirm("Reassign", target.label.clone(), [request]);
        } else {
            edit.apply(request);
            if let Some(common) = self.common_curve(index)
                && common.curve > 0
                && let Some(&(curve, _)) = CURVES
                    .iter()
                    .find(|(curve, _)| *curve as i32 == common.curve)
            {
                edit.apply(RackEdit::SetMapping {
                    index: self.mappings.len(),
                    min: None,
                    max: None,
                    curve: Some(curve),
                });
            }
        }
    }

    fn pick_scalar(
        &self,
        ui: &mut Ui,
        edit: &mut RackEditor<'_>,
        destination: RackMappingTarget,
        label: &str,
        current: f32,
    ) {
        if let Some(target) = self
            .targets
            .iter()
            .find(|target| target.edit == destination)
        {
            let unheard = Audition::silent(edit.session);
            self.pick_control(ui, edit, target, Some(current), |ui| {
                scalar(
                    ui,
                    label,
                    current,
                    f64::from(target.min)..=f64::from(target.max),
                    unheard,
                    |_| {},
                );
            });
        }
    }

    pub(super) fn map_mode(
        &self,
        ui: &mut Ui,
        index: usize,
        selector: f32,
        edit: &mut RackEditor<'_>,
    ) {
        let mut done = false;
        ui.horizontal_wrapped(|ui| {
            done = ui.button(crate::settings::loc("Done")).clicked();
            // RackCard.Chains.cs:486
            ui.colored_label(theme::role("Teal"), format!("Mapping Macro {}", index + 1));
            if !self.names[index].is_empty() {
                ui.add(egui::Label::new(&self.names[index]).truncate());
            }
        });
        ui.label(theme::secondary(loc(
            "Click a control to map or unmap it. Esc finishes mapping.",
        )));
        if done || (edit.confirmation.is_none() && ui.input(|i| i.key_pressed(egui::Key::Escape))) {
            edit.mapping = None;
        } else {
            self.pick_scalar(
                ui,
                edit,
                RackMappingTarget::Selector,
                "Rack selector",
                selector,
            );
        }
    }

    /// Show the parameters that a plug-in or Custom effect brings. Returns false for other devices.
    fn map_programmed(
        &self,
        ui: &mut Ui,
        chain: usize,
        address: ChildAddress,
        edit: &mut RackEditor<'_>,
    ) -> bool {
        let slot = match address.kind {
            DeviceKind::Instrument => None,
            DeviceKind::Audio => Some(address.slot),
            DeviceKind::Midi => return false,
        };
        let device = self
            .programmed
            .iter()
            .find(|device| (device.chain, device.slot) == (chain, slot));
        let Some(device) = device else {
            return false;
        };
        let Some(targets) = device.targets(ui.ctx(), edit) else {
            let label = ui.label(theme::secondary("No available controls."));
            if device.plugin.is_some() {
                label.on_hover_text(LOAD_HOSTED);
            }
            return true;
        };
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .id_salt("program-targets")
            .max_height(230.0)
            .show_rows(ui, height, targets.len(), |ui, rows| {
                for target in &targets[rows] {
                    self.pick_control(ui, edit, target, target.current, |ui| {
                        ui.add_sized(
                            [ui.available_width(), height],
                            egui::Label::new(&target.label).truncate(),
                        );
                    });
                }
            });
        true
    }

    /// Without a current value, the mapping covers the whole parameter range.
    fn pick_control(
        &self,
        ui: &mut Ui,
        edit: &mut RackEditor<'_>,
        target: &Target,
        current: Option<f32>,
        draw: impl FnOnce(&mut Ui),
    ) {
        let Some(index) = edit.mapping else { return };
        let existing = self.mapped(target);
        let on_this = existing.filter(|&i| self.mappings[i].macro_index == index as i32);
        let enabled = existing.is_some() || self.mappings.len() < MAPPING_LIMIT;
        let row = ui
            .scope(|ui| {
                let opacity = ui.opacity();
                ui.disable();
                if enabled {
                    ui.set_opacity(opacity);
                }
                draw(ui);
            })
            .response;
        if !enabled {
            return;
        }
        let id = ui.make_persistent_id((edit.rack, edit.stamp.revision, index, target.address));
        let response = ui.interact(row.rect, id, egui::Sense::click());
        // RackCard.Chains.cs:859
        let color = theme::role(if on_this.is_some() { "Accent" } else { "Teal" });
        let width = if response.hovered() || response.has_focus() {
            2.0
        } else {
            1.0
        };
        ui.painter().rect_stroke(
            row.rect.expand(1.0),
            3,
            Stroke::new(width, color),
            egui::StrokeKind::Inside,
        );
        let action = if on_this.is_some() {
            "Unmap"
        } else if existing.is_some() {
            "Reassign"
        } else {
            "Map"
        };
        let title = format!("{action} {}", target.label);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &title));
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(title)
            .clicked()
        {
            if let Some(index) = on_this {
                edit.remove(target.label.clone(), RackEdit::RemoveMapping { index });
            } else {
                let radius = 0.3 * (target.max - target.min);
                let (min, max) = current.map_or((target.min, target.max), |current| {
                    (
                        (current - radius).max(target.min),
                        (current + radius).min(target.max),
                    )
                });
                self.assign(index, target, min, max, edit);
            }
        }
    }

    fn map_target(
        &self,
        ui: &mut Ui,
        index: usize,
        target: &Target,
        title: &str,
        edit: &mut RackEditor<'_>,
    ) {
        let existing = self.mapped(target);
        let same_macro = existing.is_some_and(|i| self.mappings[i].macro_index == index as i32);
        let enabled = !same_macro && (existing.is_some() || self.mappings.len() < MAPPING_LIMIT);
        if ui
            .add_enabled(enabled, egui::Button::new(title).truncate())
            .clicked()
        {
            let (min, max) = target.sweep(self.kind);
            self.assign(index, target, min, max, edit);
            ui.close();
        }
    }

    /// Map every control of the group in one edit. A target on another macro moves here after
    /// one confirmation; one that is already here takes the group's range.
    fn map_group(&self, ui: &mut Ui, index: usize, group: &Group, edit: &mut RackEditor<'_>) {
        let targets = || group.targets.iter().map(|&target| &self.targets[target]);
        let mut here: Vec<_> = targets()
            .filter_map(|target| self.mapped(target))
            .filter(|&mapping| self.mappings[mapping].macro_index == index as i32)
            .collect();
        here.sort_unstable_by(|a, b| b.cmp(a));
        let mapped = targets()
            .filter(|target| self.mapped(target).is_some())
            .count();
        let added = group.targets.len() - mapped;
        if !ui
            .add_enabled(
                self.mappings.len() + added <= MAPPING_LIMIT,
                egui::Button::new(&group.label).truncate(),
            )
            .clicked()
        {
            return;
        }
        let edits = here
            .iter()
            .map(|&index| RackEdit::RemoveMapping { index })
            .chain(targets().map(|target| {
                let (min, max) = target.sweep(self.kind);
                RackEdit::AddMapping {
                    macro_index: index,
                    target: target.edit,
                    min: f64::from(min),
                    max: f64::from(max),
                }
            }));
        if mapped > here.len() {
            edit.confirm("Reassign", group.label.clone(), edits);
        } else {
            for request in edits {
                edit.apply(request);
            }
        }
        ui.close();
    }

    fn add_mapping(&self, ui: &mut Ui, index: usize, edit: &mut RackEditor<'_>) {
        if self.mappings.len() >= MAPPING_LIMIT {
            return;
        }
        // A click in the filter must leave the menu open.
        let menu = egui::containers::menu::MenuButton::new("Map macro").config(
            egui::containers::menu::MenuConfig::new()
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
        );
        menu.ui(ui, |ui| {
            let key = ui.id().with("target-filter");
            let mut search = ui
                .data(|data| data.get_temp::<String>(key))
                .unwrap_or_default();
            let heading = ui.label(loc("Filter targets"));
            ui.text_edit_singleline(&mut search).labelled_by(heading.id);
            let filter = search.to_lowercase();
            ui.data_mut(|data| data.insert_temp(key, search));
            let loaded: Vec<_> = self
                .programmed
                .iter()
                .map(|device| device.targets(ui.ctx(), edit))
                .collect();
            let mut devices = self.programmed.iter().zip(&loaded);
            if devices.any(|(device, found)| device.plugin.is_some() && found.is_none()) {
                ui.label(theme::secondary(LOAD_HOSTED));
            }
            let matches = |label: &str| label.to_lowercase().contains(&filter);
            let groups: Vec<_> = self
                .groups
                .iter()
                .filter(|group| matches(&group.label))
                .collect();
            let choices: Vec<_> = self
                .targets
                .iter()
                .filter(|target| !target.view)
                .chain(loaded.iter().flatten().flatten())
                .filter(|target| matches(&target.label))
                .collect();
            let row_height = ui.spacing().interact_size.y;
            egui::ScrollArea::vertical().max_height(230.0).show_rows(
                ui,
                row_height,
                groups.len() + choices.len(),
                |ui, rows| {
                    for row in rows {
                        match row.checked_sub(groups.len()) {
                            None => self.map_group(ui, index, groups[row], edit),
                            Some(row) => {
                                let target = choices[row];
                                self.map_target(ui, index, target, &target.label, edit);
                            }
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
        position: f32,
    ) {
        let address = (mapping.chain, mapping.device, mapping.parameter);
        let device = self
            .programmed
            .iter()
            .find(|device| (device.chain as i32, device.device()) == (address.0, address.1));
        let loaded = device.and_then(|device| device.targets(ui.ctx(), edit));
        let target = self
            .targets
            .iter()
            .chain(loaded.iter().flatten())
            .find(|target| target.address == address);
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
                    let label = ui.label(theme::secondary("Mapping range"));
                    let (range, changed) = swept(
                        ui,
                        edit.stamp,
                        "Mapping range",
                        target.scale(self.kind),
                        [mapping.min, mapping.max],
                        |[min, max]| {
                            let preview = MacroMapping {
                                min,
                                max,
                                ..*mapping
                            };
                            preview.value(position)
                        },
                    );
                    range.labelled_by(label.id).context_menu(|ui| {
                        if ui.button("Remove this receiver").clicked() {
                            edit.remove(title.clone(), RackEdit::RemoveMapping { index });
                            ui.close();
                        }
                    });
                    if let Some(bounds) = changed {
                        [min, max] = bounds.map(f64::from);
                        range_changed = true;
                    }
                    for (name, value) in
                        [("Mapping minimum", &mut min), ("Mapping maximum", &mut max)]
                    {
                        // Side by side, a signed value is too wide inside a nested rack.
                        ui.label(theme::secondary(name));
                        let bounds = f64::from(target.min)..=f64::from(target.max);
                        if let Some(changed) = mixer::number(ui, *value, bounds, 0.01, 3, name) {
                            *value = changed;
                            range_changed = true;
                        }
                    }
                    let curve = mapping_curve(ui, "Mapping curve", mapping.curve);
                    if range_changed || curve.is_some() {
                        edit.apply(RackEdit::SetMapping {
                            index,
                            min: range_changed.then_some(min),
                            max: range_changed.then_some(max),
                            curve,
                        });
                    }
                } else if device.is_some_and(|device| device.plugin.is_some()) {
                    ui.label(theme::secondary(LOAD_HOSTED));
                } else {
                    ui.label(theme::secondary("Saved target is read-only."));
                }
                if ui.button(loc("Remove mapping")).clicked() {
                    edit.remove(title, RackEdit::RemoveMapping { index });
                }
            });
    }
}

fn curve_preview(ui: &mut Ui, curve: Option<MacroMapping>, position: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(48.0, 32.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 3, theme::color(theme::WELL));
    let plot = rect.shrink(4.0);
    let point = |v| {
        egui::pos2(
            plot.left() + v * plot.width(),
            plot.bottom() - curve.map_or(v, |m| m.value(v)) * plot.height(),
        )
    };
    let points = (0..=16).map(|i| point(i as f32 / 16.0)).collect();
    // RackBars.cs:218
    ui.painter().add(egui::Shape::line(
        points,
        Stroke::new(1.5, theme::role("VizInk")),
    ));
    ui.painter().circle_filled(
        point(position.clamp(0.0, 1.0)),
        3.0,
        theme::color(theme::AMBER),
    );
}

const CURVES: [(RackMappingCurve, &str); 4] = [
    (RackMappingCurve::Linear, "Linear"),
    (RackMappingCurve::Exponential, "Exponential"),
    (RackMappingCurve::Logarithmic, "Logarithmic"),
    (RackMappingCurve::Smooth, "Smooth"),
];

fn mapping_curve(ui: &mut Ui, heading: &str, current: i32) -> Option<RackMappingCurve> {
    let title = CURVES
        .iter()
        .find(|(curve, _)| *curve as i32 == current)
        .map_or(
            if current == -1 { "Mixed" } else { "Unknown" },
            |(_, title)| *title,
        );
    let mut selected = None;
    let label = ui.label(heading);
    egui::ComboBox::from_id_salt(heading)
        .width(ui.available_width().min(ui.spacing().combo_width))
        .truncate()
        .selected_text(title)
        .show_ui(ui, |ui| {
            for (curve, title) in CURVES {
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
    selected
}
