// SPDX-License-Identifier: AGPL-3.0-only
// Controller lane layout adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use std::collections::BTreeMap;

use eframe::egui::{
    Align, Align2, ComboBox, CursorIcon, Key, Modifiers, PointerButton, ScrollArea, Sense, Stroke,
    Ui, WidgetInfo, WidgetType, pos2, scroll_area::ScrollSource, vec2,
};
use ndms_session::Command;

pub(in crate::editor) mod gesture;
use gesture::{Controls, LineShape};
use serde::{Deserialize, Serialize};

use super::super::{SelectedClip, source_cursor, source_length};
use super::{GREEN, Graph, Lanes, MUTED, Plot, Point, SUBTLE, array, numeric, point};

const MIN_HEIGHT: f32 = 48.0;
const DEFAULT_HEIGHT: f32 = 112.0;
const MAX_HEIGHT: f32 = 480.0;
const FOLD_BELOW: f32 = MIN_HEIGHT - 30.0;
pub(super) const COMMON: [u16; 6] = [64, 1, 128, 129, 11, 2];

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    controllers: Vec<u16>,
    heights: BTreeMap<u16, f32>,
    pub(in crate::editor) roll_open: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            controllers: vec![74],
            heights: BTreeMap::new(),
            roll_open: false,
        }
    }
}

impl Preferences {
    pub(crate) fn normalize(&mut self) {
        let mut seen = [false; 130];
        self.controllers
            .retain(|&cc| valid(cc) && !std::mem::replace(&mut seen[cc as usize], true));
        self.heights.retain(|cc, height| {
            if !valid(*cc) || !height.is_finite() {
                return false;
            }
            *height = height.clamp(MIN_HEIGHT, MAX_HEIGHT);
            true
        });
    }

    /// Ensure `cc` is listed in the controller lanes and show the lanes area below the roll.
    pub(in crate::editor) fn show_controller(&mut self, cc: u16) {
        if valid(cc) && !self.controllers.contains(&cc) {
            self.controllers.push(cc);
        }
        self.roll_open = true;
    }
}

#[derive(Clone, Copy)]
pub(super) struct Resize {
    controller: u16,
    origin: f32,
    height: f32,
}

#[derive(Clone, Copy)]
pub(in crate::editor) struct TimeView {
    pub first: f64,
    pub zoom: f64,
    pub gutter: f32,
    pub scroll_height: f32,
}

