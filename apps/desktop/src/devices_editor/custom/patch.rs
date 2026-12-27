// SPDX-License-Identifier: AGPL-3.0-only
// Patch board conventions adapted from Nota DAW Team and contributors (2026).

use std::collections::{HashMap, VecDeque};

use eframe::egui::{
    self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
    epaint::CubicBezierShape,
};
use ndms_session::device_patch::{BlockPorts, DevicePatch, Signal};
use serde_json::{Value, json};

use crate::{theme, workspace_ui::project_focus};

const HISTORY_LIMIT: usize = 32;
const BOX_WIDTH: f32 = 144.0;
const PORT_HEIGHT: f32 = 20.0;
const HEADER_HEIGHT: f32 = 35.0;

#[derive(Default)]
pub(super) struct Editor {
    pending: Option<PendingWire>,
    undo: VecDeque<String>,
    redo: VecDeque<String>,
    error: Option<String>,
}

struct PendingWire {
    from: String,
    moving: Option<usize>,
    dragging: bool,
}

enum WireEdit {
    Connect { pending: PendingWire, to: String },
    Remove(usize),
}

impl Editor {
    pub(super) fn edit(&mut self, ui: &mut Ui, source: &mut String) -> bool {
        let history = ui
            .horizontal(|ui| {
                let undo =
                    ui.add_enabled(!self.undo.is_empty(), egui::Button::new("Undo wire edit"));
                let redo =
                    ui.add_enabled(!self.redo.is_empty(), egui::Button::new("Redo wire edit"));
                if project_focus(ui, undo).clicked() {
                    self.undo.pop_back().map(|before| (before, &mut self.redo))
                } else if project_focus(ui, redo).clicked() {
                    self.redo.pop_back().map(|after| (after, &mut self.undo))
                } else {
                    None
                }
            })
            .inner;
        if let Some((revision, opposite)) = history {
            opposite.push_back(std::mem::replace(source, revision));
            self.pending = None;
            self.error = None;
            return true;
        }
        let patch = match DevicePatch::parse(source) {
            Ok(patch) => patch,
            Err(error) => {
                ui.colored_label(theme::WARNING, error.to_string());
                return false;
            }
        };
        ui.strong(patch.name());
        let mut wire_edit = None;
        if !patch.blocks.is_empty() {
            match patch.ports() {
                Ok(ports) => wire_edit = self.board(ui, &patch, &ports),
                Err(error) => {
                    ui.colored_label(theme::WARNING, error);
                }
            }
        }

        let mut values = Vec::new();
        egui::CollapsingHeader::new("Patch values").show(ui, |ui| {
            for (index, block) in patch.blocks.iter().enumerate() {
                for (name, value) in &block.params {
                    if let Some(mut value) = value.as_f64() {
                        ui.horizontal(|ui| {
                            ui.label(format!("{}.{}", block.id, name));
                            if ui
                                .add(egui::DragValue::new(&mut value).speed(0.01))
                                .changed()
                                && value.is_finite()
                            {
                                values.push((index, name, value));
                            }
                        });
                    }
                }
            }
        });
        if !patch.wires.is_empty() {
            egui::CollapsingHeader::new("Patch wires").show(ui, |ui| {
                for (index, wire) in patch.wires.iter().enumerate() {
                    ui.push_id(index, |ui| {
                        let remove = ui.button(format!("Remove {} → {}", wire.from, wire.to));
                        if project_focus(ui, remove).clicked() {
                            wire_edit = Some(WireEdit::Remove(index));
                        }
                    });
                }
            });
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::WARNING, error);
        }
        if values.is_empty() && wire_edit.is_none() {
            return false;
        }
        let Ok(mut document) = serde_json::from_str::<Value>(source) else {
            return false;
        };
        for (index, name, value) in &values {
            document["blocks"][*index]["params"][*name] = (*value).into();
        }
        let wiring = wire_edit.is_some();
        if let Some(edit) = wire_edit {
            let mut wires = document["wires"].as_array().cloned().unwrap_or_default();
            match edit {
                WireEdit::Connect { pending, to } => match pending.moving {
                    Some(index) => {
                        if wires[index]["to"] == to {
                            return false;
                        }
                        wires[index]["to"] = to.into();
                    }
                    None => wires.push(json!({"from": pending.from, "to": to})),
                },
                WireEdit::Remove(index) => {
                    wires.remove(index);
                }
            }
            document["wires"] = wires.into();
        }
        let pretty = serde_json::to_string_pretty(&document).expect("serializable JSON value");
        let edited = if pretty.len() <= 256 * 1024 {
            pretty
        } else {
            document.to_string()
        };
        if let Err(error) = DevicePatch::parse(&edited) {
            self.error = Some(error.to_string());
            return false;
        }
        self.error = None;
        self.pending = None;
        self.redo.clear();
        if wiring && values.is_empty() {
            if self.undo.len() == HISTORY_LIMIT {
                self.undo.pop_front();
            }
            self.undo.push_back(std::mem::take(source));
        } else {
            self.undo.clear();
        }
        *source = edited;
        true
    }

    fn board(
        &mut self,
        ui: &mut Ui,
        patch: &DevicePatch,
        ports: &[BlockPorts<'_>],
    ) -> Option<WireEdit> {
        if self.pending.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.label("Choose a destination input.");
                if ui.button("Cancel wiring").clicked()
                    || ui.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    self.pending = None;
                    self.error = None;
                }
            });
        } else {
            ui.label("Connect an output to an input. Pick up a connected input to move its wire.");
        }
        let columns = (ui.available_width() / 166.0).floor().max(1.0) as usize;
        let heights: Vec<_> = ports
            .iter()
            .map(|ports| {
                HEADER_HEIGHT + PORT_HEIGHT * ports.inputs.len().max(ports.outputs.len()) as f32
            })
            .collect();
        let row_height = heights.iter().copied().fold(0.0_f32, f32::max) + 12.0;
        let mut minimum = Vec2::ZERO;
        let mut maximum = Vec2::ZERO;
        let corners: Vec<_> = patch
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
                minimum = minimum.min(corner);
                maximum = maximum.max(corner + Vec2::new(BOX_WIDTH, heights[index]));
                corner
            })
            .collect();

        egui::ScrollArea::both()
            .id_salt("device-patch-board")
            .max_height(236.0)
            .show(ui, |ui| {
                let (canvas, _) =
                    ui.allocate_exact_size(maximum - minimum + Vec2::splat(20.0), Sense::hover());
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
                    let rect = Rect::from_min_size(
                        canvas.min + corners[index] - minimum + Vec2::splat(10.0),
                        Vec2::new(BOX_WIDTH, heights[index]),
                    );
                    painter.rect(
                        rect,
                        4.0,
                        ui.visuals().faint_bg_color,
                        ui.visuals().widgets.noninteractive.bg_stroke,
                        StrokeKind::Inside,
                    );
                    for (row, label) in [&block.block_type, &block.id].into_iter().enumerate() {
                        painter.with_clip_rect(rect.shrink(4.0)).text(
                            rect.left_top() + Vec2::new(6.0, 4.0 + 14.0 * row as f32),
                            Align2::LEFT_TOP,
                            label,
                            FontId::monospace(11.0),
                            ui.visuals().text_color(),
                        );
                    }
                    let block_ports = &ports[index];
                    for (output, ports) in
                        [(false, &block_ports.inputs), (true, &block_ports.outputs)]
                    {
                        for (row, &(name, signal)) in ports.iter().enumerate() {
                            let endpoint = format!("{}.{name}", block.id);
                            let top = rect.top() + HEADER_HEIGHT + row as f32 * PORT_HEIGHT;
                            let left = if output { rect.center().x } else { rect.left() };
                            let cell = Rect::from_min_size(
                                Pos2::new(left, top),
                                Vec2::new(BOX_WIDTH / 2.0, PORT_HEIGHT),
                            );
                            let anchor = if output {
                                cell.right_center()
                            } else {
                                cell.left_center()
                            };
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
                            let button =
                                egui::Button::new(egui::RichText::new(name).color(ink(signal)))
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
                            painter.circle_filled(anchor, 3.0, ink(signal));
                            if output {
                                if response.clicked() || response.drag_started() {
                                    self.pending = Some(PendingWire {
                                        from: endpoint.clone(),
                                        moving: None,
                                        dragging: response.drag_started(),
                                    });
                                    self.error = None;
                                }
                                outputs.insert(endpoint, (anchor, signal));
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
                                inputs.insert(endpoint, anchor);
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
                        wires.push(curve(from, to, ink(signal)));
                    }
                }
                if let Some(pending) = &self.pending
                    && let (Some(&(from, signal)), Some(to)) = (outputs.get(&pending.from), pointer)
                {
                    wires.push(curve(from, to, ink(signal)));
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
                        } else {
                            return Some(WireEdit::Connect { pending, to });
                        }
                    }
                }
                None
            })
            .inner
    }
}

