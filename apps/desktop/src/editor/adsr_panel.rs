// SPDX-License-Identifier: AGPL-3.0-only
// The clip envelope panel follows ClipAdsrPanel.cs, CurveCell.cs, SliderTrack.cs
// and ClipAdsrKit.cs at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::audio_view::{self, Handle, Stage};
use super::*;
use crate::devices_editor::graph_entry::{self, Edit, Field};
use crate::mixer::{parse_gain, parse_parameter_quantity};
use crate::theme::{LINE, mix};
use eframe::egui::accesskit::{Action, ActionData};

const LABEL: f32 = 52.;
const CELL: f32 = 44.;
const ROW: f32 = 20.;
const BAR: f32 = 16.;
/// A panel beside the wave is about this wide. A bar does not grow past it.
const WIDTH: f32 = 280.;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Value {
    Time(Stage),
    Sustain,
    Curve(Stage),
}

pub(super) fn time_text(seconds: f64) -> String {
    if seconds < 0.9995 {
        format!("{:.0}\u{2009}ms", seconds * 1000.)
    } else {
        format!("{seconds:.2}\u{2009}s")
    }
}

pub(super) fn level_text(level: f64) -> String {
    if level <= 0.0011 {
        "−∞\u{2009}dB".into()
    } else {
        format!("{:.1}\u{2009}dB", 20. * level.log10()).replace('-', "−")
    }
}

pub(super) fn curve_text(curve: f64) -> String {
    match (curve * 100.).round_ties_even() as i64 {
        0 => "0\u{2009}%".into(),
        value => format!("{value:+}\u{2009}%").replace('-', "−"),
    }
}

/// A bare number takes the unit of the value now shown, then the other unit, as
/// long as the result fits. Text that names a unit is taken as it stands.
fn read_seconds(text: &str, shown: f64, limit: f64) -> Option<f64> {
    let text = text.trim();
    let number = text.trim_start_matches(|c: char| c.is_alphabetic() || c.is_whitespace());
    if number == "∞" {
        return Some(limit);
    }
    if number.ends_with(char::is_alphabetic) {
        return parse_parameter_quantity(number, "s");
    }
    let raw = parse_parameter_quantity(number, "")?;
    let shown = if shown < 0.9995 { 0.001 } else { 1. };
    let fits = |unit: &f64| (-1e-9..=limit + 1e-9).contains(&(raw * unit));
    let unit = [shown, 0.001, 1.].into_iter().find(fits).unwrap_or(shown);
    Some(raw * unit)
}

impl Value {
    fn name(self) -> &'static str {
        match self {
            Self::Time(Stage::Attack) => "Attack",
            Self::Time(Stage::Decay) => "Decay",
            Self::Time(Stage::Release) => "Release",
            Self::Sustain => "Sustain",
            Self::Curve(Stage::Attack) => "Attack curve",
            Self::Curve(Stage::Decay) => "Decay curve",
            Self::Curve(Stage::Release) => "Release curve",
        }
    }

    fn read(self, mut adsr: ClipAdsr) -> f64 {
        match self {
            Self::Time(stage) => *stage.beats(&mut adsr),
            Self::Sustain => adsr.sustain,
            Self::Curve(stage) => *stage.curve(&mut adsr),
        }
    }

    /// Changes one stage. It stops where its neighbours begin.
    fn write(self, adsr: ClipAdsr, value: f64, length: f64) -> ClipAdsr {
        let mut next = audio_view::fit(adsr, length);
        match self {
            Self::Time(stage) => {
                let room = stage.room(next, length);
                *stage.beats(&mut next) = value.clamp(0., room);
            }
            Self::Sustain => next.sustain = value.clamp(0., 1.),
            // A curve cell leaves the times of an old project alone.
            Self::Curve(stage) => {
                next = adsr;
                *stage.curve(&mut next) = (value.clamp(-1., 1.) * 1e4).round_ties_even() / 1e4;
            }
        }
        audio_view::clear_empty_curves(next)
    }

    fn reset(self, mut adsr: ClipAdsr) -> ClipAdsr {
        match self {
            Self::Time(stage) => *stage.beats(&mut adsr) = 0.,
            Self::Sustain => adsr.sustain = 1.,
            Self::Curve(stage) => *stage.curve(&mut adsr) = 0.,
        }
        audio_view::clear_empty_curves(adsr)
    }

    fn text(self, adsr: ClipAdsr, bpm: f64) -> String {
        match self {
            Self::Time(_) => time_text(self.read(adsr) * 60. / bpm.max(1.)),
            Self::Sustain => level_text(self.read(adsr)),
            Self::Curve(_) => curve_text(self.read(adsr)),
        }
    }

    fn typed(self, adsr: ClipAdsr, text: &str, length: f64, bpm: f64) -> Option<ClipAdsr> {
        let bpm = bpm.max(1.);
        let value = match self {
            Self::Time(stage) => {
                let room = stage.room(audio_view::fit(adsr, length), length);
                read_seconds(text, self.read(adsr) * 60. / bpm, room * 60. / bpm)? * bpm / 60.
            }
            Self::Sustain => parse_gain(text, 1., -99.)?,
            Self::Curve(_) => parse_parameter_quantity(text, "%")? / 100.,
        };
        Some(self.write(adsr, value, length))
    }

    /// Where the bar shows the value. Short times get the larger part of it.
    fn position(self, adsr: ClipAdsr, length: f64) -> f64 {
        match self {
            Self::Time(_) if length > 0. => (self.read(adsr) / length).clamp(0., 1.).sqrt(),
            Self::Time(_) => 0.,
            _ => self.read(adsr),
        }
    }

    fn at(self, adsr: ClipAdsr, position: f64, length: f64) -> ClipAdsr {
        let value = match self {
            Self::Time(_) => position * position * length,
            _ => position,
        };
        self.write(adsr, value, length)
    }

    fn range(self) -> (f64, f64) {
        match self {
            Self::Curve(_) => (-1., 1.),
            _ => (0., 1.),
        }
    }
}

