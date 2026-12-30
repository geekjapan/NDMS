// SPDX-License-Identifier: AGPL-3.0-only
// Controller gestures adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use eframe::egui::{CursorIcon, Key, Modifiers, PointerButton, Pos2, Rect, Response, Ui, pos2};
use ndms_session::{AutomationPoint, ClipId, Command, Stamp};

use super::super::{Lanes, Plot, Point, interpolate};
use crate::edit_grid::EditGrid;
use crate::editor::{SelectedClip, source_length, tools::Tool};

const TICK: f64 = 1.0 / 1024.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(in crate::editor) enum LineShape {
    #[default]
    Line,
    Curve,
    Steps,
}

#[derive(Clone, Copy)]
pub(in crate::editor) struct Controls<'a> {
    pub grid: EditGrid<'a>,
    pub tool: Tool,
    pub paint_step: f64,
    pub line_step: f64,
    pub shape: LineShape,
    pub single_click_adds_point: bool,
    /// The source beat at the start of the clip.
    pub source_start: f64,
}

/// The lane that a gesture or a selected point belongs to. Two lanes may show one controller.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::editor::lanes) struct Scope {
    pub clip: ClipId,
    pub controller: u16,
    pub lane: usize,
    pub stamp: Stamp,
}

pub(in crate::editor) struct State {
    scope: Scope,
    mode: Mode,
    anchor: Pos2,
    last: Pos2,
    modifiers: Modifiers,
    samples: Vec<Point>,
}

#[derive(Clone, Copy)]
enum Mode {
    Point(usize),
    Bend(usize),
    Draw(Tool),
    Erase,
    Pedal(Option<(Block, Edge)>),
}

#[derive(Clone, Copy)]
struct Block {
    start: f64,
    end: f64,
    first: usize,
    off: usize,
}

#[derive(Clone, Copy)]
enum Edge {
    Left,
    Body,
    Right,
}

struct Coordinates<'a> {
    rect: Rect,
    plot: &'a Plot,
    start: f64,
    end: f64,
    grid: EditGrid<'a>,
}

