// SPDX-License-Identifier: AGPL-3.0-only
// Audio tool gestures adapt Nota's AudioClipEditorView.cs and ClipEnvelopeEditor.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{PointerButton, Response};
use ndms_session::{ClipEnvelopeLane as Lane, ClipEnvelopePoint as Point};

use super::{SelectedClip, audio_view::primary_release, tools::Tool, *};

const TOOLS: [(Tool, Key, &str); 5] = [
    (Tool::Select, Key::Num1, "Select"),
    (Tool::Draw, Key::Num2, "Draw"),
    (Tool::Line, Key::Num4, "Line"),
    (Tool::Erase, Key::Num5, "Erase"),
    (Tool::Split, Key::Num6, "Split"),
];

const GRAB: f32 = 7.0;

#[derive(Clone, Copy, Default, PartialEq)]
enum Line {
    #[default]
    Straight,
    Curve,
    Steps,
}

#[derive(Default)]
pub(super) struct AudioTools {
    primary: Tool,
    lane: Option<Lane>,
    last_lane: Option<Lane>,
    selected: BTreeSet<usize>,
    selection_points: Vec<Point>,
    line: Line,
    held: Option<Gesture>,
    revision: u64,
    preview: Option<((ClipId, Stamp), Command)>,
}

#[derive(Clone, Copy)]
pub(super) struct Frame<'a> {
    pub(super) rect: Rect,
    pub(super) origin: f64,
    pub(super) length: f64,
    pub(super) grid: EditGrid<'a>,
    pub(super) clock: Option<&'a ndms_transport::TempoMap>,
}

struct Gesture {
    owner: (ClipId, Stamp),
    from: Pos2,
    last: Pos2,
    kind: Grab,
    draft: Vec<Point>,
}

enum Grab {
    Move(Vec<Point>, BTreeSet<usize>),
    Point(usize, Vec<Point>),
    Bend(usize),
    Line(Point, Vec<Point>),
    Erase,
    Frame(BTreeSet<usize>, bool),
}

impl AudioTools {
    pub(super) fn cancel(&mut self) {
        self.held = None;
        self.preview = None;
    }

    pub(super) fn clear_target(&mut self) {
        self.cancel();
        self.selected.clear();
        self.selection_points.clear();
    }

    pub(super) fn preview(&self, stamp: Stamp) -> Option<(ClipId, u64, &Command)> {
        let ((clip, held), command) = self.preview.as_ref()?;
        (*held == stamp).then_some((*clip, self.revision, command))
    }

