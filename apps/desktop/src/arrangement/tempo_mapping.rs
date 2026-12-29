// SPDX-License-Identifier: AGPL-3.0-only
// Tempo mapping follows Nota ArrangementView.TempoMapping.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_transport::{TempoMapping, TempoMappingCandidate, TempoMappingPreview};

use super::*;

const AUTHORING_RATE: u32 = 48_000;
const GRAB_DISTANCE: f32 = 8.0;

#[derive(Default)]
pub(super) struct MappingState {
    drag: Option<Drag>,
    press: Option<Pos2>,
    viewport: Option<CommittedViewport>,
    pub(super) error: Option<String>,
}

struct Drag {
    stamp: Stamp,
    resuming: Option<std::sync::Weak<ndms_project::ProjectDocument>>,
    solver: TempoMapping,
    beat: f64,
    press_x: f32,
    origin_seconds: f64,
    pixels_per_second: f64,
    preview: TempoMappingPreview,
    candidate: Option<TempoMappingCandidate>,
    desired: f64,
    released: bool,
}

struct CommittedViewport {
    generation: u64,
    clock: TempoMap,
    origin_seconds: f64,
    pixels_per_second: f64,
}

impl MappingState {
    pub(super) fn active(&self) -> bool {
        self.drag.is_some()
    }

    pub(super) fn restore_viewport(
        &mut self,
        arrangement: &mut Arrangement,
        current: &TempoMap,
        stamp: Stamp,
    ) {
        if let Some(viewport) = self.viewport.take()
            && viewport.generation == stamp.generation
            && viewport.clock == *current
        {
            arrangement.first_beat = current.beat_at_seconds(viewport.origin_seconds).max(0.0);
            arrangement.pixels_per_beat = viewport.pixels_per_second / 2.0;
        }
    }

    pub(super) fn scale<'a>(&'a self, original: Scale<'a>) -> Scale<'a> {
        let Some(drag) = &self.drag else {
            return original;
        };
        let clock = drag
            .candidate
            .as_ref()
            .map_or_else(|| drag.solver.original(), |candidate| &candidate.map);
        Scale {
            time: Some(TimeAxis {
                clock,
                first_seconds: drag.origin_seconds,
                pixels_per_second: drag.pixels_per_second,
            }),
            ..original
        }
    }

    pub(super) fn points(&self) -> Option<&[ndms_transport::TempoPoint]> {
        self.drag
            .as_ref()?
            .candidate
            .as_ref()
            .map(|candidate| candidate.points.as_slice())
    }

