// SPDX-License-Identifier: AGPL-3.0-only
// Patch document and port conventions adapted from Nota DAW Team and contributors (2026).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use eframe::egui::{self, Color32, Pos2, Rect, Shape, Stroke, Ui, vec2};
use ndms_scripts::{
    Fingerprint, MAX_TOOL_PATCH_BLOCKS, MAX_TOOL_PATCH_WIRES, preview_tool_patch,
    tool_patch_block_kinds, tool_patch_ports,
};
use serde_json::{Value, json};

use crate::theme;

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

#[derive(Default)]
pub(super) struct Editor {
    pub(super) raw: bool,
    pub(super) edited: bool,
    palette: usize,
    selected: Option<String>,
    output: Option<(String, &'static str)>,
    field: Option<(&'static str, String)>,
    error: Option<&'static str>,
    preview: Option<Result<String, String>>,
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

    fn connect(&mut self, from: (&str, &str), to: (&str, &str)) -> Result<(), &'static str> {
        let schema = |id| tool_patch_ports(self.block(id)?["type"].as_str()?);
        let output = schema(from.0).ok_or("Choose an output on a supported block.")?;
        let input = schema(to.0).ok_or("Choose an input on a supported block.")?;
        let event = output.event_outputs.contains(&from.1) && input.event_input && to.1 == "run";
        let value = output.value_outputs.contains(&from.1) && input.value_inputs.contains(&to.1);
        if !event && !value {
            return Err(
                "Connect an event output to an event input or a value output to a value input.",
            );
        }
        if self.wires().len() >= MAX_TOOL_PATCH_WIRES {
            return Err("Patch exceeds its wire limit.");
        }
        if self
            .wires()
            .iter()
            .filter_map(endpoints)
            .any(|(a, b)| b == to && (a == from || value))
        {
            return Err("This connection already exists or the value input is already connected.");
        }
        let mut links: HashMap<&str, Vec<&str>> = HashMap::new();
        for (a, b) in self.wires().iter().filter_map(endpoints) {
            if (b.1 == "run") == event {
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

    fn set_field(&mut self, id: &str, field: &str, value: Option<Value>) {
        let block = self.0["blocks"]
            .as_array_mut()
            .expect("checked blocks")
            .iter_mut()
            .find(|block| block["id"].as_str() == Some(id))
            .expect("selected block");
        if let Some(value) = value {
            block["params"][field] = value;
        } else if let Some(params) = block["params"].as_object_mut() {
            params.remove(field);
        }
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
        self.selected = None;
        self.output = None;
        self.field = None;
        self.error = None;
        self.preview = None;
    }

    pub(super) fn show(&mut self, ui: &mut Ui, source: &mut String, name: &str) {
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
            egui::ComboBox::from_id_salt("tool-patch-block-kind")
                .selected_text(&BLOCK_KINDS[self.palette])
                .show_ui(ui, |ui| {
                    for (index, kind) in BLOCK_KINDS.iter().enumerate() {
                        ui.selectable_value(&mut self.palette, index, kind);
                    }
                });
            if ui.button("Add block").clicked() {
                match graph.add(&BLOCK_KINDS[self.palette]) {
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
            changed |= self.inspector(ui, &mut graph, &id);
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
                *source = next;
                self.edited = true;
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
            self.preview = Some(preview_tool_patch(source).map_err(|error| error.to_string()));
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
                for (from, to) in graph.wires().iter().filter_map(endpoints) {
                    let (Some(from), Some(to_box)) = (rects.get(from.0), rects.get(to.0)) else {
                        continue;
                    };
                    let points = wire_points(*from, *to_box);
                    if to.1 == "run" {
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

    fn inspector(&mut self, ui: &mut Ui, graph: &mut Graph, id: &str) -> bool {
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
        let Some(schema) = tool_patch_ports(kind) else {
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
            for port in schema
                .event_input
                .then_some("run")
                .into_iter()
                .chain(schema.value_inputs.iter().copied())
            {
                if ui
                    .add_enabled(
                        self.output.is_some(),
                        egui::Button::new(format!("Input {port}")),
                    )
                    .clicked()
                {
                    input = Some(port);
                }
            }
        });
        if let (Some(port), Some((origin, output))) = (input, &self.output) {
            match graph.connect((origin, output), (id, port)) {
                Ok(()) => {
                    self.output = None;
                    return true;
                }
                Err(error) => self.error = Some(error),
            }
        }

        let block = graph.block(id).expect("selected block");
        ui.horizontal_wrapped(|ui| {
            for field in schema.value_inputs.iter().chain(schema.inline_fields) {
                let wired = graph
                    .wires()
                    .iter()
                    .filter_map(endpoints)
                    .any(|(_, to)| to == (id, *field));
                if ui
                    .add_enabled(!wired, egui::Button::new(format!("Set {field}")))
                    .clicked()
                {
                    let value = block["params"]
                        .get(*field)
                        .map(Value::to_string)
                        .unwrap_or_default();
                    self.field = Some((field, value));
                }
            }
        });
        let mut update = None;
        if let Some((field, text)) = &mut self.field {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{field} (JSON value)"));
                ui.add(egui::TextEdit::singleline(text).char_limit(32 * 1024));
                if ui.button("Apply value").clicked() {
                    match serde_json::from_str(text) {
                        Ok(value) => update = Some((*field, Some(value))),
                        Err(_) => self.error = Some("Enter a JSON value, using quotes for text."),
                    }
                }
                if ui.button("Clear value").clicked() {
                    update = Some((*field, None));
                }
            });
        }
        if let Some((field, value)) = update {
            graph.set_field(id, field, value);
            self.field = None;
            return true;
        }
        false
    }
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
    fn editing_graph_rejects_duplicate_and_cyclic_wires_and_removes_incident_connections() {
        let mut graph = Graph::parse("", "Synthetic").unwrap();
        let run = graph.add("event.run").unwrap();
        let first = graph.add("logic.print").unwrap();
        let last = graph.add("logic.print").unwrap();
        graph.set_field(&first, "value", Some(json!("first")));
        graph.set_field(&last, "value", Some(json!("last")));
        assert!(graph.add("event.run").is_err());
        graph.connect((&run, "fired"), (&first, "run")).unwrap();
        graph.connect((&first, "done"), (&last, "run")).unwrap();
        assert!(graph.connect((&run, "fired"), (&first, "run")).is_err());
        assert!(graph.connect((&last, "done"), (&first, "run")).is_err());
        let preview = preview_tool_patch(&graph.0.to_string()).unwrap();
        assert!(preview.contains("log(\"first\");\nlog(\"last\");"));
        graph.remove(&first);
        let preview = preview_tool_patch(&graph.0.to_string()).unwrap();
        assert!(!preview.contains("log("));
        assert!(graph.wires().is_empty());
        assert!(graph.block(&last).is_some());
    }
}