    pub(super) fn bar(&mut self, ui: &mut Ui, target: SelectedClip<'_>, out: &mut Vec<Command>) {
        if target.session_slot.is_some() && self.primary == Tool::Split {
            self.primary = Tool::Select;
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_value(&mut self.lane, None, "Sample")
                .changed()
            {
                self.clear_target();
            }
            if ui
                .selectable_label(self.lane.is_some(), "Envelope")
                .clicked()
            {
                self.lane = Some(self.last_lane.unwrap_or(Lane::Volume));
                self.clear_target();
            }
            if let Some(lane) = &mut self.lane {
                egui::ComboBox::from_id_salt("clip-envelope-kind")
                    .selected_text(lane_label(*lane))
                    .show_ui(ui, |ui| {
                        for option in [Lane::Volume, Lane::Pan] {
                            ui.selectable_value(lane, option, lane_label(option));
                        }
                    });
                let lane = *lane;
                if self.last_lane != Some(lane) {
                    self.last_lane = Some(lane);
                    self.clear_target();
                }
                if ui
                    .add_enabled(
                        !target.data[lane.field()].is_null(),
                        egui::Button::new("Reset envelope"),
                    )
                    .clicked()
                {
                    self.clear_target();
                    out.push(command(target.id, lane, Vec::new()));
                }
            }
            let mut palette = |ui: &mut Ui| {
                for (tool, key, label) in TOOLS {
                    if target.session_slot.is_some() && tool == Tool::Split {
                        continue;
                    }
                    let response = ui
                        .selectable_value(&mut self.primary, tool, label)
                        .on_hover_text(format!("{label} ({})", key.name()));
                    response.widget_info(|| {
                        WidgetInfo::selected(
                            WidgetType::SelectableLabel,
                            true,
                            self.primary == tool,
                            format!("{label} tool"),
                        )
                    });
                    if response.changed() {
                        self.cancel();
                        if egui::containers::menu::is_in_menu(ui) {
                            ui.close();
                        }
                    }
                }
            };
            if ui.max_rect().width() < 345.0 {
                ui.menu_button("Audio tools", palette);
            } else {
                palette(ui);
            }
            if self.primary == Tool::Line && self.lane.is_some() {
                egui::ComboBox::from_id_salt("clip-envelope-line-shape")
                    .selected_text(match self.line {
                        Line::Straight => "Straight",
                        Line::Curve => "Curve",
                        Line::Steps => "Steps",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.line, Line::Straight, "Straight");
                        ui.selectable_value(&mut self.line, Line::Curve, "Curve");
                        ui.selectable_value(&mut self.line, Line::Steps, "Steps");
                    });
            }
        });
    }

    pub(super) fn tool(&mut self, ui: &Ui, response: &Response) -> Tool {
        if response.has_focus() {
            for (tool, key, _) in TOOLS {
                if shortcut_pressed(ui, Modifiers::NONE, key) {
                    self.primary = tool;
                    self.cancel();
                }
            }
        }
        self.primary
    }

    pub(super) fn envelope(&self) -> bool {
        self.lane.is_some()
    }

    pub(super) fn interact(
        &mut self,
        response: &Response,
        target: SelectedClip<'_>,
        frame: Frame<'_>,
        out: &mut Vec<Command>,
    ) {
        let (Some(lane), rect) = (self.lane, frame.rect) else {
            return;
        };
        if !rect.is_positive() || frame.length <= 0.0 {
            self.cancel();
            return;
        }
        let owner = (target.id, target.session.stamp());
        let authored = read_points(target.data, lane);
        if self.held.is_none() && self.selection_points != authored {
            self.selected = authored
                .iter()
                .enumerate()
                .filter_map(|(index, point)| {
                    self.selected
                        .iter()
                        .any(|&previous| self.selection_points.get(previous) == Some(point))
                        .then_some(index)
                })
                .collect();
            self.selection_points.clone_from(&authored);
        }
        let (focused, escape, pressed, down, mods) = response.ctx.input(|input| {
            (
                input.focused,
                input.key_pressed(Key::Escape),
                input.pointer.primary_pressed(),
                input.pointer.primary_down(),
                input.modifiers,
            )
        });
        if !focused || escape || self.held.as_ref().is_some_and(|held| held.owner != owner) {
            self.clear_target();
        } else if pressed
            && (response.is_pointer_button_down_on() || response.clicked_by(PointerButton::Primary))
            && let Some(pointer) = response
                .interact_pointer_pos()
                .filter(|p| rect.contains(*p))
        {
            response.request_focus();
            let at = frame.point(lane, pointer, mods.alt);
            if self.primary == Tool::Split {
                split(target, frame.origin + at.beat, out);
            } else {
                let nearest = authored
                    .iter()
                    .enumerate()
                    .filter(|(_, point)| (0.0..=frame.length).contains(&point.beat))
                    .map(|(i, point)| (i, frame.position(lane, *point).distance(pointer)))
                    .filter(|(_, distance)| *distance <= GRAB)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(i, _)| i);
                let curve = segment(&authored, frame.raw_beat(pointer.x)).filter(|&i| {
                    let value =
                        segment_value(authored[i], authored[i + 1], frame.raw_beat(pointer.x));
                    (frame.y(lane, value) - pointer.y).abs() <= GRAB
                });
                let mut draft = authored.clone();
                let kind = match self.primary {
                    Tool::Erase => Grab::Erase,
                    Tool::Line => {
                        let mut start = at;
                        if (pointer.x - frame.x(0.0)).abs() <= 2.0 * GRAB {
                            start.beat = 0.0;
                        } else if (pointer.x - frame.x(frame.length)).abs() <= 2.0 * GRAB {
                            start.beat = frame.length;
                        }
                        if lane == Lane::Volume && (start.beat == 0.0 || start.beat == frame.length)
                        {
                            start.value = 0.0;
                        }
                        Grab::Line(start, authored.clone())
                    }
                    _ if let Some(index) = nearest => {
                        if mods.command {
                            if !self.selected.insert(index) {
                                self.selected.remove(&index);
                            }
                            return self.paint(response, frame, lane, &authored);
                        }
                        if !self.selected.contains(&index) {
                            if !mods.shift {
                                self.selected.clear();
                            }
                            self.selected.insert(index);
                        }
                        Grab::Move(authored.clone(), self.selected.clone())
                    }
                    _ if let Some(index) = curve
                        && !mods.any() =>
                    {
                        Grab::Bend(index)
                    }
                    Tool::Draw => {
                        let index = draft.partition_point(|point| point.beat < at.beat);
                        draft.insert(index, at);
                        self.selected = BTreeSet::from([index]);
                        Grab::Point(index, draft.clone())
                    }
                    _ => Grab::Frame(self.selected.clone(), mods.shift || mods.command),
                };
                self.held = Some(Gesture {
                    owner,
                    from: pointer,
                    last: pointer,
                    kind,
                    draft,
                });
            }
        }

        let release = primary_release(response);
        if let Some(held) = &mut self.held {
            if let Some((pointer, modifiers)) = release.or_else(|| {
                down.then(|| {
                    response
                        .interact_pointer_pos()
                        .map(|pointer| (pointer, mods))
                })
                .flatten()
            }) {
                let at = frame.point(lane, pointer, modifiers.alt);
                match &held.kind {
                    Grab::Move(base, selected) if held.from.distance(pointer) > 3.0 => {
                        let origin = frame.point(lane, held.from, true);
                        move_points(
                            &mut held.draft,
                            base,
                            selected,
                            frame,
                            lane,
                            at.beat - origin.beat,
                            at.value - origin.value,
                        );
                    }
                    Grab::Move(base, _) => held.draft.clone_from(base),
                    Grab::Point(index, base) => {
                        held.draft.clone_from(base);
                        held.draft[*index] = at;
                    }
                    Grab::Bend(index) if held.from.distance(pointer) > 3.0 => {
                        let a = authored[*index];
                        let b = authored[*index + 1];
                        if a.value != b.value {
                            let t = ((at.beat - a.beat) / (b.beat - a.beat)).clamp(0.01, 0.99);
                            let wanted =
                                ((at.value - a.value) / (b.value - a.value)).clamp(0.0, 1.0);
                            let (mut low, mut high) = (-1.0, 1.0);
                            for _ in 0..20 {
                                let curve = (low + high) * 0.5;
                                if fraction(t, curve) < wanted {
                                    low = curve;
                                } else {
                                    high = curve;
                                }
                            }
                            held.draft[*index].curve = (low + high) * 0.5;
                        }
                    }
                    Grab::Bend(index) => held.draft[*index].curve = authored[*index].curve,
                    Grab::Line(start, base) => {
                        held.draft = ramp(*start, at, base, self.line, frame)
                    }
                    Grab::Erase => held.draft.retain(|point| {
                        distance_from_stroke(frame.position(lane, *point), held.last, pointer)
                            > GRAB
                    }),
                    Grab::Frame(before, extend) => {
                        let area = Rect::from_two_pos(held.from, pointer);
                        self.selected = if *extend {
                            before.clone()
                        } else {
                            BTreeSet::new()
                        };
                        self.selected.extend(authored.iter().enumerate().filter_map(
                            |(i, point)| area.contains(frame.position(lane, *point)).then_some(i),
                        ));
                    }
                }
                held.last = pointer;
                let mut ordering: Vec<_> = (0..held.draft.len()).collect();
                ordering.sort_by(|&a, &b| held.draft[a].beat.total_cmp(&held.draft[b].beat));
                let ordered: Vec<_> = ordering.iter().map(|&index| held.draft[index]).collect();
                let draft =
                    (ordered != authored).then(|| command(target.id, lane, ordered.clone()));
                if release.is_some() {
                    let held = self.held.take().expect("active gesture");
                    if let Some(draft) = draft {
                        if matches!(held.kind, Grab::Move(..) | Grab::Point(..) | Grab::Bend(..)) {
                            self.selected = ordering
                                .iter()
                                .enumerate()
                                .filter_map(|(next, previous)| {
                                    self.selected.contains(previous).then_some(next)
                                })
                                .collect();
                        } else {
                            self.selected.clear();
                        }
                        self.selection_points = ordered;
                        out.push(draft);
                    }
                    self.preview = None;
                } else if self.preview.as_ref().map(|(_, old)| old) != draft.as_ref() {
                    self.revision = self.revision.wrapping_add(1);
                    self.preview = draft.map(|draft| (owner, draft));
                }
            } else {
                self.cancel();
            }
        }
        if response.has_focus() && self.held.is_none() && !self.selected.is_empty() {
            let modifiers = Modifiers::NONE;
            let direction = [
                (Key::ArrowLeft, -1.0, 0.0),
                (Key::ArrowRight, 1.0, 0.0),
                (Key::ArrowUp, 0.0, 0.01),
                (Key::ArrowDown, 0.0, -0.01),
            ]
            .into_iter()
            .find(|(key, _, _)| roll_arrow_from_audio(response, modifiers, *key));
            if let Some((_, time, level)) = direction {
                let mut points = authored.clone();
                let step = frame.grid.step(frame.origin);
                move_points(
                    &mut points,
                    &authored,
                    &self.selected,
                    frame,
                    lane,
                    time * step,
                    level,
                );
                if points != authored {
                    let picked: Vec<_> = self
                        .selected
                        .iter()
                        .filter_map(|&i| points.get(i).copied())
                        .collect();
                    points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
                    self.selected = points
                        .iter()
                        .enumerate()
                        .filter_map(|(index, point)| picked.contains(point).then_some(index))
                        .collect();
                    self.selection_points.clone_from(&points);
                    out.push(command(target.id, lane, points));
                }
            }
            if response.ctx.input_mut(|input| {
                input.consume_key(modifiers, Key::Delete)
                    || input.consume_key(modifiers, Key::Backspace)
            }) {
                let points = authored
                    .iter()
                    .copied()
                    .enumerate()
                    .filter_map(|(i, point)| (!self.selected.contains(&i)).then_some(point))
                    .collect();
                self.selected.clear();
                out.push(command(target.id, lane, points));
            }
        }
        self.paint(
            response,
            frame,
            lane,
            self.held.as_ref().map_or(&authored, |held| &held.draft),
        );
    }

    fn paint(&self, response: &Response, frame: Frame<'_>, lane: Lane, points: &[Point]) {
        let painter = response
            .ctx
            .layer_painter(response.layer_id)
            .with_clip_rect(frame.rect.intersect(response.interact_rect));
        let stroke = Stroke::new(1.5, AMBER);
        let mut sorted = points.to_vec();
        sorted.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        let mut line = vec![pos2(
            frame.x(0.0),
            frame.y(lane, value_at(&sorted, lane, 0.0)),
        )];
        for pair in sorted.windows(2) {
            let a = pair[0];
            let b = pair[1];
            let begin = a.beat.max(0.0);
            let end = b.beat.min(frame.length);
            if end < begin {
                continue;
            }
            for i in 0..=12 {
                let beat = egui::lerp(begin..=end, f64::from(i) / 12.0);
                line.push(pos2(
                    frame.x(beat),
                    frame.y(lane, segment_value(a, b, beat)),
                ));
            }
        }
        if let Some(point) = sorted.first().filter(|_| sorted.len() == 1) {
            line.push(frame.position(lane, *point));
        }
        line.push(pos2(
            frame.x(frame.length),
            frame.y(lane, value_at(&sorted, lane, frame.length)),
        ));
        painter.add(egui::Shape::line(line, stroke));
        for (i, &point) in points.iter().enumerate() {
            painter.circle_filled(
                frame.position(lane, point),
                if self.selected.contains(&i) { 5.0 } else { 3.5 },
                AMBER,
            );
        }
        if let Some(held) = &self.held {
            if let Grab::Frame(..) = held.kind {
                painter.rect_stroke(
                    Rect::from_two_pos(held.from, held.last),
                    0.0,
                    stroke,
                    StrokeKind::Inside,
                );
            }
            if let Grab::Point(i, _) = held.kind
                && let Some(point) = held.draft.get(i)
            {
                paint_value(&painter, frame, lane, *point);
            }
            if let Grab::Move(_, ref picked) = held.kind
                && let Some(point) = picked.first().and_then(|&i| held.draft.get(i))
            {
                paint_value(&painter, frame, lane, *point);
            }
        }
    }
}

