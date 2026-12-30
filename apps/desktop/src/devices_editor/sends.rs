// SPDX-License-Identifier: AGPL-3.0-only
//! The Sends card that ends a track's row: one column for each return
//! (DeviceChainView.cs:354-424 at ea4778c2).

use eframe::egui::{
    self, Align, Layout, Rect, Sense, Shape, Stroke, UiBuilder, Vec2, WidgetInfo, vec2,
};
use ndms_session::{Command, TrackId};

use super::{
    Chain, DeviceEditor,
    parameters::graph_entry,
    row::{GAP, HEADER},
};
use crate::{
    mixer, song,
    theme::{self, color as themed},
};

const COLUMN: f32 = 60.0;
const COLUMN_GAP: f32 = 4.0;
/// The most that a send in the device row gives. The mixer's own field goes to 200 %.
const FULL: f64 = 1.0;

struct Return {
    bus: u8,
    name: String,
    color: egui::Color32,
}

/// The returns that a track can send to, in the order of the tracks. A return and a group have
/// no sends (DeviceChainView.cs:257).
fn returns(chain: Chain<'_>) -> Vec<Return> {
    if chain.track == TrackId::MASTER || matches!(chain.node["type"].as_u64(), Some(2 | 3)) {
        return Vec::new();
    }
    let tracks = chain.tracks.iter().enumerate();
    tracks
        .filter(|(_, track)| track["type"].as_u64() == Some(2))
        .filter_map(|(index, track)| {
            let bus = track["returnIndex"].as_u64().filter(|bus| *bus < 4)?;
            Some(Return {
                bus: bus as u8,
                name: song::track_title(track, index),
                color: theme::track_color(song::track_palette_index(chain.tracks, index)),
            })
        })
        .collect()
}

impl DeviceEditor {
    pub(super) fn sends(
        &self,
        ui: &mut egui::Ui,
        height: f32,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
    ) {
        let returns = returns(chain);
        if returns.is_empty() {
            return;
        }
        let count = returns.len() as f32;
        let width = count * COLUMN + (count - 1.0) * COLUMN_GAP + 2.0 * GAP + 8.0;
        let (_, rect) = ui.allocate_space(vec2(width, height));
        ui.interact(rect, ui.id().with("sends-card"), Sense::CLICK);
        let mut card = ui.new_child(
            UiBuilder::new()
                .id(("sends-card", chain.session.stamp().generation, chain.track))
                .max_rect(rect)
                .layout(Layout::top_down(Align::Min)),
        );
        let frame = super::row::card_frame(false);
        frame.show(&mut card, |ui| {
            ui.set_min_size(ui.available_size());
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), HEADER),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add_space(3.0);
                    ui.label(
                        egui::RichText::new(crate::settings::loc("Sends"))
                            .font(theme::display(12.0)),
                    );
                },
            );
            let section = ui.available_rect_before_wrap();
            ui.painter().rect_filled(section, 2.0, themed(theme::WELL));
            let columns = Rect::from_center_size(
                section.center(),
                vec2(count * COLUMN + (count - 1.0) * COLUMN_GAP, 96.0),
            );
            mixer::send_amounts(ui, chain.session.stamp(), |ui| {
                for (index, target) in returns.iter().enumerate() {
                    let left = index as f32 * (COLUMN + COLUMN_GAP);
                    let column = Rect::from_min_size(
                        columns.min + vec2(left, 0.0),
                        vec2(COLUMN, columns.height()),
                    );
                    let mut ui = ui.new_child(
                        UiBuilder::new()
                            .id_salt(("send", target.bus))
                            .max_rect(column)
                            .layout(Layout::top_down(Align::Center)),
                    );
                    send(&mut ui, chain, target, commands);
                }
            });
        });
    }
}

