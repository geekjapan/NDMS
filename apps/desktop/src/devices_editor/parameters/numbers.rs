// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Id, Key, Modifiers, Response, Ui};
use ndms_session::Stamp;

use super::{graph_entry, units::Quantity};
use crate::mixer;

pub(in crate::devices_editor) struct Numbers {
    id: Id,
    stamp: Option<Stamp>,
    order: Vec<usize>,
    focus: Option<usize>,
}

impl Numbers {
    pub(in crate::devices_editor) fn new(ui: &Ui, stamp: Option<Stamp>, order: Vec<usize>) -> Self {
        // Sibling wrapped rows share ui.id(), but each has its own Tab order.
        let id = ui.id().with(("effect-numbers", &order));
        let frame = ui.ctx().cumulative_frame_nr();
        let focus = ui
            .data_mut(|d| d.remove_temp::<(Option<Stamp>, u64, usize)>(id))
            .filter(|(owner, at, _)| *owner == stamp && frame.saturating_sub(*at) <= 1)
            .map(|(_, _, index)| index);
        Self {
            id,
            stamp,
            order,
            focus,
        }
    }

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
                    .data(|d| d.get_temp::<Stamp>(owner))
                    .is_some_and(|s| Some(s) != self.stamp);
                let cancel = stale || ui.input(|i| !i.focused || i.key_pressed(Key::Escape));
                if cancel {
                    ui.memory_mut(|m| m.surrender_focus(id));
                    ui.data_mut(|d| {
                        d.remove::<String>(id);
                        d.remove::<f64>(preview);
                    });
                }
                if self.focus == Some(index) {
                    ui.memory_mut(|m| {
                        m.request_focus(id);
                        m.move_focus(egui::FocusDirection::None);
                    });
                }
                let step = if !cancel && ui.memory(|m| m.had_focus_last_frame(id)) {
                    ui.input_mut(|input| {
                        if input.consume_key(Modifiers::SHIFT, Key::Tab) {
                            Some(-1)
                        } else if input.consume_key(Modifiers::NONE, Key::Tab) {
                            Some(1)
                        } else {
                            None
                        }
                    })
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
                if self.focus == Some(index) {
                    response.scroll_to_me(None);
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
                        ui.data_mut(|d| d.insert_temp(owner, stamp));
                    }
                } else {
                    ui.data_mut(|d| d.remove::<Stamp>(owner));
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
                if let Some(step) = step
                    && let Some(pos) = self.order.iter().position(|&p| p == index)
                {
                    let target = self.order
                        [(pos as isize + step).rem_euclid(self.order.len() as isize) as usize];
                    let stamp = self.stamp.map(|s| Stamp {
                        revision: s.revision.saturating_add(u64::from(commit.is_some())),
                        ..s
                    });
                    let frame = ui.ctx().cumulative_frame_nr();
                    ui.data_mut(|d| d.insert_temp(self.id, (stamp, frame, target)));
                    ui.ctx().request_repaint();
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