fn roll_arrow_from_audio(response: &Response, modifiers: Modifiers, key: Key) -> bool {
    if !response
        .ctx
        .input_mut(|input| input.consume_key(modifiers, key))
    {
        return false;
    }
    response
        .ctx
        .memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    true
}

fn paint_value(painter: &egui::Painter, frame: Frame<'_>, lane: Lane, point: Point) {
    let pin = frame.position(lane, point);
    let font = numeric(11.0);
    let value = if lane == Lane::Volume {
        if point.value > 0.0 {
            format!("{:.1} dB", 20.0 * point.value.log10())
        } else {
            "−∞ dB".into()
        }
    } else {
        format!("{:+.0}%", 100.0 * point.value)
    };
    let label = painter.layout_no_wrap(value, font, AMBER);
    let x = (pin.x + 7.0)
        .min(frame.rect.right() - label.size().x)
        .max(frame.rect.left());
    let y = (pin.y - 15.0).max(frame.rect.top());
    painter.galley(pos2(x, y), label, AMBER);
}

impl Frame<'_> {
    fn x(self, beat: f64) -> f32 {
        let ratio = self.clock.map_or(beat / self.length, |clock| {
            let start = clock.seconds_at(self.origin);
            (clock.seconds_at(self.origin + beat) - start)
                / (clock.seconds_at(self.origin + self.length) - start)
        });
        self.rect.left() + self.rect.width() * ratio as f32
    }

    pub(super) fn raw_beat(self, x: f32) -> f64 {
        let ratio = f64::from((x - self.rect.left()) / self.rect.width()).clamp(0.0, 1.0);
        self.clock.map_or(ratio * self.length, |clock| {
            let seconds = egui::lerp(
                clock.seconds_at(self.origin)..=clock.seconds_at(self.origin + self.length),
                ratio,
            );
            clock.beat_at_seconds(seconds) - self.origin
        })
    }

    pub(super) fn beat(self, x: f32, free: bool) -> f64 {
        let beat = self.raw_beat(x);
        if free {
            beat
        } else {
            (self.grid.snap(self.origin + beat) - self.origin).clamp(0.0, self.length)
        }
    }

    fn y(self, lane: Lane, value: f64) -> f32 {
        self.rect.bottom()
            - self.rect.height() * ((value - minimum(lane)) / (1.0 - minimum(lane))) as f32
    }

    fn point(self, lane: Lane, pos: Pos2, free: bool) -> Point {
        let value = egui::lerp(
            minimum(lane)..=1.0,
            f64::from((self.rect.bottom() - pos.y) / self.rect.height()).clamp(0.0, 1.0),
        );
        Point {
            beat: self.beat(pos.x, free),
            value,
            curve: 0.0,
        }
    }

    fn position(self, lane: Lane, point: Point) -> Pos2 {
        pos2(self.x(point.beat), self.y(lane, point.value))
    }
}

