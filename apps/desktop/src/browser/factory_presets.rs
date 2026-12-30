// SPDX-License-Identifier: AGPL-3.0-only
// Browser preset hierarchy adapted from Nota BrowserViewModel.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use eframe::egui::{self, Ui, collapsing_header::CollapsingState};
use ndms_instruments::factory_kits::{Kit, factory_kits};
use ndms_session::DeviceKind;
use ndms_session::preset::{FactoryPreset, browser_factory_catalog};

use super::{
    audition::{
        DevicePreview,
        rows::{Item, Rows},
    },
    library::normalize,
};
use crate::{
    devices_editor::factory_kits::BrowserKit, settings::Translation, theme,
    workspace_ui::project_focus,
};

#[derive(Default)]
pub(super) struct DevicePresets {
    loose: Vec<&'static FactoryPreset>,
    folders: Vec<Folder>,
    kits: &'static [Kit],
}

struct Folder {
    name: &'static str,
    presets: Vec<&'static FactoryPreset>,
}

pub(super) fn matches(text: &str, terms: &[&str]) -> bool {
    terms.is_empty() || {
        let text = normalize(text);
        terms.iter().all(|term| text.contains(term))
    }
}

/// A preset row: play it, double-click it to apply it, or drag it.
const MARK_WIDTH: f32 = 34.0;

/// One preset. `mark` says what kind it is, at the right of its name.
pub(super) fn leaf(
    ui: &mut Ui,
    (name, mark): (&str, &str),
    stage: DeviceKind,
    target: &super::BrowserTarget<'_>,
    preview_rows: &mut Rows,
    source: impl Fn() -> super::device_drop::Source,
    item: Item,
) {
    let tr = &Translation::shared(ui.ctx());
    let stamp = (!target.blocked).then_some(target.session.stamp());
    ui.horizontal(|ui| {
        let destination = super::device_drop::Target::preset_activation(target, stage);
        let can_preview = !matches!(item, Item::Unavailable(_));
        let gap = ui.spacing().item_spacing.x;
        let mut width = ui.available_width();
        if can_preview {
            width -= DevicePreview::BUTTON_WIDTH + gap;
        }
        if !mark.is_empty() {
            width -= MARK_WIDTH + gap;
        }
        let response = ui
            .add_enabled_ui(stamp.is_some(), |ui| {
                ui.add_sized(
                    [width.max(0.0), 28.0],
                    theme::quiet_button(name)
                        .sense(egui::Sense::click_and_drag())
                        .truncate(),
                )
            })
            .inner
            .on_hover_text(if destination.is_some() {
                tr.text("Double-click to apply or drag to a track or device chain.")
            } else {
                tr.text("Drag to a compatible track or device chain.")
            });
        if let Some(stamp) = stamp
            && response.drag_started_by(egui::PointerButton::Primary)
        {
            source().start(&response, stamp);
        }
        let response = project_focus(ui, response);
        if !mark.is_empty() {
            ui.add_sized([MARK_WIDTH, 28.0], egui::Label::new(theme::secondary(mark)));
        }
        let play = can_preview && DevicePreview::button(ui, name, stamp.is_some());
        preview_rows.record(&response, item, play);
        if let Some(destination) = destination
            && preview_rows.activation(&response).is_some()
        {
            source().queue(ui.ctx(), target.session.stamp(), destination);
        }
    });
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
        for preset in browser_factory_catalog() {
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
        for kind in [4, 12] {
            index[stage_index(DeviceKind::Instrument)]
                .entry(kind)
                .or_default()
                .kits = factory_kits();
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
            || self.kits.iter().any(|kit| matches(&kit.name, terms))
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
        let tr = &Translation::shared(ui.ctx());
        ui.horizontal(|ui| {
            let open = searching || state.is_open();
            let label = if open { "▾" } else { "▸" };
            let action = if open {
                "Collapse {0} presets"
            } else {
                "Expand {0} presets"
            };
            let description = tr.format(action, &[name]);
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

    pub(super) fn show_kits(
        &self,
        ui: &mut Ui,
        terms: &[&str],
        target: &super::BrowserTarget<'_>,
        rhythm: bool,
        preview_rows: &mut Rows,
    ) -> usize {
        if self.kits.is_empty() {
            return 0;
        }
        let enabled = !target.blocked;
        let session = target.session;
        let track = target.selected_track.filter(|_| !target.master_selected);
        let instrument = if rhythm { "Rhythm" } else { "Drum Rack" };
        ui.indent("factory kits", |ui| {
            let mut rows = 0;
            for kit in self.kits.iter().filter(|kit| matches(&kit.name, terms)) {
                ui.horizontal(|ui| {
                    let width = ui.available_width()
                        - DevicePreview::BUTTON_WIDTH
                        - ui.spacing().item_spacing.x;
                    let response = ui
                        .add_enabled_ui(enabled, |ui| {
                            ui.add_sized(
                                [width.max(0.0), 28.0],
                                theme::quiet_button(&kit.name)
                                    .sense(egui::Sense::click_and_drag())
                                    .truncate(),
                            )
                        })
                        .inner
                        .on_hover_text(&kit.blurb);
                    let payload = BrowserKit::new(session.stamp(), kit, rhythm);
                    if enabled && response.drag_started_by(egui::PointerButton::Primary) {
                        response.dnd_set_drag_payload(payload);
                    }
                    let response = project_focus(ui, response);
                    ui.ctx().accesskit_node_builder(response.id, |node| {
                        node.set_description(instrument);
                    });
                    let name = format!("{} · {instrument}", kit.name);
                    let play = DevicePreview::button(ui, &name, enabled);
                    preview_rows.record(&response, Item::Kit(kit, rhythm), play);
                    if let Some(modifiers) = preview_rows.activation(&response) {
                        payload.enqueue(ui.ctx(), session, track.filter(|_| !modifiers.alt));
                    }
                });
                rows += 1;
            }
            rows
        })
        .inner
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        terms: &[&str],
        target: &super::BrowserTarget<'_>,
        preview_rows: &mut Rows,
    ) -> usize {
        let mut show_leaf = |ui: &mut Ui, preset: &'static FactoryPreset| {
            let item = if DevicePreview::supports(preset.kind, preset.builtin_kind) {
                Item::Factory(preset)
            } else {
                Item::Unavailable("This factory preset has no self-contained preview.")
            };
            leaf(
                ui,
                (preset.name(), ""),
                preset.kind,
                target,
                preview_rows,
                || super::device_drop::Source::Factory(preset),
                item,
            );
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
