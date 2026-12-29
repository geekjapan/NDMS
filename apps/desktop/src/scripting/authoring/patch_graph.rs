// SPDX-License-Identifier: AGPL-3.0-only
// Patch document and port conventions adapted from Nota DAW Team and contributors (2026).

use std::collections::{HashMap, HashSet, VecDeque};
use std::mem;
use std::sync::{Arc, LazyLock};

use eframe::egui::{self, Color32, Pos2, Rect, Shape, Stroke, Ui, vec2};
use ndms_scripts::{
    CallableTool, Fingerprint, MAX_TOOL_PATCH_BLOCKS, MAX_TOOL_PATCH_WIRES, ParameterKind,
    ToolDeclaration, ToolPatchPorts, preview_tool_patch_with_tools, tool_patch_block_kinds,
    tool_patch_ports, tool_patch_value_wire_error,
};
use ndms_session::ProjectSession;
use serde_json::{Value, json};

use crate::theme;

const HISTORY_LIMIT: usize = 32;

static BLOCK_KINDS: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut kinds: Vec<_> = tool_patch_block_kinds().collect();
    kinds.sort_unstable();
    kinds.dedup();
    let run = kinds
        .iter()
        .position(|kind| kind == "event.run")
        .expect("On run block");
    kinds[..=run].rotate_right(1);
    kinds
});

const USER_TOOL_PORTS: ToolPatchPorts = ToolPatchPorts {
    event_input: true,
    event_outputs: &["done"],
    value_inputs: &[],
    value_outputs: &["result"],
    inline_fields: &[],
};

fn block_ports<'a>(
    kind: &str,
    tools: &'a [Arc<CallableTool>],
) -> Option<(ToolPatchPorts, Vec<&'a str>)> {
    if let Some(schema) = tool_patch_ports(kind) {
        return Some((schema, schema.value_inputs.to_vec()));
    }
    let params = user_tool_declaration(kind, tools)?
        .params
        .keys()
        .map(String::as_str)
        .collect();
    Some((USER_TOOL_PORTS, params))
}

fn user_tool_declaration<'a>(
    kind: &str,
    tools: &'a [Arc<CallableTool>],
) -> Option<&'a ToolDeclaration> {
    let name = format!("user_{}", kind.strip_prefix("user.")?);
    tools
        .iter()
        .map(|tool| tool.declaration())
        .find(|declaration| declaration.mcp_name() == name)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WireKind {
    Event,
    Value,
}

fn output_kind(block: &str, port: &str) -> Option<WireKind> {
    let schema = tool_patch_ports(block)
        .or_else(|| block.starts_with("user.").then_some(USER_TOOL_PORTS))?;
    if schema.event_outputs.contains(&port) {
        return Some(WireKind::Event);
    }
    schema
        .value_outputs
        .contains(&port)
        .then_some(WireKind::Value)
}

