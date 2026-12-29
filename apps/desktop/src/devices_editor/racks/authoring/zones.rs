// SPDX-License-Identifier: AGPL-3.0-only
// Rack range and probe interactions follow Nota DAW at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Color32, Key, Rect, Sense, Stroke, Ui, vec2};
use ndms_engine::RackControl;
use ndms_racks::RackKind;
use ndms_session::{RackEdit, Stamp};

use super::{ChainDetails, RackControls, RackEditor};
use crate::devices_editor::Audition;
use crate::theme;

const MAX: f32 = 127.0;
const PROBE_VELOCITY: i32 = 100;

impl RackControls {
    pub(super) fn show_zones(
        &self,
        ui: &mut Ui,
        chains: &[ChainDetails],
        edit: &mut RackEditor<'_>,
    ) {
        let has_notes = self.kind != RackKind::Audio;
        let has_selector = self.kind != RackKind::Instrument;
        let select_mode = self.mode == 2;
        let follow_input = self.kind == RackKind::Audio && self.selector_follow;
        let selector = if has_selector {
            if follow_input {
                ui.label(theme::secondary("Selector follows input level"));
                self.selector
            } else {
                let label = ui.label(theme::secondary(crate::settings::loc("Selector")));
                let bar = bar(
                    ui,
                    edit.stamp,
                    "selector",
                    Bar::Point(self.selector),
                    1.0 / MAX,
                    if select_mode {
                        theme::AMBER
                    } else {
                        theme::SUBTLE
                    },
                );
                bar.hold(edit.held(RackControl::Selector), 0);
                bar.response.labelled_by(label.id).context_menu(|ui| {
                    self.macros.map_selector(ui, edit);
                });
                if let Some(value) = bar.committed {
                    edit.apply(RackEdit::SetSelector {
                        selector: f64::from(value[0]),
                    });
                }
                bar.values[0]
            }
        } else {
            self.selector
        };

        let probe = has_notes.then(|| keyboard(ui)).flatten();
        let mut hits = Vec::new();
        for (index, chain) in chains.iter().enumerate() {
            let controls = &chain.controls;
            ui.push_id(index, |ui| {
                ui.add(egui::Label::new(chain.title()).truncate())
                    .on_hover_text(&chain.name);
                let color = if chain.audible {
                    theme::TRACKS[index % theme::TRACKS.len()]
                } else {
                    theme::SUBTLE
                };
                let (key, velocity, key_edit, velocity_edit) = if has_notes {
                    let (key, key_edit) = zone(ui, edit.stamp, "Key", controls.key, color, probe);
                    let (velocity, velocity_edit) =
                        zone(ui, edit.stamp, "Velocity", controls.velocity, color, None);
                    (key, velocity, key_edit, velocity_edit)
                } else {
                    (controls.key, controls.velocity, [None; 2], [None; 2])
                };
                let bounds = if has_notes {
                    controls.select
                } else {
                    controls.velocity
                };
                let (select, select_edit) = if has_selector {
                    zone(
                        ui,
                        edit.stamp,
                        "Select",
                        bounds,
                        if select_mode { color } else { theme::SUBTLE },
                        None,
                    )
                } else {
                    (bounds, [None; 2])
                };
                if [key_edit, velocity_edit, select_edit]
                    .iter()
                    .flatten()
                    .any(Option::is_some)
                {
                    edit.apply(RackEdit::SetChainZone {
                        chain: index,
                        key: key_edit,
                        velocity: velocity_edit,
                        select: select_edit,
                    });
                }
                let selected = if !select_mode || !has_selector {
                    true
                } else if has_notes {
                    within(select, (selector * MAX).round() as i32)
                } else {
                    (select[0] as f32 / MAX..=select[1] as f32 / MAX).contains(&selector)
                };
                if chain.audible
                    && selected
                    && (!has_notes
                        || probe.is_some_and(|note| {
                            within(key, note) && within(velocity, PROBE_VELOCITY)
                        }))
                {
                    hits.push(chain.name.as_str());
                }
            });
        }

        let names = if hits.is_empty() {
            "No chains".to_owned()
        } else {
            hits.join(", ")
        };
        if let Some(note) = probe {
            ui.label(format!(
                "{} · velocity {PROBE_VELOCITY} · {names}",
                note_name(note)
            ));
        } else if has_notes {
            ui.label(theme::secondary(
                "Hover the keyboard to probe at velocity 100.",
            ));
        } else if !select_mode {
            ui.label(theme::secondary("Ranges apply in Select mode."));
        } else if !follow_input {
            ui.label(format!(
                "Selector {} · {names}",
                (selector * MAX).round() as i32
            ));
        }
    }
}

