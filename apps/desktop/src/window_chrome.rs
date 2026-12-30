// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    self, Button, Context, FontId, Id, Label, LayerId, Order, PointerButton, Rect, Sense,
    ViewportBuilder, ViewportCommand, ViewportId, pos2, vec2,
};
use egui::viewport::ResizeDirection;

use crate::settings::Language;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Chrome {
    Mac,
    Windows,
    Native,
}

pub(super) const MAIN_CHROME: Chrome = if cfg!(target_os = "macos") {
    Chrome::Mac
} else if cfg!(target_os = "windows") {
    Chrome::Windows
} else {
    Chrome::Native
};

impl Chrome {
    pub(super) fn viewport(self, builder: ViewportBuilder) -> ViewportBuilder {
        match self {
            Self::Mac => builder
                .with_title_shown(false)
                .with_titlebar_shown(false)
                .with_fullsize_content_view(true),
            Self::Windows => builder.with_decorations(false),
            Self::Native => builder,
        }
    }

    pub(super) fn secondary<T>(
        self,
        ctx: &Context,
        id: ViewportId,
        mut builder: ViewportBuilder,
        language: Language,
        mut content: impl FnMut(&Context, egui::ViewportClass) -> T,
    ) -> T {
        let title = builder.title.clone().unwrap_or_default();
        if self != Self::Native {
            for size in [&mut builder.inner_size, &mut builder.min_inner_size]
                .into_iter()
                .flatten()
            {
                size.y += title_height(ctx);
            }
        }
        ctx.show_viewport_immediate(id, self.viewport(builder), |ctx, class| {
            if class == egui::ViewportClass::Immediate {
                self.show(ctx, &title, &title, language, || mac_zoom(ctx));
            }
            content(ctx, class)
        })
    }

    pub(super) fn show(
        self,
        ctx: &Context,
        project: &str,
        title: &str,
        language: Language,
        zoom_macos: impl FnOnce(),
    ) {
        let (fullscreen, maximized) =
            ctx.input(|input| (input.viewport().fullscreen, input.viewport().maximized));
        if self == Self::Native || fullscreen == Some(true) {
            return;
        }

        let scale = ctx.zoom_factor();
        let height = title_height(ctx);
        let caption_width = 46.0 / scale;
        let text_color = ctx.style().visuals.text_color();
        let fill = ctx.style().visuals.panel_fill;
        // Window chrome must stay interactive above egui's foreground modal backdrops.
        let windows_layer = LayerId::new(
            Order::Tooltip,
            Id::new(("window-chrome", ctx.viewport_id())),
        );
        egui::TopBottomPanel::top(Id::new(("window-title", ctx.viewport_id())))
            .exact_height(height)
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let mut overlay;
                let ui = if self == Self::Windows {
                    ctx.move_to_top(windows_layer);
                    overlay = ui.new_child(egui::UiBuilder::new().layer_id(windows_layer));
                    &mut overlay
                } else {
                    ui
                };
                let bar = ui.max_rect();
                ui.painter().rect_filled(bar, 0.0, fill);
                let padding = 8.0;
                let (left, right, caption) = match self {
                    Self::Mac => (78.0 / scale, 0.0, project),
                    Self::Windows => (0.0, 3.0 * caption_width, title),
                    Self::Native => unreachable!(),
                };
                let header = Rect::from_min_max(
                    pos2(bar.left() + left, bar.top()),
                    pos2(bar.right() - right, bar.bottom()),
                );
                let response = ui.interact(
                    header,
                    Id::new(("window-drag", ctx.viewport_id())),
                    Sense::CLICK | Sense::DRAG,
                );
                if response.double_clicked_by(PointerButton::Primary) {
                    match self {
                        Self::Mac => zoom_macos(),
                        Self::Windows => {
                            if let Some(maximized) = maximized {
                                ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                            }
                        }
                        Self::Native => unreachable!(),
                    }
                } else if response.drag_started_by(PointerButton::Primary) {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }

                if header.width() > padding * 2.0 {
                    let width = ui
                        .painter()
                        .layout_no_wrap(caption.to_owned(), FontId::proportional(13.0), text_color)
                        .size()
                        .x
                        .min(header.width() - padding * 2.0);
                    let left_center = header.left() + padding + width / 2.0;
                    let right_center = header.right() - padding - width / 2.0;
                    let center = bar.center().x.max(left_center).min(right_center);
                    ui.put(
                        Rect::from_center_size(pos2(center, bar.center().y), vec2(width, height)),
                        Label::new(egui::RichText::new(caption).size(13.0))
                            .truncate()
                            .selectable(false),
                    )
                    .on_hover_text(caption);
                }
                if self == Self::Windows {
                    let zoom_label = if maximized == Some(true) {
                        "Restore window"
                    } else {
                        "Maximize window"
                    };
                    for (index, (label, command)) in [
                        ("Minimize window", Some(ViewportCommand::Minimized(true))),
                        (
                            zoom_label,
                            maximized.map(|maximized| ViewportCommand::Maximized(!maximized)),
                        ),
                        ("Close window", Some(ViewportCommand::Close)),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let label = language.text(label);
                        let rect = Rect::from_min_size(
                            header.right_top() + vec2(index as f32 * caption_width, 0.0),
                            vec2(caption_width, height),
                        );
                        let response = ui
                            .scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                                ui.add_enabled_ui(command.is_some(), |ui| {
                                    ui.put(rect, Button::new("").frame_when_inactive(false))
                                })
                                .inner
                            })
                            .inner
                            .on_hover_text(label);
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                command.is_some(),
                                label,
                            )
                        });
                        draw_caption_icon(ui, &response, command.as_ref(), scale);
                        if response.clicked()
                            && let Some(command) = command
                        {
                            ctx.send_viewport_cmd(command);
                        }
                    }
                }
            });

        if self == Self::Windows && maximized == Some(false) {
            resize_edges(ctx, 5.0 / scale, windows_layer);
        }
    }
}