#[derive(Default)]
pub(super) struct Editor {
    pub(super) raw: bool,
    pub(super) edited: bool,
    palette: String,
    selected: Option<String>,
    output: Option<(String, &'static str)>,
    field: Option<(String, String)>,
    error: Option<&'static str>,
    preview: Option<Result<String, String>>,
    undo: VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
    focus_area: Option<egui::Id>,
}

struct Snapshot {
    source: String,
    edited: bool,
}

struct Graph(Value);

impl Graph {
    fn parse(source: &str, name: &str) -> Result<Self, &'static str> {
        if source.is_empty() {
            return Ok(Self(json!({
                "format": "nota.patch", "formatVersion": 1, "kind": "tool",
                "meta": {"name": name}, "blocks": [], "wires": [], "layout": {}
            })));
        }
        Fingerprint::of(source).map_err(|_| "Patch source is too large or contains NUL.")?;
        let data: Value = serde_json::from_str(source).map_err(|_| "Invalid patch JSON.")?;
        if data["format"] != "nota.patch" || data["formatVersion"] != 1 || data["kind"] != "tool" {
            return Err("Expected a Nota v1 tool patch.");
        }
        let blocks = data["blocks"]
            .as_array()
            .ok_or("Expected a list of blocks.")?;
        let wires = data["wires"]
            .as_array()
            .ok_or("Expected a list of wires.")?;
        if blocks.len() > MAX_TOOL_PATCH_BLOCKS || wires.len() > MAX_TOOL_PATCH_WIRES {
            return Err("Patch exceeds its block or wire limit.");
        }
        let mut ids = HashSet::new();
        if blocks.iter().any(|block| {
            block["id"]
                .as_str()
                .is_none_or(|id| id.is_empty() || !ids.insert(id))
                || !block["type"].is_string()
                || block
                    .get("params")
                    .is_some_and(|params| !params.is_object())
        }) {
            return Err("Blocks require a unique ID, type, and valid parameters.");
        }
        if wires.iter().any(|wire| endpoints(wire).is_none()) {
            return Err("Wires require two block and port endpoints.");
        }
        Ok(Self(data))
    }

    fn blocks(&self) -> &[Value] {
        self.0["blocks"].as_array().expect("checked blocks")
    }

    fn block(&self, id: &str) -> Option<&Value> {
        self.blocks()
            .iter()
            .find(|block| block["id"].as_str() == Some(id))
    }

    fn wires(&self) -> &[Value] {
        self.0["wires"].as_array().expect("checked wires")
    }

    fn connections(&self) -> impl Iterator<Item = (Endpoint<'_>, Endpoint<'_>, Option<WireKind>)> {
        let blocks: HashMap<_, _> = self
            .blocks()
            .iter()
            .filter_map(|block| Some((block["id"].as_str()?, block["type"].as_str()?)))
            .collect();
        self.wires()
            .iter()
            .filter_map(endpoints)
            .map(move |(from, to)| {
                let kind = blocks
                    .get(from.0)
                    .and_then(|block| output_kind(block, from.1));
                (from, to, kind)
            })
    }