impl Coordinates<'_> {
    fn x(&self, time: f64) -> f32 {
        let t = (time - self.plot.time[0]) / (self.plot.time[1] - self.plot.time[0]);
        self.rect.left() + self.rect.width() * t.clamp(-1e4, 1e4) as f32
    }

    fn y(&self, value: f64) -> f32 {
        let t = (value - self.plot.range[0]) / (self.plot.range[1] - self.plot.range[0]);
        self.rect.bottom() - self.rect.height() * t as f32
    }

    fn beat(&self, x: f32) -> f64 {
        let t = f64::from((x - self.rect.left()) / self.rect.width());
        self.plot.time[0] + t * (self.plot.time[1] - self.plot.time[0])
    }

    fn point(&self, pointer: Pos2) -> Point {
        let t = f64::from((self.rect.bottom() - pointer.y) / self.rect.height()).clamp(0.0, 1.0);
        let beat = self.beat(pointer.x);
        Point {
            time: ((beat / TICK).round() * TICK).clamp(0.0, self.end),
            value: self.plot.range[0] + t * (self.plot.range[1] - self.plot.range[0]),
            curve: 0.0,
        }
    }

    fn snap(&self, time: f64, free: bool) -> f64 {
        if free {
            time.clamp(0.0, self.end)
        } else {
            (self.grid.snap(self.start + time) - self.start).clamp(0.0, self.end)
        }
    }

    fn point_at(&self, points: &[Point], pointer: Pos2) -> Option<usize> {
        points
            .iter()
            .enumerate()
            .filter_map(|(i, point)| {
                let distance = pos2(self.x(point.time), self.y(point.value)).distance(pointer);
                (distance <= 7.0).then_some((i, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    }

    fn segment_at(&self, points: &[Point], pointer: Pos2) -> Option<usize> {
        let beat = self.beat(pointer.x);
        let left = points
            .partition_point(|point| point.time <= beat)
            .checked_sub(1)?;
        let (a, b) = (points[left], *points.get(left + 1)?);
        if (b.value - a.value).abs() < 1e-4 || self.point_at(points, pointer).is_some() {
            return None;
        }
        let value = interpolate(a, b, (beat - a.time) / (b.time - a.time));
        ((self.y(value) - pointer.y).abs() <= 6.0).then_some(left)
    }

    fn block_at(&self, points: &[Point], pointer: Pos2) -> Option<(Block, Edge)> {
        blocks(points, self.end)
            .into_iter()
            .rev()
            .find_map(|block| {
                let (left, right) = (self.x(block.start), self.x(block.end));
                let zone = ((right - left) / 3.0).min(5.0);
                (left - 2.0..=right + 2.0).contains(&pointer.x).then_some((
                    block,
                    if pointer.x <= left + zone {
                        Edge::Left
                    } else if pointer.x >= right - zone {
                        Edge::Right
                    } else {
                        Edge::Body
                    },
                ))
            })
    }
}

pub(in crate::editor) fn pedal(cc: u16) -> bool {
    (64..=69).contains(&cc)
}

pub(in crate::editor::lanes) fn pedal_spans(
    points: &[Point],
    length: f64,
) -> impl Iterator<Item = [f64; 2]> {
    blocks(points, length)
        .into_iter()
        .map(|block| [block.start, block.end])
}

fn blocks(points: &[Point], length: f64) -> Vec<Block> {
    let mut result = Vec::new();
    let mut index = 0;
    while index < points.len() {
        if points[index].value < 0.5 {
            index += 1;
            continue;
        }
        let first = index;
        while index < points.len() && points[index].value >= 0.5 {
            index += 1;
        }
        let start = points[first].time;
        let end = points.get(index).map_or(length, |point| point.time);
        if start < end {
            result.push(Block {
                start,
                end,
                first,
                off: index,
            });
        }
    }
    result
}

impl Lanes {
    #[expect(
        clippy::too_many_arguments,
        reason = "shared graph geometry and editor state"
    )]
    pub(in crate::editor::lanes) fn controller_edit(
        &mut self,
        ui: &Ui,
        response: &Response,
        target: SelectedClip<'_>,
        scope: Scope,
        plot: &Plot,
        rect: Rect,
        points: &[Point],
        controls: Controls<'_>,
        out: &mut Vec<Command>,
    ) -> Option<Vec<Point>> {
        let cc = scope.controller;
        let owns = |state: &State| state.scope.lane == scope.lane;
        let coord = Coordinates {
            rect,
            plot,
            start: target.clip.start - controls.source_start,
            end: source_length(target),
            grid: controls.grid,
        };
        let mut result = None;
        if controls.tool == Tool::Select && ui.input(|input| input.focused) {
            response.context_menu(|ui| {
                if ui
                    .add_enabled(
                        !points.is_empty(),
                        eframe::egui::Button::new(loc("Clear controller")),
                    )
                    .clicked()
                {
                    result = Some(Vec::new());
                    ui.close();
                }
            });
        }
        let escape = (response.has_focus() || response.lost_focus())
            && crate::editor::shortcut_pressed(ui, Modifiers::NONE, Key::Escape);
        if result.is_none()
            && (!ui.input(|input| input.focused)
                || response.lost_focus()
                || escape
                || !ui.memory(|memory| memory.is_above_modal_layer(response.layer_id)))
        {
            if self.cc_gesture.as_ref().is_some_and(owns) {
                self.cc_gesture = None;
            }
            if self
                .cc_selection
                .is_some_and(|(key, _)| key.lane == scope.lane)
            {
                self.cc_selection = None;
            }
            return None;
        }
        if self
            .cc_gesture
            .as_ref()
            .is_some_and(|state| owns(state) && state.scope != scope)
        {
            self.cc_gesture = None;
        }
        if response.has_focus()
            && let Some((_, index)) = self.cc_selection.filter(|(key, _)| *key == scope)
        {
            if let Some(point) = points.get(index) {
                let painter = ui.painter().with_clip_rect(rect);
                painter.circle_stroke(
                    pos2(coord.x(point.time), coord.y(point.value)),
                    5.0,
                    // PianoRollView.Expression.cs:360
                    eframe::egui::Stroke::new(1.0, crate::theme::role("Accent")),
                );
            }
            if crate::arrangement::delete_pressed(ui) {
                self.cc_selection = None;
                result = Some(remove_at(points, cc, index, coord.end));
            }
        }
        if matches!(controls.tool, Tool::Split | Tool::Mute) && self.cc_gesture.is_none() {
            return None;
        }
        if response.secondary_clicked()
            && controls.tool != Tool::Select
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let index = if pedal(cc) {
                coord
                    .block_at(points, pointer)
                    .map(|(block, _)| block.first)
            } else {
                coord.point_at(points, pointer)
            };
            if let Some(index) = index {
                result = Some(remove_at(points, cc, index, coord.end));
            }
        }
        if let Some(pointer) = response.hover_pos() {
            if pedal(cc) {
                if let Some((_, edge)) = coord.block_at(points, pointer) {
                    ui.ctx().set_cursor_icon(match edge {
                        Edge::Body => CursorIcon::Grab,
                        _ => CursorIcon::ResizeHorizontal,
                    });
                }
            } else if matches!(controls.tool, Tool::Select | Tool::Draw)
                && coord.segment_at(points, pointer).is_some()
            {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            }
        }

        if self.cc_gesture.is_none()
            && (response.is_pointer_button_down_on() || response.clicked_by(PointerButton::Primary))
            && let Some((pointer, modifiers)) = ui.input(|input| {
                input.events.iter().find_map(|event| match event {
                    eframe::egui::Event::PointerButton {
                        pos,
                        pressed: true,
                        button: PointerButton::Primary,
                        modifiers,
                    } if rect.expand2(eframe::egui::vec2(0.0, 4.0)).contains(*pos)
                        && (-TICK..=coord.end + TICK).contains(&coord.beat(pos.x)) =>
                    {
                        Some((*pos, *modifiers))
                    }
                    _ => None,
                })
            })
        {
            let mode = match controls.tool {
                Tool::Erase => Mode::Erase,
                tool if pedal(cc) => Mode::Pedal(
                    (tool == Tool::Select)
                        .then(|| coord.block_at(points, pointer))
                        .flatten(),
                ),
                Tool::Select | Tool::Draw => {
                    if let Some(index) = coord.segment_at(points, pointer) {
                        Mode::Bend(index)
                    } else if let Some(index) = (controls.tool == Tool::Select)
                        .then(|| coord.point_at(points, pointer))
                        .flatten()
                    {
                        Mode::Point(index)
                    } else {
                        Mode::Draw(controls.tool)
                    }
                }
                tool => Mode::Draw(tool),
            };
            response.request_focus();
            self.cc_focus = Some(response.id);
            self.cc_selection = None;
            self.cc_gesture = Some(State {
                scope,
                mode,
                anchor: pointer,
                last: pointer,
                modifiers,
                samples: vec![coord.point(pointer)],
            });
        }

        if let Some(state) = self
            .cc_gesture
            .as_mut()
            .filter(|state| state.scope == scope)
        {
            ui.input(|input| {
                for event in &input.events {
                    let pointer = match *event {
                        eframe::egui::Event::PointerMoved(pointer) => pointer,
                        eframe::egui::Event::PointerButton {
                            pos,
                            pressed: false,
                            button: PointerButton::Primary,
                            ..
                        } => pos,
                        _ => continue,
                    };
                    if pointer != state.last {
                        state.last = pointer;
                        state.samples.push(coord.point(pointer));
                    }
                }
            });
            let release = response.clicked_by(PointerButton::Primary)
                || response.drag_stopped_by(PointerButton::Primary);
            if release {
                let state = self.cc_gesture.take().unwrap();
                if response.clicked_by(PointerButton::Primary) {
                    let double = crate::workspace_ui::pointer_double_click(response);
                    match state.mode {
                        Mode::Point(index) if double => {
                            result = Some(remove_at(points, cc, index, coord.end))
                        }
                        Mode::Point(index) => self.cc_selection = Some((scope, index)),
                        Mode::Bend(index) if double => {
                            let mut straight = points.to_vec();
                            straight[index].curve = 0.0;
                            result = Some(straight);
                        }
                        Mode::Bend(_) => {}
                        Mode::Pedal(Some((block, _))) if double => {
                            result = Some(remove_at(points, cc, block.first, coord.end));
                        }
                        Mode::Pedal(Some((block, _))) => {
                            self.cc_selection = Some((scope, block.first))
                        }
                        Mode::Draw(Tool::Select)
                            if !double && !controls.single_click_adds_point => {}
                        _ => result = Some(state.preview(points, cc, &coord, controls)),
                    }
                } else {
                    result = Some(state.preview(points, cc, &coord, controls));
                }
            } else if !ui.input(|input| input.pointer.primary_down() && input.pointer.has_pointer())
            {
                self.cc_gesture = None;
            } else if response.dragged_by(PointerButton::Primary) {
                return Some(state.preview(points, cc, &coord, controls));
            }
        }
        if let Some(next) = result.filter(|next| next != points) {
            out.push(Command::ReplaceClipControllerCurve {
                clip: target.id,
                controller: cc,
                points: next
                    .iter()
                    .map(|p| {
                        (
                            p.time,
                            AutomationPoint {
                                value: p.value,
                                curve: p.curve,
                            },
                        )
                    })
                    .collect(),
            });
            return Some(next);
        }
        None
    }
}

