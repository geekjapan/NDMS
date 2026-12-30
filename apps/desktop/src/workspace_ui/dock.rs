// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    Button, Context, CursorIcon, Id, PointerButton, Rect, Sense, StrokeKind, Ui, WidgetInfo,
    WidgetType, pos2, vec2,
};
use serde::{Deserialize, Serialize};

use crate::editor::ClipPanelSide;

pub(super) const MAIN_HEIGHT: f32 = 170.0;
/// The least that Nota leaves above a docked Mixer (MainWindow.axaml:517).
pub(super) const LEAST_MAIN_HEIGHT: f32 = 120.0;
pub(super) const DETAIL_MAIN_HEIGHT: f32 = 224.0;
/// A bottom panel that still shows its first rows.
pub(super) const SHORT_DETAIL: f32 = 178.0;
/// BodyLayout.cs 25-26 and 146.
const BROWSER_WIDTH: f32 = 344.0;
pub(super) const LEAST_BROWSER: f32 = 160.0;
const MOST_BROWSER: f32 = 480.0;
pub(super) const MIXER_HEADER: f32 = 32.;
pub(super) const WINDOW_HEADER: f32 = 36.;

pub(super) fn mixer_grip(ctx: &Context) -> i8 {
    ctx.style().interaction.resize_grab_radius_side.ceil() as i8
}

pub(super) fn mixer_heights(ctx: &Context) -> crate::mixer::Heights {
    let mut heights = crate::mixer::heights(ctx, ctx.viewport_id());
    let chrome = MIXER_HEADER + 1. + 5. + ctx.style().spacing.item_spacing.y;
    heights.minimum += chrome;
    heights.natural += chrome;
    heights
}

/// The least that the main view and a bottom panel of this least height need under the
/// transport while the Mixer is docked between them.
pub(super) fn beside_mixer(detail: f32) -> f32 {
    (DETAIL_MAIN_HEIGHT + SHORT_DETAIL).max(LEAST_MAIN_HEIGHT + detail)
}