    fn add(&mut self, kind: &str) -> Result<String, &'static str> {
        if self.blocks().len() >= MAX_TOOL_PATCH_BLOCKS {
            return Err("Patch exceeds its block limit.");
        }
        if kind == "event.run" && self.blocks().iter().any(|block| block["type"] == kind) {
            return Err("A patch can have only one On run block.");
        }
        let id = (1..=MAX_TOOL_PATCH_BLOCKS)
            .map(|number| format!("block{number}"))
            .find(|id| self.block(id).is_none())
            .expect("fewer blocks than available IDs");
        self.0["blocks"]
            .as_array_mut()
            .expect("checked blocks")
            .push(json!({"id": id, "type": kind, "params": {}}));
        Ok(id)
    }

    fn remove(&mut self, id: &str) {
        self.0["blocks"]
            .as_array_mut()
            .expect("checked blocks")
            .retain(|block| block["id"].as_str() != Some(id));
        self.0["wires"]
            .as_array_mut()
            .expect("checked wires")
            .retain(|wire| endpoints(wire).is_none_or(|(from, to)| from.0 != id && to.0 != id));
        if let Some(layout) = self.0.get_mut("layout").and_then(Value::as_object_mut) {
            layout.remove(id);
        }
    }

    fn connect(
        &mut self,
        from: (&str, &str),
        to: (&str, &str),
        kind: WireKind,
        tools: &[Arc<CallableTool>],
    ) -> Result<(), &'static str> {
        let output_error = "Choose an output on a supported block.";
        let input_error = "Choose an input on a supported block.";
        let source = self.block(from.0).ok_or(output_error)?;
        let from_kind = source["type"].as_str().ok_or(output_error)?;
        let to_kind = self
            .block(to.0)
            .and_then(|block| block["type"].as_str())
            .ok_or(input_error)?;
        block_ports(from_kind, tools).ok_or(output_error)?;
        let (input, inputs) = block_ports(to_kind, tools).ok_or(input_error)?;
        let accepts_input = match kind {
            WireKind::Event => input.event_input && to.1 == "run",
            WireKind::Value => inputs.contains(&to.1),
        };
        if !accepts_input || output_kind(from_kind, from.1) != Some(kind) {
            return Err(
                "Connect an event output to an event input or a value output to a value input.",
            );
        }
        if kind == WireKind::Value
            && let Some(tool) = user_tool_declaration(to_kind, tools)
            && let Some(reason) = tool_patch_value_wire_error(
                from_kind,
                from.1,
                source["params"].as_object(),
                to.1,
                tool,
            )
        {
            return Err(reason);
        }
        if self.wires().len() >= MAX_TOOL_PATCH_WIRES {
            return Err("Patch exceeds its wire limit.");
        }
        let mut links: HashMap<&str, Vec<&str>> = HashMap::new();
        for (a, b, existing_kind) in self.connections() {
            if b == to && (a == from || kind == WireKind::Value && existing_kind == Some(kind)) {
                return Err(
                    "This connection already exists or the value input is already connected.",
                );
            }
            if existing_kind == Some(kind) {
                links.entry(a.0).or_default().push(b.0);
            }
        }
        let mut next = vec![to.0];
        let mut visited = HashSet::new();
        while let Some(id) = next.pop() {
            if id == from.0 {
                return Err("This connection would create a cycle.");
            }
            if visited.insert(id)
                && let Some(targets) = links.get(id)
            {
                next.extend(targets);
            }
        }
        self.0["wires"].as_array_mut().expect("checked wires").push(
            json!({"from": format!("{}.{}", from.0, from.1), "to": format!("{}.{}", to.0, to.1)}),
        );
        Ok(())
    }

    fn set_field(&mut self, id: &str, field: &str, value: Option<Value>) -> bool {
        let block = self.0["blocks"]
            .as_array_mut()
            .expect("checked blocks")
            .iter_mut()
            .find(|block| block["id"].as_str() == Some(id))
            .expect("selected block");
        if block["params"].get(field) == value.as_ref() {
            return false;
        }
        if let Some(value) = value {
            block["params"][field] = value;
        } else if let Some(params) = block["params"].as_object_mut() {
            params.remove(field);
        }
        true
    }
}

type Endpoint<'a> = (&'a str, &'a str);

fn endpoints(wire: &Value) -> Option<(Endpoint<'_>, Endpoint<'_>)> {
    Some((
        wire["from"].as_str()?.rsplit_once('.')?,
        wire["to"].as_str()?.rsplit_once('.')?,
    ))
}

impl Editor {
    pub(super) fn source_changed(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.reset_transient();
    }

    pub(super) fn tools_changed(&mut self) {
        self.preview = None;
    }

    fn reset_transient(&mut self) {
        self.selected = None;
        self.output = None;
        self.field = None;
        self.error = None;
        self.preview = None;
    }

    fn step(&mut self, source: &mut String, redo: bool) {
        let snapshot = if redo {
            self.redo.pop()
        } else {
            self.undo.pop_back()
        };
        if let Some(snapshot) = snapshot {
            let current = Snapshot {
                source: mem::replace(source, snapshot.source),
                edited: mem::replace(&mut self.edited, snapshot.edited),
            };
            if redo {
                self.undo.push_back(current);
            } else {
                self.redo.push(current);
            }
            self.reset_transient();
        }
    }

