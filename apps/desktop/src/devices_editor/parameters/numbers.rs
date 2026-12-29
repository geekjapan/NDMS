// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Key, Response, Ui};
use ndms_session::Stamp;

use super::{graph_entry, units::Quantity};
use crate::mixer;

impl super::focus::Scope {
    pub(in crate::devices_editor) fn field(
        &self,
        ui: &mut Ui,
        index: usize,
        label: &str,
        quantity: Quantity,
        original: f64,
        default: f64,
    ) -> (Option<f64>, Response, Option<(f64, bool)>) {
        ui.push_id(
            ("physical", self.stamp.map(|s| s.generation), index),
            |ui| {
                let id = ui.next_auto_id();
                let owner = id.with("edit-owner");
                let preview = id.with("drag");
                let stale = ui
                    .data(|d| d.get_temp::<(Stamp, Quantity)>(owner))
                    .is_some_and(|(s, scale)| Some(s) != self.stamp || scale != quantity);
                let cancel = stale || ui.input(|i| !i.focused || i.key_pressed(Key::Escape));
                if cancel {
                    ui.memory_mut(|m| m.surrender_focus(id));
                    ui.data_mut(|d| {
                        d.remove::<String>(id);
                        d.remove::<f64>(preview);
                    });
                }
                let focus = self.focus(ui, ui.id()).is_some();
                if focus {
                    ui.memory_mut(|m| {
                        m.request_focus(id);
                        m.move_focus(egui::FocusDirection::None);
                    });
                }
                let step = if !cancel && ui.memory(|m| m.had_focus_last_frame(id)) {
                    ui.input_mut(super::focus::direction)
                } else {
                    None
                };
                if step.is_some() {
                    ui.memory_mut(|m| {
                        m.surrender_focus(id);
                        m.move_focus(egui::FocusDirection::None);
                    });
                }
                let mut value = ui.data(|d| d.get_temp::<f64>(preview)).unwrap_or(original);
                let initial = quantity.format(original);
                // A knob or menu can give the field focus after DragValue has already drawn.
                if ui.memory(|m| m.has_focus(id)) && ui.data(|d| d.get_temp::<String>(id).is_none())
                {
                    graph_entry::select_all(ui, id, &initial);
                }
                let response = ui.add(
                    egui::DragValue::new(&mut value)
                        .range(0.0..=1.0)
                        .speed(1.0 / 150.0)
                        .max_decimals(7)
                        .clamp_existing_to_range(false)
                        .update_while_editing(false)
                        .custom_formatter(|v, _| quantity.format(v))
                        .custom_parser(|text| {
                            (text != initial).then(|| quantity.parse(text)).flatten()
                        }),
                );
                self.register(ui, ui.id(), response.rect, 1);
                crate::control_automation::typed_in(ui, id, id);
                if focus {
                    response.scroll_to_me(None);
                }
                // DragValue stores the draft again after committing Enter.
                if response.lost_focus() {
                    ui.data_mut(|d| d.remove::<String>(id));
                }
                if response.has_focus() {
                    ui.memory_mut(|m| {
                        m.set_focus_lock_filter(
                            id,
                            egui::EventFilter {
                                tab: true,
                                horizontal_arrows: true,
                                vertical_arrows: true,
                                ..Default::default()
                            },
                        )
                    });
                }
                response.widget_info(|| {
                    let mut info = egui::WidgetInfo::drag_value(response.enabled(), value);
                    info.label = Some(label.into());
                    info.current_text_value = Some(quantity.format(value));
                    info
                });
                if response.is_pointer_button_down_on()
                    || response.dragged()
                    || response.has_focus()
                {
                    if let Some(stamp) = self.stamp
                        && !cancel
                    {
                        ui.data_mut(|d| d.insert_temp(owner, (stamp, quantity)));
                    }
                } else {
                    ui.data_mut(|d| d.remove::<(Stamp, Quantity)>(owner));
                }
                if cancel {
                    return (None, response, None);
                }
                let touch = mixer::pointer_touch(
                    ui,
                    &response,
                    quantity.snap(value),
                    quantity.snap(original),
                );
                let mut commit = mixer::finish_gesture(ui, preview, original, value, &response)
                    .map(|v| quantity.snap(v));
                if response.double_clicked_by(egui::PointerButton::Primary)
                    && !graph_entry::option_clicked(ui, &response)
                {
                    ui.memory_mut(|m| m.surrender_focus(id));
                    ui.data_mut(|d| d.remove::<String>(id));
                    commit = Some(default);
                }
                let commit = commit.filter(|v| *v as f32 != original as f32);
                if let Some(step) = step {
                    self.step(ui, ui.id(), 0, step, commit.is_some());
                }
                (
                    commit,
                    response.on_hover_text(format!(
                        "Edit {label} · Tab to move · Double-click to reset"
                    )),
                    touch,
                )
            },
        )
        .inner
    }
}