impl Lanes {
    pub(super) fn line_shapes(&mut self, ui: &mut Ui) {
        for (shape, label) in [
            (LineShape::Line, "Line"),
            (LineShape::Curve, "Curve"),
            (LineShape::Steps, "Steps"),
        ] {
            ui.selectable_value(&mut self.cc_line_shape, shape, label);
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared MIDI lane layout and editing inputs"
    )]
    pub(in crate::editor) fn controllers(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        preferences: &mut Preferences,
        view: Option<TimeView>,
        mut controls: Controls<'_>,
        position: f64,
        out: &mut Vec<Command>,
    ) {
        let mut existing = array(&target.data["controllers"])
            .iter()
            .filter_map(controller_id)
            .collect::<Vec<_>>();
        existing.sort_unstable();
        existing.dedup();
        let choices = existing
            .iter()
            .copied()
            .chain(COMMON.into_iter().filter(|cc| !existing.contains(cc)));
        let available = choices
            .clone()
            .chain((0..128).filter(|cc| valid(*cc)))
            .find(|cc| !preferences.controllers.contains(cc));

        let mut add = false;
        ui.horizontal(|ui| {
            add = ui
                .add_enabled(
                    available.is_some(),
                    eframe::egui::Button::new(loc("+ lane")),
                )
                .on_hover_text(loc("Add controller lane"))
                .clicked();
        });
        if controls.tool == crate::editor::tools::Tool::Line {
            ui.horizontal(|ui| self.line_shapes(ui));
            controls.shape = self.cc_line_shape;
        }
        if add && let Some(cc) = available {
            preferences.controllers.push(cc);
        }

        let height = (ui.available_height() - view.map_or(0., |view| view.scroll_height)).max(0.0);
        let mut fold = false;
        ScrollArea::vertical()
            .id_salt(if view.is_some() {
                "piano-cc"
            } else {
                "expression-cc"
            })
            .max_height(height)
            .min_scrolled_height(0.0)
            .scroll_source(ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL)
            .show(ui, |ui| {
                let mut changes = None;
                for (index, &cc) in preferences.controllers.iter().enumerate() {
                    ui.push_id(cc, |ui| {
                        // Keep the selector below the resize grip reachable in a short dock.
                        if height < ui.spacing().interact_size.y + ui.spacing().item_spacing.y + 6.0
                        {
                            ui.spacing_mut().item_spacing.y = 2.0;
                        }
                        let (height, folded) = resize_height(
                            ui,
                            cc,
                            &mut self.controller_resize,
                            &mut preferences.heights,
                            view.is_some() && index == 0,
                        );
                        fold |= folded;
                        let mut chosen = cc;
                        ui.horizontal(|ui| {
                            ComboBox::from_id_salt("controller")
                                .selected_text(label(cc))
                                .width((ui.available_width() - 46.0).clamp(74.0, 165.0))
                                .height(210.0)
                                .show_ui(ui, |ui| {
                                    let selectable = |ui: &mut Ui, chosen: &mut u16, id| {
                                        ui.add_enabled_ui(
                                            id == cc || !preferences.controllers.contains(&id),
                                            |ui| ui.selectable_value(chosen, id, label(id)),
                                        );
                                    };
                                    for id in choices.clone() {
                                        selectable(ui, &mut chosen, id);
                                    }
                                    ui.separator();
                                    ui.label(loc("Other CC"));
                                    for id in (0..128).filter(|id| {
                                        valid(*id) && !existing.contains(id) && !COMMON.contains(id)
                                    }) {
                                        selectable(ui, &mut chosen, id);
                                    }
                                });
                            let hide = ui
                                .small_button("×")
                                .on_hover_text(loc("Hide lane and keep its data"));
                            hide.widget_info(|| {
                                WidgetInfo::labeled(
                                    WidgetType::Button,
                                    true,
                                    format!("Hide {} lane", label(cc)),
                                )
                            });
                            if hide.clicked() {
                                changes = Some((cc, None));
                            } else if chosen != cc {
                                changes = Some((cc, Some(chosen)));
                            }
                        });
                        let gutter = view.map_or(33.0, |view| view.gutter);
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.horizontal(|ui| {
                            let range = [if cc == 128 { -1.0 } else { 0.0 }, 1.0];
                            let (scale, _) =
                                ui.allocate_exact_size(vec2(gutter, height), Sense::hover());
                            let painter = ui.painter().with_clip_rect(scale);
                            let values = if gesture::pedal(cc) {
                                ["On", "", "Off"]
                            } else if cc == 128 {
                                ["+1", "0", "−1"]
                            } else {
                                ["127", "64", "0"]
                            };
                            for (name, y, align) in [
                                (values[0], scale.top() + 3.0, Align2::RIGHT_TOP),
                                (values[1], scale.center().y, Align2::RIGHT_CENTER),
                                (values[2], scale.bottom() - 3.0, Align2::RIGHT_BOTTOM),
                            ] {
                                if name.is_empty() {
                                    continue;
                                }
                                painter.text(
                                    pos2(scale.right() - 4.0, y),
                                    align,
                                    name,
                                    numeric(9.0),
                                    MUTED,
                                );
                            }
                            let width = ui.available_width().max(1.0);
                            let time = view.map_or([0.0, source_length(target)], |view| {
                                [view.first, view.first + f64::from(width) / view.zoom]
                            });
                            let mut lane_controls = controls;
                            lane_controls.grid.zoom = f64::from(width) / (time[1] - time[0]);
                            let plot = Plot {
                                time,
                                range,
                                height,
                                tone: GREEN,
                                cursor: (target.clip.start..=target.clip.end)
                                    .contains(&position)
                                    .then(|| source_cursor(target, position)),
                            };
                            let points = points(target, cc);
                            self.graph(
                                ui,
                                target,
                                Graph::Controller(cc),
                                &format!("{} controller lane", label(cc)),
                                plot,
                                &points,
                                None,
                                Some((lane_controls, out)),
                            );
                        });
                        if add && Some(cc) == available {
                            ui.scroll_to_cursor(Some(Align::BOTTOM));
                        }
                    });
                }
                if let Some((previous, replacement)) = changes
                    && let Some(index) = preferences
                        .controllers
                        .iter()
                        .position(|&cc| cc == previous)
                {
                    if let Some(cc) = replacement {
                        preferences.controllers[index] = cc;
                    } else {
                        preferences.controllers.remove(index);
                    }
                    self.cancel_gestures();
                }
            });
        if fold {
            preferences.roll_open = false;
            self.cancel_gestures();
        }
    }
}

