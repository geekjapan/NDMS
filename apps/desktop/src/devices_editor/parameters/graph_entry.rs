// SPDX-License-Identifier: AGPL-3.0-only
// Graph value entry follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::focus;
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, Rect, Response, Ui};
use ndms_session::{DeviceId, Stamp};

pub(in crate::devices_editor) struct Field {
    pub label: &'static str,
    pub center: Pos2,
    pub initial: String,
}

pub(in crate::devices_editor) enum Edit<'a> {
    Type(&'a str),
    Reset,
}

#[derive(Clone)]
struct Entry {
    handle: usize,
    draft: Option<(String, String)>,
}

pub(in crate::devices_editor) fn option_clicked(ui: &Ui, response: &Response) -> bool {
    response.clicked_by(PointerButton::Primary)
        && ui.input(|input| {
            input.modifiers.alt
                || input.events.iter().any(|event| {
                    matches!(event, Event::PointerButton {
                        button: PointerButton::Primary, pressed: false, modifiers, ..
                    } if modifiers.alt)
                })
        })
}

pub(super) fn select_all(ui: &Ui, field: egui::Id, text: &str) {
    let mut state = egui::text_edit::TextEditState::default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::default(),
            egui::text::CCursor::new(text.chars().count()),
        )));
    state.store(ui.ctx(), field);
}

fn anchor(center: Pos2, visible: Rect) -> Option<Rect> {
    if visible.width() < 48.0 || visible.height() < 19.0 {
        return None;
    }
    let size = egui::vec2(visible.width().min(84.0), 19.0);
    let origin = (center - size * 0.5)
        .max(visible.min)
        .min(visible.max - size);
    Some(Rect::from_min_size(origin, size))
}