pub(super) fn split(target: SelectedClip<'_>, beat: f64, out: &mut Vec<Command>) {
    if target.session_slot.is_some() {
        return;
    }
    if beat > target.clip.start + 1e-6 && beat < target.clip.end - 1e-6 {
        out.push(Command::SplitAudioClipAtBeat {
            clip: target.id,
            beat,
            fade_at_cut: false,
        });
    }
}

fn lane_label(lane: Lane) -> &'static str {
    match lane {
        Lane::Volume => "Volume",
        Lane::Pan => "Pan",
    }
}

fn minimum(lane: Lane) -> f64 {
    match lane {
        Lane::Volume => 0.0,
        Lane::Pan => -1.0,
    }
}

fn command(clip: ClipId, lane: Lane, points: Vec<Point>) -> Command {
    Command::SetClipEnvelope { clip, lane, points }
}

pub(crate) fn read_points(data: &Value, lane: Lane) -> Vec<Point> {
    let mut points: Vec<_> = array(&data[lane.field()])
        .iter()
        .filter_map(|row| {
            Some(Point {
                beat: number(&row["beat"], 0.0),
                value: row["value"].as_f64()?,
                curve: number(&row["curve"], 0.0),
            })
        })
        .collect();
    points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    points
}

pub(crate) fn volume_at(points: &[Point], beat: f64) -> f32 {
    value_at(points, Lane::Volume, beat).clamp(0.0, 1.0) as f32
}

