// SPDX-License-Identifier: AGPL-3.0-only
// Detail tabs adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{Button, Rect, StrokeKind, Ui, WidgetInfo, WidgetType, vec2};

use crate::settings::Translation;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Tab {
    Devices,
    Pattern,
    Clip,
}

/// The size of the panel in its own window (DetailWindow.cs).
pub(crate) const WINDOW: [f32; 2] = [900., 760.];
pub(crate) const LEAST_WINDOW: [f32; 2] = [520., 400.];
/// Two insets and one device card (DeviceChainView.Xl.cs 112-115).
pub(super) const CHAIN_HEIGHT: f32 = 272.;
/// The device cards with the least XL panel, 180 (DeviceChainView.Xl.cs 41-43).
pub(super) const LEAST_XL_HEIGHT: f32 = 485.;
/// The tab row above the chain and its line.
pub(super) const DEVICES_HEADER: f32 = 33.;

impl Tab {
    /// The piano roll needs its toolbar, lanes and a few rows of notes
    /// (MainWindow.Detail.cs 145-148).
    pub(super) fn least_height(self, midi: bool) -> f32 {
        if self == Self::Clip && midi {
            300.0
        } else {
            120.0
        }
    }

    pub(super) fn default_height(self) -> f32 {
        match self {
            Self::Devices => 305.0,
            Self::Pattern => 260.0,
            Self::Clip => 380.0,
        }
    }

    pub(super) fn show(
        self,
        ui: &mut Ui,
        translation: &Translation,
        text: bool,
        midi: bool,
        clip_available: bool,
    ) -> Self {
        let mut next = self;
        for (tab, label) in [
            (Self::Devices, "Devices"),
            (Self::Pattern, "Pattern"),
            (Self::Clip, "Clip"),
        ] {
            if tab == Self::Pattern && !midi {
                continue;
            }
            let caption = translation.text(label);
            let selected = self == tab;
            let response = ui
                .add_enabled(
                    tab == Self::Devices || clip_available,
                    Button::selectable(selected, if text { caption } else { "" })
                        .min_size(vec2(32.0, 24.0)),
                )
                .on_hover_text(caption);
            response.widget_info(|| {
                WidgetInfo::selected(
                    WidgetType::SelectableLabel,
                    response.enabled(),
                    selected,
                    caption,
                )
            });
            if !text {
                let mut stroke = ui
                    .style()
                    .interact_selectable(&response, selected)
                    .fg_stroke;
                if !response.enabled() {
                    stroke.color = ui.visuals().disable(stroke.color);
                }
                let icon = Rect::from_center_size(response.rect.center(), vec2(14.0, 12.0));
                let painter = ui.painter();
                match tab {
                    Self::Devices => {
                        painter.rect_stroke(icon, 2.0, stroke, StrokeKind::Inside);
                        painter.circle_filled(icon.center() - vec2(3.0, 0.0), 1.5, stroke.color);
                        painter.circle_filled(icon.center() + vec2(3.0, 0.0), 1.5, stroke.color);
                    }
                    Self::Pattern => {
                        for x in [-4.0, 0.0, 4.0] {
                            for y in [-3.0, 2.0] {
                                painter.rect_filled(
                                    Rect::from_center_size(
                                        icon.center() + vec2(x, y),
                                        vec2(3.0, 3.0),
                                    ),
                                    0.5,
                                    stroke.color,
                                );
                            }
                        }
                    }
                    Self::Clip => {
                        painter.rect_stroke(icon, 2.0, stroke, StrokeKind::Inside);
                        painter.hline(
                            (icon.left() + 2.0)..=(icon.right() - 2.0),
                            icon.top() + 4.0,
                            stroke,
                        );
                    }
                }
            }
            if response.clicked() {
                next = tab;
            }
        }
        next
    }
}