/// The return's colour and letter, the knob, the amount and the return's name.
fn send(ui: &mut egui::Ui, chain: Chain<'_>, target: &Return, commands: &mut Vec<Command>) {
    ui.spacing_mut().item_spacing.y = 2.0;
    let stamp = chain.session.stamp();
    let letter = char::from(b'A' + target.bus);
    let label = format!("Send {letter} to {}", target.name);
    let (tag, _) = ui.allocate_exact_size(vec2(24.0, 14.0), Sense::hover());
    let swatch = Rect::from_center_size(tag.left_center() + vec2(4.0, 0.0), Vec2::splat(8.0));
    ui.painter().rect_filled(swatch, 1.0, target.color);
    ui.painter().text(
        tag.left_center() + vec2(13.0, 0.0),
        egui::Align2::LEFT_CENTER,
        letter,
        theme::display(11.0),
        ui.visuals().weak_text_color(),
    );
    let sends = &chain.node["sends"];
    let saved = sends[usize::from(target.bus)].as_f64().unwrap_or(0.0);

    let (rect, knob) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click_and_drag());
    let (fine, cancel, steps) = ui.input(|input| {
        let presses = |key| input.num_presses(key) as f64;
        (
            input.modifiers.shift || input.modifiers.command,
            !input.focused || input.key_pressed(egui::Key::Escape),
            presses(egui::Key::ArrowUp) - presses(egui::Key::ArrowDown),
        )
    });
    // A send sounds while the knob moves and leaves the history alone (SendControl.cs:16-22).
    let mut value = saved;
    if knob.dragged_by(egui::PointerButton::Primary) && !cancel {
        let delta = if knob.drag_started() {
            knob.total_drag_delta().unwrap_or_default()
        } else {
            knob.drag_delta()
        };
        let travel = f64::from(-delta.y) / if fine { 1400.0 } else { 140.0 };
        if travel != 0.0 {
            value = (saved + travel).clamp(0.0, FULL);
        }
    } else if knob.double_clicked() {
        value = 0.0;
    } else if knob.has_focus() && steps != 0.0 {
        value = (saved + steps * 0.01).clamp(0.0, FULL);
    }
    let arrows = egui::EventFilter {
        vertical_arrows: true,
        ..Default::default()
    };
    ui.memory_mut(|memory| memory.set_focus_lock_filter(knob.id, arrows));
    knob.widget_info(|| WidgetInfo::slider(ui.is_enabled(), value, &label));
    let ink = if knob.has_focus() || knob.hovered() {
        ui.visuals().strong_text_color()
    } else {
        theme::role_color("Accent", theme::AMBER)
    };
    let direction = |t: f64| Vec2::angled(std::f32::consts::PI * (0.75 + 1.5 * t.min(1.0) as f32));
    for (end, color) in [(1.0, themed(theme::GRID)), (value / FULL, ink)] {
        let arc = (0..=32)
            .map(|step| rect.center() + direction(end * f64::from(step) / 32.0) * 13.0)
            .collect();
        ui.painter().add(Shape::line(arc, Stroke::new(2.5, color)));
    }
    let tip = rect.center() + direction(value / FULL) * 10.0;
    ui.painter()
        .line_segment([rect.center(), tip], Stroke::new(1.8, ink));
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    crate::midi_monitor::marks::send(ui, &knob, chain.track, usize::from(target.bus));

    let (typed, field) = mixer::send_amount(ui, value, &format!("{label} amount"), stamp);
    value = typed.unwrap_or(value);
    if graph_entry::option_clicked(ui, &knob) {
        field.request_focus();
    }
    ui.add(egui::Label::new(egui::RichText::new(&target.name).small()).truncate())
        .on_hover_text(&label);
    knob.on_hover_text(format!(
        "{label} · Drag vertically · Alt-click to type · Double-click to reset"
    ));
    if value != saved && value.is_finite() {
        commands.push(Command::SetSend {
            track: chain.track,
            bus: target.bus,
            value,
        });
    }
}

#[cfg(test)]
mod tests;