#[derive(Clone, Copy)]
struct Clip {
    id: ClipId,
    stamp: Stamp,
    adsr: ClipAdsr,
    length: f64,
    bpm: f64,
}

#[derive(Clone, Copy)]
struct Drag {
    clip: ClipId,
    stamp: Stamp,
    /// Runs free of the neighbours, so the bar follows the pointer back.
    position: f64,
    last: Pos2,
}

#[derive(Default)]
struct Change {
    preview: Option<ClipAdsr>,
    commit: Option<ClipAdsr>,
}

impl Clip {
    fn control(self, ui: &mut Ui, value: Value, size: egui::Vec2, change: &mut Change) {
        let on = match value {
            Value::Curve(stage) => Value::Time(stage).read(self.adsr) > 0.,
            _ => true,
        };
        let cell = matches!(value, Value::Curve(_));
        let name = value.name();
        let (rect, response) = ui
            .add_enabled_ui(on, |ui| {
                ui.allocate_exact_size(size, Sense::click_and_drag())
            })
            .inner;
        let response = response.on_hover_cursor(if cell {
            egui::CursorIcon::ResizeVertical
        } else {
            egui::CursorIcon::ResizeHorizontal
        });
        let text = value.text(self.adsr, self.bpm);
        let position = value.position(self.adsr, self.length);
        let (low, high) = value.range();
        response.widget_info(|| {
            let mut info = WidgetInfo::slider(on, position, name);
            info.current_text_value = Some(text.clone());
            info
        });
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_min_numeric_value(low);
            node.set_max_numeric_value(high);
            if on {
                node.add_action(Action::SetValue);
            }
        });
        let mut commit = on
            .then(|| {
                ui.input(|input| {
                    input
                        .accesskit_action_requests(response.id, Action::SetValue)
                        .filter_map(|request| match request.data {
                            Some(ActionData::NumericValue(position)) => Some(position),
                            _ => None,
                        })
                        .last()
                })
            })
            .flatten()
            .filter(|position| position.is_finite())
            .map(|position| value.at(self.adsr, position.clamp(low, high), self.length));

        let key = response.id.with("envelope-value");
        let mut drag = ui.data_mut(|data| {
            let drag = data.get_temp::<Drag>(key);
            data.remove::<Drag>(key);
            drag.filter(|drag| (drag.clip, drag.stamp) == (self.id, self.stamp))
        });
        let (cancel, modifiers, origin) = ui.input(|input| {
            (
                !input.focused || input.key_pressed(Key::Escape),
                input.modifiers,
                input.pointer.press_origin(),
            )
        });
        let primary = egui::PointerButton::Primary;
        let released = audio_view::primary_release(&response);
        if !on || cancel {
            if drag.take().is_some() {
                ui.ctx().stop_dragging();
            }
        } else if response.drag_started_by(primary) && !modifiers.alt {
            drag = origin.map(|last| Drag {
                clip: self.id,
                stamp: self.stamp,
                position,
                last,
            });
        }
        let mut shown = self.adsr;
        let mut shown_position = position;
        let held = drag.is_some();
        if let Some(mut drag) = drag {
            let (pointer, modifiers) = released.map_or(
                (response.interact_pointer_pos(), modifiers),
                |(pointer, modifiers)| (Some(pointer), modifiers),
            );
            if let Some(pointer) = pointer {
                let delta = pointer - drag.last;
                drag.last = pointer;
                let step = if cell {
                    -delta.y * 2. / 140.
                } else {
                    delta.x / rect.width().max(24.) - delta.y / 140.
                };
                let fine = modifiers.shift || modifiers.ctrl || modifiers.command;
                drag.position = (drag.position + f64::from(step) / if fine { 10. } else { 1. })
                    .clamp(low, high);
            }
            shown_position = drag.position;
            if (drag.position - position).abs() > 1e-6 {
                shown = value.at(self.adsr, drag.position, self.length);
            }
            if released.is_some() || !response.dragged_by(primary) {
                commit = Some(shown);
            } else {
                change.preview = (shown != self.adsr).then_some(shown);
                ui.data_mut(|data| data.insert_temp(key, drag));
            }
        }

        let number = paint(
            ui,
            rect,
            (value, value.text(shown, self.bpm)),
            shown_position as f32,
            (on, held, response.hovered()),
        );
        let pointer = response.interact_pointer_pos();
        let double =
            response.double_clicked_by(primary) && !graph_entry::option_clicked(ui, &response);
        let types = double
            && !cell
            && pointer.is_some_and(|pointer| number.expand2(vec2(4., 0.)).contains(pointer));
        if double && !types {
            commit = Some(value.reset(self.adsr));
        }
        let types =
            types || response.has_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let default = value.reset(self.adsr);
        graph_entry::show_values(
            ui,
            &response,
            (self.id, self.stamp),
            (
                rect.expand2(vec2(if cell { 4. } else { 0. }, 0.)),
                &[Field {
                    label: name,
                    center: rect.center(),
                    initial: text,
                }],
            ),
            (on.then_some(0), types && on),
            &[default != self.adsr],
            |_, edit| {
                let next = match edit {
                    Edit::Reset => Some(default),
                    Edit::Type(text) => value.typed(self.adsr, text, self.length, self.bpm),
                };
                commit = next.filter(|next| *next != self.adsr).or(commit);
                next.is_some_and(|next| next != self.adsr)
            },
        );
        if let Some(next) = commit.filter(|next| *next != self.adsr) {
            change.commit = Some(next);
        }
    }

    fn row(self, ui: &mut Ui, value: Value, curve: Option<Stage>, change: &mut Change) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.;
            let (label, _) = ui.allocate_exact_size(vec2(LABEL, ROW), Sense::hover());
            ui.painter().with_clip_rect(label).text(
                label.left_center(),
                Align2::LEFT_CENTER,
                value.name(),
                crate::theme::readable(11.),
                color(SUBTLE),
            );
            ui.add_space(10.);
            let width = (ui.available_width() - CELL - 8.).max(24.);
            self.control(ui, value, vec2(width, ROW), change);
            ui.add_space(8.);
            match curve {
                Some(stage) => self.control(ui, Value::Curve(stage), vec2(CELL, ROW), change),
                None => {
                    ui.add_space(CELL);
                }
            }
        });
    }
}