fn resize_height(
    ui: &mut Ui,
    cc: u16,
    resize: &mut Option<Resize>,
    heights: &mut BTreeMap<u16, f32>,
    collapsible: bool,
) -> (f32, bool) {
    let height = heights.get(&cc).copied().unwrap_or(DEFAULT_HEIGHT);
    let (area, grip) =
        ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::click_and_drag());
    grip.widget_info(|| {
        WidgetInfo::labeled(WidgetType::Other, true, format!("Resize {}", label(cc)))
    });
    let grip = grip
        .on_hover_and_drag_cursor(CursorIcon::ResizeVertical)
        .on_hover_text(loc(
            "Drag to resize. Up and Down resize the focused divider.",
        ));
    ui.painter()
        .hline(area.x_range(), area.center().y, Stroke::new(1.0, SUBTLE));
    if grip.clicked() || grip.drag_started_by(PointerButton::Primary) {
        grip.request_focus();
    }
    if !ui.input(|input| input.focused)
        || (grip.has_focus() || grip.lost_focus())
            && super::super::shortcut_pressed(ui, Modifiers::NONE, Key::Escape)
    {
        if resize.is_some_and(|active| active.controller == cc) {
            *resize = None;
        }
        return (height, false);
    }
    if grip.has_focus() {
        for (key, delta) in [(Key::ArrowUp, 8.0), (Key::ArrowDown, -8.0)] {
            if ui.input_mut(|input| input.consume_key(Modifiers::NONE, key)) {
                let new = (height + delta).clamp(MIN_HEIGHT, MAX_HEIGHT);
                heights.insert(cc, new);
                return (new, false);
            }
        }
    }
    if grip.drag_started_by(PointerButton::Primary)
        && let Some(origin) = ui.input(|input| input.pointer.press_origin())
    {
        *resize = Some(Resize {
            controller: cc,
            origin: origin.y,
            height,
        });
    }
    if let Some(active) = resize.filter(|active| active.controller == cc)
        && let Some(pointer) = ui.input(|input| input.pointer.latest_pos())
    {
        let raw = active.height + active.origin - pointer.y;
        let new = raw.clamp(MIN_HEIGHT, MAX_HEIGHT);
        if grip.drag_stopped_by(PointerButton::Primary) {
            *resize = None;
            if collapsible && raw < FOLD_BELOW {
                return (height, true);
            }
            heights.insert(cc, new);
        } else if !grip.dragged_by(PointerButton::Primary) {
            *resize = None;
            return (height, false);
        }
        return (new, false);
    }
    (height, false)
}

fn controller_id(lane: &serde_json::Value) -> Option<u16> {
    if !lane["channel"].is_null() && !matches!(lane["channel"].as_u64(), Some(0 | 1)) {
        return None;
    }
    let cc = u16::try_from(lane["ctl"].as_u64()?).ok()?;
    valid(cc).then_some(cc)
}

fn points(target: SelectedClip<'_>, cc: u16) -> Vec<Point> {
    let Some(lane) = array(&target.data["controllers"])
        .iter()
        .find(|lane| controller_id(lane) == Some(cc))
    else {
        return Vec::new();
    };
    let mut points: Vec<_> = array(&lane["beats"])
        .iter()
        .zip(array(&lane["values"]))
        .enumerate()
        .filter_map(|(i, (beat, value))| {
            point(
                beat.as_f64()?,
                value.as_f64()?,
                super::super::number(&lane["curves"][i], 0.0),
            )
        })
        .collect();
    points.sort_by(|a, b| a.time.total_cmp(&b.time));
    points.dedup_by(|later, earlier| {
        if later.time == earlier.time {
            *earlier = *later;
            true
        } else {
            false
        }
    });
    points
}

pub(super) fn controller_automated(target: SelectedClip<'_>, cc: u16) -> bool {
    array(&target.track_data["automation"]).iter().any(|lane| {
        lane["target"] == 7
            && lane["deviceIndex"].as_i64().unwrap_or(-1) == -1
            && lane["paramIndex"] == cc
            && lane["chain"].is_null()
            && lane["slot"].is_null()
            && !array(&lane["points"]).is_empty()
    })
}

pub(super) fn valid(cc: u16) -> bool {
    !matches!(cc, 6 | 38 | 96..=101 | 120..=127 | 130..)
}

pub(super) fn label(cc: u16) -> String {
    let name = match cc {
        0 => "Bank select",
        1 => "Mod wheel",
        2 => "Breath",
        4 => "Foot",
        5 => "Portamento time",
        7 => "Volume",
        8 => "Balance",
        10 => "Pan",
        11 => "Expression",
        12 => "Effect 1",
        13 => "Effect 2",
        64 => "Sustain",
        65 => "Portamento",
        66 => "Sostenuto",
        67 => "Soft pedal",
        68 => "Legato",
        69 => "Hold 2",
        71 => "Resonance",
        72 => "Release",
        73 => "Attack",
        74 => "Brightness",
        75 => "Decay",
        76 => "Vibrato rate",
        77 => "Vibrato depth",
        78 => "Vibrato delay",
        84 => "Portamento control",
        91 => "Reverb",
        92 => "Tremolo",
        93 => "Chorus",
        94 => "Detune",
        95 => "Phaser",
        128 => return "Pitch wheel".into(),
        129 => return "Channel pressure".into(),
        _ => return format!("CC {cc}"),
    };
    format!("{name} · CC {cc}")
}

#[cfg(test)]
mod tests;
