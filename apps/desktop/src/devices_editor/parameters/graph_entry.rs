// SPDX-License-Identifier: AGPL-3.0-only
// Graph value entry follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{Card, Chain, focus};
use crate::theme::menu::{self, Glyph};
use crate::{control_automation::Control, settings::loc};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, Rect, Response, Ui};
use ndms_session::{ClipId, DeviceId, Stamp};

pub(crate) struct Field {
    pub label: &'static str,
    pub center: Pos2,
    pub initial: String,
}

pub(crate) enum Edit<'a> {
    Type(&'a str),
    Reset,
}

#[derive(Clone)]
struct Entry {
    handle: usize,
    draft: Option<(String, String)>,
}

pub(crate) fn option_clicked(ui: &Ui, response: &Response) -> bool {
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
    apply: impl FnMut(usize, Edit<'_>) -> bool,
) -> Option<Stamp> {
    show_with_menu(ui, response, owner, rect, fields, Menu::Handle(hit), apply)
}

/// A graph whose handles are parameters with lanes. Each handle's menu has the lane items.
pub(in crate::devices_editor) fn show_automated(
    ui: &mut Ui,
    response: &Response,
    owner: (DeviceId, Stamp),
    rect: Rect,
    fields: &[Field],
    (hit, lanes): (Option<usize>, &[Option<Control<'_>>]),
    apply: impl FnMut(usize, Edit<'_>) -> bool,
) -> Option<Stamp> {
    let lane = |handle: usize| lanes.get(handle).and_then(Option::as_ref);
    if let [Some(control)] = lanes {
        control.mark(ui, response);
    }
    if let Some(control) = hit.and_then(lane) {
        control.follow(ui, response);
    }
    let mut items = |ui: &mut Ui, handle| {
        if let Some(control) = lane(handle) {
            control.items(ui);
        }
    };
    let menu = Menu::WithActions(hit, &mut items);
    show_with_menu(ui, response, owner, rect, fields, menu, apply)
}

pub(in crate::devices_editor) enum Menu<'a> {
    WithActions(Option<usize>, &'a mut dyn FnMut(&mut Ui, usize)),
    Handle(Option<usize>),
    // Values that have no default to go back to.
    Typed(Option<usize>),
    // `open` starts typing at once. `differs` says which values have left their default.
    Values {
        hit: Option<usize>,
        open: bool,
        differs: &'a [bool],
    },
    Pad(Card<'a>, Chain<'a>, usize),
}

/// The same typing box and menu for the values of a clip.
pub(crate) fn show_values(
    ui: &mut Ui,
    response: &Response,
    owner: (ClipId, Stamp),
    (rect, fields): (Rect, &[Field]),
    (hit, open): (Option<usize>, bool),
    differs: &[bool],
    apply: impl FnMut(usize, Edit<'_>) -> bool,
) -> Option<Stamp> {
    let menu = Menu::Values { hit, open, differs };
    show_with_menu(ui, response, owner, rect, fields, menu, apply)
}

pub(in crate::devices_editor) fn show_with_menu(
    ui: &mut Ui,
    response: &Response,
    owner: (impl std::hash::Hash, Stamp),
    rect: Rect,
    fields: &[Field],
    menu: Menu<'_>,
    mut apply: impl FnMut(usize, Edit<'_>) -> bool,
) -> Option<Stamp> {
    let (owner, stamp) = owner;
    let mut actions = None;
    let mut starts = false;
    let mut changed_values = None;
    let resettable = !matches!(menu, Menu::Typed(_));
    let (hit, automation) = match menu {
        Menu::WithActions(hit, draw) => {
            actions = Some(draw);
            (hit, None)
        }
        Menu::Handle(hit) | Menu::Typed(hit) => (hit, None),
        Menu::Values { hit, open, differs } => {
            starts = open;
            changed_values = Some(differs);
            (hit, None)
        }
        Menu::Pad(card, chain, index) => {
            (Some(0), super::instrument_automation(card, chain, index))
        }
    };
    let scope = focus::Scope::new(ui, owner, stamp);
    scope.register(ui, response.id, rect, fields.len());
    let mut open = if starts || option_clicked(ui, response) {
        hit
    } else {
        None
    };
    let mut edit_menu = |ui: &mut Ui, handle: usize| {
        let Some(field) = fields.get(handle) else {
            ui.close();
            return;
        };
        if let Some(draw) = &mut actions {
            draw(ui, handle);
            ui.label(field.label);
        } else {
            menu::header(ui, field.label, None, "Parameter");
        }
        if menu::item(ui, Glyph::Edit, loc("Type value…"), true, "") {
            open = Some(handle);
        }
        let resets = changed_values.is_none_or(|values| values[handle]);
        if resettable && menu::item(ui, Glyph::Cycle, loc("Reset to default"), resets, "") {
            apply(handle, Edit::Reset);
        }
    };
    match automation {
        Some((control, name)) => {
            control.named_graph(ui, response, name, &mut |ui| edit_menu(ui, 0));
        }
        None => {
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
                edit_menu(ui, handle);
            });
        }
    }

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
pub(in crate::devices_editor) fn pad_drag(
    ui: &Ui,
    response: &Response,
    (card, chain): (Card<'_>, Chain<'_>),
    axes: [(usize, f64); 2],
    values: [f64; 2],
    released: bool,
) -> [Option<f64>; 2] {
    let stamp = chain.session.stamp();
    let key = response
        .id
        .with(("pad-axes", card.id, stamp.generation, stamp.revision));
    let primary = PointerButton::Primary;
    let dragging = response.dragged_by(primary) || response.drag_stopped_by(primary);
    let mut moved = if dragging && !response.drag_started_by(primary) {
        ui.data(|data| data.get_temp::<[bool; 2]>(key))
            .unwrap_or_default()
    } else {
        [false; 2]
    };
    let recording = crate::record::parameters::graph_recording(ui.ctx(), stamp);
    let commits = std::array::from_fn(|i| {
        let (index, current) = axes[i];
        // A pointer at the same height reads a few millionths apart, by where the pad sits.
        let changed = (current - values[i]).abs() > 1e-6;
        moved[i] |= changed;
        if dragging && moved[i] {
            super::record_touch(ui, card, chain, index, Some((values[i], released)));
        }
        // A recorded axis that returned to its origin belongs to the same undo step.
        (released && (changed || recording && moved[i])).then_some(values[i])
    });
    ui.data_mut(|data| {
        if dragging && !released {
            data.insert_temp(key, moved);
        } else {
            data.remove::<[bool; 2]>(key);
        }
    });
    commits
}

pub(in crate::devices_editor) fn instrument_pad(
    ui: &mut Ui,
    response: &Response,
    plot: Rect,
    (card, chain): (Card<'_>, Chain<'_>),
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
    let menu = if chain.session.device_id(chain.track, card.stage, card.slot) == Some(card.id) {
        let mut left = plot;
        let mut right = plot;
        left.max.x = plot.center().x;
        right.min.x = plot.center().x;
        for ((_, (index, _), _), region) in axes.into_iter().zip([left, right]) {
            super::cv_control_region(ui, response, index, region);
        }
        let (_, (first_index, _), _) = axes[0];
        Menu::Pad(card, chain, first_index)
    } else {
        Menu::Handle(Some(0))
    };
    show_with_menu(
        ui,
        response,
        (card.id, chain.session.stamp()),
        response.rect,
        &fields,
        menu,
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
