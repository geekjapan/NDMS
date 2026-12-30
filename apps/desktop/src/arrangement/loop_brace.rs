// SPDX-License-Identifier: AGPL-3.0-only
// Loop behavior follows Nota ArrangementView.Controls.cs and MainWindow.Menu.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::settings::loc;
use crate::settings::{Preferences, Shortcut};
use ndms_transport::MeterMap;

const HANDLE: f32 = 5.0;
const FREE_STEP: f64 = 1.0 / 64.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct LoopRegion {
    enabled: bool,
    start: f64,
    end: f64,
}

impl LoopRegion {
    fn read(session: &ProjectSession) -> Self {
        let transport = &session.document().manifest()["transport"];
        let start = transport["loopStart"].as_f64().unwrap_or_default();
        let end = transport["loopEnd"].as_f64().unwrap_or_default();
        if start >= 0.0 && end.is_finite() && end > start {
            Self {
                enabled: transport["loopOn"].as_bool() == Some(true),
                start,
                end,
            }
        } else {
            Self::default()
        }
    }

    pub(super) fn from_span(grid: EditGrid<'_>, start: f64, end: f64) -> Self {
        let start = grid.snap(start);
        let next = if grid.settings.snap {
            grid.nudge(start, 1.0)
        } else {
            start + FREE_STEP
        };
        Self {
            enabled: true,
            start,
            end: grid.snap(end).max(next),
        }
    }

    fn exists(self) -> bool {
        self.end > self.start
    }

    fn with_default_span(self, meter: &MeterMap) -> Self {
        if self.exists() {
            self
        } else {
            Self {
                end: meter.beat_at_bar(4),
                ..self
            }
        }
    }

    fn toggled(self, meter: &MeterMap) -> Self {
        Self {
            enabled: !self.enabled,
            ..self.with_default_span(meter)
        }
    }

    pub(super) fn command(self) -> Command {
        Command::SetLoop {
            enabled: self.enabled,
            start_beat: self.start,
            end_beat: self.end,
        }
    }

    fn contains(self, beat: f64) -> bool {
        self.exists() && (self.start..=self.end).contains(&beat)
    }

    fn gesture(self, scale: Scale, x: f32) -> DragKind {
        if self.exists() {
            let ds = (scale.x(self.start) - x).abs();
            let de = (scale.x(self.end) - x).abs();
            if ds.min(de) <= HANDLE {
                return if ds <= de {
                    DragKind::Start
                } else {
                    DragKind::End
                };
            }
            if self.contains(scale.beat(x)) {
                return DragKind::Move;
            }
        }
        DragKind::Draw
    }

    fn range_text(self, meter: &MeterMap) -> String {
        format!(
            "{}–{}",
            position(meter, self.start),
            position(meter, self.end)
        )
    }

    fn paint(self, painter: &Painter, rect: Rect, scale: Scale, ruler: bool, hot: DragKind) {
        if !self.exists() || !(ruler || self.enabled) {
            return;
        }
        let left = scale.x(self.start);
        let right = scale.x(self.end);
        let band = Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom()));
        if !rect.intersects(band) {
            return;
        }
        // ArrangementView.cs:3681-3688.
        let live = role_color("AccentBright", themed(AMBER));
        let (color, fill, edge) = match (self.enabled, ruler) {
            (true, true) => (live, 0x66, 0xA0),
            (true, false) => (live, 0x14, 0xA0),
            (false, _) => (themed(SUBTLE), 0x38, 0x80),
        };
        painter.rect_filled(rect.intersect(band), 0.0, color.gamma_multiply_u8(fill));
        for (x, kind) in [(left, DragKind::Start), (right, DragKind::End)] {
            if rect.x_range().contains(x) {
                let stroke = if ruler && hot == kind {
                    Stroke::new(2.0, live)
                } else {
                    Stroke::new(1.0, color.gamma_multiply_u8(edge))
                };
                painter.vline(x, rect.y_range(), stroke);
            }
        }
    }

    pub(super) fn paint_readout(
        self,
        painter: &Painter,
        rect: Rect,
        scale: Scale,
        meter: &MeterMap,
    ) {
        let text = format!(
            "{} · {:.3} beats",
            self.range_text(meter),
            self.end - self.start
        );
        let label = painter.layout_no_wrap(text, numeric(11.0), themed(INK));
        let x = (scale.x(self.end) + 10.0).clamp(
            rect.left() + 4.0,
            (rect.right() - label.size().x - 4.0).max(rect.left() + 4.0),
        );
        let pos = pos2(x, rect.center().y - label.size().y / 2.0);
        painter.rect_filled(
            Rect::from_min_size(pos, label.size()).expand(3.0),
            2.0,
            themed(PANEL),
        );
        painter.galley(pos, label, themed(INK));
    }

    pub(super) fn paint_lanes(self, painter: &Painter, rect: Rect, scale: Scale) {
        self.paint(painter, rect, scale, false, DragKind::Draw);
    }
}