    pub(super) fn advance(
        &mut self,
        arrangement: &Arrangement,
        session: &ProjectSession,
        song: &Song,
        scale: Scale<'_>,
        response: Option<&egui::Response>,
        commands: &mut Vec<Command>,
    ) {
        let Some(response) = response else {
            self.drag = None;
            self.press = None;
            self.error = None;
            return;
        };
        let (mods, origin, pointer, pressed, released, cancel) = response.ctx.input(|input| {
            (
                input.modifiers,
                input.pointer.press_origin(),
                input.pointer.latest_pos(),
                input.pointer.button_pressed(egui::PointerButton::Primary),
                input.pointer.button_released(egui::PointerButton::Primary),
                !input.focused || input.key_pressed(egui::Key::Escape),
            )
        });
        // Re-enabling the lane changes the revision without changing the document.
        if let Some(drag) = &mut self.drag
            && let Some(before) = drag.resuming.take()
            && before.ptr_eq(&session.document_identity())
            && session.tempo_automated()
            && drag.stamp.generation == session.stamp().generation
            && drag.stamp.revision.checked_add(1) == Some(session.stamp().revision)
        {
            drag.stamp = session.stamp();
        }
        if cancel
            || self
                .drag
                .as_ref()
                .is_some_and(|drag| drag.stamp != session.stamp())
        {
            self.drag = None;
            self.press = None;
            self.error = None;
            return;
        }
        if pressed {
            self.press = origin.filter(|_| mods.ctrl && response.is_pointer_button_down_on());
        } else if released {
            self.press = None;
        }

        let grid = arrangement.edit_grid(song);
        if let Some(drag) = &mut self.drag {
            if !released && !response.dragged_by(egui::PointerButton::Primary) {
                self.drag = None;
                return;
            }
            if let Some(pointer) = pointer {
                drag.move_to(pointer.x, grid, arrangement.grid_settings.snap && !mods.alt);
            }
            if released {
                drag.release(commands);
            }
            return;
        }

        if mods.ctrl
            && let Some(hover) = response.hover_pos()
            && boundary_at(&song.meter, scale, hover.x, true).is_some()
        {
            response
                .ctx
                .set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        let key = if response.has_focus() {
            response.ctx.input_mut(|input| {
                if input.consume_key(egui::Modifiers::CTRL, egui::Key::ArrowLeft) {
                    -1.0
                } else if input.consume_key(egui::Modifiers::CTRL, egui::Key::ArrowRight) {
                    1.0
                } else {
                    0.0
                }
            })
        } else {
            0.0
        };
        let pointer_start = response
            .drag_started_by(egui::PointerButton::Primary)
            .then(|| self.press.take())
            .flatten();
        let (x, require_hit) = if let Some(origin) = pointer_start {
            (origin.x, true)
        } else if key != 0.0 {
            (scale.x(arrangement.playhead), false)
        } else {
            if response.clicked() {
                self.error = None;
            }
            return;
        };
        let Some(beat) = boundary_at(&song.meter, scale, x, require_hit) else {
            return;
        };
        response.request_focus();
        self.error = None;
        match Drag::begin(session, song, scale, beat, x) {
            Ok(mut drag) => {
                if require_hit {
                    if session.tempo_overridden()
                        && let Some(index) =
                            super::tempo_lane::lane_index(session.document().manifest())
                    {
                        commands.push(Command::ReenableBuiltinAutomation {
                            track: None,
                            index: Some(index),
                        });
                        drag.resuming = Some(session.document_identity());
                    }
                    if let Some(pointer) = pointer {
                        drag.move_to(pointer.x, grid, arrangement.grid_settings.snap && !mods.alt);
                    }
                } else {
                    let destination = grid.nudge(beat, key);
                    let seconds = drag.solver.original().seconds_at(destination);
                    drag.update(seconds);
                    drag.release(commands);
                }
                self.drag = Some(drag);
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub(super) fn paint(&self, ui: &Ui, canvas: Rect, original: Scale<'_>) {
        let Some(drag) = &self.drag else { return };
        let scale = self.scale(original);
        let x = scale.x(drag.beat);
        if canvas.x_range().contains(x) {
            let painter = ui.painter().with_clip_rect(canvas);
            painter.vline(x, canvas.y_range(), Stroke::new(1.0, themed(AMBER)));
            painter.text(
                pos2((x + 4.0).min(canvas.right() - 172.0), canvas.top() + 4.0),
                Align2::LEFT_TOP,
                format!(
                    "{:.3} s   {:.1} → {:.1} BPM",
                    drag.preview.seconds, drag.preview.bpm_before, drag.preview.bpm_after
                ),
                numeric(11.0),
                themed(AMBER),
            );
        }
    }

    pub(super) fn finish_frame(&mut self) {
        if self.drag.as_ref().is_some_and(|drag| drag.released)
            && let Some(drag) = self.drag.take()
            && let Some(candidate) = drag.candidate
        {
            self.viewport = Some(CommittedViewport {
                generation: drag.stamp.generation,
                clock: candidate.map,
                origin_seconds: drag.origin_seconds,
                pixels_per_second: drag.pixels_per_second,
            });
        }
    }
}

impl Drag {
    fn begin(
        session: &ProjectSession,
        song: &Song,
        scale: Scale<'_>,
        beat: f64,
        press_x: f32,
    ) -> Result<Self, String> {
        session
            .validate_tempo_mapping_audio()
            .map_err(|e| e.to_string())?;
        let next_bar = song
            .meter
            .beat_at_bar(song.meter.bar_at_beat(beat).saturating_add(1));
        let solver = TempoMapping::new(session.document().manifest(), beat, next_bar)
            .map_err(|e| e.to_string())?;
        let seconds = solver.original().seconds_at(beat);
        let (preview, _) = solver
            .preview(seconds, AUTHORING_RATE)
            .ok_or("Tempo boundary cannot be mapped")?;
        let (origin_seconds, pixels_per_second) = scale.time.map_or_else(
            || {
                (
                    solver.original().seconds_at(scale.first),
                    scale.pixels_per_beat * solver.original().bpm_at(0.0) / 60.0,
                )
            },
            |axis| (axis.first_seconds, axis.pixels_per_second),
        );
        Ok(Self {
            stamp: session.stamp(),
            resuming: None,
            solver,
            beat,
            press_x,
            origin_seconds,
            pixels_per_second,
            preview,
            candidate: None,
            desired: seconds,
            released: false,
        })
    }

    fn move_to(&mut self, x: f32, grid: EditGrid<'_>, snap: bool) {
        let original = self.solver.original();
        let start = original.seconds_at(self.beat);
        let desired = start
            + if (x - self.press_x).abs() < 0.5 {
                0.0
            } else {
                f64::from(x - self.press_x) / self.pixels_per_second
            };
        if !snap || desired == start {
            self.update(desired);
            return;
        }
        let beat = original.beat_at_seconds(
            desired.clamp(self.preview.minimum_seconds, self.preview.maximum_seconds),
        );
        let mut best = start;
        for candidate in [
            grid.nudge(beat, -1.0),
            grid.snap(beat),
            grid.nudge(beat, 1.0),
        ] {
            let time = original.seconds_at(candidate);
            if (self.preview.minimum_seconds - 1e-9..=self.preview.maximum_seconds + 1e-9)
                .contains(&time)
                && (time - desired).abs() < (best - desired).abs()
            {
                best = time;
            }
        }
        self.update(best);
    }

    fn update(&mut self, desired: f64) {
        if self.desired != desired
            && let Some((preview, candidate)) = self.solver.preview(desired, AUTHORING_RATE)
        {
            self.preview = preview;
            self.candidate = candidate;
            self.desired = desired;
        }
    }

    fn release(&mut self, commands: &mut Vec<Command>) {
        self.released = true;
        if self.candidate.is_some() {
            commands.push(Command::MapTempoBoundary {
                beat: self.beat,
                seconds: self.desired,
                sample_rate: AUTHORING_RATE,
            });
        }
    }
}

fn boundary_at(meter: &MeterMap, scale: Scale<'_>, x: f32, require_hit: bool) -> Option<f64> {
    let beat = scale.beat(x).max(0.0);
    let bar = meter.bar_at_beat(beat);
    let start = meter.beat_at_bar(bar);
    let marker = meter.at_bar(bar).marker;
    let width = marker.beats_per_bar();
    let step = if scale.pixels_per_beat >= 30.0 {
        width / f64::from(marker.numerator)
    } else {
        width
    };
    let lower = start + ((beat - start) / step).floor() * step;
    let upper = (lower + step).min(meter.beat_at_bar(bar.saturating_add(1)));
    [lower, upper]
        .into_iter()
        .filter(|beat| *beat > 0.0)
        .map(|beat| (beat, (scale.x(beat) - x).abs()))
        .filter(|(_, distance)| !require_hit || *distance <= GRAB_DISTANCE)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(beat, _)| beat)
}