impl State {
    fn preview(
        &self,
        points: &[Point],
        cc: u16,
        coords: &Coordinates<'_>,
        controls: Controls<'_>,
    ) -> Vec<Point> {
        let first = self.samples[0];
        let last = *self.samples.last().unwrap();
        match self.mode {
            Mode::Point(index) => {
                let mut next = points.to_vec();
                let old = points[index];
                let left = index
                    .checked_sub(1)
                    .map_or(0.0, |i| (points[i].time + TICK).min(old.time));
                let right = points
                    .get(index + 1)
                    .map_or(coords.end, |p| (p.time - TICK).max(old.time));
                next[index] = Point {
                    time: last
                        .time
                        .clamp(left.max(0.0), right.min(coords.end).max(left.max(0.0))),
                    curve: old.curve,
                    ..last
                };
                next
            }
            Mode::Bend(index) => {
                let mut next = points.to_vec();
                let (a, b) = (points[index], points[index + 1]);
                let fraction = ((last.value - a.value) / (b.value - a.value)).clamp(0.01, 0.99);
                next[index].curve = ((fraction / (1.0 - fraction)).ln() / 4.0).clamp(-1.0, 1.0);
                next
            }
            Mode::Draw(tool) => {
                let samples = match tool {
                    Tool::Line => ramp(first, last, controls.line_step, controls.shape),
                    Tool::Paint => paint(&self.samples, controls.paint_step, coords.end),
                    _ if self.modifiers.alt => vec![first, last],
                    _ => self.samples.clone(),
                };
                stroke(points, &samples)
            }
            Mode::Erase => {
                let mut next = points.to_vec();
                if pedal(cc) {
                    for block in blocks(points, coords.end).into_iter().rev() {
                        let min = self
                            .samples
                            .iter()
                            .map(|p| p.time)
                            .fold(f64::INFINITY, f64::min);
                        let max = self
                            .samples
                            .iter()
                            .map(|p| p.time)
                            .fold(f64::NEG_INFINITY, f64::max);
                        if block.start <= max && min <= block.end {
                            next.drain(block.first..block.off);
                        }
                    }
                } else {
                    next.retain(|point| {
                        let p = pos2(coords.x(point.time), coords.y(point.value));
                        let mut from = self.anchor;
                        let mut hit = from.distance(p) <= 7.0;
                        for sample in &self.samples[1..] {
                            let to = pos2(coords.x(sample.time), coords.y(sample.value));
                            let delta = to - from;
                            let t = if delta.length_sq() > 0.0 {
                                ((p - from).dot(delta) / delta.length_sq()).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            hit |= (from + delta * t).distance(p) <= 7.0;
                            from = to;
                        }
                        !hit
                    });
                }
                next
            }
            Mode::Pedal(hit) => pedal_drag(
                points,
                hit,
                coords,
                first.time,
                last.time,
                self.modifiers.command || self.modifiers.ctrl,
            ),
        }
    }
}

fn remove_at(points: &[Point], cc: u16, index: usize, length: f64) -> Vec<Point> {
    let mut next = points.to_vec();
    if pedal(cc) {
        if let Some(block) = blocks(points, length)
            .into_iter()
            .find(|block| block.first == index)
        {
            next.drain(block.first..block.off);
        }
    } else if index < next.len() {
        next.remove(index);
    }
    next
}

fn pedal_drag(
    points: &[Point],
    hit: Option<(Block, Edge)>,
    coord: &Coordinates<'_>,
    first: f64,
    last: f64,
    free: bool,
) -> Vec<Point> {
    let snap = |time| coord.snap(time, free);
    let min = if free { TICK } else { coord.grid.step() }.min(coord.end);
    let mut base = points.to_vec();
    let (from, to, mut segment) = if let Some((block, edge)) = hit {
        let mut segment = base.drain(block.first..block.off).collect::<Vec<_>>();
        let (from, to) = match edge {
            Edge::Body => {
                let len = block.end - block.start;
                let from = snap(block.start + last - first).clamp(0.0, (coord.end - len).max(0.0));
                for point in &mut segment {
                    point.time += from - block.start;
                }
                (from, (from + len).min(coord.end))
            }
            Edge::Left => (
                snap(last).min((block.end - min).max(0.0)),
                block.end.min(coord.end),
            ),
            Edge::Right => (
                block.start,
                snap(last).max((block.start + min).min(coord.end)),
            ),
        };
        if matches!(edge, Edge::Left) {
            let value = segment
                .iter()
                .rev()
                .find(|p| p.time <= from)
                .unwrap_or(&segment[0])
                .value;
            segment.retain(|p| p.time > from);
            segment.insert(
                0,
                Point {
                    time: from,
                    value,
                    curve: 0.0,
                },
            );
        }
        (from, to, segment)
    } else {
        let start = snap(first.min(last)).min(coord.end - min);
        let end = snap(first.max(last)).max(start + min).min(coord.end);
        (
            start,
            end,
            vec![Point {
                time: start,
                value: 1.0,
                curve: 0.0,
            }],
        )
    };
    if to <= from {
        return points.to_vec();
    }
    let tail = base
        .iter()
        .rev()
        .find(|p| p.time <= to)
        .map_or(0.0, |p| p.value);
    segment.retain(|p| p.time >= from && p.time < to);
    if to < coord.end || base.iter().any(|p| p.time >= to) {
        segment.push(Point {
            time: to,
            value: tail,
            curve: 0.0,
        });
    }
    base.retain(|p| p.time < from || p.time > to);
    base.extend(segment);
    base.sort_by(|a, b| a.time.total_cmp(&b.time));
    base.dedup_by(|b, a| a.value == b.value);
    if base.first().is_some_and(|p| p.time > 0.0 && p.value >= 0.5) {
        base.insert(
            0,
            Point {
                time: 0.0,
                value: 0.0,
                curve: 0.0,
            },
        );
    }
    base
}

fn ramp(first: Point, last: Point, step: f64, shape: LineShape) -> Vec<Point> {
    let (mut a, b) = if first.time <= last.time {
        (first, last)
    } else {
        (last, first)
    };
    match shape {
        LineShape::Line => vec![a, b],
        LineShape::Curve => {
            a.curve = 0.6;
            vec![a, b]
        }
        LineShape::Steps => {
            let count = ((b.time - a.time) / step).ceil().clamp(1.0, 4096.0) as u32;
            let mut points = vec![a];
            for i in 1..=count {
                let time = if i == count {
                    b.time
                } else {
                    (a.time + f64::from(i) * step).min(b.time)
                };
                let t = if b.time == a.time {
                    1.0
                } else {
                    (time - a.time) / (b.time - a.time)
                };
                let previous = *points.last().unwrap();
                let before = time - TICK.min((time - previous.time) / 4.0);
                if before > previous.time {
                    points.push(Point {
                        time: before,
                        ..previous
                    });
                }
                points.push(Point {
                    time,
                    value: a.value + (b.value - a.value) * t,
                    curve: 0.0,
                });
            }
            points
        }
    }
}

fn paint(samples: &[Point], step: f64, end: f64) -> Vec<Point> {
    let mut values = std::collections::BTreeMap::new();
    for pair in samples.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let from = (a.time / step).floor() as i64;
        let to = (b.time / step).floor() as i64;
        let stride = ((from.abs_diff(to) / 4096) + 1) as usize;
        for slot in (from.min(to)..=from.max(to)).step_by(stride).chain([to]) {
            let t = if from == to {
                1.0
            } else {
                (slot - from) as f64 / (to - from) as f64
            };
            values.insert(slot, a.value + (b.value - a.value) * t);
        }
    }
    if samples.len() == 1 {
        values.insert((samples[0].time / step).floor() as i64, samples[0].value);
    }
    values
        .into_iter()
        .flat_map(|(slot, value)| {
            let from = (slot as f64 * step).min(end);
            let to = (from + step).min(end);
            [
                Point {
                    time: from,
                    value,
                    curve: 0.0,
                },
                Point {
                    time: to - TICK.min((to - from) / 4.0),
                    value,
                    curve: 0.0,
                },
            ]
        })
        .collect()
}

