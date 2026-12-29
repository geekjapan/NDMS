// SPDX-License-Identifier: AGPL-3.0-only
// Gestures follow OverviewControl in Nota ArrangementView.Overview.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use crate::settings::loc;

/// Distance from a window edge that takes it.
const EDGE: f32 = 5.0;
/// Travel that decides between scrolling and zooming.
const AXIS_LOCK: f32 = 4.0;

#[derive(Clone, Copy)]
enum Grip {
    /// Fraction of the window under the pointer.
    Window(f32),
    /// The beat of the opposite edge, which stays in place.
    Start(f64),
    End(f64),
}

#[derive(Clone, Copy)]
struct Drag {
    grip: Grip,
    from: Pos2,
    last: Pos2,
    zoom: f64,
    vertical: Option<bool>,
}

impl Arrangement {
    pub(super) fn navigate_overview(&mut self, ui: &Ui, rect: Rect, song: &Song, width: f32) {
        if !rect.is_positive() || width <= 0.0 {
            return;
        }
        let response = ui.interact(
            rect,
            ui.id().with("overview-scroll"),
            Sense::click_and_drag(),
        );
        response.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, true, loc("Scroll arrangement overview"))
        });
        let response = response.on_hover_text(loc("Drag to scroll the arrangement"));

        let end = self.scale(0.0, song).beat(width);
        let span = self.content_end(song).max(self.follow_end).max(end);
        let x_at = |beat: f64| rect.left() + (beat / span * f64::from(rect.width())) as f32;
        let beat_at = |x: f32| (f64::from((x - rect.left()) / rect.width()) * span).max(0.0);
        let window = egui::Rangef::new(x_at(self.first_beat), x_at(end));
        let on_edge = |x: f32| {
            let near = |edge: f32| window.span() > 3.0 * EDGE && (x - edge).abs() <= EDGE;
            (near(window.min), near(window.max))
        };
        if let Some(at) = response.hover_pos() {
            ui.ctx().set_cursor_icon(match on_edge(at.x) {
                (false, false) => egui::CursorIcon::PointingHand,
                _ => egui::CursorIcon::ResizeHorizontal,
            });
        }

        if crate::workspace_ui::pointer_double_click(&response) {
            let zoom = f64::from(width) / view_beats(song, 0.0, span);
            self.show_overview_part(zoom, 0.0);
            return;
        }
        let key = response.id.with("drag");
        let Some(at) = response
            .interact_pointer_pos()
            .filter(|_| response.is_pointer_button_down_on())
        else {
            ui.data_mut(|data| data.remove::<Drag>(key));
            return;
        };
        let start_for = |beat: f64, x: f32, zoom: f64| {
            Scale::new(0.0, beat, zoom, &song.tempo).beat(-x).max(0.0)
        };
        let mut drag = match ui.data(|data| data.get_temp::<Drag>(key)) {
            Some(drag) => drag,
            None => {
                if !ui.input(|input| input.pointer.primary_pressed()) {
                    return;
                }
                let grip = match on_edge(at.x) {
                    (true, _) => Grip::Start(end),
                    (_, true) => Grip::End(self.first_beat),
                    _ if window.contains(at.x) => {
                        Grip::Window((at.x - window.min) / window.span().max(1.0))
                    }
                    _ => {
                        let start = start_for(beat_at(at.x), width * 0.5, self.pixels_per_beat);
                        self.show_overview_part(self.pixels_per_beat, start);
                        Grip::Window(0.5)
                    }
                };
                Drag {
                    grip,
                    from: at,
                    last: at,
                    zoom: self.pixels_per_beat,
                    vertical: None,
                }
            }
        };
        if at != drag.last {
            drag.last = at;
            let beat = beat_at(at.x);
            let fitting = |a: f64, b: f64| {
                (f64::from(width) / view_beats(song, a.min(b), a.max(b)).max(1e-9))
                    .clamp(MIN_ZOOM, MAX_ZOOM)
            };
            let (zoom, start) = match drag.grip {
                Grip::Window(fraction) => {
                    let travel = (at - drag.from).abs();
                    if drag.vertical.is_none() && travel.max_elem() > AXIS_LOCK {
                        drag.vertical = Some(travel.y > travel.x);
                    }
                    let zoom = if drag.vertical == Some(true) {
                        (drag.zoom * 1.012_f64.powf(f64::from(at.y - drag.from.y)))
                            .clamp(MIN_ZOOM, MAX_ZOOM)
                    } else {
                        drag.zoom
                    };
                    (zoom, start_for(beat, fraction * width, zoom))
                }
                // Past the zoom limit the pinned edge still stays in place.
                Grip::Start(fixed) => {
                    let zoom = fitting(beat.min(fixed), fixed);
                    (zoom, start_for(fixed, width, zoom))
                }
                Grip::End(fixed) => (fitting(fixed, beat.max(fixed)), fixed),
            };
            self.show_overview_part(zoom, start);
        }
        ui.data_mut(|data| data.insert_temp(key, drag));
    }

    fn show_overview_part(&mut self, zoom: f64, start: f64) {
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        if (start - self.first_beat).abs() > 1e-9 {
            self.suspend_follow();
        }
        if zoom != self.pixels_per_beat {
            self.zoomed = true;
        }
        self.initial_view = false;
        self.pixels_per_beat = zoom;
        self.first_beat = start.max(0.0);
    }
}

/// Width of a beat range in units of `pixels_per_beat`. A Tempo lane lays time out in seconds.
fn view_beats(song: &Song, from: f64, to: f64) -> f64 {
    let scale = Scale::new(0.0, from, 1.0, &song.tempo);
    match scale.time {
        Some(axis) => {
            (axis.clock.seconds_at(to) - axis.clock.seconds_at(from)) * axis.pixels_per_second
        }
        None => to - from,
    }
}
