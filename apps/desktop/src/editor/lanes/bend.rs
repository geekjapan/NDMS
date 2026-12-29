// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota PianoRollView, ExpressionStroke and ExpressionCurve at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::editor::{ClipSet, Editor, RollGeometry, tools::Tool};
use eframe::egui::{Event, PointerButton, Response};

pub(super) struct BendStroke {
    stamp: Stamp,
    note: NoteId,
    onset: f64,
    length: f64,
    original: Vec<Point>,
    path: StrokePath,
}

pub(super) struct StrokePath {
    straight: Option<Point>,
    samples: Vec<Point>,
    cursor: usize,
}

impl StrokePath {
    pub(super) fn new(first: Point, straight: bool) -> Self {
        Self {
            straight: straight.then_some(first),
            samples: vec![first],
            cursor: 0,
        }
    }

    pub(super) fn samples(&self) -> &[Point] {
        &self.samples
    }

    pub(super) fn sample(&mut self, point: Point) {
        if let Some(anchor) = self.straight {
            self.samples.clear();
            self.samples.push(anchor);
            self.cursor = 0;
        }
        // Redrawing a section replaces the samples swept over on the return pass.
        let prev = self.samples[self.cursor].time;
        if point.time == prev {
            self.samples[self.cursor] = point;
        } else if point.time > prev {
            let end = self.samples.partition_point(|p| p.time <= point.time);
            self.cursor += 1;
            self.samples.splice(self.cursor..end, [point]);
        } else {
            let start = self.samples.partition_point(|p| p.time < point.time);
            self.samples.splice(start..self.cursor, [point]);
            self.cursor = start;
        }
    }
}

pub(super) fn draw_curve(
    original: &[Point],
    samples: &[Point],
    onset: f64,
    length: f64,
    neutral: f64,
) -> Vec<Point> {
    const JOIN: f64 = 0.001;
    let relative = |time: f64| (time - onset).clamp(0., length);
    let a = relative(samples[0].time) - JOIN;
    let b = relative(samples.last().unwrap().time) + JOIN;
    let boundary = |time| Point {
        time,
        value: if original.is_empty() {
            neutral
        } else {
            lane_value(original, time)
        },
        curve: 0.,
    };
    let mut points = Vec::with_capacity(original.len() + samples.len() + 2);
    if a > 0. {
        points.extend(original.iter().copied().take_while(|p| p.time < a));
        points.push(boundary(a));
    }
    for sample in samples {
        let time = relative(sample.time);
        if let Some(last) = points.last_mut().filter(|p| p.time == time) {
            last.value = sample.value;
        } else {
            points.push(Point { time, ..*sample });
        }
    }
    if b < length && original.last().is_some_and(|p| p.time > b) {
        points.push(boundary(b));
        points.extend(original.iter().copied().filter(|p| p.time > b));
    }
    points
}

impl Lanes {
    pub(in crate::editor) fn cancel_bend(&mut self) -> bool {
        self.bend.take().is_some()
    }
}

impl Editor {
    pub(in crate::editor) fn inline_bend(
        &mut self,
        response: &Response,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        tool: Tool,
        out: &mut Vec<Command>,
    ) -> Option<ExpressionPreview> {
        let primary = PointerButton::Primary;
        let stamp = clips.active.target.session.stamp();
        let sample = |pos: Pos2, onset: f64, length: f64, pitch: u8| Point {
            time: (grid.beat(pos.x) - onset).clamp(0., length),
            value: f64::from(
                ((grid.y(pitch) + grid.row_height * 0.5 - pos.y) / grid.row_height)
                    .clamp(-96., 96.),
            ),
            curve: 0.,
        };
        let mut start = 0;
        if self.lanes.bend.is_none() {
            if tool != Tool::Draw
                || self.lanes.expression != 0
                || !(response.is_pointer_button_down_on() || response.clicked_by(primary))
            {
                return None;
            }
            let (index, pos, straight) = response.ctx.input(|i| {
                i.events.iter().enumerate().find_map(|(index, e)| match e {
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers,
                    } if grid.canvas.contains(*pos) => Some((index, *pos, modifiers.alt)),
                    _ => None,
                })
            })?;
            start = index + 1;
            let hit = ClipSet::hit(&clips.visible(grid), pos)?;
            let onset = hit.note.note.start + hit.offset;
            let length = hit.note.data()["length"].as_f64().filter(|l| *l > 0.)?;
            let first = sample(pos, onset, length, hit.note.note.pitch as u8);
            self.pick_roll_note(clips, hit.note, false);
            response.request_focus();
            self.lanes.bend = Some(BendStroke {
                stamp,
                note: hit.note.id,
                onset,
                length,
                original: expression_points(hit.note.data(), "bend"),
                path: StrokePath::new(first, straight),
            });
        }
        let mut stroke = self.lanes.bend.take()?;
        if stroke.stamp != stamp || self.lanes.expression != 0 {
            return None;
        }
        let pitch = clips.note(stroke.note)?.note.pitch as u8;
        let (down, released) = response.ctx.input(|i| {
            // A frame can include mouse movement outside the press–release interval.
            for event in &i.events[start..] {
                let (pos, release) = match event {
                    Event::PointerMoved(pos) => (pos, false),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: false,
                        ..
                    } => (pos, true),
                    _ => continue,
                };
                stroke
                    .path
                    .sample(sample(*pos, stroke.onset, stroke.length, pitch));
                if release {
                    return (false, true);
                }
            }
            (i.pointer.primary_down(), false)
        });
        let preview = ExpressionPreview {
            note: stroke.note,
            field: "bend",
            points: draw_curve(
                &stroke.original,
                stroke.path.samples(),
                0.,
                stroke.length,
                0.,
            ),
        };
        if released && preview.points != stroke.original {
            out.push(Command::SetNoteExpression {
                note: stroke.note,
                dimension: ExpressionDimension::Bend,
                points: preview.points.iter().map(|p| [p.time, p.value]).collect(),
            });
        } else if down {
            self.lanes.bend = Some(stroke);
        }
        Some(preview)
    }
}
