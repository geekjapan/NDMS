// SPDX-License-Identifier: AGPL-3.0-only
// Expression lanes adapted from Nota PianoRollView.Expression at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::edit_grid::PhraseBars;
use crate::editor::{ClipSet, Editor, RollGeometry, clip_set::RollNote, step_ink, tools::Tool};
use controller::gesture::Controls;
use eframe::egui::{Event, Key, PointerButton, Response, Shape};
use std::collections::BTreeSet;

mod points;
mod shapes;

#[derive(Default)]
pub(super) struct State {
    drag: Option<Drag>,
    picked: points::Picks,
    menu: Option<Stamp>,
}

struct Drag {
    stamp: Stamp,
    last: Pos2,
    mode: Mode,
}

enum Mode {
    Move {
        start: Point,
    },
    Box {
        from: Pos2,
    },
    Erase(ExpressionPreviews),
    Draw {
        targets: Vec<(NoteId, f64)>,
        path: shapes::Path,
        freehand: bool,
    },
}

#[derive(Clone, Copy)]
struct Span<'a> {
    note: RollNote<'a>,
    source: NoteId,
    onset: f64,
    first: f64,
    last: f64,
}

impl Span<'_> {
    fn contains(self, beat: f64) -> bool {
        self.first - 1e-9 <= beat && beat <= self.last + 1e-9
    }
}

struct Lane<'a> {
    grid: RollGeometry<'a>,
    area: Rect,
    range: [f64; 2],
    dimension: ExpressionDimension,
    field: &'static str,
    spans: Vec<Span<'a>>,
}

impl<'a> Lane<'a> {
    fn point(&self, pos: Pos2) -> Point {
        let fraction =
            f64::from((self.area.bottom() - 6. - pos.y) / (self.area.height() - 12.)).clamp(0., 1.);
        Point {
            time: self.grid.beat(pos.x),
            value: self.range[0] + (self.range[1] - self.range[0]) * fraction,
            curve: 0.,
        }
    }

    fn y(&self, value: f64) -> f32 {
        let fraction = ((value - self.range[0]) / (self.range[1] - self.range[0])).clamp(0., 1.);
        self.area.bottom() - 6. - (self.area.height() - 12.) * fraction as f32
    }

    fn screen(&self, span: Span<'_>, point: Point) -> Pos2 {
        pos2(self.grid.x(span.onset + point.time), self.y(point.value))
    }