/// Draws the bar or the cell, and says where the number is.
fn paint(
    ui: &Ui,
    rect: Rect,
    (value, text): (Value, String),
    position: f32,
    (on, held, hovered): (bool, bool, bool),
) -> Rect {
    let painter = ui.painter_at(rect);
    let (accent, soft) = (color(AMBER), color(AMBER_WELL));
    let font = crate::theme::readable(if matches!(value, Value::Curve(_)) {
        11.
    } else {
        10.5
    });
    if matches!(value, Value::Curve(_)) {
        painter.rect_filled(rect, 2., if held { soft } else { color(WELL) });
        let ink = match (on, held || hovered) {
            (false, _) => color(LINE),
            (_, true) => accent,
            _ => color(INK),
        };
        return painter.text(rect.center(), Align2::CENTER_CENTER, text, font, ink);
    }
    let bar = Rect::from_center_size(rect.center(), vec2(rect.width(), BAR));
    painter.rect_filled(bar, 2., color(WELL));
    let x = bar.width() * position;
    let fill = match (held, hovered) {
        (true, _) => mix(soft, accent, 0.45),
        (_, true) => soft,
        _ => mix(color(WELL), color(SUBTLE), 0.4),
    };
    if x > 0.5 {
        painter.rect_filled(Rect::from_min_size(bar.min, vec2(x, BAR)), 2., fill);
    }
    let line = x.clamp(1., (bar.width() - 1.).max(1.)) - 1.;
    painter.rect_filled(
        Rect::from_min_size(bar.min + vec2(line, 0.), vec2(2., BAR)),
        0.,
        if held || hovered {
            accent
        } else {
            color(MUTED)
        },
    );
    let galley = painter.layout_no_wrap(text, font, color(INK));
    let size = galley.size();
    let left = if size.x + 12. <= x {
        6.
    } else {
        (x + 6.).min(bar.width() - size.x - 4.)
    };
    let origin = pos2(bar.left() + left, bar.center().y - size.y / 2.);
    painter.galley(origin, galley, color(INK));
    Rect::from_min_size(pos2(origin.x, bar.top()), vec2(size.x, BAR))
}

