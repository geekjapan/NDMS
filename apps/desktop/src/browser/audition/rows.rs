// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use eframe::egui::{self, Id, Response, Ui};
use ndms_instruments::factory_kits::Kit;
use ndms_session::{DeviceKind, preset::FactoryPreset};

use super::{
    super::{mosaic_packs::PackPreset, presets::Preset},
    DevicePreview,
};

pub(in crate::browser) enum Item {
    Builtin(String, DeviceKind, i32),
    Factory(&'static FactoryPreset),
    Kit(&'static Kit, bool),
    Pack(Arc<PackPreset>),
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
                Ok(DevicePreview::factory(factory, patch))
            }
            Self::Kit(kit, rhythm) => Ok(DevicePreview::kit(&kit.name, &kit.id, *rhythm)),
            Self::Pack(preset) => Ok(DevicePreview::pack(preset)),
            Self::Saved(index) => {
                let preset = saved.get(*index).ok_or(fallback)?;
                let patch = preset.audition_patch().ok_or(fallback)?;
                Ok(DevicePreview::preset(preset.name(), patch))
            }
            Self::Unavailable(reason) => Err(reason),
        }
    }
}

pub(in crate::browser) fn take_space(input: &mut egui::InputState) -> bool {
    let mut pressed = false;
    input.events.retain(|event| {
        if let egui::Event::Key {
            key: egui::Key::Space,
            pressed: true,
            modifiers,
            repeat,
            ..
        } = event
            && modifiers.is_none()
        {
            pressed |= !repeat;
            return false;
        }
        true
    });
    pressed
}

pub(in crate::browser) struct Rows {
    pub(in crate::browser) items: Vec<(Id, Item)>,
    pub(in crate::browser) manual: Option<Id>,
    pub(in crate::browser) selection: Option<Id>,
    pub(in crate::browser) scroll: Option<Id>,
    focused: bool,
    pub(in crate::browser) dismiss: bool,
    previous_click: Option<(Id, f64)>,
    pub(in crate::browser) click: Option<(Id, f64)>,
}

impl Rows {
    pub(in crate::browser) fn new(scroll: Option<Id>) -> Self {
        Self {
            items: Vec::new(),
            manual: None,
            selection: None,
            scroll,
            focused: false,
            dismiss: false,
            previous_click: None,
            click: None,
        }
    }

    pub(in crate::browser) fn begin(ui: &Ui, panel: &mut super::Panel) -> Self {
        let mut rows = Self::new(panel.scroll.take());
        if ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary)) {
            rows.previous_click = panel.last_click;
        } else {
            rows.click = panel.last_click;
        }
        rows
    }

    pub(in crate::browser) fn activation(&mut self, row: &Response) -> Option<egui::Modifiers> {
        if !row.clicked() {
            return None;
        }
        let modifiers = if row.clicked_by(egui::PointerButton::Primary) {
            let (now, modifiers) = row.ctx.input(|input| {
                input.events.iter().rev().find_map(|event| match event {
                    egui::Event::PointerButton {
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers,
                        ..
                    } => Some((input.time, *modifiers)),
                    _ => None,
                })
            })?;
            let delay = row
                .ctx
                .options(|options| options.input_options.max_double_click_delay);
            if !self
                .previous_click
                .is_some_and(|(id, then)| id == row.id && now - then < delay)
            {
                self.click = Some((row.id, now));
                return None;
            }
            modifiers
        } else {
            row.ctx.input(|input| {
                if input.has_accesskit_action_request(row.id, egui::accesskit::Action::Click) {
                    return Some(egui::Modifiers::NONE);
                }
                input.events.iter().find_map(|event| match event {
                    egui::Event::Key {
                        key: egui::Key::Enter,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } => Some(*modifiers),
                    _ => None,
                })
            })?
        };
        self.dismiss = true;
        row.surrender_focus();
        Some(modifiers)
    }

    pub(in crate::browser) fn record(&mut self, row: &Response, item: Item, play: bool) {
        if row.drag_started_by(egui::PointerButton::Primary) {
            self.dismiss = true;
            row.surrender_focus();
            return;
        }
        self.items.push((row.id, item));
        if play || row.clicked_by(egui::PointerButton::Primary) {
            row.request_focus();
        }
        if play {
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