    fn spans(clips: &ClipSet<'a>, grid: RollGeometry<'_>) -> Vec<Span<'a>> {
        let mut spans = Vec::new();
        for &clip in clips.clips.iter().filter(|c| !c.locked) {
            let source = clips.source_representative(clip);
            for (offset, bounds) in clips.slices(clip, grid) {
                for (index, n) in clip.notes.iter().enumerate() {
                    let first = n.start.max(bounds.start) + offset;
                    let last = n.end.min(bounds.end) + offset;
                    if first >= last || last < grid.first || first > grid.beat(grid.canvas.right())
                    {
                        continue;
                    }
                    if let Some(note) = clip.note(index) {
                        spans.push(Span {
                            note,
                            source: source.ids.get(index).copied().unwrap_or(note.id),
                            onset: n.start + offset,
                            first,
                            last,
                        });
                    }
                }
            }
        }
        spans
    }

    fn at(&self, beat: f64) -> impl Iterator<Item = Span<'a>> + '_ {
        self.spans.iter().copied().filter(move |s| s.contains(beat))
    }

    fn hit(&self, selected: &BTreeSet<NoteId>, pos: Pos2) -> Option<(Span<'a>, usize)> {
        let mut best = 7.;
        let mut hit = None;
        for &span in &self.spans {
            if !selected.contains(&span.note.id)
                || pos.x < self.grid.x(span.first) - best
                || pos.x > self.grid.x(span.last) + best
            {
                continue;
            }
            for (index, point) in expression_points(span.note.data(), self.field)
                .into_iter()
                .enumerate()
            {
                if !span.contains(span.onset + point.time) {
                    continue;
                }
                let delta = self.screen(span, point) - pos;
                let distance = delta.x.abs().max(delta.y.abs());
                if distance < best {
                    best = distance;
                    hit = Some((span, index));
                }
            }
        }
        hit
    }

    fn paint(&self, ui: &Ui, editor: &Editor, clips: &ClipSet<'_>, previews: &ExpressionPreviews) {
        let painter = ui.painter().with_clip_rect(self.area);
        painter.rect_filled(self.area, 2., themed(WELL));
        let grid = self.grid;
        let edit_grid = editor.edit_grid(clips.active.target);
        let lines = edit_grid.lines(
            clips.origin + grid.first,
            clips.origin + grid.beat(self.area.right()),
            PhraseBars::Off,
        );
        for beat in lines.subdivisions {
            painter.vline(
                grid.x(beat - clips.origin),
                self.area.y_range(),
                Stroke::new(1., step_ink(edit_grid.meter, beat)),
            );
        }
        for (_, beat) in lines.bars {
            painter.vline(
                grid.x(beat - clips.origin),
                self.area.y_range(),
                Stroke::new(1., role("BorderStrong")),
            );
        }
        let neutral = self.y(if self.dimension == ExpressionDimension::Slide {
            0.5
        } else {
            0.
        });
        if self.dimension != ExpressionDimension::Pressure {
            painter.hline(
                self.area.x_range(),
                neutral,
                Stroke::new(1., role_color("BorderStrong", themed(SUBTLE))),
            );
        }
        // PianoRollView.Expression.cs:48-53.
        let ink = role_color("VizInk", themed(INK));
        let hover = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|p| self.area.contains(*p))
            .and_then(|pos| self.hit(&editor.selected_notes, pos))
            .map(|(span, index)| (span.source, index));
        for selected in [false, true] {
            for &span in &self.spans {
                if selected != editor.selected_notes.contains(&span.note.id) {
                    continue;
                }
                let left = grid.x(span.first);
                let right = grid.x(span.last).max(left + 1.);
                let bounds = Rect::from_x_y_ranges(left..=right, self.area.y_range());
                if selected {
                    painter.rect_filled(bounds, 0., ink.gamma_multiply(0.08));
                }
                let data;
                let points = if let Some(draft) =
                    previews.get(&span.source).filter(|p| p.field == self.field)
                {
                    &draft.points
                } else {
                    data = expression_points(span.note.data(), self.field);
                    &data
                };
                if points.is_empty() {
                    if selected {
                        let line = [
                            pos2(left.max(self.area.left()), neutral),
                            pos2(right.min(self.area.right()), neutral),
                        ];
                        painter.extend(Shape::dashed_line(
                            &line,
                            Stroke::new(1., ink.gamma_multiply(112. / 255.)),
                            3.,
                            3.,
                        ));
                    }
                    continue;
                }
                let mut line = Vec::with_capacity(points.len() + 2);
                line.push(pos2(
                    left,
                    self.y(lane_value(points, span.first - span.onset)),
                ));
                for (index, &point) in points.iter().enumerate() {
                    let beat = span.onset + point.time;
                    if !span.contains(beat) {
                        continue;
                    }
                    let p = self.screen(span, point);
                    line.push(p);
                    if selected {
                        let hot = hover == Some((span.source, index))
                            || editor.lanes.mpe.picked.contains(span.source, index);
                        let side = if hot { 7. } else { 5. };
                        painter.rect_filled(
                            Rect::from_center_size(p, vec2(side, side)),
                            1.,
                            if hot { themed(AMBER) } else { ink },
                        );
                    }
                }
                line.push(pos2(
                    right,
                    self.y(lane_value(points, span.last - span.onset)),
                ));
                let stroke = if selected {
                    Stroke::new(1.5, ink)
                } else {
                    Stroke::new(
                        1.25,
                        track_color(span.note.clip.target.track.color).gamma_multiply(0.6),
                    )
                };
                painter.add(Shape::line(line, stroke));
            }
        }
        if let Some(Drag {
            mode: Mode::Box { from },
            last,
            ..
        }) = &editor.lanes.mpe.drag
        {
            let rect = Rect::from_two_pos(*from, *last);
            painter.rect_filled(rect, 0., themed(AMBER).gamma_multiply(0.14));
            painter.rect_stroke(
                rect,
                0.,
                Stroke::new(1., themed(AMBER)),
                eframe::egui::StrokeKind::Inside,
            );
        }
        clips.paint_gaps(&painter, grid, self.area);
    }

    fn targets(
        &self,
        editor: &mut Editor,
        clips: &ClipSet<'a>,
        beat: f64,
        shift: bool,
    ) -> Vec<Span<'a>> {
        let mut sources = BTreeSet::new();
        let mut targets = self
            .at(beat)
            .filter(|s| editor.selected_notes.contains(&s.note.id) && sources.insert(s.source))
            .collect::<Vec<_>>();
        if targets.is_empty()
            && let Some(span) = self.at(beat).max_by_key(|s| s.note.note.pitch as u8)
        {
            editor.pick_roll_note(clips, span.note, shift);
            targets.push(span);
        }
        targets
    }

    fn begin(
        &self,
        editor: &mut Editor,
        clips: &ClipSet<'a>,
        pos: Pos2,
        modifiers: eframe::egui::Modifiers,
        controls: Controls<'_>,
    ) -> Option<Mode> {
        let start = self.point(pos);
        let picked = &mut editor.lanes.mpe.picked;
        match controls.tool {
            Tool::Split | Tool::Mute => return None,
            Tool::Erase => {
                picked.clear();
                let mut erased = ExpressionPreviews::new();
                self.erase(&mut erased, pos, pos);
                return Some(Mode::Erase(erased));
            }
            Tool::Select => {
                if let Some((span, index)) = self.hit(&editor.selected_notes, pos) {
                    if !picked.contains(span.source, index) {
                        if !modifiers.shift {
                            picked.clear();
                        }
                        picked.pick(span, index, self.field);
                    }
                    return Some(Mode::Move { start });
                }
            }
            _ => {}
        }
        let targets = self.targets(editor, clips, start.time, modifiers.shift);
        if targets.is_empty() {
            return None;
        }
        if controls.tool == Tool::Select && !modifiers.alt {
            if !modifiers.shift {
                editor.lanes.mpe.picked.clear();
            }
            return Some(Mode::Box { from: pos });
        }
        editor.lanes.mpe.picked.clear();
        Some(Mode::Draw {
            targets: targets.into_iter().map(|s| (s.note.id, s.onset)).collect(),
            path: shapes::Path::begin(controls, start, modifiers.alt),
            freehand: controls.tool == Tool::Draw && !modifiers.alt,
        })
    }

    fn preview(
        &self,
        drag: &Drag,
        editor: &mut Editor,
        clips: &ClipSet<'a>,
        released: bool,
    ) -> Option<ExpressionPreviews> {
        let mut previews = ExpressionPreviews::new();
        let point = self.point(drag.last);
        let mut update = |note: RollNote<'a>, points: Vec<Point>| {
            let source = clips.expression_source(note);
            previews.insert(
                source,
                ExpressionPreview {
                    note: note.id,
                    field: self.field,
                    points,
                },
            );
        };
        match &drag.mode {
            Mode::Move { start } => {
                let delta = Point {
                    time: point.time - start.time,
                    value: point.value - start.value,
                    curve: 0.,
                };
                return editor
                    .lanes
                    .mpe
                    .picked
                    .move_points(clips, self, delta, released);
            }
            Mode::Box { from } => {
                if released {
                    self.pick_box(editor, Rect::from_two_pos(*from, drag.last));
                }
            }
            Mode::Erase(erased) => return Some(erased.clone()),
            Mode::Draw {
                targets,
                path,
                freehand,
            } => {
                let mut samples = path.points(point);
                if released && *freehand {
                    let tolerance =
                        (self.range[1] - self.range[0]) * 1.5 / f64::from(self.area.height() - 12.);
                    shapes::thin(samples.to_mut(), tolerance);
                }
                let neutral = if self.dimension == ExpressionDimension::Slide {
                    0.5
                } else {
                    0.
                };
                for &(id, onset) in targets {
                    let note = clips.note(id)?;
                    let length = note.data()["length"].as_f64().filter(|&v| v > 0.)?;
                    let original = expression_points(note.data(), self.field);
                    let points = bend::draw_curve(&original, &samples, onset, length, neutral);
                    if points != original {
                        update(note, points);
                    }
                }
            }
        }
        Some(previews)
    }

    fn edit(
        &self,
        editor: &mut Editor,
        clips: &ClipSet<'a>,
        response: &Response,
        controls: Controls<'_>,
        out: &mut Vec<Command>,
    ) -> ExpressionPreviews {
        let previews = ExpressionPreviews::new();
        let stamp = clips.active.target.session.stamp();
        let mut drag = editor.lanes.mpe.drag.take();
        let ctx = &response.ctx;
        if !response.enabled()
            || editor.tools.generate.active()
            || !ctx.memory(|m| m.is_above_modal_layer(response.layer_id))
            || ctx.input(|i| !i.focused || i.key_pressed(Key::Escape))
            || drag.as_ref().is_some_and(|d| d.stamp != stamp)
        {
            return previews;
        }
        if drag.is_none() {
            editor
                .lanes
                .mpe
                .picked
                .retain(clips, &editor.selected_notes, self.field);
        }
        if self.menu(editor, clips, response, out) || response.lost_focus() {
            return previews;
        }
        if controls.tool != Tool::Erase
            && crate::workspace_ui::pointer_double_click(response)
            && let Some(pos) = response.interact_pointer_pos()
        {
            self.double_click(editor, clips, pos, out);
            return previews;
        }
        let primary = PointerButton::Primary;
        let mut start = 0;
        if drag.is_none()
            && (response.is_pointer_button_down_on() || response.clicked_by(primary))
            && let Some((index, pos, modifiers)) = ctx.input(|i| {
                i.events.iter().enumerate().find_map(|(index, e)| match e {
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers,
                    } if self.area.contains(*pos) => Some((index, *pos, *modifiers)),
                    _ => None,
                })
            })
        {
            start = index + 1;
            response.request_focus();
            editor.lanes.cc_focus = Some(response.id);
            drag = self
                .begin(editor, clips, pos, modifiers, controls)
                .map(|mode| Drag {
                    stamp,
                    mode,
                    last: pos,
                });
        }
        let Some(mut drag) = drag else {
            return previews;
        };
        let released = ctx.input(|i| {
            for event in &i.events[start..] {
                let (pos, release) = match event {
                    Event::PointerMoved(pos) => (*pos, false),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: false,
                        ..
                    } => (*pos, true),
                    _ => continue,
                };
                if pos != drag.last {
                    match &mut drag.mode {
                        Mode::Draw { path, .. } => path.sample(self.point(pos)),
                        Mode::Erase(erased) => self.erase(erased, drag.last, pos),
                        _ => {}
                    }
                    drag.last = pos;
                }
                if release {
                    return true;
                }
            }
            false
        });
        if !released && !ctx.input(|i| i.pointer.primary_down() && i.pointer.has_pointer()) {
            return previews;
        }
        let Some(previews) = self.preview(&drag, editor, clips, released) else {
            return previews;
        };
        if released {
            out.extend(previews.values().map(|p| Command::SetNoteExpression {
                note: p.note,
                dimension: self.dimension,
                points: p.points.iter().map(|q| [q.time, q.value]).collect(),
            }));
        } else {
            editor.lanes.mpe.drag = Some(drag);
        }
        previews
    }
}

