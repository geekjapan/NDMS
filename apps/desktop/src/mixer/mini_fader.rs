// SPDX-License-Identifier: AGPL-3.0-only
// The Master bar of the transport follows Nota's Controls/MiniFader.cs, Controls/ValueDrag.cs
// and MainWindow.axaml.cs (CreateMasterFader).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{
    Vec2,
    accesskit::{Action, ActionData},
};
use ndms_session::{AutomationLaneKey, AutomationTarget};

use super::*;
use crate::control_automation::Control;

const SIZE: Vec2 = vec2(120.0, 16.0);
/// The top of the bar. The session accepts more, so a louder stored value stays until an edit.
const TOP: f64 = 1.5;
/// A smaller change is no change.
const LEAST: f64 = 1e-4;

/// The number being typed over the bar.
#[derive(Clone)]
struct Entry {
    stamp: Stamp,
    was: String,
    text: String,
    selected: bool,
}

fn gain_text(gain: f64) -> String {
    if gain <= 0.0 {
        "−∞ dB".into()
    } else {
        format!("{:.1} dB", 20.0 * gain.log10()).replace('-', "−")
    }
}

/// A flat bar with the Master gain written inside. A press alone changes nothing; a drag moves
/// the value from where it was. Returns the gain to save.
pub(crate) fn master_fader(ui: &mut Ui, session: &ProjectSession, name: &str) -> Option<f64> {
    let stamp = session.stamp();
    let original = session.document().manifest()["transport"]["masterVolume"]
        .as_f64()
        .unwrap_or(1.0);
    let changed = |gain: f64| ((gain - original).abs() >= LEAST).then_some(gain);
    let (rect, response) = ui.allocate_exact_size(SIZE, Sense::click_and_drag());
    let response = response.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    let drag_key = response.id.with("mini-fader-drag");
    let held = ui
        .data_mut(|data| data.remove_temp::<Option<(Stamp, f64)>>(drag_key))
        .flatten()
        .filter(|(owner, _)| *owner == stamp)
        .map(|(_, gain)| gain);
    let (cancelled, alt, fine) = ui.input(|input| {
        let keys = input.modifiers;
        (
            !input.focused
                || input.key_pressed(egui::Key::Escape)
                || input.pointer.button_down(egui::PointerButton::Secondary),
            keys.alt,
            keys.shift || keys.ctrl || keys.command,
        )
    });
    let mut held = held.filter(|_| !cancelled);
    let mut result = None;
    if response.dragged_by(egui::PointerButton::Primary) && !cancelled && !alt {
        let moved = if response.drag_started() {
            held = Some(original.min(TOP));
            response.total_drag_delta().unwrap_or_default()
        } else {
            response.drag_delta()
        };
        if let Some(gain) = &mut held {
            let step = f64::from(moved.x / SIZE.x - moved.y / 140.0);
            *gain = (*gain + step / if fine { 10.0 } else { 1.0 } * TOP).clamp(0.0, TOP);
            ui.data_mut(|data| data.insert_temp(drag_key, Some((stamp, *gain))));
        }
    } else if response.drag_stopped() {
        result = held.and_then(changed);
    }
    let shown = held.unwrap_or(original);
    if held.is_some()
        && let Some((volume, released)) = pointer_touch(ui, &response, shown, original)
    {
        let command = Command::SetMasterVolume { volume };
        crate::record::parameters::touch(ui.ctx(), stamp, command, released);
    }

    let live = response.enabled() && (response.hovered() || held.is_some());
    let readout = paint(ui, rect, shown, live, held.is_some());
    let field = response.id.with("mini-fader-entry");
    let mut open = false;
    if alt && numeric::rail_clicked(ui, &response) {
        open = true;
    } else if numeric::double_click_reset(ui, &response, stamp) {
        let on_text = response
            .interact_pointer_pos()
            .is_some_and(|at| readout.expand2(vec2(4.0, 0.0)).contains(at));
        if on_text {
            open = true;
        } else {
            result = changed(1.0);
        }
    }
    if response.enabled() {
        result = result.or_else(|| step(ui, &response, original).and_then(changed));
        result =
            result.or_else(|| type_gain(ui, rect, field, stamp, original, open).and_then(changed));
    }
    Control {
        session,
        track: None,
        key: AutomationLaneKey(0, -1, -1),
        target: AutomationTarget::MasterVolume,
        reset: Command::SetMasterVolume { volume: 1.0 },
    }
    .show_with_entry(ui, &response, field);
    let response = project_focus(ui, response);
    response.widget_info(|| egui::WidgetInfo::slider(response.enabled(), shown, name));
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_min_numeric_value(0.0);
        node.set_max_numeric_value(TOP);
        node.set_value(gain_text(shown));
        for action in [Action::SetValue, Action::Increment, Action::Decrement] {
            node.add_action(action);
        }
    });
    result
}

