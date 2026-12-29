// SPDX-License-Identifier: AGPL-3.0-only
// Volume and pan in an arrangement track header. They follow Nota's MiniFader.cs, PanBar.cs,
// ValueDrag.cs and ArrangementView.cs:2487-2525.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f32::consts::PI;

use super::*;

pub(crate) const HEIGHT: f32 = 16.0;
const PAN: f32 = 40.0;
const KNOB: f32 = 14.0;
const GAP: f32 = 6.0;
const FADER: f32 = 40.0;
const SQUEEZED_FADER: f32 = 24.0;

/// The mix of every track at one place in the song.
pub(crate) struct HeaderMix {
    curves: Arc<[TrackCurves]>,
    beat: f64,
}

impl HeaderMix {
    pub(crate) fn new(ui: &Ui, session: &ProjectSession, beat: f64) -> Self {
        Self {
            curves: curves(ui, session),
            beat,
        }
    }

    /// Draw both controls on one line. A narrow header drops the written pan, then the pan.
    pub(crate) fn show(
        &self,
        ui: &mut Ui,
        area: Rect,
        track: &Track,
        session: &ProjectSession,
        commands: &mut Vec<Command>,
    ) {
        let values = self.curves.get(track.number - 1).map_or_else(
            || Values::base(track),
            |curves| curves.at(self.beat, track, session.track_mix_overrides(track.id)),
        );
        let pan = [PAN, KNOB]
            .into_iter()
            .find(|pan| area.width() >= FADER + GAP + pan);
        let fader = area.width() - pan.map_or(0.0, |pan| pan + GAP);
        if fader < SQUEEZED_FADER {
            return;
        }
        let fader = Rect::from_min_size(area.min, vec2(fader, area.height()));
        let mut controls = vec![(Target::Gain, fader, values.gain)];
        if let Some(pan) = pan {
            let left = pos2(area.right() - pan, area.top());
            let knob = Rect::from_min_size(left, vec2(pan, area.height()));
            controls.push((Target::Pan, knob, values.pan));
        }
        for (target, rect, reading) in controls {
            let id = ui
                .id()
                .with(("header-mix", track.id, matches!(target, Target::Pan)));
            if let Some(value) = control(ui, id, rect, target, track, reading, session) {
                commands.push(target.command(track.id, value));
            }
        }
    }
}

fn control(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    target: Target,
    track: &Track,
    reading: f64,
    session: &ProjectSession,
) -> Option<f64> {
    let stamp = session.stamp();
    let (name, range, default) = match target {
        Target::Gain => ("volume", 0.0..=1.5, 1.0),
        Target::Pan => ("pan", -1.0..=1.0, 0.0),
    };
    let name = format!("Arrangement {name} {}", track.title);
    let typing = id.with("typing");
    if let Some(started) = ui.data(|data| data.get_temp::<bool>(typing)) {
        return entry(
            ui, typing, started, rect, target, reading, range, &name, stamp,
        );
    }

    let preview = take_preview(ui, id, stamp);
    let start = preview.map_or(reading, |drag| drag.start);
    let mut value = preview.map_or(reading, |drag| drag.value);
    let cursor = match target {
        Target::Gain => egui::CursorIcon::ResizeHorizontal,
        Target::Pan => egui::CursorIcon::ResizeVertical,
    };
    let response = ui.interact(rect, id, Sense::click_and_drag());
    let mut response = project_focus(ui, response).on_hover_cursor(cursor);
    let pressed_at = response.interact_pointer_pos();
    let alt = ui.input(|input| input.modifiers.alt) && pressed_at.is_some();
    let again = !alt && numeric::double_click_reset(ui, &response, stamp);
    let readout = paint(ui, rect, target, value, &response);
    let on_readout = pressed_at.is_some_and(|at| readout.contains(at));
    if (alt && numeric::rail_clicked(ui, &response)) || (again && on_readout) {
        ui.data_mut(|data| data.insert_temp(typing, false));
        ui.ctx().request_repaint();
        return None;
    }
    if again {
        value = default;
    } else if response.dragged() && !alt {
        value = dragged(ui, id, &response, target, rect, value);
    } else {
        value = nudged(ui, &mut response, value, range.clone());
    }
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::slider(response.enabled(), value, &name);
        info.current_text_value = Some(target.readout(value));
        info
    });
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_min_numeric_value(*range.start());
        node.set_max_numeric_value(*range.end());
        node.set_numeric_value_step(STEP);
        node.add_action(Action::SetValue);
        node.add_action(Action::Increment);
        node.add_action(Action::Decrement);
    });
    target
        .automation(session, track.id)
        .show_with_entry(ui, &response, response.id);
    let response = response.on_hover_text(format!(
        "{}. Drag to change. Double-click to reset, or on the value to type it.",
        target.hint()
    ));
    if alt {
        return None;
    }
    let takeover = target.touch(ui, &response, session, track.id, preview, value);
    let pointer_edit = pressed_at.is_some();
    edited(
        ui,
        id,
        stamp,
        start,
        preview,
        &response,
        value,
        again,
        pointer_edit,
    )
    .or(takeover)
}

