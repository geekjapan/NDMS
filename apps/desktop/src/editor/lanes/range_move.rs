// SPDX-License-Identifier: AGPL-3.0-only
// Automation range shifts adapted from Nota DAW Team and contributors (2026).

use std::ops::RangeInclusive;

use eframe::egui::{Event, Id, Key, PointerButton, Pos2, Response, Ui};
use ndms_session::{AutomationTarget, Command, Stamp};

use super::super::{AutomationChange, AutomationPreview};
use super::{Lanes, Point, append_changes, lane_value};

const JUNCTION: f64 = 1.0 / 1024.0;
const DRAG_DISTANCE: f32 = 3.0;
const FINE: f64 = 0.25;

#[derive(Clone, Copy)]
pub(super) struct AutomationLane {
    pub(super) target: AutomationTarget,
    pub(super) device_lane: Option<(ndms_engine::NodeId, usize)>,
    pub(super) range: [f64; 2],
    pub(super) current: f64,
    pub(super) levels: u16,
}

impl AutomationLane {
    pub(super) fn holds_between_points(self) -> bool {
        matches!(
            self.target,
            AutomationTarget::MidiController {
                controller: 64..=69,
                ..
            }
        )
    }
}

pub(super) struct RangeGesture {
    widget: Id,
    stamp: Stamp,
    started: u64,
    kind: GestureKind,
}

enum GestureKind {
    Select { start: f64 },
    Move(Box<RangeMove>),
    Cancelled,
}

struct RangeMove {
    line: RangeShift,
    press: Pos2,
    last_y: f32,
    travel: f64,
    dragged: bool,
    preview: Option<AutomationPreview>,
}

pub(super) enum Interaction {
    Inactive,
    Handled,
    Selecting([f64; 2]),
    /// The range was clicked and is gone.
    Clicked(Pos2),
    Preview {
        points: Vec<Point>,
        label: String,
    },
}

impl Lanes {
    pub(in crate::editor) fn automation_preview(&self, stamp: Stamp) -> Option<&AutomationPreview> {
        let gesture = self
            .range_gesture
            .as_ref()
            .filter(|gesture| gesture.stamp == stamp)?;
        match &gesture.kind {
            GestureKind::Move(drag) => drag.preview.as_ref(),
            _ => None,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Automation range gestures use the graph position and session edit context"
    )]
    pub(super) fn range_interaction(
        &mut self,
        ui: &Ui,
        response: &Response,
        stamp: Stamp,
        lane: AutomationLane,
        points: &[Point],
        height: f32,
        beat_at: impl Fn(Pos2) -> f64,
        on_band: impl Fn(Pos2) -> bool,
        out: &mut Vec<Command>,
    ) -> Interaction {
        let primary = PointerButton::Primary;
        let input = ui.input(|i| {
            (
                i.pointer.button_released(primary),
                i.pointer.primary_down(),
                i.pointer.latest_pos(),
                i.modifiers,
                i.focused,
                i.key_pressed(Key::Escape),
            )
        });
        let (released, down, pointer, modifiers, focused, escape) = input;
        if let Some(gesture) = &mut self.range_gesture
            && (gesture.widget != response.id
                || gesture.stamp != stamp
                || !focused
                || escape
                || (!down && !released)
                || pointer.is_none())
        {
            if down {
                gesture.kind = GestureKind::Cancelled;
                gesture.widget = response.id;
                gesture.stamp = stamp;
            } else {
                self.range_gesture = None;
            }
            return Interaction::Handled;
        }
        if self.range_gesture.is_none()
            && (response.is_pointer_button_down_on() || response.clicked_by(primary))
            && let Some((press, keys)) = ui.input(|i| {
                i.events.iter().find_map(|event| match event {
                    Event::PointerButton {
                        pos,
                        button,
                        pressed: true,
                        modifiers,
                    } if *button == primary && response.rect.contains(*pos) => {
                        Some((*pos, *modifiers))
                    }
                    _ => None,
                })
            })
        {
            let kind = if keys.shift {
                Some(GestureKind::Select {
                    start: beat_at(press),
                })
            } else if !keys.alt && on_band(press) {
                self.automation_range.map(|range| {
                    GestureKind::Move(Box::new(RangeMove {
                        line: RangeShift::new(points, range, lane),
                        press,
                        last_y: press.y,
                        travel: 0.0,
                        dragged: false,
                        preview: None,
                    }))
                })
            } else {
                None
            };
            if let Some(kind) = kind {
                self.graph_drag = None;
                self.range_gesture = Some(RangeGesture {
                    widget: response.id,
                    stamp,
                    started: ui.ctx().cumulative_frame_nr(),
                    kind,
                });
            }
        }
        let Some((gesture, pointer)) = self.range_gesture.as_mut().zip(pointer) else {
            return Interaction::Inactive;
        };
        let result = match &mut gesture.kind {
            GestureKind::Select { start } => {
                let end = beat_at(pointer);
                let range = [start.min(end), start.max(end)];
                if released {
                    self.automation_range = (range[0] < range[1]).then_some(range);
                }
                Interaction::Selecting(range)
            }
            GestureKind::Cancelled => Interaction::Handled,
            GestureKind::Move(drag) => {
                if drag.dragged || (pointer.y - drag.press.y).abs() >= DRAG_DISTANCE {
                    drag.dragged = true;
                    let scale = if modifiers.shift { FINE } else { 1.0 };
                    drag.travel += f64::from(drag.last_y - pointer.y) * scale;
                    drag.last_y = pointer.y;
                }
                let width = lane.range[1] - lane.range[0];
                let shift = drag
                    .line
                    .clamp(drag.travel / f64::from(height.max(1.0)) * width);
                if shift == 0.0 {
                    drag.preview = None;
                    if released && !drag.dragged {
                        self.automation_range = None;
                        Interaction::Clicked(drag.press)
                    } else {
                        Interaction::Handled
                    }
                } else {
                    let shifted = drag.line.shifted(shift);
                    if released {
                        if !append_changes(lane.target, points, &shifted, out) {
                            self.range_gesture = None;
                            return Interaction::Handled;
                        }
                    } else if drag
                        .preview
                        .as_ref()
                        .is_none_or(|preview| preview.change != AutomationChange::Range(shift))
                    {
                        let mut commands = Vec::new();
                        if !append_changes(lane.target, points, &shifted, &mut commands) {
                            drag.preview = None;
                            return Interaction::Handled;
                        }
                        drag.preview = Some(AutomationPreview {
                            gesture: (gesture.widget, gesture.started),
                            change: AutomationChange::Range(shift),
                            target: lane.target,
                            device_lane: lane.device_lane,
                            commands,
                        });
                    }
                    Interaction::Preview {
                        points: shifted,
                        label: drag.line.describe(shift),
                    }
                }
            }
        };
        if released {
            self.range_gesture = None;
        }
        result
    }
}

