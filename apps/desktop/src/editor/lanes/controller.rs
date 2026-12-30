// SPDX-License-Identifier: AGPL-3.0-only
// Controller lane layout adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use std::collections::BTreeMap;

use eframe::egui::{
    Align, Align2, Button, CursorIcon, Id, Key, Modifiers, PointerButton, Response, ScrollArea,
    Sense, Stroke, Ui, WidgetInfo, WidgetType, containers::menu::MenuButton, pos2,
    scroll_area::ScrollSource, vec2,
};
use ndms_session::Command;

pub(in crate::editor) mod gesture;
use gesture::{Controls, LineShape};
use serde::{Deserialize, Serialize};

use super::super::{SelectedClip, source_cursor, source_length};
use super::{Graph, Lanes, Plot, Point, array, numeric, point, role};

const MIN_HEIGHT: f32 = 48.0;
const DEFAULT_HEIGHT: f32 = 112.0;
const MAX_HEIGHT: f32 = 480.0;
const GRIP: f32 = 6.0;
const FOLDED_GRIP: f32 = 12.0;
// PianoRollView.ControllerLanes.cs:33 and LaneGrip.cs:22-25.
const VELOCITY_HEIGHT: f32 = 92.0;
const FOLD_BELOW: f32 = VELOCITY_HEIGHT - 24.0;
const REOPEN_PULL: f32 = 6.0;
/// A dock too short for the notes and the velocity lane still shows this much of the lane.
const SHORT_VELOCITY_HEIGHT: f32 = 38.0;
const MAX_LANES: usize = 130;
const BRIGHTNESS: u16 = 74;
pub(super) const COMMON: [u16; 6] = [64, 1, 128, 129, 11, 2];

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    /// One entry for each lane below the velocity lane. Two lanes may show one controller.
    controllers: Vec<u16>,
    lane_heights: Vec<f32>,
    /// The last height of each controller, for a lane that shows it next.
    heights: BTreeMap<u16, f32>,
    velocity_height: Option<f32>,
    pub(in crate::editor) collapsed: bool,
}

impl Preferences {
    pub(crate) fn normalize(&mut self) {
        self.heights.retain(|cc, height| {
            *height = height.clamp(MIN_HEIGHT, MAX_HEIGHT);
            valid(*cc) && height.is_finite()
        });
        (self.controllers, self.lane_heights) = self
            .controllers
            .iter()
            .enumerate()
            .filter(|(_, cc)| valid(**cc))
            .take(MAX_LANES)
            .map(|(lane, &cc)| (cc, self.lane_height(lane)))
            .unzip();
        self.velocity_height = self
            .velocity_height
            .filter(|height| height.is_finite())
            .map(|height| height.clamp(MIN_HEIGHT, MAX_HEIGHT));
    }

    /// Ensure `cc` is listed in the controller lanes and show the lanes area below the roll.
    pub(in crate::editor) fn show_controller(&mut self, cc: u16) {
        if valid(cc) && !self.controllers.contains(&cc) {
            self.add(cc);
        }
        self.collapsed = false;
    }

    fn controller_height(&self, cc: u16) -> f32 {
        self.heights.get(&cc).copied().unwrap_or(DEFAULT_HEIGHT)
    }

    fn lane_height(&self, lane: usize) -> f32 {
        self.lane_heights
            .get(lane)
            .filter(|height| height.is_finite())
            .map_or_else(
                || self.controller_height(self.controllers[lane]),
                |height| height.clamp(MIN_HEIGHT, MAX_HEIGHT),
            )
    }

    fn add(&mut self, cc: u16) {
        self.lane_heights.push(self.controller_height(cc));
        self.controllers.push(cc);
    }

    pub(in crate::editor) fn resize(&mut self, lane: usize, height: f32) {
        self.lane_heights[lane] = height;
        self.heights.insert(self.controllers[lane], height);
    }

    fn show(&mut self, lane: usize, cc: Option<u16>) {
        if let Some(cc) = cc {
            self.controllers[lane] = cc;
            self.lane_heights[lane] = self.controller_height(cc);
        } else {
            self.controllers.remove(lane);
            self.lane_heights.remove(lane);
        }
    }

    /// The lanes of the MPE and CC page. It always has one to draw in, while the roll shows only
    /// the lanes that the user added.
    pub(in crate::editor) fn for_expression(&self) -> Self {
        let mut lanes = self.clone();
        if !lanes.has_lanes() {
            lanes.add(BRIGHTNESS);
        }
        lanes
    }

    pub(in crate::editor) fn keep_expression(&mut self, lanes: Self) {
        if self.has_lanes() || lanes.controllers != [BRIGHTNESS] {
            *self = lanes;
        } else {
            self.heights = lanes.heights;
        }
    }