// The initial viewport in main.rs uses 940 x 620. Grow its lower limit only
// while a docked mixer needs the extra space, and reset it when the mixer folds.
pub(super) fn fit_main_window(ctx: &Context, mixer: bool, detail: Option<f32>) {
    let minimum = if mixer {
        let chrome = ctx.content_rect().height() - ctx.available_rect().height();
        let other = detail.map_or(MAIN_HEIGHT, beside_mixer);
        (chrome + other + mixer_grip(ctx) as f32 + mixer_heights(ctx).minimum)
            .ceil()
            .max(620.)
    } else {
        620.
    };
    // Viewport commands take logical points. Reissue after a scale change even
    // when measurement in points was unchanged.
    let id = Id::new("main-window-mixer-minimum");
    let limit = (minimum, ctx.pixels_per_point());
    let changed = ctx.data_mut(|data| {
        if data.get_temp::<(f32, f32)>(id) == Some(limit) {
            return false;
        }
        data.insert_temp(id, limit);
        true
    });
    if changed {
        ctx.send_viewport_cmd(eframe::egui::ViewportCommand::MinInnerSize(vec2(
            940., minimum,
        )));
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum BrowserSide {
    #[default]
    Left,
    Right,
}

#[derive(Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum TrackHeadersSide {
    #[default]
    Left,
    Right,
}

#[derive(Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum DetailPlacement {
    Center,
    #[default]
    Bottom,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Placement {
    pub(crate) browser: BrowserSide,
    pub(crate) clip_panel: ClipPanelSide,
    pub(crate) detail: DetailPlacement,
    pub(crate) track_headers: TrackHeadersSide,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Sizes {
    pub(super) browser: Option<f32>,
    pub(super) mixer: Option<f32>,
    pub(crate) mixer_hidden: bool,
    pub(crate) mixer_floating: bool,
    pub(super) clip: Option<f32>,
    pub(super) devices_xl: Option<f32>,
    pub(super) scripts_split: Option<f32>,
    pub(super) assistant_shown: bool,
    pub(crate) scripts_shown: bool,
    pub(super) right_dock: Option<f32>,
}

impl Default for Sizes {
    fn default() -> Self {
        Self {
            browser: None,
            mixer: None,
            // Nota opens without its mixer until it was shown once (Settings.cs:143).
            mixer_hidden: true,
            mixer_floating: false,
            clip: None,
            devices_xl: None,
            scripts_split: None,
            assistant_shown: false,
            scripts_shown: false,
            right_dock: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Edge {
    Browser(BrowserSide),
    RightDock { scripts: bool },
    Mixer(crate::mixer::Heights),
    Clip(super::detail::Tab, bool),
    DevicesXl,
}

impl Edge {
    pub(super) fn size(self, ctx: &Context, preferred: &mut Option<f32>, cap: f32) -> f32 {
        let rect = ctx.available_rect();
        let (default, min, max) = match self {
            Self::Browser(_) => (BROWSER_WIDTH, LEAST_BROWSER, cap.min(MOST_BROWSER)),
            Self::RightDock { scripts } => {
                (360.0, if scripts { 320.0 } else { 280.0 }, cap.min(560.0))
            }
            Self::Mixer(heights) => {
                if preferred.is_some_and(|height| !height.is_finite() || height <= 0.) {
                    *preferred = None;
                }
                (
                    heights.natural.min(rect.height() / 2.),
                    heights.minimum,
                    cap,
                )
            }
            Self::Clip(tab, midi) => (tab.default_height(), tab.least_height(midi), cap),
            Self::DevicesXl => (
                crate::devices_editor::DeviceEditor::XL_DOCK_HEIGHT,
                super::detail::LEAST_XL_HEIGHT,
                cap,
            ),
        };
        let max = max.max(0.0);
        let fit = |size: f32| size.clamp(min.min(max), max);
        if let Some(response) = ctx.read_response(self.id()) {
            if super::pointer_double_click(&response)
                || (response.clicked() && !response.clicked_by(PointerButton::Primary))
            {
                *preferred = None;
            } else if response.dragged_by(PointerButton::Primary)
                && let Some(pointer) = response.interact_pointer_pos()
            {
                *preferred = Some(fit(match self {
                    Self::Browser(BrowserSide::Left) => pointer.x - rect.left(),
                    Self::Browser(BrowserSide::Right) | Self::RightDock { .. } => {
                        rect.right() - pointer.x
                    }
                    Self::Mixer(_) | Self::Clip(..) | Self::DevicesXl => rect.bottom() - pointer.y,
                }));
            }
        }
        fit(preferred
            .filter(|value| value.is_finite())
            .unwrap_or(default))
    }

    fn id(self) -> Id {
        Id::new(match self {
            Self::Browser(BrowserSide::Left) => "resize-browser-left",
            Self::Browser(BrowserSide::Right) => "resize-browser-right",
            Self::RightDock { .. } => "resize-scripts-assistant-dock",
            Self::Mixer(_) => "resize-mixer-dock",
            Self::Clip(..) => "resize-clip-dock",
            Self::DevicesXl => "resize-devices-xl-dock",
        })
    }

    pub(super) fn show(self, ui: &Ui, mut rect: Rect, size: f32, label: &str) {
        let radius = ui.style().interaction.resize_grab_radius_side;
        let (cursor, horizontal) = match self {
            Self::Browser(BrowserSide::Left) => {
                rect.min.x += size - radius;
                rect.max.x = rect.min.x + radius * 2.0;
                (CursorIcon::ResizeHorizontal, false)
            }
            Self::Browser(BrowserSide::Right) | Self::RightDock { .. } => {
                rect.max.x -= size - radius;
                rect.min.x = rect.max.x - radius * 2.0;
                (CursorIcon::ResizeHorizontal, false)
            }
            Self::Mixer(_) | Self::Clip(..) | Self::DevicesXl => {
                rect.max.y -= size - radius;
                rect.min.y = rect.max.y - radius * 2.0;
                (CursorIcon::ResizeVertical, true)
            }
        };
        let response = ui
            .interact(rect, self.id(), Sense::click_and_drag())
            .on_hover_cursor(cursor)
            .on_hover_text(label);
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, response.enabled(), label));
        if response.hovered() || response.dragged() || response.has_focus() {
            let stroke = ui.visuals().widgets.active.fg_stroke;
            let painter = ui.painter();
            if horizontal {
                painter.hline(rect.x_range(), rect.center().y + 0.5, stroke);
            } else {
                let inset = if matches!(self, Self::Browser(BrowserSide::Left)) {
                    -0.5
                } else {
                    0.5
                };
                painter.vline(rect.center().x + inset, rect.y_range(), stroke);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewBlock {
    Browser,
    Detail,
    TrackHeaders,
}

fn choice_row<T: Copy + Eq>(
    ui: &mut Ui,
    label: &str,
    value: &mut T,
    choices: [(T, &str, Option<&str>); 2],
) -> eframe::egui::InnerResponse<bool> {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().interact_size.y = if choices[0].2.is_some() { 40.0 } else { 30.0 };
        let label = ui.label(label);
        let cards = choices.map(|(option, name, hint)| {
            let selected = *value == option;
            let text = hint.map_or_else(|| name.to_owned(), |hint| format!("{name}\n{hint}"));
            let card = ui
                .add(Button::selectable(selected, text).min_size(vec2(112.0, 0.0)))
                .labelled_by(label.id);
            card.widget_info(|| {
                WidgetInfo::selected(WidgetType::RadioButton, card.enabled(), selected, name)
            });
            if let Some(hint) = hint {
                ui.ctx()
                    .accesskit_node_builder(card.id, |node| node.set_description(hint));
            }
            if card.gained_focus() {
                card.scroll_to_me(None);
            }
            card
        });
        if let Some(index) = crate::theme::move_card_focus(&cards, true)
            .or_else(|| cards.iter().position(|card| card.clicked()))
        {
            *value = choices[index].0;
        }
        cards.iter().any(|card| card.has_focus())
    })
}

impl Placement {
    pub(crate) fn show(&mut self, ui: &mut Ui, translation: &crate::settings::Translation) {
        let tr = |label| translation.text(label);
        let (_, preview) = ui.allocate_space(vec2(ui.available_width(), 120.0));
        let response = ui.interact(preview, ui.id().with("layout-preview"), Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Panel, true, tr("Layout preview")));
        let left = tr("Left");
        let right = tr("Right");
        let browser = choice_row(
            ui,
            tr("Browser"),
            &mut self.browser,
            [
                (BrowserSide::Left, left, None),
                (BrowserSide::Right, right, None),
            ],
        );
        let detail = choice_row(
            ui,
            tr("Detail panel"),
            &mut self.detail,
            [
                (
                    DetailPlacement::Bottom,
                    tr("Bottom"),
                    Some(tr("Full width")),
                ),
                (
                    DetailPlacement::Center,
                    tr("Center"),
                    Some(tr("Under the main view")),
                ),
            ],
        );
        let headers = choice_row(
            ui,
            tr("Track headers"),
            &mut self.track_headers,
            [
                (TrackHeadersSide::Left, left, None),
                (TrackHeadersSide::Right, right, None),
            ],
        );
        let editor = choice_row(
            ui,
            tr("Clip editor panel"),
            &mut self.clip_panel,
            [
                (ClipPanelSide::Left, left, None),
                (ClipPanelSide::Right, right, None),
            ],
        );
        let rows = [
            (browser, PreviewBlock::Browser),
            (detail, PreviewBlock::Detail),
            (headers, PreviewBlock::TrackHeaders),
            (editor, PreviewBlock::Detail),
        ];
        let hovered = rows
            .iter()
            .position(|(row, _)| row.response.contains_pointer());
        let focused = rows.iter().position(|(row, _)| row.inner);
        let active = ui.data_mut(|data| {
            let last = data.get_temp_mut_or_default::<[Option<usize>; 3]>(response.id);
            let [old_hover, old_focus, previous] = *last;
            let active = if focused.is_some() && focused != old_focus {
                focused
            } else if hovered.is_some() && hovered != old_hover {
                hovered
            } else {
                previous
                    .filter(|&row| Some(row) == focused || Some(row) == hovered)
                    .or(focused)
                    .or(hovered)
            };
            *last = [hovered, focused, active];
            active
        });
        let highlight = active.map_or(PreviewBlock::Detail, |index| rows[index].1);
        self.preview(ui, preview, highlight);
    }

    fn preview(&self, ui: &Ui, frame: Rect, highlight: PreviewBlock) {
        let painter = ui.painter_at(frame);
        let visuals = ui.visuals();
        let edge = visuals.widgets.noninteractive.bg_stroke;
        painter.rect(
            frame,
            6.0,
            visuals.extreme_bg_color,
            edge,
            StrokeKind::Inside,
        );
        let body = frame.shrink(8.0);
        let gap = 3.0;
        let split_y = body.bottom() - body.height() * 0.3;
        let browser_width = body.width() * 0.22;
        let mut main = body;
        main.max.y = split_y - gap;
        let mut browser = main;
        if self.browser == BrowserSide::Left {
            browser.max.x = body.left() + browser_width;
            main.min.x = browser.right() + gap;
        } else {
            browser.min.x = body.right() - browser_width;
            main.max.x = browser.left() - gap;
        }
        let detail = if self.detail == DetailPlacement::Bottom {
            Rect::from_min_max(pos2(body.left(), split_y), body.max)
        } else {
            browser.max.y = body.bottom();
            Rect::from_min_max(
                pos2(main.left(), split_y),
                pos2(main.right(), body.bottom()),
            )
        };
        let mut headers = main.shrink(3.0);
        let header_width = headers.width() * 0.22;
        match self.track_headers {
            TrackHeadersSide::Left => headers.max.x = headers.left() + header_width,
            TrackHeadersSide::Right => headers.min.x = headers.right() - header_width,
        }
        let mut editor = detail.shrink(3.0);
        let editor_width = editor.width() * 0.22;
        if self.clip_panel == ClipPanelSide::Left {
            editor.max.x = editor.left() + editor_width;
        } else {
            editor.min.x = editor.right() - editor_width;
        }
        let tile = |rect, lit| {
            let (fill, stroke) = if lit {
                (visuals.selection.bg_fill, visuals.selection.stroke)
            } else {
                (visuals.faint_bg_color, edge)
            };
            painter.rect(rect, 2.0, fill, stroke, StrokeKind::Inside);
        };
        tile(main, false);
        tile(browser, highlight == PreviewBlock::Browser);
        tile(detail, highlight == PreviewBlock::Detail);
        tile(headers, highlight == PreviewBlock::TrackHeaders);
        tile(editor, false);
    }
}

#[cfg(test)]
#[path = "dock_tests.rs"]
mod tests;