fn ink(signal: Signal) -> Color32 {
    match signal {
        Signal::Audio => theme::GREEN,
        Signal::Control => theme::AMBER,
        Signal::Midi => theme::SOLO,
    }
}

fn curve(from: Pos2, to: Pos2, color: Color32) -> egui::Shape {
    let bend = ((to.x - from.x).abs() * 0.45).clamp(20.0, 100.0);
    CubicBezierShape::from_points_stroke(
        [
            from,
            from + egui::vec2(bend, 0.0),
            to - egui::vec2(bend, 0.0),
            to,
        ],
        false,
        Color32::TRANSPARENT,
        Stroke::new(1.5, color),
    )
    .into()
}

#[cfg(test)]
mod tests {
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
                selection: Selection {
                    stamp,
                    device: Device {
                        track,
                        id: session.device_id(track, stage, 0).unwrap(),
                        stage,
                    },
                    review: None,
                    telemetry: None,
                    remembered: false,
                    feedback: None,
                    draft: Some(Draft {
                        stamp,
                        source: source.to_owned(),
                        samples: Vec::new(),
                        patch_editor: Default::default(),
                        validation: None,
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
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 800.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let mut actions = Vec::new();
                    self.app.shortcuts(ctx, &mut actions);
                    assert!(actions.is_empty(), "wiring activated a desktop shortcut");
                    egui::CentralPanel::default().show(ctx, |ui| {
                        edit_source(ui, &mut self.selection, Kind::Audio, &mut commands);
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
            self.frame(Vec::new())
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .find(|(_, node)| node.label() == Some(label))
                .unwrap_or_else(|| panic!("missing control {label:?}"))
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

        fn space(&mut self, label: &str) {
            let (target, _) = self.control(label);
            self.frame(vec![egui::Event::AccessKitActionRequest(
                accesskit::ActionRequest {
                    action: accesskit::Action::Focus,
                    target,
                    data: None,
                },
            )]);
            self.frame(
                [true, false]
                    .map(|pressed| egui::Event::Key {
                        key: egui::Key::Space,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    })
                    .into(),
            );
        }

        fn drag(&mut self, from: &str, to: &str) {
            let center = |node: accesskit::Node| {
                let bounds = node.bounds().unwrap();
                Pos2::new(
                    ((bounds.x0 + bounds.x1) / 2.0) as f32,
                    ((bounds.y0 + bounds.y1) / 2.0) as f32,
                )
            };
            let start = center(self.control(from).1);
            let end = center(self.control(to).1);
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
    fn graphical_wiring_space_activates_ports_and_history_without_playback() {
        let mut ui = Headless::new(SOURCE);
        ui.space("audio.source.out output");
        ui.space("gain.in input");
        let connected = ui.graph();
        assert_eq!(connected["wires"][1]["to"], "gain.in");
        ui.space("Undo wire edit");
        assert_eq!(ui.draft().source, SOURCE);
        ui.space("Redo wire edit");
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

        ui.click("Undo wire edit");
        assert_eq!(ui.draft().source, SOURCE);
        assert!(ui.draft().validation.is_none());
        ui.click("Redo wire edit");
        assert_eq!(ui.graph(), connected);
        ui.click("Patch wires");
        ui.click("Remove gain.out → sink.in");
        assert_eq!(
            ui.graph()["wires"],
            json!([{"from":"audio.source.out","to":"gain.in"}])
        );
        ui.click("Undo wire edit");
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
        ui.click("Undo wire edit");
        assert_eq!(ui.draft().source, source);
        ui.click("Redo wire edit");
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
        let invalid = source.replace("output.in", "output.amount");
        assert!(
            inspector
                .stage_mcp_draft(&session, track, 0, &invalid, "Test")
                .is_err()
        );
        assert!(inspector.mcp_draft.is_none());
        inspector
            .stage_mcp_draft(&session, track, 0, source, "Test")
            .unwrap();
        let (_, draft, request) = inspector.mcp_draft.as_ref().unwrap();
        assert_eq!((draft.source.as_str(), request.as_str()), (source, "Test"));
        assert_eq!(draft.stamp, before);
        assert!(draft.validation.is_none() && !draft.submitted);
        assert!(validate(&draft.source, Kind::Audio).is_ok());
        assert!(validate(&draft.source, Kind::Midi).is_err());
        assert_eq!(session.stamp(), before);
        assert!(session.document().manifest()["tracks"][0]["devices"][0]["state"].is_null());
    }
}
