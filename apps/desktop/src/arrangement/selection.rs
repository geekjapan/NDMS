// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ArrangementView.LaneControl.cs and ArrangementView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

#[derive(Clone, Copy)]
pub(super) struct SelectionDrag {
    pub stamp: Stamp,
    origin: Pos2,
    mode: Mode,
}

#[derive(Clone, Copy)]
enum Mode {
    Marquee,
    Time { bypass: bool },
}

impl Arrangement {
    pub(super) fn begin_selection(
        &mut self,
        response: &egui::Response,
        stamp: Stamp,
        modifiers: egui::Modifiers,
    ) {
        if let Some(origin) = response.ctx.input(|i| i.pointer.press_origin()) {
            response.request_focus();
            self.range_drag = Some(SelectionDrag {
                stamp,
                origin,
                mode: if modifiers.shift {
                    Mode::Time {
                        bypass: modifiers.alt,
                    }
                } else {
                    Mode::Marquee
                },
            });
        }
    }

    pub(super) fn update_selection(
        &mut self,
        ui: &Ui,
        scene: ClipScene<'_>,
        lanes: move_drag::Lanes<'_>,
    ) {
        let Some(drag) = self.range_drag else { return };
        let (point, released) = ui.input(|i| {
            (
                i.pointer
                    .interact_pos()
                    .filter(|_| i.focused && !i.key_pressed(egui::Key::Escape)),
                i.pointer.button_released(egui::PointerButton::Primary),
            )
        });
        let ClipScene {
            song,
            session,
            scale,
            ..
        } = scene;
        let move_drag::Lanes {
            outline,
            rows,
            top,
            canvas,
            ..
        } = lanes;
        let Some(point) = point.filter(|_| !outline.rows.is_empty() && ui.is_enabled()) else {
            self.range_drag = None;
            self.time_range = None;
            return;
        };
        let area = Rect::from_two_pos(drag.origin, canvas.clamp(point));
        let row = |y| rows.index_at(y - top).min(outline.rows.len() - 1);
        let indices = &outline.rows[row(area.top())..=row(area.bottom())];
        match drag.mode {
            Mode::Marquee => {
                let painter = ui.painter().with_clip_rect(canvas);
                painter.rect_filled(area, 0., themed(SOLO).linear_multiply(0.15));
                painter.rect_stroke(area, 0., Stroke::new(1., themed(SOLO)), StrokeKind::Inside);
                if released {
                    self.select(song.tracks[outline.rows[row(drag.origin.y)]].id);
                    if area.top() < top + rows.bottom() {
                        self.select_intersecting(
                            session,
                            song,
                            indices,
                            [scale.beat(area.left()), scale.beat(area.right())],
                            None,
                        );
                    }
                }
            }
            Mode::Time { bypass } => {
                let start = self.snap_maybe(song, scale.beat(drag.origin.x), bypass);
                let end = self.snap_maybe(song, scale.beat(point.x), bypass);
                self.select(song.tracks[outline.rows[row(drag.origin.y)]].id);
                self.time_range = (end != start).then(|| TimeRange {
                    rows: indices.to_vec(),
                    beats: [start.min(end), start.max(end)],
                    bypass,
                    stamp: drag.stamp,
                });
                self.paste_cursor = end;
            }
        }
        if released {
            self.range_drag = None;
        }
        ui.ctx().request_repaint();
    }

    pub(super) fn select_intersecting(
        &mut self,
        session: &ProjectSession,
        song: &Song,
        rows: &[usize],
        [from, to]: [f64; 2],
        primary: Option<ClipId>,
    ) {
        let mut hits = Vec::new();
        for &row in rows {
            let track = &song.tracks[row];
            for (index, clip) in track.clips.iter().enumerate() {
                if clip.start < to - 1e-6
                    && clip.end > from + 1e-6
                    && let Some(id) = clip_id(session, track, index)
                {
                    hits.push((track.id, index, id));
                }
            }
        }
        if let Some(index) = hits.iter().position(|hit| Some(hit.2) == primary) {
            hits.swap(0, index);
        }
        self.select_placed(hits.into_iter(), false);
    }

    pub(super) fn select_to(
        &mut self,
        session: &ProjectSession,
        song: &Song,
        outline: &Outline,
        target: ClipTarget<'_>,
    ) {
        let anchor = self
            .selected_clip
            .and_then(|id| find_clip(session, song, id));
        let Some((track, index)) = anchor else {
            self.select_placed(
                std::iter::once((target.track.id, target.index, target.id)),
                false,
            );
            return;
        };
        let first = outline.position(track);
        let last = outline.position(target.track);
        let clip = &track.clips[index];
        self.select_intersecting(
            session,
            song,
            &outline.rows[first.min(last)..=first.max(last)],
            [
                clip.start.min(target.clip.start),
                clip.end.max(target.clip.end),
            ],
            Some(target.id),
        );
    }

    pub(super) fn selection_focus(
        &mut self,
        response: &egui::Response,
        session: &ProjectSession,
        song: &Song,
        outline: &Outline,
    ) -> bool {
        if response.clicked() {
            response.request_focus();
        }
        if !response.has_focus() || !response.enabled() || egui::Popup::is_any_open(&response.ctx) {
            return false;
        }
        if response
            .ctx
            .input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
        {
            self.select_intersecting(
                session,
                song,
                &outline.rows,
                [f64::NEG_INFINITY, f64::INFINITY],
                None,
            );
        }
        true
    }
}