    pub(super) fn history_shortcuts(&mut self, ctx: &egui::Context, source: &mut String) {
        let Some(area) = self.focus_area.and_then(|id| ctx.read_response(id)) else {
            return;
        };
        let Some(focused) = ctx
            .memory(|memory| memory.focused())
            .and_then(|id| ctx.read_response(id))
        else {
            return;
        };
        if focused.layer_id != area.layer_id
            || !focused.interact_rect.is_positive()
            || !area.interact_rect.contains_rect(focused.interact_rect)
        {
            return;
        }
        let handled = ctx.input_mut(|input| {
            if !input.focused {
                return false;
            }
            let before = input.events.len();
            input.events.retain(|event| match event {
                egui::Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } if (modifiers.command || modifiers.ctrl) && !modifiers.alt => {
                    match key {
                        egui::Key::Z => self.step(source, modifiers.shift),
                        egui::Key::Y => self.step(source, true),
                        _ => return true,
                    }
                    false
                }
                _ => true,
            });
            before != input.events.len()
        });
        if handled {
            area.request_focus();
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        source: &mut String,
        name: &str,
        session: &ProjectSession,
        tools: &[Arc<CallableTool>],
    ) {
        let area = ui
            .scope_builder(
                egui::UiBuilder::new().sense(egui::Sense::focusable_noninteractive()),
                |ui| self.show_graph(ui, source, name, session, tools),
            )
            .response;
        self.focus_area = Some(area.id);
        if let Some(pos) = ui.input(|input| {
            input
                .pointer
                .primary_clicked()
                .then(|| input.pointer.interact_pos())
                .flatten()
        }) && area.interact_rect.contains(pos)
            && ui.ctx().layer_id_at(pos) == Some(area.layer_id)
            && ui.memory(|memory| memory.focused()).is_none()
        {
            area.request_focus();
        }
    }