fn within([low, high]: [i32; 2], value: i32) -> bool {
    (low..=high).contains(&value)
}

pub(super) fn note_name(note: i32) -> String {
    let names = [
        "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
    ];
    format!("{}{}", names[note as usize % 12], note / 12 - 1)
}

fn keyboard(ui: &mut Ui) -> Option<i32> {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 17.0), Sense::hover());
    let axis = rect.shrink2(vec2(4.0, 0.0));
    if axis.width() <= 0.0 {
        return None;
    }
    let note = response
        .hover_pos()
        .map(|p| (at(axis, p.x) * MAX).round() as i32);
    for pitch in 0..=127 {
        let x = axis.left() + pitch as f32 / MAX * axis.width();
        let color = if note == Some(pitch) {
            theme::AMBER
        } else if matches!(pitch % 12, 1 | 3 | 6 | 8 | 10) {
            theme::LINE
        } else {
            theme::SUBTLE
        };
        ui.painter()
            .vline(x, rect.y_range(), Stroke::new(1.0, theme::color(color)));
    }
    note
}

fn zone(
    ui: &mut Ui,
    stamp: Stamp,
    name: &str,
    original: [i32; 2],
    color: Color32,
    probe: Option<i32>,
) -> ([i32; 2], [Option<u8>; 2]) {
    let label = ui.label(theme::secondary(name));
    let graph = bar(
        ui,
        stamp,
        name,
        Bar::Ordered(original.map(|v| v as f32 / MAX)),
        1.0 / MAX,
        color,
    );
    graph.response.labelled_by(label.id);
    let bounds = graph.values.map(|v| (v * MAX).round() as i32);
    if let Some(note) = probe {
        ui.painter().vline(
            x(graph.axis, note as f32 / MAX),
            graph.axis.y_range(),
            Stroke::new(1.0, theme::color(theme::SOLO)),
        );
    }
    let committed = std::array::from_fn(|i| {
        (graph.committed.is_some() && bounds[i] != original[i]).then_some(bounds[i] as u8)
    });
    (bounds, committed)
}

#[derive(Clone, Copy)]
pub(super) enum Bar {
    Point(f32),
    Ordered([f32; 2]),
    Range([f32; 2]),
}

#[derive(Clone, Copy)]
struct Drag {
    stamp: Stamp,
    frame: u64,
    edge: usize,
    values: [f32; 2],
    moved: bool,
}

pub(super) struct BarResponse {
    pub(super) response: egui::Response,
    pub(super) axis: Rect,
    pub(super) values: [f32; 2],
    pub(super) committed: Option<[f32; 2]>,
    /// Set while the pointer drags the bar, and true on its release.
    released: Option<bool>,
}

impl BarResponse {
    /// Let playback hear a point while the pointer holds it.
    pub(super) fn hold(&self, audition: Audition, index: usize) {
        if let Some(released) = self.released {
            let value = f64::from(self.values[0]);
            audition.number_touch(&self.response.ctx, index, value, released);
        }
    }
}

