// SPDX-License-Identifier: AGPL-3.0-only
// Audio palette and temporary tools follow Nota ClipToolKeys.cs and ClipToolPalette.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::settings::loc;

const TOOLS: [(Tool, Key, &str); 5] = [
    (Tool::Select, Key::Num1, "Select"),
    (Tool::Draw, Key::Num2, "Draw"),
    (Tool::Line, Key::Num4, "Line"),
    (Tool::Erase, Key::Num5, "Erase"),
    (Tool::Split, Key::Num6, "Split"),
];

#[derive(Default, Clone, Copy, PartialEq)]
enum Hold {
    #[default]
    Idle,
    Pressed,
    Used,
}

pub(super) struct Palette {
    primary: Tool,
    pub(super) secondary: Tool,
    hold: Hold,
    focus_wave: bool,
    slot: bool,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            primary: Tool::Select,
            secondary: Tool::Draw,
            hold: Hold::Idle,
            focus_wave: false,
            slot: false,
        }
    }
}

impl Palette {
    /// The piano roll shares the secondary tool, and it has more tools.
    fn offers(&self, tool: Tool) -> bool {
        TOOLS.iter().any(|(offered, ..)| *offered == tool) && (!self.slot || tool != Tool::Split)
    }

    pub(super) fn release(&mut self) {
        self.hold = Hold::Idle;
    }

    fn active(&self) -> Tool {
        if self.hold != Hold::Idle && self.offers(self.secondary) {
            self.secondary
        } else if self.offers(self.primary) {
            self.primary
        } else {
            Tool::Select
        }
    }
}

impl AudioTools {
    pub(super) fn active_tool(&self) -> Tool {
        if self.adsr() {
            Tool::Select
        } else {
            self.roll.unwrap_or_else(|| self.palette.active())
        }
    }

    /// Draw draws. The tools that act on notes select points (EnvCanvas.OnPointerPressed).
    pub(in crate::editor) fn pick_roll_tool(&mut self, tool: Tool) {
        self.roll = Some(if tool == Tool::Draw {
            tool
        } else {
            Tool::Select
        });
    }

    pub(super) fn palette(&mut self, ui: &mut Ui, slot: bool) {
        self.palette.slot = slot;
        let mut choices = |ui: &mut Ui| {
            for (tool, key, label) in TOOLS {
                if !self.palette.offers(tool) {
                    continue;
                }
                let enabled = !self.adsr() || tool == Tool::Select;
                let selected = self.active_tool() == tool;
                let secondary = tool == self.palette.secondary && !self.adsr();
                let tip = format!(
                    "{label} ({})\nRight-click or Shift+{} to set the secondary tool. Hold Tab over the waveform to use it.",
                    key.name(),
                    key.name()
                );
                let response = ui
                    .add_enabled(enabled, egui::Button::selectable(selected, label))
                    .on_hover_text(tip);
                response.widget_info(|| {
                    WidgetInfo::selected(
                        WidgetType::SelectableLabel,
                        enabled,
                        selected,
                        format!("{label} tool"),
                    )
                });
                if secondary {
                    ui.painter().circle_filled(
                        response.rect.right_top() + vec2(-3., 3.),
                        2.,
                        themed(SUBTLE),
                    );
                }
                if !self.adsr() && (response.clicked() || response.secondary_clicked()) {
                    if response.secondary_clicked() {
                        self.palette.secondary = tool;
                    } else {
                        self.palette.primary = tool;
                    }
                    self.cancel();
                    self.palette.focus_wave = true;
                    if egui::containers::menu::is_in_menu(ui) {
                        ui.close();
                    }
                }
            }
        };
        if ui.max_rect().width() < 345.0 {
            ui.menu_button(loc("Audio tools"), choices);
        } else {
            choices(ui);
        }
    }

    pub(in crate::editor) fn tool(&mut self, ui: &Ui, response: &Response) -> Tool {
        if std::mem::take(&mut self.palette.focus_wave) {
            response.request_focus();
        }
        if !response.has_focus()
            || !response.enabled()
            || self.adsr()
            || egui::Popup::is_any_open(ui.ctx())
        {
            self.palette.release();
            return self.active_tool();
        }
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    ..Default::default()
                },
            )
        });
        for (tool, key, _) in TOOLS {
            if !self.palette.offers(tool) {
                continue;
            }
            if shortcut_pressed(ui, Modifiers::NONE, key) {
                self.palette.primary = tool;
                self.cancel();
                ui.ctx().request_repaint();
            } else if shortcut_pressed(ui, Modifiers::SHIFT, key) {
                self.palette.secondary = tool;
                ui.ctx().request_repaint();
            }
        }
        let prior = self.palette.hold;
        if shortcut_pressed(ui, Modifiers::SHIFT, Key::Tab) {
            ui.memory_mut(|m| m.move_focus(egui::FocusDirection::Previous));
        }
        if shortcut_pressed(ui, Modifiers::NONE, Key::Tab) {
            self.palette.hold = Hold::Pressed;
        }
        if ui.input(|i| !i.focused || i.key_pressed(Key::Escape)) {
            self.palette.release();
        } else if self.palette.hold != Hold::Idle {
            if response.is_pointer_button_down_on() || response.clicked() {
                self.palette.hold = Hold::Used;
            }
            if ui.input(|i| {
                !i.key_down(Key::Tab) && !i.pointer.primary_down() && !i.pointer.primary_released()
            }) {
                if self.palette.hold == Hold::Pressed {
                    ui.memory_mut(|m| m.move_focus(egui::FocusDirection::Next));
                }
                self.palette.release();
            }
        }
        if prior != self.palette.hold {
            ui.ctx().request_repaint();
        }
        self.active_tool()
    }
}