    fn show_graph(
        &mut self,
        ui: &mut Ui,
        source: &mut String,
        name: &str,
        session: &ProjectSession,
        tools: &[Arc<CallableTool>],
    ) {
        ui.horizontal(|ui| {
            for (redo, label, enabled, modifiers) in [
                (
                    false,
                    "Undo patch edit",
                    !self.undo.is_empty(),
                    egui::Modifiers::COMMAND,
                ),
                (
                    true,
                    "Redo patch edit",
                    !self.redo.is_empty(),
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                ),
            ] {
                let shortcut = egui::KeyboardShortcut::new(modifiers, egui::Key::Z);
                if ui
                    .add_enabled(enabled, egui::Button::new(label))
                    .on_hover_text(ui.ctx().format_shortcut(&shortcut))
                    .clicked()
                {
                    self.step(source, redo);
                }
            }
        });
        let mut graph = match Graph::parse(source, name) {
            Ok(graph) => graph,
            Err(error) => {
                ui.colored_label(
                    theme::DANGER,
                    format!("{error} Open JSON to repair the source."),
                );
                return;
            }
        };
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            let users: Vec<_> = tools
                .iter()
                .map(|t| t.declaration().mcp_name().replacen("user_", "user.", 1))
                .collect();
            if self.palette.is_empty()
                || (self.palette.starts_with("user.") && !users.contains(&self.palette))
            {
                self.palette.clone_from(&BLOCK_KINDS[0]);
            }
            egui::ComboBox::from_id_salt("tool-patch-block-kind")
                .selected_text(&self.palette)
                .show_ui(ui, |ui| {
                    for kind in BLOCK_KINDS.iter().chain(&users) {
                        if ui.selectable_label(&self.palette == kind, kind).clicked() {
                            self.palette.clone_from(kind);
                        }
                    }
                });
            if ui.button("Add block").clicked() {
                match graph.add(&self.palette) {
                    Ok(id) => {
                        self.selected = Some(id);
                        self.field = None;
                        changed = true;
                    }
                    Err(error) => self.error = Some(error),
                }
            }
        });
        if self
            .selected
            .as_ref()
            .is_some_and(|id| graph.block(id).is_none())
        {
            self.selected = None;
            self.field = None;
        }
        if self
            .output
            .as_ref()
            .is_some_and(|(id, _)| graph.block(id).is_none())
        {
            self.output = None;
        }
        self.board(ui, &graph);
        if let Some(id) = self.selected.clone() {
            changed |= self.inspector(ui, &mut graph, &id, session, tools);
        }
        if !graph.wires().is_empty() {
            ui.collapsing("Connections", |ui| {
                let mut remove = None;
                for (index, wire) in graph.wires().iter().enumerate() {
                    ui.push_id(index, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let from = wire["from"].as_str().unwrap_or_default();
                            let to = wire["to"].as_str().unwrap_or_default();
                            ui.label(format!("{from} → {to}"));
                            if ui.button("Remove connection").clicked() {
                                remove = Some(index);
                            }
                        });
                    });
                }
                if let Some(index) = remove {
                    graph.0["wires"]
                        .as_array_mut()
                        .expect("checked wires")
                        .remove(index);
                    changed = true;
                }
            });
        }
        if changed {
            let next = serde_json::to_string_pretty(&graph.0).expect("patch JSON");
            if Fingerprint::of(&next).is_ok() {
                if self.undo.len() == HISTORY_LIMIT {
                    self.undo.pop_front();
                }
                self.undo.push_back(Snapshot {
                    source: mem::replace(source, next),
                    edited: mem::replace(&mut self.edited, true),
                });
                self.redo.clear();
                self.error = None;
                self.preview = None;
            } else {
                self.error = Some("Edited patch exceeds its source size limit.");
            }
        }
        if let Some(error) = self.error {
            ui.colored_label(theme::DANGER, error);
        }
        if ui.button("Show as script").clicked() {
            self.preview = Some(
                preview_tool_patch_with_tools(source, tools).map_err(|error| error.to_string()),
            );
        }
        match &self.preview {
            Some(Ok(script)) => {
                egui::ScrollArea::vertical()
                    .id_salt("tool-patch-preview")
                    .max_height(160.0)
                    .show(ui, |ui| ui.code(script));
            }
            Some(Err(error)) => {
                ui.colored_label(theme::DANGER, super::super::display_source(error));
            }
            None => {}
        }
    }

    fn board(&mut self, ui: &mut Ui, graph: &Graph) {
        let columns = ((ui.available_width() / 190.0) as usize).clamp(1, 4);
        egui::ScrollArea::vertical()
            .id_salt("tool-patch-board")
            .max_height(180.0)
            .show(ui, |ui| {
                let mut rects = HashMap::new();
                let wires = ui.painter().add(Shape::Noop);
                egui::Grid::new("tool-patch-blocks")
                    .spacing(vec2(25.0, 16.0))
                    .show(ui, |ui| {
                        for (index, block) in graph.blocks().iter().enumerate() {
                            let id = block["id"].as_str().expect("checked block ID");
                            let kind = block["type"].as_str().expect("checked block type");
                            let selected = self.selected.as_deref() == Some(id);
                            let card = ui
                                .push_id(id, |ui| {
                                    ui.add_sized(
                                        [155.0, 32.0],
                                        egui::Button::selectable(selected, format!("{id}\n{kind}")),
                                    )
                                })
                                .inner;
                            let card = card.on_hover_text(format!("{id} · {kind}"));
                            if card.clicked() && !selected {
                                self.selected = Some(id.to_owned());
                                self.field = None;
                            }
                            rects.insert(id, card.rect);
                            if index % columns == columns - 1 {
                                ui.end_row();
                            }
                        }
                    });
                let mut shapes = Vec::new();
                for (from, to, kind) in graph.connections() {
                    let (Some(from), Some(to_box)) = (rects.get(from.0), rects.get(to.0)) else {
                        continue;
                    };
                    let event = kind == Some(WireKind::Event);
                    let offset = vec2(0.0, if event { -3.0 } else { 3.0 });
                    let points = wire_points(from.translate(offset), to_box.translate(offset));
                    if event {
                        shapes.extend(Shape::dashed_line(
                            &points,
                            Stroke::new(1.5, theme::GREEN),
                            4.0,
                            3.0,
                        ));
                    } else {
                        shapes.push(Shape::line(
                            points.to_vec(),
                            Stroke::new(1.5, Color32::LIGHT_BLUE),
                        ));
                    }
                }
                ui.painter().set(wires, Shape::Vec(shapes));
            });
    }

    fn inspector(
        &mut self,
        ui: &mut Ui,
        graph: &mut Graph,
        id: &str,
        session: &ProjectSession,
        tools: &[Arc<CallableTool>],
    ) -> bool {
        let block = graph.block(id).expect("selected block");
        let kind = block["type"].as_str().expect("checked block type");
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("{id} · {kind}"));
            if ui.button("Remove block").clicked() {
                self.selected = None;
            }
        });
        if self.selected.is_none() {
            graph.remove(id);
            return true;
        }
        let Some((schema, inputs)) = block_ports(kind, tools) else {
            ui.colored_label(
                theme::DANGER,
                "This block is unavailable in the tool patch compiler.",
            );
            return false;
        };
        if let Some((origin, port)) = &self.output {
            let cancel = ui
                .horizontal_wrapped(|ui| {
                    ui.label(format!("Connect {origin}.{port} to an input"));
                    ui.button("Cancel connection").clicked()
                })
                .inner;
            if cancel {
                self.output = None;
            }
        }
        let mut input = None;
        ui.horizontal_wrapped(|ui| {
            for port in schema.event_outputs.iter().chain(schema.value_outputs) {
                if ui.button(format!("Output {port}")).clicked() {
                    self.output = Some((id.to_owned(), port));
                    self.error = None;
                }
            }
            for (port, wire_kind) in schema
                .event_input
                .then_some(("run", WireKind::Event))
                .into_iter()
                .chain(inputs.iter().map(|port| (*port, WireKind::Value)))
            {
                let label = match (port, wire_kind) {
                    ("run", WireKind::Event) if inputs.contains(&"run") => {
                        "Input run (event)".into()
                    }
                    ("run", WireKind::Value) => "Input run (value)".into(),
                    _ => format!("Input {port}"),
                };
                if ui
                    .add_enabled(self.output.is_some(), egui::Button::new(label))
                    .clicked()
                {
                    input = Some((port, wire_kind));
                }
            }
        });
        if let (Some((port, wire_kind)), Some((origin, output))) = (input, &self.output) {
            match graph.connect((origin, output), (id, port), wire_kind, tools) {
                Ok(()) => {
                    self.output = None;
                    if wire_kind == WireKind::Value
                        && self.field.as_ref().is_some_and(|(field, _)| field == port)
                    {
                        self.field = None;
                    }
                    return true;
                }
                Err(error) => self.error = Some(error),
            }
        }

        let block = graph.block(id).expect("selected block");
        let wired: HashSet<_> = graph
            .connections()
            .filter_map(|(_, (target, port), kind)| {
                (target == id && kind == Some(WireKind::Value)).then_some(port)
            })
            .collect();
        ui.horizontal_wrapped(|ui| {
            for field in inputs.iter().chain(schema.inline_fields) {
                if ui
                    .add_enabled(
                        !wired.contains(field),
                        egui::Button::new(format!("Set {field}")),
                    )
                    .clicked()
                {
                    let value = block["params"]
                        .get(*field)
                        .map(Value::to_string)
                        .unwrap_or_default();
                    self.field = Some(((*field).to_owned(), value));
                }
            }
        });
        let mut update = None;
        if let Some((field, text)) = &mut self.field {
            if let Some(value) = select_value(ui, session, tools, block, field) {
                update = Some((field.clone(), Some(value)));
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{field} (JSON value)"));
                ui.add(egui::TextEdit::singleline(text).char_limit(32 * 1024));
                if ui.button("Apply value").clicked() {
                    match serde_json::from_str(text) {
                        Ok(value) => update = Some((field.clone(), Some(value))),
                        Err(_) => self.error = Some("Enter a JSON value, using quotes for text."),
                    }
                }
                if ui.button("Clear value").clicked() {
                    update = Some((field.clone(), None));
                }
            });
        }
        if let Some((field, value)) = update {
            self.field = None;
            self.error = None;
            return graph.set_field(id, &field, value);
        }
        false
    }
}