const STEP: f64 = 0.01;

impl Target {
    fn hint(self) -> &'static str {
        match self {
            Self::Gain => "Volume",
            Self::Pan => "Pan",
        }
    }

    /// The value as Nota's headers write it.
    fn readout(self, value: f64) -> String {
        match self {
            Self::Gain if value <= 0.0011 => "−∞".into(),
            Self::Gain => {
                let tenths = (200.0 * value.log10()).round();
                // Adding zero drops the sign of a rounded −0.
                format!("{:.1}", tenths / 10.0 + 0.0).replace('-', "−")
            }
            Self::Pan => numeric::Scale::HeaderPan.format(value),
        }
    }
}

/// Along the bar the line tracks the pointer. Across it, as on the pan knob, 140 points are the
/// full range. Shift and the command keys are ten times finer.
fn dragged(
    ui: &Ui,
    id: Id,
    response: &egui::Response,
    target: Target,
    rect: Rect,
    value: f64,
) -> f64 {
    let raw = id.with("raw");
    let (delta, fine) = ui.input(|input| {
        let delta = if response.drag_started() {
            // The travel that told a drag from a click counts too.
            input
                .pointer
                .press_origin()
                .zip(input.pointer.interact_pos())
                .map_or(egui::Vec2::ZERO, |(from, to)| to - from)
        } else {
            input.pointer.delta()
        };
        let fine = input.modifiers.shift || input.modifiers.command || input.modifiers.ctrl;
        (delta, if fine { 10.0 } else { 1.0 })
    });
    match target {
        Target::Gain => {
            let step = delta.x / rect.width().max(1.0) - delta.y / 140.0;
            (value + f64::from(step / fine) * 1.5).clamp(0.0, 1.5)
        }
        Target::Pan => {
            // Add up without the detent, so the detent cannot hold the drag at the center.
            let from = ui
                .data(|data| data.get_temp::<f64>(raw))
                .filter(|_| !response.drag_started())
                .unwrap_or(value);
            let pan = (from - f64::from(delta.y / 70.0 / fine)).clamp(-1.0, 1.0);
            ui.data_mut(|data| data.insert_temp(raw, pan));
            if pan.abs() < 0.04 { 0.0 } else { pan }
        }
    }
}

/// Arrow keys and assistive technology.
fn nudged(ui: &Ui, response: &mut egui::Response, value: f64, range: RangeInclusive<f64>) -> f64 {
    let focused = response.has_focus();
    if focused {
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
    }
    let (steps, typed) = ui.input(|input| {
        let mut steps = input.num_accesskit_action_requests(response.id, Action::Increment) as f64
            - input.num_accesskit_action_requests(response.id, Action::Decrement) as f64;
        if focused {
            for (key, step) in [
                (egui::Key::ArrowRight, 1.0),
                (egui::Key::ArrowUp, 1.0),
                (egui::Key::ArrowLeft, -1.0),
                (egui::Key::ArrowDown, -1.0),
            ] {
                steps += step * input.num_presses(key) as f64;
            }
        }
        let typed = input
            .accesskit_action_requests(response.id, Action::SetValue)
            .filter_map(|request| match request.data {
                Some(ActionData::NumericValue(value)) if value.is_finite() => Some(value),
                _ => None,
            })
            .last();
        (steps, typed)
    });
    let changed = match typed {
        Some(typed) => typed,
        None if steps != 0.0 => ((value + steps * STEP) / STEP).round() * STEP,
        None => return value,
    };
    response.mark_changed();
    changed.clamp(*range.start(), *range.end())
}

