// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from PianoRollView.Expression.Tools.cs at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Picks(BTreeMap<NoteId, PickedCurve>);

struct PickedCurve {
    original: Vec<Point>,
    indices: BTreeSet<usize>,
}

impl Picks {
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn contains(&self, id: NoteId, index: usize) -> bool {
        self.0
            .get(&id)
            .is_some_and(|picked| picked.indices.contains(&index))
    }

    pub(super) fn retain(&mut self, clips: &ClipSet<'_>, selected: &BTreeSet<NoteId>, field: &str) {
        if self.0.is_empty() {
            return;
        }
        let sources = selected
            .iter()
            .filter_map(|&id| clips.note(id))
            .map(|n| clips.expression_source(n))
            .collect::<BTreeSet<_>>();
        self.0.retain(|id, picked| {
            sources.contains(id)
                && clips
                    .note(*id)
                    .is_some_and(|note| expression_points(note.data(), field) == picked.original)
        });
    }

    pub(super) fn pick(&mut self, span: Span<'_>, index: usize, field: &str) {
        self.0
            .entry(span.source)
            .or_insert_with(|| PickedCurve {
                original: expression_points(span.note.data(), field),
                indices: BTreeSet::new(),
            })
            .indices
            .insert(index);
    }

    pub(super) fn move_points(
        &mut self,
        clips: &ClipSet<'_>,
        lane: &Lane<'_>,
        delta: Point,
        released: bool,
    ) -> Option<ExpressionPreviews> {
        let mut previews = ExpressionPreviews::new();
        for (&id, picked) in &mut self.0 {
            let note = clips.note(id)?;
            let length = note.data()["length"].as_f64().filter(|v| *v > 0.)?;
            let mut moved = picked
                .original
                .iter()
                .copied()
                .enumerate()
                .map(|(index, mut p)| {
                    let chosen = picked.indices.contains(&index);
                    if chosen {
                        p.time = (p.time + delta.time).clamp(0., length);
                        p.value = (p.value + delta.value).clamp(lane.range[0], lane.range[1]);
                    }
                    (p, chosen)
                })
                .collect::<Vec<_>>();
            moved.sort_by(|a, b| a.0.time.total_cmp(&b.0.time));
            let points = moved.iter().map(|(p, _)| *p).collect::<Vec<_>>();
            if points == picked.original {
                continue;
            }
            if released {
                picked.original.clone_from(&points);
                picked.indices = moved
                    .iter()
                    .enumerate()
                    .filter_map(|(index, (_, chosen))| chosen.then_some(index))
                    .collect();
            }
            previews.insert(
                clips.expression_source(note),
                ExpressionPreview {
                    note: note.id,
                    field: lane.field,
                    points,
                },
            );
        }
        Some(previews)
    }
}

impl Lane<'_> {
    pub(super) fn pick_box(&self, editor: &mut Editor, rect: Rect) {
        for &span in &self.spans {
            if !editor.selected_notes.contains(&span.note.id) {
                continue;
            }
            for (index, p) in expression_points(span.note.data(), self.field)
                .into_iter()
                .enumerate()
            {
                if span.contains(span.onset + p.time) && rect.contains(self.screen(span, p)) {
                    editor.lanes.mpe.picked.pick(span, index, self.field);
                }
            }
        }
    }

    pub(super) fn erase(&self, edits: &mut ExpressionPreviews, a: Pos2, b: Pos2) {
        let line = b - a;
        let sweep = Rect::from_two_pos(a, b).expand(6.);
        for &span in &self.spans {
            if self.grid.x(span.first) > sweep.right() || self.grid.x(span.last) < sweep.left() {
                continue;
            }
            let mut points = edits.get(&span.source).map_or_else(
                || expression_points(span.note.data(), self.field),
                |preview| preview.points.clone(),
            );
            let count = points.len();
            points.retain(|&p| {
                if !span.contains(span.onset + p.time) {
                    return true;
                }
                let pos = self.screen(span, p);
                let t = ((pos - a).dot(line) / line.length_sq().max(f32::EPSILON)).clamp(0., 1.);
                pos.distance(a + t * line) > 6.
            });
            if points.len() != count {
                edits.insert(
                    span.source,
                    ExpressionPreview {
                        note: span.note.id,
                        field: self.field,
                        points,
                    },
                );
            }
        }
    }
}

impl<'a> Lane<'a> {
    pub(super) fn double_click(
        &self,
        editor: &mut Editor,
        clips: &ClipSet<'a>,
        pos: Pos2,
        out: &mut Vec<Command>,
    ) {
        let point = self.point(pos);
        let (span, index) = if let Some((span, index)) = self.hit(&editor.selected_notes, pos) {
            (span, Some(index))
        } else if let Some(&span) = self.targets(editor, clips, point.time, false).first() {
            (span, None)
        } else {
            return;
        };
        let mut points = expression_points(span.note.data(), self.field);
        if let Some(index) = index {
            points.remove(index);
        } else {
            let Some(length) = span.note.data()["length"].as_f64().filter(|&v| v > 0.) else {
                return;
            };
            let time = (point.time - span.onset).clamp(0., length);
            let index = points.partition_point(|p| p.time <= time);
            points.insert(index, Point { time, ..point });
        }
        editor.lanes.mpe.picked.clear();
        out.push(Command::SetNoteExpression {
            note: span.note.id,
            dimension: self.dimension,
            points: points.into_iter().map(|p| [p.time, p.value]).collect(),
        });
    }

    pub(super) fn menu(
        &self,
        editor: &mut Editor,
        clips: &ClipSet<'a>,
        response: &Response,
        out: &mut Vec<Command>,
    ) -> bool {
        let stamp = clips.active.target.session.stamp();
        let mut open = None;
        if response.secondary_clicked()
            && let Some(pos) = response.interact_pointer_pos()
        {
            let shift = response.ctx.input(|i| i.modifiers.shift);
            self.targets(editor, clips, self.grid.beat(pos.x), shift);
            editor.lanes.mpe.menu = Some(stamp);
            open = Some(eframe::egui::SetOpenCommand::Bool(
                !editor.selected_notes.is_empty(),
            ));
        } else if editor.lanes.mpe.menu != Some(stamp) {
            open = Some(eframe::egui::SetOpenCommand::Bool(false));
        }
        let label = DIMENSIONS[editor.lanes.expression].1;
        eframe::egui::Popup::context_menu(response)
            .open_memory(open)
            .show(|ui| {
                for (name, all) in [
                    (format!("Clear {label}"), false),
                    ("Clear All Expression".into(), true),
                ] {
                    if ui.button(name).clicked() {
                        for note in editor.selected_roll_notes(clips, editor.note) {
                            let mpe = &note.data()["mpe"];
                            if !mpe.is_object() {
                                continue;
                            }
                            for (dimension, _, field) in DIMENSIONS {
                                if (all || dimension == self.dimension)
                                    && (dimension == ExpressionDimension::Bend
                                        || !mpe[field].is_null())
                                {
                                    out.push(Command::SetNoteExpression {
                                        note: note.id,
                                        dimension,
                                        points: vec![],
                                    });
                                }
                            }
                        }
                        editor.lanes.mpe.picked.clear();
                        ui.close();
                    }
                }
            })
            .is_some()
    }
}