fn value_at(points: &[Point], lane: Lane, beat: f64) -> f64 {
    let index = points.partition_point(|point| point.beat < beat);
    match (
        index.checked_sub(1).and_then(|i| points.get(i)),
        points.get(index),
    ) {
        (Some(&a), Some(&b)) => segment_value(a, b, beat),
        (Some(p), None) | (None, Some(p)) => p.value,
        (None, None) => {
            if lane == Lane::Volume {
                1.0
            } else {
                0.0
            }
        }
    }
}

fn segment(points: &[Point], beat: f64) -> Option<usize> {
    let index = points.partition_point(|point| point.beat < beat);
    (index < points.len()).then_some(())?;
    index.checked_sub(1)
}

fn segment_value(a: Point, b: Point, beat: f64) -> f64 {
    if b.beat <= a.beat {
        return b.value;
    }
    egui::lerp(
        a.value..=b.value,
        fraction((beat - a.beat) / (b.beat - a.beat), a.curve),
    )
}

fn fraction(t: f64, curve: f64) -> f64 {
    let k = -8.0 * curve;
    if k.abs() < 1e-6 {
        t
    } else {
        (k * t).exp_m1() / k.exp_m1()
    }
}

fn move_points(
    points: &mut [Point],
    before: &[Point],
    selected: &BTreeSet<usize>,
    frame: Frame<'_>,
    lane: Lane,
    time: f64,
    level: f64,
) {
    let bounds = selected
        .iter()
        .filter_map(|&i| before.get(i))
        .fold(None, |span, p| {
            Some(span.map_or(
                (p.beat, p.beat, p.value, p.value),
                |(a, b, low, high): (f64, f64, f64, f64)| {
                    (
                        a.min(p.beat),
                        b.max(p.beat),
                        low.min(p.value),
                        high.max(p.value),
                    )
                },
            ))
        });
    let Some((first, last, low, high)) = bounds else {
        return;
    };
    let time = time.clamp((-first).min(0.0), (frame.length - last).max(0.0));
    let level = level.clamp((minimum(lane) - low).min(0.0), (1.0 - high).max(0.0));
    points.copy_from_slice(before);
    for &i in selected {
        if let Some(point) = points.get_mut(i) {
            point.beat += time;
            point.value += level;
        }
    }
}