impl<'a> ClipSet<'a> {
    fn expression_source(&self, note: RollNote<'a>) -> NoteId {
        self.source_representative(note.clip)
            .ids
            .get(note.index)
            .copied()
            .unwrap_or(note.id)
    }
}

impl Editor {
    pub(in crate::editor) fn expression_lane(
        &mut self,
        ui: &mut Ui,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        mut controls: Controls<'_>,
        inline: Option<ExpressionPreview>,
        out: &mut Vec<Command>,
    ) -> ExpressionPreviews {
        ui.advance_cursor_after_rect(grid.canvas);
        let clip = (!clips.multi()).then_some(clips.active.target.id);
        let range = ui
            .horizontal_wrapped(|ui| {
                let range = self.lanes.expression_controls(ui, clip, || {
                    clips
                        .clips
                        .iter()
                        .filter(|c| !c.locked)
                        .flat_map(|c| array(&c.target.data["notes"]))
                        .map(peak_bend)
                        .fold(0., f64::max)
                });
                if controls.tool == Tool::Line {
                    self.lanes.line_shapes(ui);
                    controls.shape = self.lanes.cc_line_shape;
                }
                range
            })
            .inner;
        let (dimension, label, field) = DIMENSIONS[self.lanes.expression];
        let height = (ui.available_height() - 12.).clamp(0., 150.);
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        let area = Rect::from_x_y_ranges(grid.canvas.x_range(), row.y_range());
        if area.height() <= 12. || area.width() <= 0. {
            self.lanes.mpe.drag = None;
            return ExpressionPreviews::new();
        }
        let response = ui.interact(
            area,
            ui.id().with(("mpe-lane", field)),
            Sense::click_and_drag(),
        );
        response.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Other, true, format!("{label} expression lane"))
        });
        let lane = Lane {
            grid,
            area,
            range,
            dimension,
            field,
            spans: Lane::spans(clips, grid),
        };
        let previews = if let Some(draft) = inline
            && let Some(note) = clips.note(draft.note)
        {
            let id = clips.expression_source(note);
            ExpressionPreviews::from([(id, draft)])
        } else {
            lane.edit(self, clips, &response, controls, out)
        };
        lane.paint(ui, self, clips, &previews);
        previews
    }
}