fn stroke(points: &[Point], samples: &[Point]) -> Vec<Point> {
    let mut stroke: Vec<Point> = Vec::new();
    let mut last: Option<f64> = None;
    for &sample in samples {
        if let Some(last) = last {
            let (from, to) = (sample.time.min(last), sample.time.max(last));
            stroke.retain(|point| point.time <= from || point.time >= to);
        }
        match stroke.binary_search_by(|p| p.time.total_cmp(&sample.time)) {
            Ok(i) => stroke[i] = sample,
            Err(i) => stroke.insert(i, sample),
        }
        last = Some(sample.time);
    }
    let (start, end) = (stroke[0].time, stroke[stroke.len() - 1].time);
    if start == end {
        let mut result = points.to_vec();
        match result.binary_search_by(|p| p.time.total_cmp(&start)) {
            Ok(i) => result[i].value = stroke[0].value,
            Err(i) => result.insert(i, stroke[0]),
        }
        return result;
    }
    let left_edge = start - TICK;
    let kept = points.partition_point(|p| p.time < left_edge);
    let mut result = points[..kept].to_vec();
    if let Some(left) = result.last_mut() {
        let value = points.get(kept).map_or(left.value, |right| {
            let fraction = (left_edge - left.time) / (right.time - left.time);
            let value = interpolate(*left, *right, fraction);
            left.curve *= fraction;
            value
        });
        result.push(Point {
            time: left_edge,
            value,
            curve: 0.0,
        });
    }
    result.extend(stroke);
    let right_edge = end + TICK;
    let next = points.partition_point(|p| p.time < right_edge);
    if let Some(right) = points.get(next).filter(|p| p.time > right_edge) {
        let (value, curve) = if next == 0 {
            (right.value, 0.0)
        } else {
            let left = points[next - 1];
            let fraction = (right_edge - left.time) / (right.time - left.time);
            (
                interpolate(left, *right, fraction),
                left.curve * (1.0 - fraction),
            )
        };
        result.push(Point {
            time: right_edge,
            value,
            curve,
        });
    }
    result.extend_from_slice(&points[next..]);
    result
}