fn ramp(
    mut start: Point,
    mut end: Point,
    before: &[Point],
    line: Line,
    frame: Frame<'_>,
) -> Vec<Point> {
    if start.beat > end.beat {
        std::mem::swap(&mut start, &mut end);
    }
    let mut result: Vec<_> = before
        .iter()
        .copied()
        .filter(|p| p.beat < start.beat || p.beat > end.beat)
        .collect();
    let span = end.beat - start.beat;
    if span > 1e-9 {
        if line == Line::Steps {
            let step = frame
                .grid
                .step(frame.origin + start.beat)
                .max(span / 4096.0);
            let count = (span / step - 1e-9).ceil().max(1.0) as usize;
            for i in 0..count {
                let left = start.beat + i as f64 * step;
                let right = (left + step).min(end.beat);
                let value = egui::lerp(start.value..=end.value, (left - start.beat) / span);
                result.push(Point {
                    beat: left,
                    value,
                    curve: 0.0,
                });
                let held = (right - 0.001f64.min(step / 8.0)).max(left);
                if held > left {
                    result.push(Point {
                        beat: held,
                        value,
                        curve: 0.0,
                    });
                }
            }
        } else {
            if line == Line::Curve {
                start.curve = 0.6;
            }
            result.push(start);
        }
    }
    result.push(end);
    result
}

pub(super) fn distance_from_stroke(point: Pos2, start: Pos2, end: Pos2) -> f32 {
    let delta = end - start;
    let length = delta.length_sq();
    if length == 0.0 {
        return point.distance(start);
    }
    point.distance(start + delta * ((point - start).dot(delta) / length).clamp(0.0, 1.0))
}
