// SPDX-License-Identifier: AGPL-3.0-only
// View coordinates follow Nota AudioClipEditorView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

#[derive(Clone, Copy, PartialEq)]
struct Viewport {
    first: f64,
    zoom: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            first: 0.,
            zoom: 1.,
        }
    }
}

#[derive(Default)]
pub(in crate::editor) struct WaveView {
    sample: Viewport,
    played: Option<Viewport>,
    fitted: Viewport,
}

// The axis always reads left to right in playback order. Only source coordinates
// (brackets, samples and markers) are mirrored, by Window.
#[derive(Clone, Copy)]
pub(in crate::editor) struct Axis {
    rect: Rect,
    first: f64,
    pub pixels_per_unit: f64,
}

impl Axis {
    pub(in crate::editor) fn x(self, at: f64) -> f32 {
        self.rect.left() + ((at - self.first) * self.pixels_per_unit) as f32
    }

    pub(in crate::editor) fn at(self, x: f32) -> f64 {
        self.first + f64::from(x - self.rect.left()) / self.pixels_per_unit
    }
}

impl WaveView {
    #[cfg(test)]
    pub(in crate::editor) fn zoom(&self) -> f64 {
        self.played.unwrap_or(self.sample).zoom
    }

    pub(in crate::editor) fn show(
        &mut self,
        ui: &mut Ui,
        window: Window,
        frames: usize,
        fit_played: bool,
        header: impl FnOnce(&mut Ui, f64),
    ) -> Response {
        let width = ui.available_width().max(1.);
        let max_zoom = (frames as f64 * 8. / f64::from(width)).max(60.);
        let view = if fit_played {
            if self.played == Some(self.fitted) || self.played.is_none() {
                let zoom = (window.total / (window.end - window.start)).clamp(1., max_zoom);
                self.fitted = Viewport {
                    first: (window.played_start() / window.total).clamp(0., 1. - 1. / zoom),
                    zoom,
                };
                self.played = Some(self.fitted);
            }
            self.played.get_or_insert(self.fitted)
        } else {
            self.played = None;
            &mut self.sample
        };
        header(ui, f64::from(width) * view.zoom);
        let height = ui.available_height() - if view.zoom > 1.001 { 14. } else { 0. };
        let (rect, response) = ui.allocate_exact_size(
            vec2(width, height.clamp(55., 250.)),
            Sense::click_and_drag(),
        );
        if response.enabled()
            && response.contains_pointer()
            && let Some(pointer) = response.hover_pos()
        {
            let anchor = f64::from((pointer.x - rect.left()) / width).clamp(0., 1.);
            ui.input_mut(|input| {
                if !input.focused || input.pointer.any_down() || input.pointer.any_released() {
                    return;
                }
                for event in &input.events {
                    let factor = match event {
                        egui::Event::MouseWheel {
                            unit,
                            delta,
                            modifiers,
                        } => {
                            let notches = |d: f32| {
                                f64::from(match unit {
                                    egui::MouseWheelUnit::Line => d,
                                    egui::MouseWheelUnit::Point => d / 50.,
                                    egui::MouseWheelUnit::Page => d * width / 50.,
                                })
                                .clamp(-1.8, 1.8)
                            };
                            if modifiers.ctrl || modifiers.command || modifiers.mac_cmd {
                                1.2_f64.powf(notches(delta.y))
                            } else {
                                let d = if delta.x.abs() > delta.y.abs() {
                                    delta.x
                                } else {
                                    delta.y
                                };
                                view.first -= 0.12 * notches(d) / view.zoom;
                                1.
                            }
                        }
                        egui::Event::Zoom(factor) => f64::from(*factor),
                        _ => continue,
                    };
                    let zoom = (view.zoom * factor).clamp(1., max_zoom);
                    view.first = (view.first + anchor * (1. / view.zoom - 1. / zoom))
                        .clamp(0., 1. - 1. / zoom);
                    view.zoom = zoom;
                    input.smooth_scroll_delta = egui::Vec2::ZERO;
                }
            });
        }
        if view.zoom > 1.001 && width > 32. {
            view.scrollbar(ui, width);
        }
        response
    }

    pub(in crate::editor) fn axis(&self, rect: Rect, total: f64) -> Axis {
        let view = self.played.unwrap_or(self.sample);
        Axis {
            rect,
            first: view.first * total,
            pixels_per_unit: f64::from(rect.width()) * view.zoom / total,
        }
    }
}

impl Viewport {
    fn scrollbar(&mut self, ui: &mut Ui, width: f32) {
        let (bar, response) = ui.allocate_exact_size(vec2(width, 10.), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::slider(true, self.first, "Scroll waveform"));
        let thumb = (width / self.zoom as f32).max(16.);
        let limit = 1. - 1. / self.zoom;
        let scale = f64::from(width - thumb) / limit;
        let left = |first: f64| bar.left() + (first * scale) as f32;
        if response.dragged_by(PointerButton::Primary) {
            self.first += f64::from(response.drag_delta().x) / scale;
        } else if response.clicked()
            && let Some(pos) = response.interact_pointer_pos()
            && !(left(self.first)..=left(self.first) + thumb).contains(&pos.x)
        {
            self.first = f64::from(pos.x - bar.left() - thumb * 0.5) / scale;
        }
        self.first = self.first.clamp(0., limit);
        ui.painter().rect_filled(bar, 2., themed(WELL));
        ui.painter().rect_filled(
            Rect::from_min_size(pos2(left(self.first), bar.top() + 1.), vec2(thumb, 8.)),
            3.,
            if response.hovered() || response.dragged() {
                themed(MUTED)
            } else {
                themed(SUBTLE)
            },
        );
    }
}
