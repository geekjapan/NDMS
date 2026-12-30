// SPDX-License-Identifier: AGPL-3.0-only
// Patch board conventions adapted from Nota DAW Team and contributors (2026).
// Navigation follows Nota DevicePatchView.cs, PatchBoard.cs, and PatchMap.cs at ea4778c2.

mod edit;
mod feedback;
mod history;
mod inspector;
mod palette;
mod parameters;

use crate::settings::loc;
use edit::Edit;
use history::Shortcut;
use ndms_custom::Kind;
use ndms_session::device_patch::definitions;

use std::collections::HashMap;

use eframe::egui::{
    self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
    epaint::CubicBezierShape,
};
use ndms_session::device_patch::{BlockPorts, DevicePatch, Signal};
use serde_json::{Value, json};

use crate::{theme, workspace_ui::project_focus};

const MIN_ZOOM: f32 = 0.3;
const MAX_ZOOM: f32 = 2.0;
const ZOOM_STEP: f32 = 1.25;

const BOX_WIDTH: f32 = 144.0;
const PORT_HEIGHT: f32 = 20.0;
const HEADER_HEIGHT: f32 = 35.0;

#[derive(Default)]
pub(super) struct Editor {
    applied: Option<DevicePatch>,
    feedback: Option<feedback::Feedback>,
    palette: palette::Palette,
    pending: Option<PendingWire>,
    history: history::History,
    focus_area: Option<egui::Id>,
    shortcut: Option<Shortcut>,
    error: Option<String>,
    view: Option<View>,
    query: String,
    search_index: usize,
    selected: Option<String>,
    reveal: Option<String>,
}

#[derive(Clone, Copy)]
struct View {
    center: Pos2,
    zoom: f32,
}

impl View {
    fn position(self, canvas: Rect, world: Pos2) -> Pos2 {
        canvas.center() + (world - self.center) * self.zoom
    }

    fn world(self, canvas: Rect, position: Pos2) -> Pos2 {
        self.center + (position - canvas.center()) / self.zoom
    }

    fn zoom_at(&mut self, factor: f32, canvas: Rect, anchor: Pos2) {
        let world = self.world(canvas, anchor);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.center += world - self.world(canvas, anchor);
    }
}

struct PendingWire {
    from: String,
    moving: Option<usize>,
    dragging: bool,
}

impl Editor {
    pub(super) fn edit(&mut self, ui: &mut Ui, source: &mut String, kind: Kind) -> bool {
        let patch = match DevicePatch::parse(source) {
            Ok(patch) => patch,
            Err(error) => {
                // DeviceEditorWindow.cs:300
                ui.colored_label(theme::role("Danger"), error.to_string());
                return false;
            }
        };
        let ports = match patch.ports() {
            Ok(ports) => ports,
            Err(error) => {
                ui.colored_label(theme::role("Danger"), error);
                return false;
            }
        };
        self.feedback.get_or_insert_with(|| {
            feedback::Feedback::check(source, kind, &patch, self.applied.as_ref())
        });
        let mut document: Value = match serde_json::from_str(source) {
            Ok(document) => document,
            Err(error) => {
                ui.colored_label(theme::role("Danger"), error.to_string());
                return false;
            }
        };
        let definitions = definitions(kind);
        let script = patch.blocks.iter().any(|b| b.block_type == "script");
        let add = if script {
            ui.strong(patch.name());
            ui.label("A Script box runs alone. Select it to edit its code.");
            if document.get("card").is_some_and(Value::is_object) {
                ui.colored_label(
                    theme::role("Warning"),
                    "Converting to code drops the separate card. Edit the Script box to keep it.",
                );
            }
            None
        } else {
            self.palette.show(ui, &patch, &definitions)
        };
        let mut edit = self.board(ui, &patch, &ports, add, Some(&document));

        self.feedback(ui);
        if let Some(inspection) = self.inspect(ui, &patch, &ports, &definitions, &document) {
            edit = Some(inspection);
        }
        if !script && let Some(parameter) = parameters::show(ui, &document) {
            edit = Some(Edit::Parameter(parameter));
        }
        if !patch.wires.is_empty() {
            egui::CollapsingHeader::new(loc("Patch wires")).show(ui, |ui| {
                for (index, wire) in patch.wires.iter().enumerate() {
                    ui.push_id(index, |ui| {
                        let remove = ui.button(format!("Remove {} → {}", wire.from, wire.to));
                        if project_focus(ui, remove).clicked() {
                            edit = Some(Edit::Disconnect(index));
                        }
                    });
                }
            });
        }
        ui.collapsing("Preview DSP code", |ui| match patch.to_code() {
            Ok(code) => super::readonly_source(ui, "custom-dsp-preview", &code),
            Err(error) => {
                ui.colored_label(theme::role("Danger"), error.to_string());
            }
        });
        let Some(edit) = edit else {
            return false;
        };
        let field = match &edit {
            Edit::Text { field, .. } => Some(*field),
            _ => None,
        };
        let selection = self.selected.clone();
        if let Err(error) = self.apply(&mut document, edit, &patch) {
            self.error = Some(error);
            return false;
        }
        let pretty = serde_json::to_string_pretty(&document).expect("serializable JSON value");
        let edited = if pretty.len() <= 256 * 1024 {
            pretty
        } else {
            document.to_string()
        };
        if let Err(error) = DevicePatch::parse(&edited) {
            self.selected = selection;
            self.error = Some(error.to_string());
            return false;
        }
        self.commit(source, edited, field)
    }

    fn script_box(&mut self, ui: &mut Ui, source: &str, kind: Kind) {
        let wrapped = ndms_session::device_patch::faceplate::write(source, kind, json!({}));
        match wrapped.and_then(|s| DevicePatch::parse(&s)) {
            Ok(patch) => {
                let ports = patch.ports().expect("known script kind");
                self.board(ui, &patch, &ports, None, None);
            }
            Err(error) => {
                ui.colored_label(theme::role("Danger"), error.to_string());
            }
        }
    }

