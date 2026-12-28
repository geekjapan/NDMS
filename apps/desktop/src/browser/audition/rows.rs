// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Id, Response, Ui};
use ndms_instruments::factory_kits::Kit;
use ndms_session::{DeviceKind, preset::FactoryPreset};

use super::{super::presets::Preset, DevicePreview};

pub(in crate::browser) enum Item {
    Builtin(String, DeviceKind, i32),
    Factory(&'static FactoryPreset),
    Kit(&'static Kit, bool),
    Saved(usize),
    Unavailable(&'static str),
}

impl Item {
    pub(in crate::browser) fn preview(
        &self,
        saved: &[Preset],
    ) -> Result<DevicePreview, &'static str> {
        let fallback = "This device has no self-contained preview.";
        match self {
            Self::Builtin(name, kind, builtin) => {
                DevicePreview::builtin(name, *kind, *builtin).ok_or(fallback)
            }
            Self::Factory(factory) => {
                // Mosaic Init uses the audition source with the instrument's default controls.
                let reset = factory.kind == DeviceKind::Instrument && factory.builtin_kind == 17;
                let patch = factory.patch(reset).ok_or(fallback)?;
                if let Some(reason) = DevicePreview::unavailable_reason(&patch) {
                    return Err(reason);
                }
                Ok(DevicePreview::factory(factory, patch))
            }
            Self::Kit(kit, rhythm) => Ok(DevicePreview::kit(&kit.name, &kit.id, *rhythm)),
            Self::Saved(index) => {
                let preset = saved.get(*index).ok_or(fallback)?;
                let patch = preset.audition_patch().ok_or(fallback)?;
                if let Some(reason) = DevicePreview::unavailable_reason(&patch) {
                    return Err(reason);
                }
                Ok(DevicePreview::preset(preset.name(), patch))
            }
            Self::Unavailable(reason) => Err(reason),
        }
    }
}

pub(in crate::browser) struct Rows {
    pub(in crate::browser) items: Vec<(Id, Item)>,
    pub(in crate::browser) manual: Option<Id>,
    pub(in crate::browser) selection: Option<Id>,
    pub(in crate::browser) scroll: Option<Id>,
    focused: bool,
}

impl Rows {
    pub(in crate::browser) fn new(scroll: Option<Id>) -> Self {
        Self {
            items: Vec::new(),
            manual: None,
            selection: None,
            scroll,
            focused: false,
        }
    }

    pub(in crate::browser) fn record(&mut self, row: &Response, item: Item, play: bool) {
        self.items.push((row.id, item));
        if play {
            row.request_focus();
            self.manual = Some(row.id);
        }
        if row.clicked() || row.has_focus() {
            self.selection = Some(row.id);
        }
        if row.has_focus() {
            self.focused = true;
            row.ctx.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    row.id,
                    egui::EventFilter {
                        vertical_arrows: true,
                        ..Default::default()
                    },
                )
            });
        }
        if self.scroll == Some(row.id) {
            row.scroll_to_me(Some(egui::Align::Center));
        }
    }

    pub(in crate::browser) fn movement(&self, ui: &Ui) -> Option<isize> {
        self.focused
            .then(|| {
                ui.input_mut(|input| {
                    if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                        Some(1)
                    } else if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                        Some(-1)
                    } else {
                        None
                    }
                })
            })
            .flatten()
    }
}