fn position(meter: &MeterMap, beat: f64) -> String {
    let bar = meter.bar_at_beat(beat);
    let pulse_width = 4.0 / f64::from(meter.at_beat(beat).marker.denominator);
    let pulse = ((beat - meter.beat_at_bar(bar)) / pulse_width).floor() as u32;
    format!("{}.{}", bar.saturating_add(1), pulse.saturating_add(1))
}

#[derive(Clone, Copy, PartialEq)]
enum DragKind {
    Draw,
    Move,
    Start,
    End,
}

#[derive(Clone, Copy)]
pub(super) struct BraceDrag {
    original: LoopRegion,
    stamp: Stamp,
    press: f64,
    kind: DragKind,
}

impl BraceDrag {
    fn preview(self, mut grid: EditGrid<'_>, beat: f64, free: bool) -> LoopRegion {
        let original = self.original;
        grid.settings.snap &= !free || self.kind == DragKind::Draw;
        match self.kind {
            DragKind::Draw => {
                LoopRegion::from_span(grid, self.press.min(beat), self.press.max(beat))
            }
            DragKind::Move => {
                let candidate = (original.start + (beat - self.press)).max(0.0);
                let phase = original.start - grid.snap(original.start);
                // Move by grid intervals while preserving the offset of a freely placed brace.
                let start = (grid.snap(candidate - phase) + phase).max(0.0);
                let start = if candidate == 0.0 { 0.0 } else { start };
                if start == original.start {
                    original
                } else {
                    LoopRegion {
                        start,
                        end: start + (original.end - original.start),
                        ..original
                    }
                }
            }
            DragKind::Start => {
                let limit = if grid.settings.snap {
                    grid.nudge(original.end, -1.0)
                } else {
                    (original.end - FREE_STEP).max(0.0)
                };
                LoopRegion {
                    start: grid.snap(beat).min(limit),
                    ..original
                }
            }
            DragKind::End => {
                let limit = if grid.settings.snap {
                    grid.nudge(original.start, 1.0)
                } else {
                    original.start + FREE_STEP
                };
                LoopRegion {
                    end: grid.snap(beat).max(limit),
                    ..original
                }
            }
        }
    }
}

impl Arrangement {
    fn selection_loop(&self, session: &ProjectSession, song: &Song) -> Option<LoopRegion> {
        let (start, end) = if let Some(range) = self
            .time_range
            .as_ref()
            .filter(|r| r.stamp == session.stamp())
        {
            (range.beats[0], range.beats[1])
        } else {
            self.selected_scope(session, song)
                .into_iter()
                .map(|target| (target.clip.start, target.clip.end))
                .reduce(|(a, b), (start, end)| (a.min(start), b.max(end)))?
        };
        (end > start).then(|| LoopRegion::from_span(self.edit_grid(song), start, end))
    }

    pub(crate) fn keyboard_loop(&self, session: &ProjectSession, song: &Song) -> Command {
        let saved = LoopRegion::read(session);
        self.selection_loop(session, song)
            .filter(|&selected| selected != saved)
            .unwrap_or_else(|| saved.toggled(&song.bars))
            .command()
    }

    pub(super) fn clip_loop(&self, session: &ProjectSession, song: &Song, clip: &Clip) -> Command {
        self.selection_loop(session, song)
            .unwrap_or_else(|| LoopRegion::from_span(self.edit_grid(song), clip.start, clip.end))
            .command()
    }