    pub(in crate::editor) fn has_lanes(&self) -> bool {
        !self.controllers.is_empty()
    }

    /// The height that shows every lane without scrolling.
    pub(in crate::editor) fn stack_height(&self, ui: &Ui, line_shapes: bool) -> f32 {
        let spacing = ui.spacing();
        let row = spacing.interact_size.y + spacing.item_spacing.y;
        let lanes = self.controllers.len() as f32;
        row * (1.0 + f32::from(u8::from(line_shapes)) + lanes)
            + lanes * (GRIP + 2.0 * spacing.item_spacing.y)
            + (0..self.controllers.len())
                .map(|lane| self.lane_height(lane))
                .sum::<f32>()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Divider {
    Velocity,
    Lane(usize),
}

#[derive(Clone, Copy)]
pub(super) struct Resize {
    divider: Divider,
    origin: f32,
    /// The height at `origin`: zero while the lanes are folded.
    start: f32,
    height: f32,
    started_folded: bool,
}

#[derive(Clone, Copy)]
pub(in crate::editor) struct TimeView {
    pub first: f64,
    pub zoom: f64,
    pub gutter: f32,
    pub scroll_height: f32,
    /// The source beat at the start of the clip.
    pub source_start: f64,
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

    /// The height of the velocity lane in `room`, with a drag that still runs.
    pub(in crate::editor) fn velocity_height(&self, preferences: &Preferences, room: f32) -> f32 {
        self.controller_resize
            .filter(|resize| resize.divider == Divider::Velocity)
            .map(|resize| resize.height)
            .or(preferences.velocity_height)
            .unwrap_or(VELOCITY_HEIGHT)
            .max(VELOCITY_HEIGHT)
            .min(room - GRIP)
            .max(SHORT_VELOCITY_HEIGHT)
    }

    pub(in crate::editor) fn velocity_divider_height(preferences: &Preferences) -> f32 {
        if preferences.collapsed {
            FOLDED_GRIP
        } else {
            GRIP
        }
    }

    /// The divider above the velocity lane folds all lanes. Folded, it opens them again.
    pub(in crate::editor) fn velocity_divider(
        &mut self,
        ui: &mut Ui,
        id: Id,
        preferences: &mut Preferences,
        height: f32,
    ) {
        let folded = preferences.collapsed;
        let (_, area) = ui.allocate_space(vec2(
            ui.available_width(),
            Self::velocity_divider_height(preferences),
        ));
        let grip = ui.interact(area, id, Sense::click_and_drag());
        grip.widget_info(|| {
            if folded {
                WidgetInfo::labeled(WidgetType::Button, true, loc("Expand controller lanes"))
            } else {
                WidgetInfo::labeled(WidgetType::Other, true, loc("Resize Velocity"))
            }
        });
        let grip = grip.on_hover_and_drag_cursor(CursorIcon::ResizeVertical);
        let grip = if folded {
            ui.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                "▴",
                numeric(9.0),
                role("TextTertiary"),
            );
            grip.on_hover_text(loc("Expand controller lanes"))
        } else {
            grip.on_hover_text(loc(
                "Drag to resize. Up and Down resize the focused divider.",
            ))
        };
        // LaneGrip.cs:40
        ui.painter().hline(
            area.x_range(),
            if folded { area.top() } else { area.center().y },
            Stroke::new(1.0, role("BorderDefault")),
        );
        if let Some(height) = drag_divider(
            ui,
            &grip,
            Divider::Velocity,
            height,
            &mut self.controller_resize,
            Some(&mut preferences.collapsed),
        ) {
            preferences.velocity_height = Some(height);
        }
        if preferences.collapsed != folded {
            let resize = self.controller_resize;
            self.cancel_gestures();
            self.controller_resize = resize;
            ui.ctx().request_repaint();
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
        if self.cc_gesture.is_none() {
            self.cc_preview = None;
        }
        let mut add = false;
        ui.horizontal(|ui| {
            add = ui
                .add_enabled(
                    preferences.controllers.len() < MAX_LANES,
                    Button::new(loc("+ lane")),
                )
                .on_hover_text(loc("Add controller lane"))
                .clicked();
        });
        if controls.tool == crate::editor::tools::Tool::Line {
            ui.horizontal(|ui| self.line_shapes(ui));
            controls.shape = self.cc_line_shape;
        }
        if add {
            let unused = choices
                .clone()
                .chain((0..128).filter(|cc| valid(*cc)))
                .find(|cc| !preferences.controllers.contains(cc));
            preferences.add(unused.unwrap_or(COMMON[0]));
        }

        let height = (ui.available_height() - view.map_or(0., |view| view.scroll_height)).max(0.0);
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
                for lane in 0..preferences.controllers.len() {
                    let cc = preferences.controllers[lane];
                    ui.push_id(lane, |ui| {
                        // Keep the selector below the resize grip reachable in a short dock.
                        if height < ui.spacing().interact_size.y + ui.spacing().item_spacing.y + 6.0
                        {
                            ui.spacing_mut().item_spacing.y = 2.0;
                        }
                        let height = self.lane_divider(ui, lane, preferences);
                        let mut chosen = None;
                        ui.horizontal(|ui| {
                            MenuButton::from_button(
                                Button::new(label(cc))
                                    .right_text("⏷")
                                    .min_size(vec2(
                                        (ui.available_width() - 46.0).clamp(74.0, 165.0),
                                        0.0,
                                    ))
                                    .truncate(),
                            )
                            .ui(ui, |ui| chosen = picker(ui, &existing));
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
                                changes = Some((lane, None));
                            } else if chosen.is_some_and(|chosen| chosen != cc) {
                                changes = Some((lane, chosen));
                            }
                        });
                        let gutter = view.map_or(33.0, |view| view.gutter);
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.horizontal(|ui| {
                            let range = [if cc == 128 { -1.0 } else { 0.0 }, 1.0];
                            let (scale, _) =
                                ui.allocate_exact_size(vec2(gutter, height), Sense::hover());
                            let painter = ui.painter().with_clip_rect(scale);
                            // Pedals too (PianoRollView.ControllerLanes.cs:265-269).
                            let values = if cc == 128 {
                                ["1", "0", "−1"]
                            } else {
                                ["127", "64", "0"]
                            };
                            for (name, y, align) in [
                                (values[0], scale.top() + 3.0, Align2::RIGHT_TOP),
                                (values[1], scale.center().y, Align2::RIGHT_CENTER),
                                (values[2], scale.bottom() - 3.0, Align2::RIGHT_BOTTOM),
                            ] {
                                painter.text(
                                    pos2(scale.right() - 4.0, y),
                                    align,
                                    name,
                                    numeric(9.0),
                                    role("TextTertiary"),
                                );
                            }
                            let width = ui.available_width().max(1.0);
                            let time = view.map_or([0.0, source_length(target)], |view| {
                                [view.first, view.first + f64::from(width) / view.zoom]
                            });
                            let mut lane_controls = controls;
                            lane_controls.grid.zoom = f64::from(width) / (time[1] - time[0]);
                            lane_controls.source_start = view.map_or(0.0, |view| view.source_start);
                            let plot = Plot {
                                time,
                                range,
                                height,
                                tone: role("VizInk"), // PianoRollView.Expression.cs:48
                                cursor: (target.clip.start..=target.clip.end)
                                    .contains(&position)
                                    .then(|| source_cursor(target, position)),
                            };
                            let points = points(target, cc);
                            self.graph(
                                ui,
                                target,
                                Graph::Controller(cc, lane),
                                &format!("{} controller lane", label(cc)),
                                plot,
                                &points,
                                None,
                                Some((lane_controls, out)),
                            );
                        });
                        if add && lane + 1 == preferences.controllers.len() {
                            ui.scroll_to_cursor(Some(Align::BOTTOM));
                        }
                    });
                }
                if let Some((lane, controller)) = changes {
                    preferences.show(lane, controller);
                    self.cancel_gestures();
                }
            });
    }

    fn lane_divider(&mut self, ui: &mut Ui, lane: usize, preferences: &mut Preferences) -> f32 {
        let (area, grip) =
            ui.allocate_exact_size(vec2(ui.available_width(), GRIP), Sense::click_and_drag());
        grip.widget_info(|| {
            WidgetInfo::labeled(
                WidgetType::Other,
                true,
                format!("Resize {}", label(preferences.controllers[lane])),
            )
        });
        let grip = grip
            .on_hover_and_drag_cursor(CursorIcon::ResizeVertical)
            .on_hover_text(loc(
                "Drag to resize. Up and Down resize the focused divider.",
            ));
        // LaneGrip.cs:40
        ui.painter().hline(
            area.x_range(),
            area.center().y,
            Stroke::new(1.0, role("BorderDefault")),
        );
        let divider = Divider::Lane(lane);
        if let Some(height) = drag_divider(
            ui,
            &grip,
            divider,
            preferences.lane_height(lane),
            &mut self.controller_resize,
            None,
        ) {
            preferences.resize(lane, height);
        }
        self.controller_resize
            .filter(|resize| resize.divider == divider)
            .map_or_else(|| preferences.lane_height(lane), |resize| resize.height)
    }
}