fn title_height(ctx: &Context) -> f32 {
    32.0_f32.max(32.0 / ctx.zoom_factor())
}

fn draw_caption_icon(
    ui: &egui::Ui,
    response: &egui::Response,
    command: Option<&ViewportCommand>,
    scale: f32,
) {
    let painter = ui.painter();
    let mut stroke = ui.style().interact(response).fg_stroke;
    stroke.width = 1.0 / scale;
    let center = response.rect.center();
    let icon = Rect::from_center_size(center, vec2(10.0, 10.0) / scale);
    match command {
        Some(ViewportCommand::Minimized(_)) => {
            painter.hline(icon.x_range(), center.y, stroke);
        }
        Some(ViewportCommand::Close) => {
            painter.line_segment([icon.left_top(), icon.right_bottom()], stroke);
            painter.line_segment([icon.right_top(), icon.left_bottom()], stroke);
        }
        Some(ViewportCommand::Maximized(false)) => {
            let front = Rect::from_min_max(
                icon.min + vec2(0.0, 2.0 / scale),
                icon.max - vec2(2.0 / scale, 0.0),
            );
            let back_corner = icon.right_top();
            painter.rect_stroke(front, 0.0, stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [pos2(front.left() + 2.0 / scale, back_corner.y), back_corner],
                stroke,
            );
            painter.line_segment(
                [
                    back_corner,
                    pos2(back_corner.x, front.bottom() - 2.0 / scale),
                ],
                stroke,
            );
        }
        _ => {
            painter.rect_stroke(icon, 0.0, stroke, egui::StrokeKind::Inside);
        }
    }
}

fn resize_edges(ctx: &Context, width: f32, chrome_layer: LayerId) {
    use ResizeDirection::{East, North, NorthEast, NorthWest, South, SouthEast, SouthWest, West};

    let rect = ctx.viewport_rect();
    let min = rect.min;
    let size = rect.size();
    for (name, origin, extent, direction, start_corner, end_corner) in [
        ("top", min, vec2(size.x, width), North, NorthWest, NorthEast),
        (
            "bottom",
            min + vec2(0.0, size.y - width),
            vec2(size.x, width),
            South,
            SouthWest,
            SouthEast,
        ),
        (
            "left",
            min + vec2(0.0, width),
            vec2(width, size.y - 2.0 * width),
            West,
            NorthWest,
            SouthWest,
        ),
        (
            "right",
            min + vec2(size.x - width, width),
            vec2(width, size.y - 2.0 * width),
            East,
            NorthEast,
            SouthEast,
        ),
    ] {
        let area = egui::Area::new(Id::new(("window-resize", ctx.viewport_id(), name)))
            .order(chrome_layer.order)
            .fixed_pos(origin)
            .constrain(false)
            .sense(Sense::hover());
        ctx.set_sublayer(chrome_layer, area.layer());
        area.show(ctx, |ui| {
            let (_, response) = ui.allocate_exact_size(extent, Sense::DRAG);
            if let Some(pos) = response
                .interact_pointer_pos()
                .or_else(|| response.hover_pos())
            {
                let (offset, length) = match direction {
                    North | South => (pos.x - min.x, size.x),
                    _ => (pos.y - min.y, size.y),
                };
                let edge = if offset < width * 2.0 {
                    start_corner
                } else if offset > length - width * 2.0 {
                    end_corner
                } else {
                    direction
                };
                use egui::CursorIcon;
                response.clone().on_hover_cursor(match edge {
                    North | South => CursorIcon::ResizeVertical,
                    East | West => CursorIcon::ResizeHorizontal,
                    NorthEast | SouthWest => CursorIcon::ResizeNeSw,
                    NorthWest | SouthEast => CursorIcon::ResizeNwSe,
                });
                if response.drag_started_by(PointerButton::Primary) {
                    ctx.send_viewport_cmd(ViewportCommand::BeginResize(edge));
                }
            }
        });
    }
}

/// The project only: unsaved changes are not part of the title (MainWindow.Files.cs 160-169).
pub(super) fn native_title(project: &str) -> String {
    format!("NDMS — {project}")
}

pub(super) fn mac_zoom(_ctx: &Context) {
    #[cfg(target_os = "macos")]
    if let Some(mtm) = objc2::MainThreadMarker::new()
        && let Some(window) = objc2_app_kit::NSApplication::sharedApplication(mtm).keyWindow()
        && _ctx.input(|input| {
            input.focused
                && input.viewport().title.as_deref() == Some(window.title().to_string().as_str())
        })
    {
        // Egui deliberately does not query the live zoom state on macOS.
        window.performZoom(None);
    }
}

#[cfg(test)]
mod tests;