pub(in crate::devices_editor) fn show(
    ui: &mut Ui,
    response: &Response,
    owner: (DeviceId, Stamp),
    rect: Rect,
    fields: &[Field],
    hit: Option<usize>,
    mut apply: impl FnMut(usize, Edit<'_>) -> bool,
) -> Option<Stamp> {
    let (device, stamp) = owner;
    let scope = focus::Scope::new(ui, device, stamp);
    scope.register(ui, response.id, rect, fields.len());
    let mut open = if option_clicked(ui, response) {
        hit
    } else {
        None
    };
    let target = response.id.with("parameter-menu");
    if response.secondary_clicked() {
        ui.data_mut(|data| data.insert_temp(target, (stamp, hit)));
    }
    response.context_menu(|ui| {
        let Some((_, Some(handle))) = ui.data(|data| {
            data.get_temp::<(Stamp, Option<usize>)>(target)
                .filter(|(owner, _)| *owner == stamp)
        }) else {
            ui.close();
            return;
        };
        let Some(field) = fields.get(handle) else {
            ui.close();
            return;
        };
        ui.label(field.label);
        if ui.button("Type value…").clicked() {
            open = Some(handle);
            ui.close();
        }
        if ui.button("Reset to default").clicked() {
            apply(handle, Edit::Reset);
            ui.close();
        }
    });

    let key = response.id.with("parameter-entry");
    let field = key.with("field");
    let frame = ui.ctx().cumulative_frame_nr();
    let active = ui
        .data_mut(|data| {
            let previous = data.get_temp::<(Stamp, u64, Entry)>(key);
            data.remove::<(Stamp, u64, Entry)>(key);
            previous
        })
        .filter(|(owner, shown, _)| *owner == stamp && frame.saturating_sub(*shown) <= 1)
        .map(|(_, _, entry)| entry)
        .or_else(|| {
            scope.focus(ui, response.id).map(|handle| {
                response.scroll_to_me(None);
                Entry {
                    handle,
                    draft: None,
                }
            })
        });
    let mut changed = false;
    if let Some(Entry { handle, draft }) = active
        && let Some(description) = fields.get(handle)
        && draft
            .as_ref()
            .is_none_or(|(initial, _)| *initial == description.initial)
        && let Some(bounds) = anchor(description.center, rect.intersect(ui.clip_rect()))
        && ui.input(|input| input.focused && !input.key_pressed(Key::Escape))
    {
        let starting = draft.is_none();
        let initial = &description.initial;
        let mut draft = draft.map_or_else(|| initial.clone(), |(_, text)| text);
        if starting {
            select_all(ui, field, &draft);
            ui.memory_mut(|memory| {
                memory.request_focus(field);
                memory.move_focus(egui::FocusDirection::None);
            });
        }

        let mut overlay = ui.new_child(egui::UiBuilder::new().max_rect(bounds));
        let text = egui::TextEdit::singleline(&mut draft)
            .id(field)
            .margin(egui::Margin::ZERO)
            .min_size(bounds.size())
            .desired_width(bounds.width())
            .lock_focus(true)
            .return_key(None)
            .show(&mut overlay)
            .response;
        text.widget_info(|| {
            let mut info = egui::WidgetInfo::text_edit(text.enabled(), initial, &draft, "");
            info.label = Some(description.label.into());
            info
        });
        let (enter, step, outside) = ui.input_mut(|input| {
            let enter = input.consume_key(Modifiers::NONE, Key::Enter);
            let step = focus::direction(input);
            let outside = input.pointer.any_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| !text.rect.contains(pos));
            (enter, step, outside)
        });
        if enter || step.is_some() || outside || open.is_some() {
            changed = draft != *initial && apply(handle, Edit::Type(&draft));
            if let Some(step) = step {
                scope.step(ui, response.id, handle, step, changed);
            }
        } else if text.has_focus() {
            ui.data_mut(|data| {
                data.insert_temp(
                    key,
                    (
                        stamp,
                        frame,
                        Entry {
                            handle,
                            draft: Some((initial.clone(), draft)),
                        },
                    ),
                )
            });
            return None;
        }
    } else {
        // Reserve the overlay's child UI id so later DragValues keep theirs.
        ui.skip_ahead_auto_ids(1);
    }
    ui.memory_mut(|memory| memory.surrender_focus(field));
    let owner = Stamp {
        revision: stamp.revision.saturating_add(u64::from(changed)),
        ..stamp
    };
    if let Some(handle) = open {
        ui.data_mut(|data| {
            data.insert_temp(
                key,
                (
                    owner,
                    frame,
                    Entry {
                        handle,
                        draft: None,
                    },
                ),
            )
        });
        ui.ctx().request_repaint();
    }
    changed.then_some(owner)
}

/// A two-axis pad has a single handle. Reset both axes, but type one at a time.
pub(in crate::devices_editor) fn instrument_pad(
    ui: &mut Ui,
    response: &Response,
    owner: (DeviceId, Stamp),
    definitions: &[ndms_instruments::Parameter],
    axes: [(&'static str, (usize, f64), super::units::Quantity); 2],
    mut set: impl FnMut(usize, f64),
) -> Option<Stamp> {
    let fields = axes.map(|(label, (_, raw), unit)| Field {
        label,
        center: response.rect.center_top() + egui::vec2(0., 14.),
        initial: unit.format(raw),
    });
    let reset = |set: &mut dyn FnMut(usize, f64)| {
        for (_, (index, current), _) in axes {
            let default = definitions[index].default;
            if current as f32 != default {
                set(index, f64::from(default));
            }
        }
    };
    if response.double_clicked_by(PointerButton::Primary) && !option_clicked(ui, response) {
        reset(&mut set);
    }
    show(
        ui,
        response,
        owner,
        response.rect,
        &fields,
        Some(0),
        |slot, edit| {
            let (_, (index, current), unit) = axes[slot];
            match edit {
                Edit::Reset => reset(&mut set),
                Edit::Type(text) => {
                    if let Some(value) = unit.parse(text)
                        && current as f32 != value as f32
                    {
                        set(index, value);
                        return true;
                    }
                }
            }
            false
        },
    )
}
