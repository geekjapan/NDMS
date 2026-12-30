// SPDX-License-Identifier: AGPL-3.0-only
// Section layout follows Nota's ClipEditor/PanelSections.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use eframe::egui::{self, Align, Rect, Ui, WidgetInfo, WidgetType};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum Side {
    #[default]
    Left,
    Right,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub(super) midi: Panel,
    pub(crate) track_mode: bool,
    pub(super) articulation_colours: bool,
    pub(super) hear: bool,
    pub(super) wheel_quarters: u8,
    pub(super) expand_notes: bool,
    pub(super) quantize_step: usize,
    pub(super) quantize_triplet: bool,
    pub(super) quantize_strength: u8,
    pub(super) audio: Panel,
    pub(super) split_channels: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            midi: Panel::new(Section::Notes),
            track_mode: false,
            articulation_colours: false,
            hear: true,
            wheel_quarters: 4,
            expand_notes: false,
            quantize_step: 1,
            quantize_triplet: false,
            quantize_strength: 80,
            audio: Panel::new(Section::Clip),
            split_channels: false,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Panel {
    pub(super) shown: bool,
    pub(super) picked: Section,
    #[serde(skip)]
    passing: Option<Section>,
}

impl Panel {
    fn new(picked: Section) -> Self {
        Self {
            shown: true,
            picked,
            passing: None,
        }
    }

    pub(super) fn pick(&mut self, section: Section) {
        if section.envelope() || section == Section::Adsr {
            self.passing = Some(section);
        } else {
            self.passing = None;
            self.picked = section;
        }
    }

    pub(super) fn adsr_selected(self) -> bool {
        self.shown && self.passing.unwrap_or(self.picked) == Section::Adsr
    }

    pub(super) fn lead(&mut self, section: Option<Section>) {
        if self.picked == Section::Adsr {
            self.picked = Section::Clip;
        }
        self.passing = section;
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub(super) enum Section {
    Clip,
    Notes,
    Scale,
    Display,
    Generate,
    Playback,
    Warp,
    Adsr,
    EnvelopePoints,
    EnvelopeTransform,
    EnvelopeShapes,
    EnvelopeCleanUp,
    #[serde(other)]
    Unknown,
}

impl Section {
    fn envelope(self) -> bool {
        matches!(
            self,
            Self::EnvelopePoints
                | Self::EnvelopeTransform
                | Self::EnvelopeShapes
                | Self::EnvelopeCleanUp
        )
    }

    pub(super) fn heading(self, ui: &mut Ui, detail: &str) {
        ui.horizontal(|ui| {
            ui.strong(self.name());
            ui.add(egui::Label::new(super::secondary(detail)).truncate())
                .on_hover_text(detail);
        });
    }

    fn name(self) -> &'static str {
        match self {
            Self::Clip => "Clip",
            Self::Notes => "Notes",
            Self::Scale => "Scale",
            Self::Display => "Display",
            Self::Generate => "Generate",
            Self::Playback => "Playback",
            Self::Warp => "Warp",
            Self::Adsr => "ADSR",
            Self::EnvelopePoints => "Points",
            Self::EnvelopeTransform => "Transform",
            Self::EnvelopeShapes => "Shapes",
            Self::EnvelopeCleanUp => "Clean up",
            Self::Unknown => unreachable!(),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Clip => "▣",
            Self::Notes => "♪",
            Self::Scale => "♯",
            Self::Display => "◉",
            Self::Generate => "✦",
            Self::Playback => "▶",
            Self::Warp => "↔",
            Self::Adsr => "∿",
            Self::EnvelopePoints => "●",
            Self::EnvelopeTransform => "↕",
            Self::EnvelopeShapes => "∧",
            Self::EnvelopeCleanUp => "⊝",
            Self::Unknown => unreachable!(),
        }
    }
}

fn row_height(ui: &Ui) -> f32 {
    ui.spacing().interact_size.y + ui.spacing().item_spacing.y
}

pub(super) fn fits(ui: &Ui, rows: f32) -> bool {
    ui.available_height() >= rows * row_height(ui)
}

pub(super) fn more(ui: &mut Ui, rows: f32, body: impl FnOnce(&mut Ui)) {
    if fits(ui, rows) {
        body(ui);
    } else {
        let height = ui.ctx().content_rect().height() * 0.7;
        ui.menu_button(loc("More…"), |ui| {
            egui::ScrollArea::vertical()
                .max_height(height)
                .show(ui, body);
        });
    }
}

pub(super) fn more_menu(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    let height = (ui.ctx().content_rect().height() * 0.7).min(320.0);
    let button = ui.button(loc("More…"));
    egui::Popup::menu(&button)
        .align(egui::RectAlign::TOP_START)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            egui::ScrollArea::vertical()
                .max_height(height)
                // Keep the note rows inside the popup when either scope list expands.
                .min_scrolled_height(height)
                .auto_shrink([true, false])
                .show(ui, body);
        });
}