#[expect(
    clippy::too_many_arguments,
    reason = "The field stands in for the control it types into"
)]
fn entry(
    ui: &mut Ui,
    typing: Id,
    started: bool,
    rect: Rect,
    target: Target,
    reading: f64,
    range: RangeInclusive<f64>,
    name: &str,
    stamp: Stamp,
) -> Option<f64> {
    let mut value = reading;
    let scale = match target {
        Target::Gain => numeric::Scale::Gain,
        Target::Pan => numeric::Scale::HeaderPan,
    };
    let field = ui
        .new_child(
            egui::UiBuilder::new()
                .id_salt(typing)
                .max_rect(rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        )
        .scope(|ui| {
            ui.spacing_mut().interact_size = rect.size();
            ui.spacing_mut().button_padding = vec2(2.0, 0.0);
            ui.style_mut().drag_value_text_style = egui::TextStyle::Small;
            numeric::entry(ui, &mut value, range, scale, name, stamp)
        })
        .inner;
    if !started {
        field.request_focus();
        ui.data_mut(|data| data.insert_temp(typing, true));
    } else if !field.has_focus() {
        ui.data_mut(|data| data.remove::<bool>(typing));
    }
    (field.changed() && value != reading && value.is_finite()).then_some(value)
}

/// Paint the control and return where its value is written.
fn paint(ui: &Ui, rect: Rect, target: Target, value: f64, response: &egui::Response) -> Rect {
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let held = response.dragged();
    let live = held || response.hovered();
    let ink = color(INK);
    let text = target.readout(value);
    match target {
        Target::Gain => {
            let ground = role_color("BgSunken", color(WELL));
            let soft = role_color("AccentSoft", color(AMBER_WELL));
            let fill = if held {
                mix(soft, color(AMBER), 0.45)
            } else if live {
                soft
            } else {
                mix(ground, role_color("TextTertiary", color(SUBTLE)), 0.4)
            };
            let corner = radius(RadiusStep::Cell, 4);
            painter.rect_filled(rect, corner, ground);
            let filled = rect.width() * (value / 1.5).clamp(0.0, 1.0) as f32;
            if filled > 0.5 {
                let area = Rect::from_min_size(rect.min, vec2(filled, rect.height()));
                painter.rect_filled(area, corner, fill);
            }
            let line = rect.left() + filled.clamp(1.0, rect.width() - 1.0) - 1.0;
            painter.rect_filled(
                Rect::from_min_size(pos2(line, rect.top()), vec2(2.0, rect.height())),
                0.0,
                if live {
                    color(AMBER)
                } else {
                    role_color("TextSecondary", color(MUTED))
                },
            );
            let galley = painter.layout_no_wrap(text, readable(10.5), ink);
            // Inside the fill where it fits, otherwise just past the line.
            let x = if galley.size().x + 12.0 <= filled {
                6.0
            } else {
                (filled + 6.0).min(rect.width() - galley.size().x - 4.0)
            };
            let at = pos2(rect.left() + x, rect.center().y - galley.size().y / 2.0);
            let written =
                Rect::from_x_y_ranges(at.x - 4.0..=at.x + galley.size().x + 4.0, rect.y_range());
            painter.galley(at, galley, ink);
            written
        }
        Target::Pan => {
            let center = pos2(rect.left() + KNOB / 2.0, rect.center().y);
            let r = KNOB / 2.0 - 1.0;
            // 270 degrees from the lower left, clockwise.
            let point = |turn: f32, r: f32| {
                let angle = (0.75 + 1.5 * turn) * PI;
                center + r * vec2(angle.cos(), angle.sin())
            };
            let arc = |from: f32, to: f32, ink| {
                let points = (0..=24)
                    .map(|step| point(from + (to - from) * step as f32 / 24.0, r))
                    .collect();
                painter.add(egui::Shape::line(points, Stroke::new(2.0, ink)));
            };
            arc(0.0, 1.0, role_color("KnobTrack", color(LINE)));
            let turn = 0.5 + value as f32 / 2.0;
            if value.abs() > 1e-3 {
                arc(
                    0.5,
                    turn,
                    if live {
                        color(AMBER)
                    } else {
                        role_color("TextTertiary", color(SUBTLE))
                    },
                );
            }
            painter.line_segment([center, point(turn, r - 0.5)], Stroke::new(1.6, ink));
            painter.text(
                pos2(rect.left() + KNOB + 5.0, center.y),
                Align2::LEFT_CENTER,
                text,
                crate::theme::numeric(10.5),
                ink,
            );
            Rect::from_min_max(pos2(rect.left() + KNOB + 2.0, rect.top()), rect.max)
        }
    }
}
