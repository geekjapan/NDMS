// SPDX-License-Identifier: AGPL-3.0-only
// Browser preset hierarchy adapted from Nota BrowserViewModel.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use eframe::egui::{self, Ui, collapsing_header::CollapsingState};
use ndms_session::DeviceKind;
use ndms_session::preset::{FactoryPreset, factory_catalog};

use super::library::normalize;
use crate::{theme, workspace_ui::project_focus};

#[derive(Default)]
pub(super) struct DevicePresets {
    loose: Vec<&'static FactoryPreset>,
    folders: Vec<Folder>,
}

struct Folder {
    name: &'static str,
    presets: Vec<&'static FactoryPreset>,
}

fn matches(text: &str, terms: &[&str]) -> bool {
    terms.is_empty() || {
        let text = normalize(text);
        terms.iter().all(|term| text.contains(term))
    }
}

fn stage_index(stage: DeviceKind) -> usize {
    match stage {
        DeviceKind::Instrument => 0,
        DeviceKind::Audio => 1,
        DeviceKind::Midi => 2,
    }
}

pub(super) fn for_device(stage: DeviceKind, kind: i32) -> Option<&'static DevicePresets> {
    static INDEX: OnceLock<[BTreeMap<i32, DevicePresets>; 3]> = OnceLock::new();
    let index = INDEX.get_or_init(|| {
        let mut index: [BTreeMap<_, DevicePresets>; 3] = Default::default();
        for preset in factory_catalog() {
            let device = index[stage_index(preset.kind)]
                .entry(preset.builtin_kind)
                .or_default();
            if preset.category.is_empty() {
                device.loose.push(preset);
            } else if let Some(folder) = device
                .folders
                .iter_mut()
                .find(|f| f.name == preset.category)
            {
                folder.presets.push(preset);
            } else {
                device.folders.push(Folder {
                    name: &preset.category,
                    presets: vec![preset],
                });
            }
        }
        index
    });
    index[stage_index(stage)].get(&kind)
}

impl DevicePresets {
    pub(super) fn matches(&self, terms: &[&str]) -> bool {
        self.loose
            .iter()
            .any(|preset| matches(preset.name(), terms))
            || self.folders.iter().any(|folder| folder.matches(terms))
    }

    pub(super) fn device_row(
        &self,
        ui: &mut Ui,
        name: &str,
        searching: bool,
        device_row: impl FnOnce(&mut Ui),
    ) -> bool {
        let id = ui.make_persistent_id("factory presets expanded");
        let mut state = CollapsingState::load_with_default_open(ui.ctx(), id, false);
        ui.horizontal(|ui| {
            let open = searching || state.is_open();
            let label = if open { "▾" } else { "▸" };
            let action = if open { "Collapse" } else { "Expand" };
            let description = format!("{action} {name} presets");
            let response = ui
                .add_enabled(!searching, egui::Button::new(label))
                .on_hover_text(&description);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    !searching,
                    description.as_str(),
                )
            });
            if project_focus(ui, response).clicked() {
                state.toggle(ui);
                state.store(ui.ctx());
            }
            device_row(ui);
        });
        searching || state.is_open()
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        terms: &[&str],
        enabled: bool,
        mut select: impl FnMut(&FactoryPreset),
    ) -> usize {
        let mut show_leaf = |ui: &mut Ui, preset: &FactoryPreset| {
            let response = ui
                .add_enabled(enabled, theme::quiet_button(preset.name()).truncate())
                .on_disabled_hover_text("Select a track where you can add this device.");
            if project_focus(ui, response).clicked() {
                select(preset);
            }
        };
        ui.indent("factory presets", |ui| {
            let mut rows = 0;
            for preset in &self.loose {
                if matches(preset.name(), terms) {
                    show_leaf(ui, preset);
                    rows += 1;
                }
            }
            for folder in &self.folders {
                if !folder.matches(terms) {
                    continue;
                }
                let mut header = egui::CollapsingHeader::new(theme::secondary(folder.name))
                    .id_salt(("factory category", folder.name, !terms.is_empty()));
                if !terms.is_empty() {
                    header = header.open(Some(true));
                }
                let all_presets = matches(folder.name, terms);
                let response = header.show(ui, |ui| {
                    let mut leaves = 0;
                    for preset in &folder.presets {
                        if all_presets || matches(preset.name(), terms) {
                            show_leaf(ui, preset);
                            leaves += 1;
                        }
                    }
                    leaves
                });
                rows += 1 + response.body_returned.unwrap_or_default();
                project_focus(ui, response.header_response);
            }
            rows
        })
        .inner
    }
}

impl Folder {
    fn matches(&self, terms: &[&str]) -> bool {
        matches(self.name, terms)
            || self
                .presets
                .iter()
                .any(|preset| matches(preset.name(), terms))
    }
}