fn select_value(
    ui: &mut Ui,
    session: &ProjectSession,
    tools: &[Arc<CallableTool>],
    block: &Value,
    field: &str,
) -> Option<Value> {
    let kind = block["type"].as_str()?;
    let current = &block["params"][field];
    let parameter = user_tool_declaration(kind, tools).and_then(|tool| tool.params.get(field));
    let parameter_kind = parameter.map(|p| p.kind);
    let track = parameter_kind == Some(ParameterKind::Track)
        || (kind == "value.track" && field == "value")
        || ((kind.starts_with("event.") || kind.starts_with("op."))
            && matches!(field, "trackId" | "track"));
    if track {
        let tracks = session.document().manifest()["tracks"].as_array()?;
        let mut selected = None;
        egui::ScrollArea::vertical()
            .max_height(110.0)
            .id_salt("patch-track")
            .show_rows(
                ui,
                ui.spacing().interact_size.y,
                tracks.len(),
                |ui, range| {
                    for index in range {
                        let Some(id) = session
                            .track_id(index)
                            .and_then(|id| u32::try_from(u64::from(id)).ok())
                        else {
                            continue;
                        };
                        let name = tracks[index]["name"].as_str().unwrap_or_default();
                        if ui
                            .selectable_label(current == id, format!("{id} · {name}"))
                            .clicked()
                        {
                            selected = Some(json!(id));
                        }
                    }
                },
            );
        return selected;
    }

    let definition = kind
        .strip_prefix("op.")
        .and_then(|name| ndms_mcp::Toolsets::default().definition(name));
    let schema = definition
        .as_ref()
        .map(|tool| &tool["inputSchema"]["properties"][field]);
    let boolean = schema.is_some_and(|property| {
        let kind = &property["type"];
        kind == "boolean"
            || kind
                .as_array()
                .is_some_and(|types| types.iter().any(|t| t == "boolean"))
    }) || parameter_kind == Some(ParameterKind::Bool)
        || (kind == "value.yesNo" && field == "value")
        || (kind == "value.param" && field == "default" && block["params"]["kind"] == "yesNo")
        || (matches!(kind, "logic.and" | "logic.or" | "logic.not") && matches!(field, "a" | "b"));
    let choices: &[&str] = match (kind, field) {
        ("logic.math", "op") => &["+", "−", "×", "÷", "mod", "min", "max", "power"],
        ("logic.compare", "op") => &["=", "≠", "<", "≤", ">", "≥"],
        ("logic.if", "op") => &["is yes", "=", "≠", "<", "≤", ">", "≥"],
        ("value.param", "kind") => &["number", "int", "yesNo", "text", "track"],
        (event, "onStop") if event.starts_with("event.") => &["restore", "keep"],
        _ => &[],
    };
    let options = parameter
        .and_then(|p| p.options.as_deref())
        .unwrap_or_default();
    let variants = schema.and_then(|p| p["enum"].as_array());
    if !boolean && choices.is_empty() && options.is_empty() && variants.is_none() {
        return None;
    }
    ui.horizontal_wrapped(|ui| {
        let mut selected = None;
        if boolean {
            for (label, value) in [("Yes", true), ("No", false)] {
                if ui.selectable_label(current == value, label).clicked() {
                    selected = Some(json!(value));
                }
            }
        }
        for choice in choices
            .iter()
            .copied()
            .chain(options.iter().map(String::as_str))
            .chain(variants.into_iter().flatten().filter_map(Value::as_str))
        {
            if ui.selectable_label(current == choice, choice).clicked() {
                selected = Some(json!(choice));
            }
        }
        selected
    })
    .inner
}