/// Moves a divider as LaneGrip.cs:75-151 does, and also with the keyboard. Returns the height to
/// save. Only the divider of the whole lane area has a `folded` state.
fn drag_divider(
    ui: &Ui,
    grip: &Response,
    divider: Divider,
    height: f32,
    resize: &mut Option<Resize>,
    mut folded: Option<&mut bool>,
) -> Option<f32> {
    let is_folded = folded.as_deref().is_some_and(|folded| *folded);
    if grip.clicked() || grip.drag_started_by(PointerButton::Primary) {
        grip.request_focus();
    }
    if !ui.input(|input| input.focused)
        || (grip.has_focus() || grip.lost_focus())
            && super::super::shortcut_pressed(ui, Modifiers::NONE, Key::Escape)
    {
        if let Some(active) = resize.take_if(|active| active.divider == divider)
            && let Some(folded) = folded
        {
            *folded = active.started_folded;
        }
        return None;
    }
    if is_folded && grip.clicked() {
        *folded? = false;
        return None;
    }
    if grip.has_focus() {
        for (key, delta) in [(Key::ArrowUp, 8.0), (Key::ArrowDown, -8.0)] {
            if ui.input_mut(|input| input.consume_key(Modifiers::NONE, key)) {
                if is_folded {
                    *folded? = delta < 0.0;
                    return None;
                }
                return Some((height + delta).clamp(MIN_HEIGHT, MAX_HEIGHT));
            }
        }
    }
    if grip.drag_started_by(PointerButton::Primary)
        && let Some(origin) = ui.input(|input| input.pointer.press_origin())
    {
        *resize = Some(Resize {
            divider,
            origin: origin.y,
            start: if is_folded { 0.0 } else { height },
            height,
            started_folded: is_folded,
        });
    }
    let active = resize.as_mut().filter(|active| active.divider == divider)?;
    let pointer = ui.input(|input| input.pointer.latest_pos())?;
    let wanted = active.start + active.origin - pointer.y;
    match folded.as_deref_mut() {
        Some(folded) if *folded => {
            if wanted > REOPEN_PULL {
                *folded = false;
                active.start = active.height;
                active.origin = pointer.y;
                active.started_folded = false;
            }
        }
        Some(folded) if wanted < FOLD_BELOW => {
            // The lanes keep the height that they had before the drag.
            *folded = true;
            active.height = active.start;
            active.start = 0.0;
            active.origin = pointer.y;
        }
        _ => active.height = wanted.clamp(MIN_HEIGHT, MAX_HEIGHT),
    }
    ui.ctx().request_repaint();
    if grip.drag_stopped_by(PointerButton::Primary) {
        let active = resize.take()?;
        if active.started_folded
            && let Some(folded) = folded
        {
            *folded = false;
        }
        return Some(active.height);
    }
    if !grip.dragged_by(PointerButton::Primary) {
        *resize = None;
    }
    None
}