pub(super) fn bar(
    ui: &mut Ui,
    stamp: Stamp,
    name: &str,
    bar: Bar,
    step: f32,
    ink: Color32,
) -> BarResponse {
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width().max(1.0), 16.0),
        Sense::click_and_drag(),
    );
    let key = response.id.with(name);
    let axis = rect.shrink2(vec2(4.0_f32.min(rect.width() * 0.25), 0.0));
    let frame = ui.ctx().cumulative_frame_nr();
    let original = match bar {
        Bar::Point(value) => [value; 2],
        Bar::Ordered(bounds) | Bar::Range(bounds) => bounds,
    };
    let point = matches!(bar, Bar::Point(_));
    let previous = ui.data_mut(|data| {
        let drag = data.get_temp::<Drag>(key);
        data.remove::<Drag>(key);
        drag
    });
    let canceled = ui.input(|i| !i.focused || i.key_pressed(Key::Escape));
    let mut drag =
        previous.filter(|d| !canceled && d.stamp == stamp && frame.saturating_sub(d.frame) <= 1);
    let choose = |raw: f32| {
        if point {
            0
        } else if original[0] == original[1] {
            usize::from(raw >= original[1])
        } else {
            usize::from((raw - original[1]).abs() < (raw - original[0]).abs())
        }
    };
    if !canceled
        && response.drag_started_by(egui::PointerButton::Primary)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
    {
        drag = Some(Drag {
            stamp,
            frame,
            edge: choose(at(axis, origin.x)),
            values: original,
            moved: false,
        });
    }
    let update = |values: &mut [f32; 2], edge, raw: f32| {
        let snapped = (raw / step).round() * step;
        let value = snapped.clamp(0.0, 1.0);
        if point {
            *values = [value; 2];
        } else {
            values[edge] = match bar {
                Bar::Ordered(_) if edge == 0 => value.min(values[1]),
                Bar::Ordered(_) => value.max(values[0]),
                _ => value,
            };
        }
    };
    let mut values = original;
    let mut committed = None;
    let mut released = None;
    if let Some(mut drag) = drag
        && let Some(pos) = response.interact_pointer_pos()
    {
        update(&mut drag.values, drag.edge, at(axis, pos.x));
        values = drag.values;
        if response.dragged_by(egui::PointerButton::Primary) {
            drag.frame = frame;
            // A long press on the saved value has not moved it.
            drag.moved |= values != original;
            released = drag.moved.then_some(false);
            ui.data_mut(|data| data.insert_temp(key, drag));
        } else if response.drag_stopped_by(egui::PointerButton::Primary) {
            released = drag.moved.then_some(true);
            committed = (values != original).then_some(values);
        }
    } else if !canceled
        && response.clicked()
        && point
        && let Some(pos) = response.interact_pointer_pos()
    {
        update(&mut values, 0, at(axis, pos.x));
        committed = (values != original).then_some(values);
    } else if response.has_focus() && !canceled {
        let (edge, delta) = ui.input(|i| {
            let edge = usize::from(!point && i.modifiers.shift);
            let delta =
                i.num_presses(Key::ArrowRight) as f32 - i.num_presses(Key::ArrowLeft) as f32;
            (edge, delta)
        });
        if delta != 0.0 {
            let raw = values[edge] + delta * step;
            update(&mut values, edge, raw);
            committed = (values != original).then_some(values);
        }
    }
    let ink = theme::color(ink);
    let [a, b] = values.map(|v| x(axis, v));
    let line = Rect::from_x_y_ranges(a.min(b)..=a.max(b), rect.top() + 2.0..=rect.bottom() - 2.0);
    ui.painter().rect_filled(rect, 3, theme::color(theme::WELL));
    ui.painter().rect_filled(line, 2, ink.gamma_multiply(0.4));
    for edge in [a, b].into_iter().take(if point { 1 } else { 2 }) {
        ui.painter()
            .vline(edge, line.y_range(), Stroke::new(3.0, ink));
    }
    if response.has_focus() {
        ui.painter()
            .rect_stroke(rect, 3, Stroke::new(1.0, ink), egui::StrokeKind::Inside);
    }
    let format_value = |value: f32| {
        if step == 1.0 / MAX {
            format!("{:.0}", value * MAX)
        } else {
            format!("{:.1}%", value * 100.0)
        }
    };
    let value = if point {
        format_value(values[0])
    } else {
        format!("{}–{}", format_value(values[0]), format_value(values[1]))
    };
    if rect.width() > 84.0 {
        ui.painter().text(
            rect.right_center() - egui::vec2(8.0, 0.0),
            egui::Align2::RIGHT_CENTER,
            &value,
            egui::FontId::monospace(10.0),
            theme::color(theme::INK),
        );
    }
    let summary = format!("{name}: {value}");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Slider, true, &summary));
    let response = response
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text(format!(
            "{summary}\nDrag a handle or use ← →. Shift + ← → adjusts the second handle."
        ));
    BarResponse {
        response,
        axis,
        values,
        committed,
        released,
    }
}

fn at(axis: Rect, x: f32) -> f32 {
    ((x - axis.left()) / axis.width()).clamp(0.0, 1.0)
}

fn x(axis: Rect, value: f32) -> f32 {
    axis.left() + value.clamp(0.0, 1.0) * axis.width()
}