struct RangeShift {
    cut: Vec<Point>,
    inside: RangeInclusive<usize>,
    lane: AutomationLane,
    lowest: f64,
    highest: f64,
}

impl RangeShift {
    fn new(points: &[Point], [start, end]: [f64; 2], lane: AutomationLane) -> Self {
        let mut cut = points.to_vec();
        for beat in [start - JUNCTION, start, end, end + JUNCTION] {
            if beat >= 0.0 {
                cut_at(&mut cut, beat, lane);
            }
        }
        let first = cut.partition_point(|p| p.time < start - JUNCTION / 2.0);
        let last = cut.partition_point(|p| p.time <= end + JUNCTION / 2.0) - 1;
        let [min, max] = lane.range;
        let step = (max - min) / f64::from(lane.levels.saturating_sub(1).max(1));
        let (mut lowest, mut highest) = (f64::INFINITY, f64::NEG_INFINITY);
        for p in &cut[first..=last] {
            let value = if lane.levels >= 2 {
                min + ((p.value - min) / step).round() * step
            } else {
                p.value
            };
            lowest = lowest.min(value);
            highest = highest.max(value);
        }
        Self {
            cut,
            inside: first..=last,
            lane,
            lowest,
            highest,
        }
    }

    fn step(&self) -> Option<f64> {
        (self.lane.levels >= 2)
            .then(|| (self.lane.range[1] - self.lane.range[0]) / f64::from(self.lane.levels - 1))
    }

    fn clamp(&self, shift: f64) -> f64 {
        let [min, max] = self.lane.range;
        let shift = shift.clamp((min - self.lowest).min(0.0), (max - self.highest).max(0.0));
        self.step()
            .map_or(shift, |step| (shift / step).round() * step)
    }

    fn describe(&self, shift: f64) -> String {
        if let Some(step) = self.step() {
            let levels = (shift / step).round();
            let unit = if levels.abs() == 1.0 {
                "level"
            } else {
                "levels"
            };
            format!("{levels:+.0} {unit}")
        } else {
            let [min, max] = self.lane.range;
            format!("{:+.0} %", 100.0 * shift / (max - min))
        }
    }

