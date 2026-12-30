// SPDX-License-Identifier: AGPL-3.0-only
// Range bars follow Nota RackBars.cs, MacroPanel.cs and RackCardView.Drum.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

//! The bars for ranges and positions on rack and Rhythm cards, and how they write their values.

use eframe::egui::{self, Color32, Key, Rect, Sense, Stroke, Ui, vec2};
use ndms_session::Stamp;

use super::Audition;
use crate::theme;

/// How a bar writes the values at its handles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Unit {
    /// 0 to 1, written as 0 to 127.
    Selector,
    Percent,
    Number,
    Semitones,
    /// The transpose of a sample voice: 0 to 1 covers an octave each way.
    SampleTune,
    Decibels,
    Pan,
}

/// The values that a bar covers from its left to its right end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Scale {
    pub(super) minimum: f32,
    pub(super) maximum: f32,
    pub(super) unit: Unit,
}

impl Scale {
    pub(super) const SELECTOR: Self = Self::new(0.0, 1.0, Unit::Selector);
    pub(super) const PERCENT: Self = Self::new(0.0, 1.0, Unit::Percent);

    pub(super) const fn new(minimum: f32, maximum: f32, unit: Unit) -> Self {
        Self {
            minimum,
            maximum,
            unit,
        }
    }

    /// Device parameters from 0 to 1 read as percentages, the others as plain numbers.
    pub(super) fn parameter(minimum: f32, maximum: f32) -> Self {
        if (minimum, maximum) == (0.0, 1.0) {
            Self::PERCENT
        } else {
            Self::new(minimum, maximum, Unit::Number)
        }
    }

