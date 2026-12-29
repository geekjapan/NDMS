// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ArrangementView.NewTrackDrop and LaneControl at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

impl ClipDrag {
    pub(super) fn moving(self) -> bool {
        matches!(self.placement, Placement::Move) && !self.sample_only
    }
}

pub(super) struct Lanes<'a> {
    pub outline: &'a Outline,
    pub rows: &'a Rows,
    pub top: f32,
    pub canvas: Rect,
    pub last: f32,
}

impl Arrangement {
    pub(super) fn move_drag<'a>(
        &mut self,
        ui: &Ui,
        scene: ClipScene<'a>,
        lanes: Lanes<'_>,
        drag: ClipDrag,
        landings: &mut Vec<Landing<'a>>,
        commands: &mut Vec<Command>,
    ) {
        let ClipScene {
            session,
            song,
            scale,
            ..
        } = scene;
        let Lanes {
            outline,
            rows,
            top,
            canvas,
            last,
        } = lanes;
        if let Some(drag) = &mut self.drag {
            drag.leaving = false;
        }
        let Some(pointer) = ui.input(|i| i.pointer.interact_pos()) else {
            return;
        };
        let mut scope = self.selected_scope(session, song);
        let Some(grabbed) = scope.first().copied().filter(|item| item.id == drag.id) else {
            return;
        };
        let audio = matches!(grabbed.clip.content, ClipContent::Audio { .. });
        if !ui.rect_contains_pointer(ui.clip_rect()) && audio {
            if let Some(drag) = &mut self.drag {
                drag.sample_only = true;
            }
            return;
        }
        if !canvas.contains(pointer) || !ui.is_enabled() {
            return;
        }
        let released = ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary));
        if !released {
            if pointer.y >= canvas.bottom() - 18. && last > canvas.bottom() - ROW {
                ui.scroll_with_delta(vec2(0., -10.));
            } else if pointer.y <= canvas.top() + 18. && top < canvas.top() {
                ui.scroll_with_delta(vec2(0., 10.));
            }
        }
        let scale = if audio {
            scale.with_clock(&song.tempo)
        } else {
            scale
        };
        let start = self.snap_drag(
            song,
            grabbed.clip.start + (scale.beat(pointer.x) - drag.anchor_beat),
            ui.input(|i| i.modifiers.alt),
        );
        let delta = start - grabbed.clip.start;
        self.drag_tip = Some(resize_drag::DragTip::beat(
            pointer,
            start.max(0.),
            self.edit_grid(song).bar,
        ));
        if pointer.y >= last {
            scope.retain(|item| !item.partner);
            scope.sort_by_key(|item| (outline.position(item.track), item.index));
            let mut clips = Vec::with_capacity(scope.len());
            let mut y = last;
            let painter = ui.painter().with_clip_rect(canvas);
            for group in scope.chunk_by(|a, b| a.track.id == b.track.id) {
                let row = Rect::from_x_y_ranges(canvas.x_range(), y..=y + ROW);
                let color = themed(AMBER);
                painter.rect_filled(row, 0., color.linear_multiply(0.08));
                painter.rect_stroke(
                    row.shrink(1.),
                    2.,
                    Stroke::new(1., color),
                    StrokeKind::Inside,
                );
                painter.text(
                    row.right_top() + vec2(-10., 3.),
                    Align2::RIGHT_TOP,
                    "New track",
                    readable(10.),
                    color,
                );
                let mut ghost = painter.clone();
                ghost.multiply_opacity(0.5);
                for item in group {
                    let start = (item.clip.start + delta).max(0.);
                    let end = start + (item.clip.end - item.clip.start);
                    let rect = clip_rect(scale.x(start), scale.x(end), y, ROW);
                    self.paint_clip(
                        ui,
                        &ghost,
                        row,
                        ClipScene { scale, ..scene },
                        ClipBody {
                            item: *item,
                            on: item.track,
                            rect,
                            start_beat: start,
                            selected: true,
                            response: None,
                            // A new track holds this clip alone.
                            pitches: PitchScale::of_track(std::slice::from_ref(item.clip), None),
                            adsr_edit: None,
                            edge: None,
                            reshape: None,
                        },
                    );
                    clips.push((item.id, start));
                }
                y += ROW;
            }
            if released && let Some(&(clip, _)) = clips.last() {
                self.reveal_moved_clip = Some((drag.stamp, clip));
                self.clipboard_error = None;
                commands.push(Command::MoveClipsToNewTracks {
                    clips,
                    manual_tempo: session.manual_tempo_bpm(),
                });
            }
            return;
        }
        let row = rows.index_at(pointer.y - top);
        let Some(&index) = outline.rows.get(row) else {
            return;
        };
        if audio && clip_sample_target(session, song.tracks[index].id).is_some() {
            return;
        }
        let offset = row as isize - outline.position(grabbed.track) as isize;
        let mut leaving = false;
        let edits = move_targets(
            song,
            outline,
            &scope,
            delta,
            offset,
            session,
            |item, row, start, end| {
                let on = &song.tracks[outline.rows[row]];
                leaving = true;
                let left = scale.x(start);
                landings.push(Landing {
                    rect: clip_rect(
                        left,
                        scale.x(end).max(left + 1.),
                        top + rows.top(row),
                        rows.clip_height(row),
                    ),
                    item,
                    on,
                    start_beat: start,
                    opacity: if on.id == item.track.id { 1.0 } else { 0.5 },
                    selected: true,
                    edge: None,
                    reshape: None,
                });
            },
        );
        if let Some(drag) = &mut self.drag {
            drag.leaving = leaving;
        }
        if released {
            self.clipboard_error =
                (scope.len() > 1 && edits.is_empty() && (offset != 0 || delta.abs() > 1e-9))
                    .then_some("The linked clips cannot all be edited at this position.");
            commands.extend(edits);
        }
    }
}