    fn shifted(&self, shift: f64) -> Vec<Point> {
        let [min, max] = self.lane.range;
        let limit = if shift > 0.0 { max } else { min };
        let over = |value| {
            if shift > 0.0 {
                value > limit
            } else {
                value < limit
            }
        };
        let mut shifted = Vec::with_capacity(self.cut.len());
        for (i, &point) in self.cut.iter().enumerate() {
            let mut moved = point;
            let mut crossing = None;
            if self.inside.contains(&i) {
                let from = point.value + shift;
                moved.value = from.clamp(min.min(point.value), max.max(point.value));
                if self.lane.levels >= 2
                    && !self.lane.holds_between_points()
                    && i < *self.inside.end()
                {
                    let next = self.cut[i + 1];
                    let to = next.value + shift;
                    // Clipping only the endpoints would change the beats where levels switch.
                    if over(from) != over(to) {
                        let t = inverse_shape((limit - from) / (to - from), point.curve);
                        moved.curve = if over(from) { 0.0 } else { point.curve * t };
                        let span = next.time - point.time;
                        if t * span > JUNCTION / 2.0 && (1.0 - t) * span > JUNCTION / 2.0 {
                            crossing = Some(Point {
                                time: point.time + t * span,
                                value: limit,
                                curve: if over(from) {
                                    point.curve * (1.0 - t)
                                } else {
                                    0.0
                                },
                            });
                        }
                    }
                }
            }
            shifted.push(moved);
            shifted.extend(crossing);
        }
        shifted
    }
}

fn cut_at(points: &mut Vec<Point>, beat: f64, lane: AutomationLane) {
    let next = points.partition_point(|point| point.time < beat);
    if points[next..]
        .first()
        .is_some_and(|p| p.time - beat < JUNCTION / 2.0)
        || points[..next]
            .last()
            .is_some_and(|p| beat - p.time < JUNCTION / 2.0)
    {
        return;
    }
    let held = lane.holds_between_points();
    let value = if points.is_empty() {
        lane.current
    } else if held {
        points[next.saturating_sub(1)].value
    } else {
        lane_value(points, beat)
    };
    let mut curve = 0.0;
    if !held && next > 0 && next < points.len() {
        let left = points[next - 1];
        let end = points[next].time;
        let span = end - left.time;
        points[next - 1].curve *= (beat - left.time) / span;
        curve = left.curve * (end - beat) / span;
    }
    points.insert(
        next,
        Point {
            time: beat,
            value,
            curve,
        },
    );
}

pub(super) fn inverse_shape(fraction: f64, curve: f64) -> f64 {
    let k = -8.0 * curve;
    if k.abs() < 1e-6 {
        return fraction;
    }
    (f64::ln_1p(fraction.clamp(0.0, 1.0) * k.exp_m1()) / k).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curved_multilevel_range_keeps_its_level_transition_beats() {
        let original = [
            Point {
                time: 0.0,
                value: 0.2,
                curve: 0.6,
            },
            Point {
                time: 4.0,
                value: 0.8,
                curve: 0.0,
            },
        ];
        let space = AutomationLane {
            target: AutomationTarget::MasterPan,
            device_lane: None,
            range: [0.0, 1.0],
            current: 0.0,
            levels: 4,
        };
        let range = RangeShift::new(&original, [0.0, 4.0], space);
        assert_eq!(range.clamp(0.1), 0.0);
        let shift = range.clamp(0.9);
        assert_eq!(shift, 1.0 / 3.0);
        let moved = range.shifted(shift);
        for i in 1..400 {
            let beat = f64::from(i) / 100.0;
            let before = lane_value(&original, beat) * 3.0;
            let after = lane_value(&moved, beat) * 3.0;
            assert_eq!(after.round(), before.round() + 1.0, "beat {beat}");
        }
        assert_eq!(lane_value(&moved, 4.0), 1.0);
        assert_eq!(lane_value(&moved, 4.1), 0.8);
    }

    #[test]
    fn an_empty_range_uses_the_tracks_current_value() {
        let space = AutomationLane {
            target: AutomationTarget::MasterPan,
            device_lane: None,
            range: [-1.0, 1.0],
            current: 0.25,
            levels: 0,
        };
        let range = RangeShift::new(&[], [1.0, 3.0], space);
        let moved = range.shifted(range.clamp(-0.5));
        assert_eq!(lane_value(&moved, 0.5), 0.25);
        assert_eq!(lane_value(&moved, 2.0), -0.25);
        assert_eq!(lane_value(&moved, 3.5), 0.25);
    }
}