/// The controllers with data, the common ones, then every controller in groups of 16
/// (PianoRollView.Controllers.cs:110-142).
fn picker(ui: &mut Ui, existing: &[u16]) -> Option<u16> {
    use crate::theme::menu;

    let mut chosen = None;
    let mut item = |ui: &mut Ui, cc: u16, label: &str| {
        let clicked = if existing.contains(&cc) {
            menu::item(ui, menu::Glyph::Automation, label, true, "")
        } else {
            ui.button(label).clicked()
        };
        if clicked {
            chosen = Some(cc);
            ui.close();
        }
    };
    for &cc in existing {
        item(ui, cc, &label(cc));
    }
    if !existing.is_empty() {
        ui.separator();
    }
    for cc in COMMON.into_iter().filter(|cc| !existing.contains(cc)) {
        item(ui, cc, &label(cc));
    }
    ui.separator();
    ui.menu_button(loc("Other CC"), |ui| {
        for group in (0..128).step_by(16) {
            let ids: Vec<u16> = (group..group + 16).filter(|cc| valid(*cc)).collect();
            let (Some(first), Some(last)) = (ids.first(), ids.last()) else {
                continue;
            };
            ui.menu_button(cc_group_label(*first, *last), |ui| {
                for &cc in &ids {
                    item(ui, cc, &cc_item_label(cc));
                }
            });
        }
    });
    chosen
}

fn cc_group_label(first: u16, last: u16) -> String {
    format!("CC {first}–{last}")
}

fn cc_item_label(cc: u16) -> String {
    name(cc).map_or_else(|| format!("CC {cc}"), |name| format!("CC {cc} — {name}"))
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

fn name(cc: u16) -> Option<&'static str> {
    Some(match cc {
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
        _ => return None,
    })
}

pub(super) fn label(cc: u16) -> String {
    match (cc, name(cc)) {
        (128, _) => "Pitch wheel".into(),
        (129, _) => "Channel pressure".into(),
        (_, Some(name)) => format!("{name} · CC {cc}"),
        _ => format!("CC {cc}"),
    }
}

#[cfg(test)]
mod tests;