pub(super) fn show(
    ui: &mut Ui,
    target: SelectedClip<'_>,
    (length, bpm): (f64, f64),
    out: &mut Vec<Command>,
    preview: &mut Option<ClipAdsr>,
) {
    let clip = Clip {
        id: target.id,
        stamp: target.session.stamp(),
        adsr: audio_view::read_adsr(target.data),
        length,
        bpm,
    };
    let mut change = Change::default();
    ui.push_id((clip.id, "clip-envelope"), |ui| {
        ui.set_max_width(ui.available_width().min(WIDTH));
        ui.spacing_mut().item_spacing.y = 10.;
        let (header, _) = ui.allocate_exact_size(vec2(ui.available_width(), 14.), Sense::hover());
        ui.painter().text(
            pos2(header.right() - CELL / 2., header.center().y),
            Align2::CENTER_CENTER,
            "Curve",
            crate::theme::readable(11.),
            color(SUBTLE),
        );
        clip.row(
            ui,
            Value::Time(Stage::Attack),
            Some(Stage::Attack),
            &mut change,
        );
        clip.row(
            ui,
            Value::Time(Stage::Decay),
            Some(Stage::Decay),
            &mut change,
        );
        clip.row(ui, Value::Sustain, None, &mut change);
        clip.row(
            ui,
            Value::Time(Stage::Release),
            Some(Stage::Release),
            &mut change,
        );
        if ui
            .button("Reset")
            .on_hover_text(crate::settings::loc("Play the whole sample at full level"))
            .clicked()
        {
            change.commit = Some(ClipAdsr::default());
        }
    });
    if change.preview.is_some() {
        *preview = change.preview;
    }
    if let Some(adsr) = change.commit.filter(|next| *next != clip.adsr) {
        out.push(Command::SetAudioClipAdsr {
            clip: clip.id,
            adsr,
        });
    }
}

fn handle_values(handle: Handle) -> &'static [Value] {
    match handle {
        Handle::Attack => &[Value::Time(Stage::Attack)],
        Handle::DecaySustain => &[Value::Time(Stage::Decay), Value::Sustain],
        Handle::Shared => &[
            Value::Time(Stage::Attack),
            Value::Time(Stage::Decay),
            Value::Sustain,
        ],
        Handle::Release => &[Value::Time(Stage::Release)],
        Handle::Bend(_) => &[],
    }
}

/// A handle in an arrangement lane opens a typing box with Option-click, and
/// its own menu with a right-click. `menu` is false while the clip keeps its menu.
pub(crate) struct HandleEntry {
    pub(crate) menu: bool,
    pub(crate) commit: Option<ClipAdsr>,
}

pub(crate) fn handle_entry(
    ui: &mut Ui,
    response: &egui::Response,
    (clip, stamp): (ClipId, Stamp),
    frame: audio_view::AdsrFrame,
    adsr: ClipAdsr,
    bpm: f64,
) -> HandleEntry {
    let key = response.id.with("envelope-handle");
    let hit = |pointer: Option<Pos2>| {
        pointer.and_then(|pointer| frame.handle_at(pointer, audio_view::fit(adsr, frame.length)))
    };
    let option = graph_entry::option_clicked(ui, response);
    if option || response.secondary_clicked() {
        let handle = hit(response.interact_pointer_pos());
        ui.data_mut(|data| match handle {
            Some(handle) => data.insert_temp(key, (stamp, handle)),
            None => data.remove::<(Stamp, Handle)>(key),
        });
    }
    let Some((_, handle)) = ui
        .data(|data| data.get_temp::<(Stamp, Handle)>(key))
        .filter(|(owner, _)| *owner == stamp)
    else {
        return HandleEntry {
            menu: false,
            commit: None,
        };
    };
    let values = handle_values(handle);
    let anchor = frame.anchor(handle, adsr);
    let above = anchor.y - 22. >= response.rect.top();
    let center = anchor + vec2(0., if above { -16. } else { 16. });
    let fields: Vec<_> = values
        .iter()
        .map(|value| Field {
            label: value.name(),
            center,
            initial: value.text(adsr, bpm),
        })
        .collect();
    let default = audio_view::reset(handle, adsr);
    let mut commit = None;
    graph_entry::show_values(
        ui,
        response,
        (clip, stamp),
        (response.rect, &fields),
        (Some(0), false),
        &vec![default != adsr; fields.len()],
        |index, edit| {
            let next = match edit {
                Edit::Reset => Some(default),
                Edit::Type(text) => values[index].typed(adsr, text, frame.length, bpm),
            };
            commit = next.filter(|next| *next != adsr).or(commit);
            next.is_some_and(|next| next != adsr)
        },
    );
    HandleEntry { menu: true, commit }
}

#[cfg(test)]
mod tests;