    fn find_node(
        &mut self,
        ui: &mut Ui,
        patch: &DevicePatch,
        ports: &[BlockPorts<'_>],
    ) -> Option<usize> {
        use egui::{Key, Modifiers};

        let search_id = ui.make_persistent_id("device-patch-node-search");
        if ui.input_mut(|input| {
            input.consume_key(Modifiers::COMMAND, Key::F)
                || input.consume_key(Modifiers::CTRL, Key::F)
        }) {
            ui.memory_mut(|memory| memory.request_focus(search_id));
        }
        let had_focus = ui.memory(|memory| memory.had_focus_last_frame(search_id));
        let focused = ui.memory(|memory| memory.has_focus(search_id));
        let (step, enter, clear) = ui.input_mut(|input| {
            let step = i32::from(focused && input.consume_key(Modifiers::NONE, Key::ArrowDown))
                - i32::from(focused && input.consume_key(Modifiers::NONE, Key::ArrowUp));
            (
                step,
                focused && input.consume_key(Modifiers::NONE, Key::Enter),
                (focused || had_focus)
                    && !self.query.is_empty()
                    && input.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if clear {
            self.query.clear();
            ui.memory_mut(|memory| memory.request_focus(search_id));
        }
        let response = theme::text_edit(
            ui,
            egui::TextEdit::singleline(&mut self.query)
                .id(search_id)
                .hint_text(loc("Find patch nodes"))
                .desired_width(f32::INFINITY)
                .return_key(None),
        );
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::text_edit(true, &self.query, &self.query, "");
            info.label = Some("Find patch nodes".into());
            info
        });
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            self.search_index = 0;
            return None;
        }
        let matches: Vec<_> = patch
            .blocks
            .iter()
            .zip(ports)
            .enumerate()
            .filter_map(|(index, (block, ports))| {
                [
                    block.id.as_str(),
                    &block.block_type,
                    ports.title,
                    block.formula(),
                ]
                .iter()
                .any(|text| text.to_lowercase().contains(&query))
                .then_some(index)
            })
            .collect();
        if matches.is_empty() {
            self.search_index = 0;
            ui.label(loc("No matching patch nodes."));
            return None;
        }
        let query_changed = response.changed();
        if query_changed {
            self.search_index = 0;
        }
        self.search_index = self
            .search_index
            .saturating_add_signed(step as isize)
            .min(matches.len() - 1);
        let mut reveal = enter.then_some(matches[self.search_index]);
        egui::ScrollArea::vertical()
            .id_salt("device-patch-node-results")
            .max_height(88.0)
            .show(ui, |ui| {
                for (index, &node) in matches.iter().enumerate() {
                    let block = &patch.blocks[node];
                    let button = egui::Button::new(format!("{} · {}", block.id, ports[node].title))
                        .truncate()
                        .selected(index == self.search_index);
                    let response = ui.add(button);
                    let response = project_focus(ui, response);
                    if response.clicked() {
                        self.search_index = index;
                        reveal = Some(node);
                    }
                    if index == self.search_index && (step != 0 || enter || query_changed) {
                        response.scroll_to_me(None);
                    }
                }
            });
        reveal
    }

    fn board(
        &mut self,
        ui: &mut Ui,
        patch: &DevicePatch,
        ports: &[BlockPorts<'_>],
        add: Option<palette::Placement<'_>>,
        document: Option<&Value>,
    ) -> Option<Edit> {
        let reveal = self.find_node(ui, patch, ports).or_else(|| {
            let id = self.reveal.take()?;
            patch.blocks.iter().position(|b| b.id == id)
        });
        if document.is_none() {
            ui.label(loc("Edit this Script box in the code field below."));
        } else if self.pending.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.label(loc("Choose a destination input."));
                if ui.button(loc("Cancel wiring")).clicked()
                    || ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    self.pending = None;
                    self.error = None;
                }
            });
        } else {
            ui.label(loc(
                "Connect an output to an input. Pick up a connected input to move its wire.",
            ));
        }
        let columns = (ui.available_width() / 166.0).floor().max(1.0) as usize;
        let heights: Vec<_> = ports
            .iter()
            .map(|ports| {
                HEADER_HEIGHT + PORT_HEIGHT * ports.inputs.len().max(ports.outputs.len()) as f32
            })
            .collect();
        let row_height = heights.iter().copied().fold(0.0_f32, f32::max) + 12.0;
        let rects: Vec<_> = patch
            .blocks
            .iter()
            .enumerate()
            .map(|(index, block)| {
                let point = patch
                    .layout
                    .get(&block.id)
                    .and_then(Value::as_array)
                    .and_then(|xy| Some([xy.first()?.as_f64()?, xy.get(1)?.as_f64()?]));
                let corner = point.map_or_else(
                    || {
                        Vec2::new(
                            (index % columns) as f32 * 166.0,
                            (index / columns) as f32 * row_height,
                        )
                    },
                    |xy| {
                        Vec2::new(
                            xy[0].clamp(-8192.0, 8192.0) as f32,
                            xy[1].clamp(-8192.0, 8192.0) as f32,
                        )
                    },
                );
                Rect::from_min_size(corner.to_pos2(), Vec2::new(BOX_WIDTH, heights[index]))
            })
            .collect();

        let extents = rects
            .iter()
            .copied()
            .reduce(Rect::union)
            .unwrap_or_else(|| Rect::from_center_size(Pos2::ZERO, Vec2::splat(1.0)));
        let width = ui.available_width();
        let map_below = width < 390.0;
        let side = if map_below { 0.0 } else { 126.0 };
        let board_size = Vec2::new(width - side, 236.0);
        let padded = extents.expand(20.0);
        let fit = View {
            center: extents.center(),
            zoom: (board_size.x / padded.width())
                .min(board_size.y / padded.height())
                .clamp(MIN_ZOOM, 1.0),
        };
        let view = self.view.unwrap_or(fit);
        let mut zoom = 1.0;
        ui.horizontal_wrapped(|ui| {
            let out = ui.add_enabled(view.zoom > MIN_ZOOM, egui::Button::new(loc("Zoom out")));
            if project_focus(ui, out).clicked() {
                zoom = 1.0 / ZOOM_STEP;
            }
            ui.label(format!("{:.0}%", view.zoom * 100.0));
            let in_ = ui.add_enabled(view.zoom < MAX_ZOOM, egui::Button::new(loc("Zoom in")));
            if project_focus(ui, in_).clicked() {
                zoom = ZOOM_STEP;
            }
            let fit = ui.button(loc("Fit patch"));
            if project_focus(ui, fit).clicked() {
                self.view = None;
            }
        });
        let (_, area) = ui.allocate_space(Vec2::new(width, if map_below { 316.0 } else { 236.0 }));
        let canvas = Rect::from_min_size(area.min, board_size);
        let (map_top, map_left) = if map_below {
            (canvas.bottom() + 8.0, canvas.right() - width.min(118.0))
        } else {
            (canvas.top(), canvas.right() + 8.0)
        };
        let map = Rect::from_min_size(
            Pos2::new(map_left, map_top),
            Vec2::new(width.min(118.0), 72.0),
        );
        let board = ui.interact(
            canvas,
            ui.make_persistent_id("device-patch-board"),
            Sense::click_and_drag(),
        );
        board.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Panel, true, loc("Patch board"))
        });
        let board = project_focus(ui, board)
            .on_hover_text(loc("Drag or scroll to pan · Ctrl/Command + scroll to zoom"));
        let mut view = self.view.unwrap_or(fit);
        if let Some(node) = reveal {
            view.center = rects[node].center();
            self.selected = Some(patch.blocks[node].id.clone());
            self.view = Some(view);
        }
        if zoom != 1.0 {
            view.zoom_at(zoom, canvas, canvas.center());
            self.view = Some(view);
        }
        if board.has_focus() {
            use egui::{Key, Modifiers};
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    board.id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                );
            });
            let step = ui.input_mut(|input| {
                let mut pressed = |key| i32::from(input.consume_key(Modifiers::NONE, key)) as f32;
                Vec2::new(
                    pressed(Key::ArrowLeft) - pressed(Key::ArrowRight),
                    pressed(Key::ArrowUp) - pressed(Key::ArrowDown),
                )
            });
            if step != Vec2::ZERO {
                view.center -= step * 40.0 / view.zoom;
                self.view = Some(view);
            }
        }
        let drag = if board.drag_started() {
            board.total_drag_delta().unwrap_or_default()
        } else {
            board.drag_delta()
        };
        if drag != Vec2::ZERO {
            view.center -= drag / view.zoom;
            self.view = Some(view);
        }
        if ui.rect_contains_pointer(canvas)
            && let Some(pointer) = ui.input(|input| input.pointer.hover_pos())
        {
            let (factor, scroll) = ui.input_mut(|input| {
                (
                    input.zoom_delta(),
                    std::mem::take(&mut input.smooth_scroll_delta),
                )
            });
            if factor != 1.0 {
                view.zoom_at(factor, canvas, pointer);
                self.view = Some(view);
            } else if scroll != Vec2::ZERO {
                view.center -= scroll / view.zoom;
                self.view = Some(view);
            }
        }
        let map_view = View {
            center: extents.center(),
            zoom: ((map.width() - 8.0).max(1.0) / extents.width())
                .min((map.height() - 8.0) / extents.height()),
        };
        let overview = ui.interact(
            map,
            ui.make_persistent_id("device-patch-overview"),
            Sense::click_and_drag(),
        );
        if overview.clicked() || overview.dragged() {
            let point = overview
                .interact_pointer_pos()
                .unwrap_or_else(|| map.center());
            view.center = map_view.world(map, point.clamp(map.min, map.max));
            self.view = Some(view);
        }
        let overview = project_focus(ui, overview);
        overview.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, loc("Patch overview"))
        });
        overview.on_hover_text(loc("Patch overview · click or drag to pan"));
        let painter = ui.painter().with_clip_rect(map);
        // PatchMap.cs:56-67
        painter.rect_filled(map, 4.0, theme::role("Panel"));
        let danger = theme::role("Danger");
        for (index, rect) in rects.iter().enumerate() {
            let id = &patch.blocks[index].id;
            let mark = self.feedback.as_ref().and_then(|f| f.stroke(id));
            painter.rect_filled(
                Rect::from_min_max(
                    map_view.position(map, rect.min),
                    map_view.position(map, rect.max),
                ),
                1.0,
                if mark.is_some_and(|mark| mark.color == danger) {
                    danger
                } else if self.selected.as_deref() == Some(id) {
                    theme::role("Accent")
                } else {
                    theme::role("KnobCap")
                },
            );
        }
        let visible = Rect::from_min_max(
            map_view.position(map, view.world(canvas, canvas.min)),
            map_view.position(map, view.world(canvas, canvas.max)),
        );
        painter.rect_stroke(
            visible,
            0.0,
            Stroke::new(1.0, theme::role("TextTertiary")),
            StrokeKind::Inside,
        );
        if board.clicked() {
            self.selected = None;
        }
        let mut edit = None;
        if let Some(add) = add
            && add.drop.is_none_or(|p| board.interact_rect.contains(p))
        {
            let def = add.definition;
            let block = if def.key == "formula" {
                json!({"type":"formula", "inputs":["x"], "outputs":["out"], "formula":"out = x"})
            } else {
                json!({"type":def.key})
            };
            let at = if let Some(drop) = add.drop {
                self.view = Some(view);
                view.world(canvas, drop)
            } else {
                let size = Vec2::new(
                    BOX_WIDTH,
                    HEADER_HEIGHT
                        + PORT_HEIGHT * def.inputs.len().max(def.outputs.len()).max(1) as f32,
                );
                let mut rect = Rect::from_center_size(view.center, size);
                while let Some(other) = rects
                    .iter()
                    .find(|other| other.expand(6.0).intersects(rect))
                {
                    rect = Rect::from_min_size(Pos2::new(rect.left(), other.bottom() + 12.0), size);
                }
                if self.view.is_some() {
                    self.view = Some(View {
                        center: rect.center(),
                        ..view
                    });
                }
                rect.min
            };
            edit = Some(Edit::Place { block, at });
            board.request_focus();
        }
        let wire = ui
            .push_id("device-patch-ports", |ui| {
                let mut board_ui = ui.new_child(egui::UiBuilder::new().max_rect(canvas));
                board_ui.set_clip_rect(ui.clip_rect().intersect(canvas));
                let ui = &mut board_ui;
                let zoom = view.zoom;
                ui.spacing_mut().interact_size.y = PORT_HEIGHT * zoom;
                ui.spacing_mut().button_padding *= zoom;
                let pointer = ui.input(|i| i.pointer.interact_pos());
                let release = ui.input(|i| {
                    i.events.iter().find_map(|event| match event {
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            ..
                        } => Some(*pos),
                        _ => None,
                    })
                });
                let painter = ui.painter().clone();
                let wires_layer = painter.add(egui::Shape::Noop);
                let mut wires = Vec::new();
                let mut inputs = HashMap::new();
                let mut outputs = HashMap::new();
                let incoming: HashMap<_, _> = patch
                    .wires
                    .iter()
                    .enumerate()
                    .map(|(index, wire)| (wire.to.as_str(), index))
                    .collect();
                let mut target = None;
                let mut clicked_input = false;
                for (index, block) in patch.blocks.iter().enumerate() {
                    let mut rect = Rect::from_min_size(
                        view.position(canvas, rects[index].min),
                        rects[index].size() * zoom,
                    );
                    let header = Rect::from_min_size(
                        rect.min,
                        Vec2::new(rect.width(), HEADER_HEIGHT * zoom),
                    );
                    let handle = ui.interact(
                        header,
                        ui.id().with(("patch-header", index)),
                        Sense::click_and_drag(),
                    );
                    let handle = project_focus(ui, handle).on_hover_cursor(egui::CursorIcon::Grab);
                    handle.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            true,
                            format!("Select {}", block.id),
                        )
                    });
                    if handle.clicked() || handle.drag_started() {
                        self.selected = Some(block.id.clone());
                        self.pending = None;
                        handle.request_focus();
                    }
                    if document.is_some()
                        && let Some(delta) = super::faceplate::drag_displacement(&handle)
                    {
                        self.view = Some(view);
                        rect = rect.translate(delta);
                        if handle.drag_stopped() && delta != Vec2::ZERO {
                            edit = Some(Edit::Move {
                                id: block.id.clone(),
                                at: view.world(canvas, rect.min),
                            });
                        }
                    }
                    painter.rect(
                        rect,
                        4.0 * zoom,
                        theme::role("SurfaceRaised"), // PatchBox.cs:59
                        if self.selected.as_deref() == Some(&block.id) {
                            ui.visuals().selection.stroke
                        } else {
                            ui.visuals().widgets.noninteractive.bg_stroke
                        },
                        StrokeKind::Inside,
                    );
                    if let Some(stroke) = self.feedback.as_ref().and_then(|f| f.stroke(&block.id)) {
                        painter.rect_stroke(
                            rect.expand(2.0),
                            4.0 * zoom,
                            stroke,
                            StrokeKind::Outside,
                        );
                    }
                    for (row, label) in [&block.block_type, &block.id].into_iter().enumerate() {
                        painter.with_clip_rect(rect.shrink(4.0 * zoom)).text(
                            rect.left_top() + Vec2::new(6.0, 4.0 + 14.0 * row as f32) * zoom,
                            Align2::LEFT_TOP,
                            label,
                            FontId::monospace(11.0 * zoom),
                            ui.visuals().text_color(),
                        );
                    }
                    let block_ports = &ports[index];
                    for (output, ports) in
                        [(false, &block_ports.inputs), (true, &block_ports.outputs)]
                    {
                        for (row, &(name, signal)) in ports.iter().enumerate() {
                            let endpoint = format!("{}.{name}", block.id);
                            let top =
                                rect.top() + (HEADER_HEIGHT + row as f32 * PORT_HEIGHT) * zoom;
                            let left = if output { rect.center().x } else { rect.left() };
                            let cell = Rect::from_min_size(
                                Pos2::new(left, top),
                                Vec2::new(BOX_WIDTH / 2.0, PORT_HEIGHT) * zoom,
                            );
                            let anchor = if output {
                                cell.right_center()
                            } else {
                                cell.left_center()
                            };
                            if output {
                                outputs.insert(endpoint.clone(), (anchor, signal));
                            } else {
                                inputs.insert(endpoint.clone(), anchor);
                            }
                            if !cell.intersects(ui.clip_rect()) {
                                continue;
                            }
                            let connected = if output {
                                None
                            } else {
                                incoming.get(endpoint.as_str()).copied()
                            };
                            let selected = self.pending.as_ref().is_some_and(|pending| {
                                if output {
                                    pending.from == endpoint
                                } else {
                                    pending.moving.is_some() && pending.moving == connected
                                }
                            });
                            let button = egui::Button::new(
                                egui::RichText::new(name)
                                    .size(12.0 * zoom)
                                    .color(theme::role("TextSecondary")),
                            )
                            .truncate()
                            .selected(selected)
                            .sense(Sense::click_and_drag());
                            let response = ui
                                .push_id((index, output, row), |ui| ui.put(cell, button))
                                .inner
                                .on_hover_text(format!(
                                    "{endpoint} · {} {}",
                                    signal.name(),
                                    if output { "output" } else { "input" }
                                ));
                            if response.gained_focus() {
                                response.scroll_to_me(None);
                            }
                            let response = project_focus(ui, response);
                            response.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::WidgetType::Button,
                                    true,
                                    format!(
                                        "{endpoint} {}",
                                        if output { "output" } else { "input" }
                                    ),
                                )
                            });
                            painter.circle_filled(anchor, 3.0 * zoom, ink(signal));
                            if output {
                                if response.clicked() || response.drag_started() {
                                    self.pending = Some(PendingWire {
                                        from: endpoint.clone(),
                                        moving: None,
                                        dragging: response.drag_started(),
                                    });
                                    self.error = None;
                                }
                            } else {
                                let destination =
                                    (endpoint.clone(), signal, block.block_type == "formula");
                                if response.drag_started()
                                    || (response.clicked() && self.pending.is_none())
                                {
                                    if let Some(index) = connected {
                                        self.pending = Some(PendingWire {
                                            from: patch.wires[index].from.clone(),
                                            moving: Some(index),
                                            dragging: response.drag_started(),
                                        });
                                        self.error = None;
                                    }
                                } else if response.clicked() {
                                    target = Some(destination.clone());
                                    clicked_input = true;
                                }
                                if release.is_some_and(|point| {
                                    cell.intersect(ui.clip_rect()).contains(point)
                                }) && self
                                    .pending
                                    .as_ref()
                                    .is_some_and(|pending| pending.dragging)
                                {
                                    target = Some(destination);
                                }
                            }
                        }
                    }
                }

                let moving = self.pending.as_ref().and_then(|wire| wire.moving);
                for (index, wire) in patch.wires.iter().enumerate() {
                    if moving != Some(index)
                        && let (Some(&(from, signal)), Some(&to)) =
                            (outputs.get(&wire.from), inputs.get(&wire.to))
                    {
                        wires.push(curve(from, to, ink(signal), zoom));
                    }
                }
                if let Some(pending) = &self.pending
                    && let (Some(&(from, _)), Some(to)) = (outputs.get(&pending.from), pointer)
                {
                    wires.push(curve(from, to, theme::role("AccentBright"), zoom));
                }
                painter.set(wires_layer, egui::Shape::Vec(wires));

                if let Some(pending) = self.pending.as_ref()
                    && (clicked_input || pending.dragging && release.is_some())
                {
                    let pending = self.pending.take().expect("pending wire");
                    if let Some((to, input_signal, formula)) = target {
                        let compatible = outputs.get(&pending.from).is_some_and(|&(_, source)| {
                            source == input_signal
                                || source == Signal::Control && input_signal == Signal::Audio
                                || formula && source == Signal::Audio
                        });
                        if !compatible {
                            self.error = Some(format!("{} cannot connect to {to}.", pending.from));
                        } else if patch
                            .wires
                            .iter()
                            .enumerate()
                            .any(|(index, wire)| Some(index) != pending.moving && wire.to == to)
                        {
                            self.error = Some(format!("{to} already has a wire."));
                        } else if pending
                            .moving
                            .is_none_or(|index| patch.wires[index].to != to)
                        {
                            return Some(Edit::Connect { pending, to });
                        }
                    }
                }
                None
            })
            .inner;
        if let Some(document) = document
            && let Some((index, block)) = patch
                .blocks
                .iter()
                .enumerate()
                .find(|(_, b)| self.selected.as_ref() == Some(&b.id))
        {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("{} · {}", block.id, ports[index].title));
                let can_copy = !matches!(
                    block.block_type.as_str(),
                    "audio.in" | "audio.out" | "midi.in" | "midi.out" | "voice.note" | "script"
                );
                let copy = ui.add_enabled(can_copy, egui::Button::new(loc("Duplicate box")));
                if project_focus(ui, copy).clicked()
                    || (can_copy && self.shortcut == Some(Shortcut::Duplicate))
                {
                    edit = Some(Edit::Place {
                        block: document["blocks"][index].clone(),
                        at: rects[index].min + Vec2::splat(24.0),
                    });
                }
                let remove = ui.button(loc("Remove box"));
                if project_focus(ui, remove).clicked() || self.shortcut == Some(Shortcut::Delete) {
                    edit = Some(Edit::Remove(index));
                }
            });
        }
        wire.or(edit)
    }
}