fn wire_points(from: Rect, to: Rect) -> [Pos2; 4] {
    let start = from.right_center();
    let end = to.left_center();
    [start, start + vec2(10.0, 0.0), end - vec2(10.0, 0.0), end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_graph_checks_known_user_tool_value_types() {
        use ndms_project::ProjectDocument;
        use ndms_scripts::{ScriptHost, review_session_script};
        use ndms_session::{Command, ProjectSession, ScriptAsset, ScriptAssetKind};

        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::PutScript {
                    asset: ScriptAsset {
                        id: "00000000-0000-4000-8000-000000000001".into(),
                        kind: ScriptAssetKind::Tool,
                        name: "Measure".into(),
                        source:
                            "tool({name:'Measure',params:{amount:number(),run:number()},run(){}});"
                                .into(),
                        version: 1,
                        enabled: true,
                        author: None,
                        description: None,
                    },
                }],
            )
            .unwrap();
        let review = review_session_script(&session, 0).unwrap();
        let declaration = serde_json::from_value(json!({
            "name":"Measure", "params":{"amount":{"type":"number"},"run":{"type":"number"}}
        }))
        .unwrap();
        let host = ScriptHost::new(&std::env::current_exe().unwrap()).unwrap();
        host.approve(review.fingerprint());
        let tools = [host.callable_tool(&session, &review, &declaration).unwrap()];

        let mut graph = Graph::parse("", "Synthetic").unwrap();
        let text = graph.add("value.text").unwrap();
        let callable = graph.add("user.measure").unwrap();
        assert!(
            graph
                .connect(
                    (&text, "out"),
                    (&callable, "amount"),
                    WireKind::Value,
                    &tools
                )
                .is_err()
        );
        assert!(graph.wires().is_empty());
        let number = graph.add("value.number").unwrap();
        graph
            .connect(
                (&number, "out"),
                (&callable, "amount"),
                WireKind::Value,
                &tools,
            )
            .unwrap();

        let another_call = graph.add("user.measure").unwrap();
        graph
            .connect(
                (&callable, "result"),
                (&another_call, "run"),
                WireKind::Value,
                &tools,
            )
            .unwrap();

        graph
            .connect(
                (&another_call, "done"),
                (&callable, "run"),
                WireKind::Event,
                &tools,
            )
            .unwrap();
        assert_eq!(
            graph.connect(
                (&another_call, "result"),
                (&callable, "run"),
                WireKind::Value,
                &tools,
            ),
            Err("This connection would create a cycle.")
        );
    }

    #[test]
    fn editing_graph_rejects_duplicate_and_cyclic_wires_and_removes_incident_connections() {
        let mut graph = Graph::parse("", "Synthetic").unwrap();
        let run = graph.add("event.run").unwrap();
        let first = graph.add("logic.print").unwrap();
        let last = graph.add("logic.print").unwrap();
        graph.set_field(&first, "value", Some(json!("first")));
        graph.set_field(&last, "value", Some(json!("last")));
        assert!(graph.add("event.run").is_err());
        graph
            .connect((&run, "fired"), (&first, "run"), WireKind::Event, &[])
            .unwrap();
        graph
            .connect((&first, "done"), (&last, "run"), WireKind::Event, &[])
            .unwrap();
        assert!(
            graph
                .connect((&run, "fired"), (&first, "run"), WireKind::Event, &[])
                .is_err()
        );
        assert!(
            graph
                .connect((&last, "done"), (&first, "run"), WireKind::Event, &[])
                .is_err()
        );
        let preview = preview_tool_patch_with_tools(&graph.0.to_string(), &[]).unwrap();
        assert!(preview.contains("log(\"first\");\nlog(\"last\");"));
        graph.remove(&first);
        let preview = preview_tool_patch_with_tools(&graph.0.to_string(), &[]).unwrap();
        assert!(!preview.contains("log("));
        assert!(graph.wires().is_empty());
        assert!(graph.block(&last).is_some());
    }
}