pub(super) fn show(
    ui: &mut Ui,
    side: Side,
    panel: &mut Panel,
    sections: &[(Section, f32)],
    default: Section,
    mut body: impl FnMut(&mut Ui, Section, bool),
) -> Rect {
    let mut canvas = ui.available_rect_before_wrap();
    if !panel.shown {
        return canvas;
    }
    let width = (canvas.width() * 0.42).min(240.0);
    let mut bounds = canvas;
    match side {
        Side::Left => {
            bounds.max.x = bounds.left() + width;
            canvas.min.x = bounds.right() + 4.0;
        }
        Side::Right => {
            bounds.min.x = bounds.right() - width;
            canvas.max.x = bounds.left() - 4.0;
        }
    }
    let clip = ui.clip_rect().intersect(bounds);
    ui.painter()
        .rect_filled(bounds, 0.0, ui.visuals().panel_fill);
    let id = ui.make_persistent_id("clip-editor-side-panel");
    let mut panel_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(bounds.shrink(3.0)),
    );
    panel_ui.set_clip_rect(clip);
    let ui = &mut panel_ui;
    let mut picked = sections
        .iter()
        .position(|(section, _)| *section == panel.passing.unwrap_or(panel.picked))
        .unwrap_or_else(|| {
            sections
                .iter()
                .position(|(section, _)| *section == default)
                .unwrap()
        });
    let bounds = ui.available_rect_before_wrap();
    let mut rail = bounds;
    let mut contents = bounds;
    match side {
        Side::Left => {
            rail.max.x = bounds.left() + 25.0;
            contents.min.x = rail.right() + 5.0;
        }
        Side::Right => {
            rail.min.x = bounds.right() - 25.0;
            contents.max.x = rail.left() - 5.0;
        }
    }
    let mut rail_ui = ui.new_child(egui::UiBuilder::new().id_salt("rail").max_rect(rail));
    let height = ((rail.height() + 1.0) / sections.len() as f32 - 1.0).clamp(18.0, 24.0);
    let spacing = rail_ui.spacing_mut();
    spacing.item_spacing.y = 1.0;
    spacing.interact_size = egui::vec2(25.0, height);
    spacing.button_padding = egui::vec2(2.0, 1.0);
    let mut buttons = |rail_ui: &mut Ui| {
        for (index, &(section, _)) in sections.iter().enumerate() {
            let response = rail_ui
                .add_sized(
                    [25.0, height],
                    egui::Button::selectable(index == picked, section.icon()),
                )
                .on_hover_text(section.name());
            response.widget_info(|| {
                WidgetInfo::selected(
                    WidgetType::SelectableLabel,
                    true,
                    index == picked,
                    section.name(),
                )
            });
            if response.clicked() {
                picked = index;
                panel.pick(section);
            }
        }
    };
    if sections.len() as f32 * (height + 1.0) > rail.height() + 1.0 {
        egui::ScrollArea::vertical()
            .max_height(rail.height().max(0.0))
            .show(&mut rail_ui, buttons);
    } else {
        buttons(&mut rail_ui);
    }

    let mut contents_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("sections")
            .max_rect(contents)
            .layout(egui::Layout::top_down(Align::Min)),
    );
    contents_ui.set_clip_rect(contents.intersect(ui.clip_rect()));
    contents_ui.set_width(contents.width());
    let spacing = contents_ui.spacing_mut();
    spacing.interact_size.y = 22.0;
    spacing.item_spacing.y = 4.0;
    let row = row_height(&contents_ui);
    let mut remaining = contents.height() - sections[picked].1 * row;
    let mut first = picked;
    let mut last = picked;
    for &(_, rows) in &sections[picked + 1..] {
        let height = rows * row;
        if height > remaining {
            break;
        }
        remaining -= height;
        last += 1;
    }
    for &(_, rows) in sections[..picked].iter().rev() {
        let height = rows * row;
        if height > remaining {
            break;
        }
        remaining -= height;
        first -= 1;
    }
    for (index, &(section, _)) in sections.iter().enumerate().take(last + 1).skip(first) {
        contents_ui.push_id(section.name(), |ui| {
            if !section.envelope() || section == Section::EnvelopeTransform {
                ui.strong(section.name());
            }
            body(ui, section, index == picked);
        });
    }
    canvas
}

pub(super) fn canvas(ui: &mut Ui, bounds: Rect) -> Ui {
    let clip =
        Rect::from_x_y_ranges(bounds.x_range(), ui.clip_rect().y_range()).intersect(ui.clip_rect());
    ui.advance_cursor_after_rect(bounds);
    let mut canvas = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("clip-canvas")
            .max_rect(bounds),
    );
    canvas.set_clip_rect(clip);
    canvas
}