/// Draws the bar and returns where its gain is written.
fn paint(ui: &Ui, bar: Rect, gain: f64, live: bool, dragged: bool) -> Rect {
    let ground = role_color("BgSunken", color(WELL));
    let soft = role_color("AccentSoft", color(AMBER_WELL));
    let accent = color(AMBER);
    let fill = if dragged {
        mix(soft, accent, 0.45)
    } else if live {
        soft
    } else {
        mix(ground, role_color("TextTertiary", color(SUBTLE)), 0.4)
    };
    let line = if live {
        accent
    } else {
        role_color("TextSecondary", color(MUTED))
    };
    let painter = ui.painter().with_clip_rect(bar.intersect(ui.clip_rect()));
    painter.rect_filled(bar, radius(RadiusStep::ValueBar, 4), ground);
    let level = (gain / TOP).clamp(0.0, 1.0) as f32 * bar.width();
    if level > 0.5 {
        let filled = Rect::from_min_size(bar.min, vec2(level, bar.height()));
        let corner = radius(RadiusStep::ValueBar, 4);
        painter.rect_filled(filled, corner, fill);
    }
    let mark = level.clamp(1.0, bar.width() - 1.0);
    painter.vline(bar.left() + mark, bar.y_range(), Stroke::new(2.0, line));
    let ink = role_color("TextPrimary", color(INK));
    let text = painter.layout_no_wrap(gain_text(gain), readable(10.5), ink);
    // Inside the fill where it fits, or just past the line.
    let left = if text.size().x + 12.0 <= level {
        6.0
    } else {
        (level + 6.0).min(bar.width() - text.size().x - 4.0)
    };
    let at = pos2(bar.left() + left, bar.center().y - text.size().y / 2.0);
    let written = Rect::from_min_size(at, text.size());
    painter.galley(at, text, ink);
    written
}

/// Arrow keys and assistive technology.
fn step(ui: &Ui, response: &egui::Response, gain: f64) -> Option<f64> {
    let mut steps = 0;
    if response.has_focus() {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            );
        });
        steps += ui.input(|input| {
            let presses = |key| input.num_presses(key) as i32;
            presses(egui::Key::ArrowRight) + presses(egui::Key::ArrowUp)
                - presses(egui::Key::ArrowLeft)
                - presses(egui::Key::ArrowDown)
        });
    }
    let set = ui.input(|input| {
        let requests = |action| input.num_accesskit_action_requests(response.id, action) as i32;
        steps += requests(Action::Increment) - requests(Action::Decrement);
        input
            .accesskit_action_requests(response.id, Action::SetValue)
            .filter_map(|request| match request.data {
                Some(ActionData::NumericValue(value)) if value.is_finite() => Some(value),
                _ => None,
            })
            .last()
    });
    set.or_else(|| (steps != 0).then(|| gain.min(TOP) + f64::from(steps) * TOP / 100.0))
        .map(|gain| gain.clamp(0.0, TOP))
}

/// The field over the bar. `open` shows it; a request for its focus does the same.
fn type_gain(
    ui: &mut Ui,
    bar: Rect,
    field: Id,
    stamp: Stamp,
    original: f64,
    open: bool,
) -> Option<f64> {
    let entry = ui
        .data_mut(|data| data.remove_temp::<Option<Entry>>(field))
        .flatten()
        .filter(|entry| entry.stamp == stamp);
    let mut entry = match entry {
        Some(entry) => entry,
        None if open || ui.memory(|memory| memory.has_focus(field)) => {
            let was = gain_text(original);
            Entry {
                stamp,
                text: was.clone(),
                was,
                selected: false,
            }
        }
        None => return None,
    };
    let edit = egui::TextEdit::singleline(&mut entry.text)
        .id(field)
        .font(readable(10.5))
        .margin(egui::Margin::symmetric(4, 0))
        .horizontal_align(Align::Center)
        .vertical_align(Align::Center)
        .desired_width(bar.width());
    let response = ui.put(bar, edit);
    if !entry.selected {
        // egui takes the focus from a field that was not there when the click began.
        response.request_focus();
        entry.selected = numeric::select_all(ui, field, &entry.text);
    }
    if response.lost_focus() {
        if ui.input(|input| input.key_pressed(egui::Key::Escape)) || entry.text == entry.was {
            return None;
        }
        return numeric::Scale::Gain.parse(&entry.text, TOP);
    }
    if response.has_focus() {
        ui.data_mut(|data| data.insert_temp(field, Some(entry)));
    }
    None
}