    pub(crate) fn loop_control(
        &self,
        ui: &mut Ui,
        session: &ProjectSession,
        song: &Song,
        preferences: &Preferences,
        enabled: bool,
        menu_item: bool,
    ) -> Option<Command> {
        let saved = LoopRegion::read(session);
        let range = saved.with_default_span(&song.bars).range_text(&song.bars);
        let label = preferences.ui_language().text("Loop");
        let keys = preferences.label(ui.ctx(), Shortcut::Loop);
        let mut button = quiet_button(format!("{label} {range}")).selected(saved.enabled);
        if menu_item {
            button = button.shortcut_text(keys.as_str());
        }
        let response = ui
            .add_enabled(enabled, button)
            .on_hover_text(format!("{label}  ·  {keys}"));
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::Checkbox,
                enabled,
                saved.enabled,
                format!("{label} {range}"),
            )
        });
        response.clicked().then(|| {
            let region = if saved.enabled {
                saved.toggled(&song.bars)
            } else {
                self.selection_loop(session, song)
                    .unwrap_or_else(|| saved.toggled(&song.bars))
            };
            region.command()
        })
    }

    pub(super) fn loop_ruler(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        scale: Scale,
        session: &ProjectSession,
        song: &Song,
        output: &mut ArrangementInput,
    ) -> (LoopRegion, bool) {
        let saved = LoopRegion::read(session);
        let response = ui.interact(rect, ui.id().with("time-ruler"), Sense::click_and_drag());
        response.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, true, loc("Seek using time ruler"))
        });
        let primary = egui::PointerButton::Primary;
        let (focused, cancel, alt, pointer, pressed, down) = ui.input(|input| {
            (
                input.focused,
                input.key_pressed(egui::Key::Escape),
                input.modifiers.alt,
                input.pointer.latest_pos(),
                input.pointer.button_pressed(primary),
                input.pointer.button_down(primary),
            )
        });
        let aborted = !focused
            || cancel
            || self
                .brace_drag
                .is_some_and(|drag| drag.stamp != session.stamp());
        if aborted {
            self.brace_drag = None;
        }
        if !aborted
            && pressed
            && response.is_pointer_button_down_on()
            && let Some(origin) = ui.input(|input| input.pointer.press_origin())
        {
            self.brace_drag = Some(BraceDrag {
                original: saved,
                stamp: session.stamp(),
                press: scale.beat(origin.x).max(0.0),
                kind: saved.gesture(scale, origin.x),
            });
        }
        let mut displayed = saved;
        let mut hot = DragKind::Draw;
        let dragging = response.dragged_by(primary);
        let released = response.drag_stopped_by(primary);
        if let Some(drag) = self.brace_drag
            && (dragging || released)
            && let Some(pointer) = pointer
        {
            displayed = drag.preview(self.edit_grid(song), scale.beat(pointer.x).max(0.0), alt);
            hot = drag.kind;
            if released && displayed != saved && displayed.exists() {
                output.commands.push(displayed.command());
            }
        } else if !aborted
            && let Some(point) = response
                .interact_pointer_pos()
                .filter(|_| response.clicked_by(primary))
        {
            let beat = scale.beat(point.x).max(0.0);
            if crate::workspace_ui::pointer_double_click(&response) && saved.contains(beat) {
                displayed = saved.toggled(&song.bars);
                output.commands.push(displayed.command());
            } else {
                response.request_focus();
                output.seek = Some(beat);
            }
        } else if let Some(pointer) = response.hover_pos() {
            hot = saved.gesture(scale, pointer.x);
        }
        if !down || pointer.is_none() {
            self.brace_drag = None;
        }
        if matches!(hot, DragKind::Start | DragKind::End) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        } else if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        response.context_menu(|ui| {
            let toggle = if saved.enabled {
                "Turn loop off"
            } else {
                "Turn loop on"
            };
            let selection = self.selection_loop(session, song);
            let region = if ui.button(toggle).clicked() {
                Some(saved.toggled(&song.bars))
            } else if ui
                .add_enabled(selection.is_some(), Button::new(loc("Loop selection")))
                .clicked()
            {
                selection
            } else if ui
                .add_enabled(saved.exists(), Button::new(loc("Clear loop region")))
                .clicked()
            {
                Some(LoopRegion::default())
            } else {
                None
            };
            if let Some(region) = region {
                output.commands.push(region.command());
                ui.close();
            }
        });

        let painter = ui.painter().with_clip_rect(rect);
        displayed.paint(&painter, rect, scale, true, hot);
        (displayed, self.brace_drag.is_some() && dragging)
    }
}

#[cfg(test)]
mod tests;