    pub(super) fn fraction(self, value: f32) -> f32 {
        let span = self.maximum - self.minimum;
        if span > 0.0 {
            ((value - self.minimum) / span).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    fn at(self, fraction: f32) -> f32 {
        self.minimum + fraction * (self.maximum - self.minimum)
    }

    fn number(self, value: f32) -> String {
        let signed = |value: f32| {
            let value = value.round() as i32;
            if value > 0 {
                format!("+{value}")
            } else {
                value.to_string()
            }
        };
        let text = match self.unit {
            Unit::Selector => format!("{:.0}", value * 127.0),
            Unit::Percent => format!("{:.0}", (value * 100.0).round() + 0.0),
            Unit::Semitones => signed(value),
            Unit::SampleTune => signed((value - 0.5) * 24.0),
            Unit::Decibels if value <= 0.001 => "-∞".into(),
            Unit::Decibels => signed(20.0 * value.log10()),
            Unit::Pan => match (value * 50.0).round() as i32 {
                0 => "C".into(),
                pan @ ..0 => format!("{}L", -pan),
                pan => format!("{pan}R"),
            },
            Unit::Number if self.maximum - self.minimum >= 20.0 => {
                format!("{:.0}", value.round() + 0.0)
            }
            Unit::Number => {
                let value = (value * 100.0).round() / 100.0 + 0.0;
                value.to_string()
            }
        };
        text.replace('-', "−")
    }

    fn with_unit(self, mut text: String) -> String {
        let unit = match self.unit {
            Unit::Selector | Unit::Number | Unit::Pan => return text,
            Unit::Percent => "%",
            Unit::Semitones | Unit::SampleTune => "st",
            Unit::Decibels => "dB",
        };
        text.push('\u{2009}');
        text.push_str(unit);
        text
    }

    pub(super) fn text(self, value: f32) -> String {
        self.with_unit(self.number(value))
    }

    fn point(self, fraction: f32) -> String {
        self.text(self.at(fraction))
    }

    fn range(self, fractions: [f32; 2]) -> String {
        let [low, high] = fractions.map(|fraction| self.number(self.at(fraction)));
        self.with_unit(format!("{low}–{high}"))
    }
}

/// The range that a macro sweeps on one target. `now` gives the value that the target has while
/// the handles stand at the given bounds, and the bar marks it.
pub(super) fn swept(
    ui: &mut Ui,
    stamp: Stamp,
    name: &str,
    scale: Scale,
    bounds: [f32; 2],
    now: impl FnOnce([f32; 2]) -> f32,
) -> (egui::Response, Option<[f32; 2]>) {
    let original = bounds.map(|value| scale.fraction(value));
    // RackBars.cs:296-300
    let bar = bar(
        ui,
        stamp,
        name,
        Bar::Range(original),
        0.001,
        [
            theme::role("Teal").gamma_multiply_u8(0x55),
            theme::role("TealBright"),
            theme::role("TextPrimary"),
        ],
        scale,
    );
    // A handle that stays put keeps its stored value, even one outside the bar.
    let bounds: [f32; 2] = std::array::from_fn(|edge| {
        if bar.values[edge] == original[edge] {
            bounds[edge]
        } else {
            scale.at(bar.values[edge])
        }
    });
    let current = now(bounds);
    ui.painter().vline(
        x(bar.axis, scale.fraction(current)),
        bar.axis.y_range(),
        Stroke::new(2.0, theme::color(theme::AMBER)),
    );
    let response = bar
        .response
        .on_hover_text(format!("Current: {}", scale.text(current)));
    (response, bar.committed.map(|_| bounds))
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
    canceled: bool,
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
    [wash, ink, text]: [Color32; 3],
    scale: Scale,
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
    let mut drag = previous.filter(|d| d.stamp == stamp && frame.saturating_sub(d.frame) <= 1);
    if canceled {
        if let Some(active) = &mut drag {
            active.canceled = true;
        } else if response.is_pointer_button_down_on() {
            drag = Some(Drag {
                stamp,
                frame,
                edge: 0,
                values: original,
                moved: false,
                canceled: true,
            });
        }
    }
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
        && drag.is_none()
        && response.drag_started_by(egui::PointerButton::Primary)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
    {
        drag = Some(Drag {
            stamp,
            frame,
            edge: choose(at(axis, origin.x)),
            values: original,
            moved: false,
            canceled: false,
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
    if let Some(mut drag) = drag {
        if drag.canceled {
            if response.is_pointer_button_down_on()
                || response.dragged_by(egui::PointerButton::Primary)
            {
                drag.frame = frame;
                ui.data_mut(|data| data.insert_temp(key, drag));
            }
        } else if let Some(pos) = response.interact_pointer_pos() {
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
        }
    } else if !canceled
        && response.clicked_by(egui::PointerButton::Primary)
        && !matches!(bar, Bar::Ordered(_))
        && let Some(pos) = response.interact_pointer_pos()
    {
        let raw = at(axis, pos.x);
        update(&mut values, choose(raw), raw);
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
    // RackBars.cs:132
    let ink = if point && released == Some(false) {
        theme::role("Accent")
    } else {
        ink
    };
    let [a, b] = values.map(|v| x(axis, v));
    let line = Rect::from_x_y_ranges(a.min(b)..=a.max(b), rect.top() + 2.0..=rect.bottom() - 2.0);
    ui.painter().rect_filled(rect, 3, theme::color(theme::WELL));
    ui.painter().rect_filled(line, 2, wash);
    for edge in [a, b].into_iter().take(if point { 1 } else { 2 }) {
        ui.painter()
            .vline(edge, line.y_range(), Stroke::new(3.0, ink));
    }
    if response.has_focus() {
        ui.painter()
            .rect_stroke(rect, 3, Stroke::new(1.0, ink), egui::StrokeKind::Inside);
    }
    let value = if point {
        scale.point(values[0])
    } else {
        scale.range(values)
    };
    if rect.width() > 84.0 {
        ui.painter().text(
            rect.right_center() - egui::vec2(8.0, 0.0),
            egui::Align2::RIGHT_CENTER,
            &value,
            egui::FontId::monospace(10.0),
            text,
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

pub(super) fn at(axis: Rect, x: f32) -> f32 {
    ((x - axis.left()) / axis.width()).clamp(0.0, 1.0)
}

pub(super) fn x(axis: Rect, value: f32) -> f32 {
    axis.left() + value.clamp(0.0, 1.0) * axis.width()
}