fn ink(signal: Signal) -> Color32 {
    // PatchBox.cs:153-158
    match signal {
        Signal::Audio => theme::role("Teal"),
        Signal::Control => theme::role("AccentBright"),
        Signal::Midi => theme::role("Steel"),
    }
}

fn curve(from: Pos2, to: Pos2, color: Color32, zoom: f32) -> egui::Shape {
    let bend = ((to.x - from.x).abs() * 0.45).clamp(20.0 * zoom, 100.0 * zoom);
    CubicBezierShape::from_points_stroke(
        [
            from,
            from + egui::vec2(bend, 0.0),
            to - egui::vec2(bend, 0.0),
            to,
        ],
        false,
        Color32::TRANSPARENT,
        Stroke::new(1.5 * zoom, color),
    )
    .into()
}

#[cfg(test)]
mod tests {
    mod authoring;
    use ndms_custom::Kind;
    use ndms_project::ProjectDocument;
    use ndms_session::ProjectSession;
    use serde_json::json;

    use super::super::{Inspector, validate};

    use eframe::egui::{self, Pos2, Rect, Vec2, accesskit};
    use ndms_session::DeviceKind;

    use super::super::{Draft, Selection, edit_source};
    use crate::custom_devices::Device;

    const SOURCE: &str = r#"{
        "format":"nota.patch","formatVersion":1,"kind":"audioEffect",
        "meta":{"name":"Signal graph","future":2},
        "blocks":[{"id":"audio.source","type":"audio.in"},{"id":"level","type":"value.number"},
                  {"id":"gain","type":"audio.gain"},{"id":"sink","type":"audio.out"}],
        "layout":{"audio.source":[0,0],"level":[0,85],"gain":[220,0],"sink":[440,0]},
        "wires":[{"from":"gain.out","to":"sink.in","future":"preserve"}],
        "futureRoot":{"keep":true}
    }"#;

    struct Headless {
        ctx: egui::Context,
        selection: Selection,
        app: crate::Desktop,
        width: f32,
        kind: Kind,
    }

    impl Headless {
        fn new(source: &str) -> Self {
            let document = ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "tracks":[{"type":0,"devices":[{"builtinKind":28}]}]
                }))
                .unwrap();
            let ctx = egui::Context::default();
            let mut app = crate::Desktop::empty(None, vec![]);
            app.show_welcome = false;
            app.workspace = Some(crate::Workspace::new(document.clone(), &ctx, false));
            let session = ProjectSession::new(document);
            let stamp = session.stamp();
            let track = session.track_id(0).unwrap();
            let stage = DeviceKind::Audio;
            ctx.enable_accesskit();
            ctx.style_mut(|style| style.animation_time = 0.0);
            Self {
                ctx,
                app,
                width: 900.0,
                kind: Kind::Audio,
                selection: Selection {
                    stamp,
                    device: Device {
                        track,
                        id: session.device_id(track, stage, 0).unwrap(),
                        stage,
                    },
                    faceplate: Default::default(),
                    recheck: false,
                    review: None,
                    inspected: false,
                    telemetry: None,
                    needs_approval: false,
                    remembered: false,
                    library: Default::default(),
                    save_name: None,
                    export: None,
                    feedback: None,
                    replacement: None,
                    draft: Some(Draft {
                        stamp,
                        baseline_source: Some(source.to_owned()),
                        source: source.to_owned(),
                        samples: None,
                        patch_editor: super::Editor::new(Some(source)),
                        validation: None,
                        live_validation: None,
                        submitted: false,
                    }),
                    knobs: Default::default(),
                },
            }
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            let mut commands = Vec::new();
            let output = self.ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(self.width, 800.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let mut actions = Vec::new();
                    self.selection
                        .draft
                        .as_mut()
                        .unwrap()
                        .patch_editor
                        .capture(ctx);
                    self.app.shortcuts(ctx, &mut actions);
                    assert!(actions.is_empty(), "wiring activated a desktop shortcut");
                    egui::CentralPanel::default().show(ctx, |ui| {
                        edit_source(ui, None, &mut self.selection, self.kind, &mut commands);
                    });
                },
            );
            assert!(
                commands.is_empty(),
                "editing and validating must stay in the draft"
            );
            output
        }

        fn control(&mut self, label: &str) -> (accesskit::NodeId, accesskit::Node) {
            self.find(label)
                .unwrap_or_else(|| panic!("missing control {label:?}"))
        }

        fn find(&mut self, label: &str) -> Option<(accesskit::NodeId, accesskit::Node)> {
            self.frame(Vec::new())
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .find(|(_, node)| node.label() == Some(label))
        }

        fn bounds(&mut self, label: &str) -> Rect {
            let bounds = self.control(label).1.bounds().unwrap();
            Rect::from_min_max(
                Pos2::new(bounds.x0 as f32, bounds.y0 as f32),
                Pos2::new(bounds.x1 as f32, bounds.y1 as f32),
            )
        }

        fn key(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
            self.frame(
                [true, false]
                    .map(|pressed| egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers,
                    })
                    .into(),
            );
        }

        fn click(&mut self, label: &str) {
            let (target, _) = self.control(label);
            self.frame(vec![egui::Event::AccessKitActionRequest(
                accesskit::ActionRequest {
                    action: accesskit::Action::Click,
                    target,
                    data: None,
                },
            )]);
        }

        fn focus(&mut self, label: &str) {
            let (target, _) = self.control(label);
            self.frame(vec![egui::Event::AccessKitActionRequest(
                accesskit::ActionRequest {
                    action: accesskit::Action::Focus,
                    target,
                    data: None,
                },
            )]);
        }

        fn space(&mut self, label: &str) {
            self.focus(label);
            self.key(egui::Key::Space, egui::Modifiers::NONE);
        }

        fn drag(&mut self, from: &str, to: &str) {
            let start = self.bounds(from).center();
            let end = self.bounds(to).center();
            self.pointer_drag(start, end);
        }

        fn pointer_drag(&mut self, start: Pos2, end: Pos2) {
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(vec![egui::Event::PointerMoved(start), button(start, true)]);
            self.frame(vec![egui::Event::PointerMoved(end)]);
            // Several events can arrive before the next paint. Drop at release, not the last move.
            self.frame(vec![button(end, false), egui::Event::PointerMoved(start)]);
        }

        fn draft(&self) -> &Draft {
            self.selection.draft.as_ref().unwrap()
        }

        fn graph(&self) -> serde_json::Value {
            serde_json::from_str(&self.draft().source).unwrap()
        }
    }

    #[test]
    fn graphical_patch_zoom_and_pan_keep_ports_interactive_and_the_draft_valid() {
        let mut ui = Headless::new(SOURCE);
        ui.click("Validate draft");
        let original = ui.bounds("gain.in input");
        ui.frame(vec![
            egui::Event::PointerMoved(original.center()),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, 6.0),
                modifiers: egui::Modifiers::CTRL,
            },
        ]);
        let zoomed = ui.bounds("gain.in input");
        assert!(zoomed.width() > original.width());
        assert!(zoomed.center().distance(original.center()) < 1.0);
        ui.space("Zoom in");
        let zoomed = ui.bounds("gain.in input");
        ui.space("Zoom out");
        assert!(ui.bounds("gain.in input").width() < zoomed.width());

        let before_pan = ui.bounds("gain.in input").center();
        let board = ui.bounds("Patch board");
        let background = board.left_top() + egui::vec2(25.0, 25.0);
        let delta = egui::vec2(53.0, 19.0);
        ui.pointer_drag(background, background + delta);
        assert!(
            ui.bounds("gain.in input")
                .center()
                .distance(before_pan + delta)
                < 1.0
        );
        ui.focus("Patch board");
        let before_arrow = ui.bounds("gain.in input").center();
        ui.key(egui::Key::ArrowRight, egui::Modifiers::NONE);
        let after_arrow = ui.bounds("gain.in input").center();
        assert!(after_arrow.distance(before_arrow - egui::vec2(40.0, 0.0)) < 1.0);
        ui.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 5.0),
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(
            ui.bounds("gain.in input")
                .center()
                .distance(after_arrow + egui::vec2(0.0, 5.0))
                < 1.0
        );
        assert_eq!(ui.draft().source, SOURCE);
        assert!(matches!(ui.draft().validation, Some(Ok(()))));
        assert!(ui.control("Undo patch edit").1.is_disabled());
        ui.drag("audio.source.out output", "gain.in input");
        assert_eq!(ui.graph()["wires"][1]["to"], "gain.in");
        assert!(ui.draft().validation.is_none());
        ui.space("Undo patch edit");

        ui.space("Fit patch");
        assert!(
            ui.bounds("gain.in input")
                .center()
                .distance(original.center())
                < 1.0
        );
    }

    #[test]
    fn graphical_patch_search_reveals_offscreen_nodes_by_keyboard_and_click() {
        let source = SOURCE
            .replace(r#""sink":[440,0]"#, r#""sink":[3800,0]"#)
            .replace(r#""gain":[220,0]"#, r#""gain":[3750,100]"#);
        let mut ui = Headless::new(&source);
        assert!(ui.find("sink.in input").is_none());

        ui.key(egui::Key::F, egui::Modifiers::COMMAND);
        ui.frame(vec![egui::Event::Text("  AUDIO.  ".into())]);
        ui.key(egui::Key::ArrowDown, egui::Modifiers::NONE);
        ui.key(egui::Key::ArrowDown, egui::Modifiers::NONE);
        ui.key(egui::Key::Enter, egui::Modifiers::NONE);
        let board = ui.bounds("Patch board");
        assert!((ui.bounds("sink.in input").right() - board.center().x).abs() < 1.0);

        ui.key(egui::Key::Escape, egui::Modifiers::NONE);
        assert!(ui.find("sink · Audio out").is_none());
        ui.frame(vec![egui::Event::Text("AUDIO IN".into())]);
        ui.click("audio.source · Audio in");
        let board = ui.bounds("Patch board");
        assert!((ui.bounds("audio.source.out output").left() - board.center().x).abs() < 1.0);
        assert!(ui.find("sink.in input").is_none());
        assert_eq!(ui.draft().source, source);
    }

    #[test]
    fn graphical_patch_overview_pans_to_offscreen_nodes_at_narrow_width() {
        let source = SOURCE.replace(r#""sink":[440,0]"#, r#""sink":[3800,0]"#);
        let mut ui = Headless::new(&source);
        assert!(ui.find("sink.in input").is_none());
        ui.width = 320.0;
        let map = ui.bounds("Patch overview");
        assert!(map.top() >= ui.bounds("Patch board").bottom());
        let target = map.right_center() - egui::vec2(5.0, 0.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: target,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        ui.frame(vec![egui::Event::PointerMoved(target), button(true)]);
        ui.frame(vec![button(false)]);
        let board = ui.bounds("Patch board");
        assert!(board.contains(ui.bounds("sink.in input").center()));
        assert_eq!(ui.draft().source, source);
    }

    #[test]
    fn graphical_wiring_space_activates_ports_and_history_without_playback() {
        let mut ui = Headless::new(SOURCE);
        ui.space("audio.source.out output");
        ui.space("gain.in input");
        let connected = ui.graph();
        assert_eq!(connected["wires"][1]["to"], "gain.in");
        ui.space("Undo patch edit");
        assert_eq!(ui.draft().source, SOURCE);
        ui.space("Redo patch edit");
        assert_eq!(ui.graph(), connected);
        ui.click("Patch wires");
        ui.space("Remove gain.out → sink.in");
        assert_eq!(ui.graph()["wires"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn graphical_wiring_preserves_draft_data_and_validates_each_revision() {
        let mut ui = Headless::new(SOURCE);
        ui.click("Validate draft");
        assert!(matches!(ui.draft().validation, Some(Ok(()))));
        ui.click("audio.source.out output");
        ui.click("gain.amount input");
        assert_eq!(ui.draft().source, SOURCE);
        assert!(matches!(ui.draft().validation, Some(Ok(()))));

        ui.drag("audio.source.out output", "gain.in input");
        let connected = ui.graph();
        assert_eq!(
            connected["wires"][1],
            json!({"from":"audio.source.out","to":"gain.in"})
        );
        assert_eq!(connected["wires"][0]["future"], "preserve");
        assert_eq!(connected["futureRoot"], json!({"keep":true}));
        assert_eq!(connected["meta"]["future"], 2);
        assert!(ui.draft().validation.is_none());
        assert!(!ui.draft().submitted);
        assert!(ui.control("Save source").1.is_disabled());
        ui.click("Validate draft");
        assert!(matches!(ui.draft().validation, Some(Ok(()))));

        ui.click("level.out output");
        ui.click("gain.in input");
        assert_eq!(ui.graph(), connected);
        assert!(matches!(ui.draft().validation, Some(Ok(()))));

        ui.click("Undo patch edit");
        assert_eq!(ui.draft().source, SOURCE);
        assert!(ui.draft().validation.is_none());
        ui.click("Redo patch edit");
        assert_eq!(ui.graph(), connected);
        ui.click("Patch wires");
        ui.click("Remove gain.out → sink.in");
        assert_eq!(
            ui.graph()["wires"],
            json!([{"from":"audio.source.out","to":"gain.in"}])
        );
        ui.click("Undo patch edit");
        assert_eq!(ui.graph(), connected);
    }

    #[test]
    fn graphical_input_rewire_is_atomic_and_undoable() {
        let source = SOURCE.replace("gain.out", "level.out");
        let mut ui = Headless::new(&source);
        ui.drag("sink.in input", "gain.amount input");
        assert_eq!(
            ui.graph()["wires"],
            json!([
                {"from":"level.out", "to":"gain.amount", "future":"preserve"}
            ])
        );
        ui.click("Undo patch edit");
        assert_eq!(ui.draft().source, source);
        ui.click("Redo patch edit");
        assert_eq!(ui.graph()["wires"][0]["to"], "gain.amount");
    }

    #[test]
    fn graphical_wiring_uses_formula_and_parameter_ports() {
        let source = json!({
            "format":"nota.patch", "formatVersion":1, "kind":"audioEffect",
            "params":[{"id":"level","default":0.5}],
            "blocks":[
                {"id":"input","type":"audio.in"},
                {"id":"control","type":"param.out"},
                {"id":"formula","type":"formula","inputs":["wave","level"],
                 "outputs":["scaled"],"formula":"scaled = wave * level"},
                {"id":"gain","type":"audio.gain"},
                {"id":"sink","type":"audio.out"}
            ],
            "wires":[{"from":"gain.out","to":"sink.in"}],
        })
        .to_string();
        let mut ui = Headless::new(&source);
        for (from, to) in [
            ("input.out output", "formula.wave input"),
            ("control.level output", "formula.level input"),
            ("formula.scaled output", "gain.amount input"),
        ] {
            ui.click(from);
            ui.click(to);
        }
        assert_eq!(ui.graph()["wires"].as_array().unwrap().len(), 3);
        ui.click("formula.scaled output");
        ui.click("gain.in input");
        assert_eq!(
            ui.graph()["wires"][3],
            json!({"from":"formula.scaled","to":"gain.in"})
        );
        ui.click("Validate draft");
        assert!(matches!(ui.draft().validation, Some(Ok(()))));
        ui.key(egui::Key::F, egui::Modifiers::CTRL);
        ui.frame(vec![egui::Event::Text("wave * LEVEL".into())]);
        ui.click("formula · Formula");
        let board = ui.bounds("Patch board");
        assert!((ui.bounds("formula.scaled output").left() - board.center().x).abs() < 1.0);
        assert!(matches!(ui.draft().validation, Some(Ok(()))));
    }

    #[test]
    fn custom_patch_review_stages_verified_graph_without_saving_or_approval() {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[{"type":0,"devices":[{"builtinKind":28}]}]
            }))
            .unwrap();
        let session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let before = session.stamp();
        let mut inspector = Inspector::default();
        let source = r#"{
           "format":"nota.patch","formatVersion":1,"kind":"audioEffect",
           "blocks":[{"id":"input","type":"audio.in"},{"id":"output","type":"audio.out"}],
           "wires":[{"from":"input.out","to":"output.in"}]
        }"#;
        use crate::scripting::DraftOrigin;
        let invalid = source.replace("output.in", "output.amount");
        assert!(
            inspector
                .stage_proposal(&session, track, 0, &invalid, "Test", DraftOrigin::Mcp)
                .is_err()
        );
        assert!(inspector.proposal.is_none());
        inspector
            .stage_proposal(&session, track, 0, source, "Test", DraftOrigin::Mcp)
            .unwrap();
        let proposal = inspector.proposal.as_ref().unwrap();
        let draft = &proposal.draft;
        let request = &proposal.request;
        assert_eq!((draft.source.as_str(), request.as_str()), (source, "Test"));
        assert_eq!(draft.stamp, before);
        assert!(draft.validation.is_none() && !draft.submitted);
        assert!(validate(&draft.source, Kind::Audio).is_ok());
        assert!(validate(&draft.source, Kind::Midi).is_err());
        assert_eq!(session.stamp(), before);
        assert!(session.document().manifest()["tracks"][0]["devices"][0]["state"].is_null());
        assert!(
            inspector
                .stage_proposal(&session, track, 0, source, "Local", DraftOrigin::Script)
                .is_err()
        );
        inspector.revoke_mcp_draft();
        assert!(inspector.proposal.is_none());
        assert!(
            inspector
                .stage_proposal(&session, track, 0, &invalid, "Local", DraftOrigin::Script)
                .is_err()
        );
        inspector
            .stage_proposal(&session, track, 0, source, "Local", DraftOrigin::Script)
            .unwrap();
        inspector.revoke_mcp_draft();
        assert_eq!(inspector.proposal.as_ref().unwrap().request, "Local");
        inspector.clear_stale_proposal(Some(ProjectSession::new(ProjectDocument::new()).stamp()));
        assert!(inspector.proposal.is_none());
        assert!(!session.can_undo());
    }
}
