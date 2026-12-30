// SPDX-License-Identifier: AGPL-3.0-only
// Patch document and port conventions adapted from Nota DAW Team and contributors (2026).

use crate::settings::loc;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::mem;
use std::sync::{Arc, LazyLock};

use eframe::egui::{self, Pos2, Ui};
use ndms_scripts::{
    CallableTool, Fingerprint, MAX_TOOL_PATCH_BLOCKS, MAX_TOOL_PATCH_WIRES, ParameterKind,
    PatchValueKind, ToolDeclaration, ToolPatchPorts, preview_tool_patch_with_tools,
    tool_patch_block_kinds, tool_patch_errors, tool_patch_ports,
};
use ndms_session::ProjectSession;
use serde_json::{Value, json};

use crate::theme;

mod board;
mod input;
use input::Input;

/// Nota keeps every edit. This bounds the memory of a long session with a large patch.
const HISTORY_BYTES: usize = 64 * 1024 * 1024;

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

// Names that differ from the searchable type suffix in Nota's tool palette.
fn palette_title(kind: &str) -> &str {
    match kind {
        "event.run" => "On run",
        "event.transportStart" => "On transport start",
        "event.transportStop" => "On transport stop",
        "event.bar" => "On bar start",
        "event.beat" => "On beat",
        "event.section" => "On section start",
        "event.tempo" => "On tempo change",
        "event.macro" => "On macro change",
        "event.param" => "On parameter change",
        "event.midiNote" => "On note in",
        "event.midiCc" => "On CC in",
        "event.selection" => "On selection change",
        "event.clipLaunch" => "On clip launch",
        "event.sceneLaunch" => "On scene launch",
        "value.yesNo" => "Yes or no",
        "value.param" => "Tool parameter",
        "value.get" => "Get field",
        "list.get" => "Item",
        _ => kind,
    }
}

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
    if let Some(mut schema) = tool_patch_ports(kind) {
        // Nota authors a literal path. The compiler still reads older wired paths.
        if kind == "value.get" {
            schema.value_inputs = &["from"];
            schema.inline_fields = &["path"];
        }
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

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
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
    pub(super) window_open: bool,
    palette: String,
    search: String,
    folded_groups: HashSet<String>,
    browser_drag: Option<(String, Pos2, bool)>,
    board: board::Board,
    selected: Option<String>,
    pub(super) selected_wire: Option<(String, String, String, String)>,
    output: Option<(String, &'static str)>,
    field: Option<(String, String)>,
    pub(super) failed: Option<String>,
    error: Option<&'static str>,
    preview: Option<Result<String, String>>,
    pub(super) block_errors: BTreeMap<String, String>,
    show_script: bool,
    run_requested: bool,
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
        if data
            .get("layout")
            .is_some_and(|layout| !layout.is_object() && !layout.is_null())
        {
            return Err("Expected a layout object.");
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

    fn add_at(
        &mut self,
        kind: &str,
        position: Option<Pos2>,
        tools: &[Arc<CallableTool>],
    ) -> Result<String, &'static str> {
        if self.blocks().len() >= MAX_TOOL_PATCH_BLOCKS {
            return Err("Patch exceeds its block limit.");
        }
        if kind == "event.run" && self.blocks().iter().any(|block| block["type"] == kind) {
            return Err("A patch can have only one On run block.");
        }
        let id = (1..=MAX_TOOL_PATCH_BLOCKS)
            .map(|number| format!("block{number}"))
            .find(|id| self.block(id).is_none() && self.0["layout"].get(id).is_none())
            .ok_or("No free block ID.")?;
        let position = position.unwrap_or_else(|| self.free_position(kind, tools));
        self.place(&id, position);
        self.0["blocks"]
            .as_array_mut()
            .expect("checked blocks")
            .push(json!({"id": id, "type": kind, "params": {}}));
        Ok(id)
    }

    fn add(&mut self, kind: &str, tools: &[Arc<CallableTool>]) -> Result<String, &'static str> {
        self.add_at(kind, None, tools)
    }

    fn disconnect(&mut self, from: (&str, &str), to: (&str, &str)) -> bool {
        let wires = self.0["wires"].as_array_mut().expect("checked wires");
        let before = wires.len();
        wires.retain(|wire| endpoints(wire) != Some((from, to)));
        wires.len() != before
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
            && let Some(reason) = Input::new(self.block(to.0).expect("checked input"), to.1, tools)
                .kind
                .wire_error(from_kind, from.1, source["params"].as_object())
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
        self.board = board::Board::default();
        self.undo.clear();
        self.redo.clear();
        self.reset_transient();
    }

    pub(super) fn mark_failed(&mut self, id: String) {
        self.selected = Some(id.clone());
        self.failed = Some(id);
        self.board.reveal = true;
        self.field = None;
        self.output = None;
    }

    pub(super) fn tools_changed(&mut self) {
        self.failed = None;
        self.preview = None;
        self.block_errors.clear();
        self.show_script = false;
    }

    pub(super) fn take_run_requested(&mut self) -> bool {
        std::mem::take(&mut self.run_requested)
    }

    fn reset_transient(&mut self) {
        self.board.moving = None;
        self.browser_drag = None;
        self.selected = None;
        self.selected_wire = None;
        self.output = None;
        self.field = None;
        self.error = None;
        self.failed = None;
        self.preview = None;
        self.block_errors.clear();
        self.show_script = false;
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

    fn keep(&mut self, source: &mut String, next: String) {
        self.undo.push_back(Snapshot {
            source: mem::replace(source, next),
            edited: mem::replace(&mut self.edited, true),
        });
        let mut bytes: usize = self.undo.iter().map(|edit| edit.source.len()).sum();
        while bytes > HISTORY_BYTES
            && self.undo.len() > 1
            && let Some(oldest) = self.undo.pop_front()
        {
            bytes -= oldest.source.len();
        }
        self.redo.clear();
    }

    /// Delete or Backspace removes the picked wire or box with its wires
    /// (Nota.App/Scripting/PatchBoard.cs 407-421).
    pub(super) fn remove_selected(&mut self, source: &mut String, name: &str) -> bool {
        if let Some((fb, fp, tb, tp)) = self.selected_wire.clone() {
            let Ok(mut graph) = Graph::parse(source, name) else {
                return false;
            };
            if !graph.disconnect((&fb, &fp), (&tb, &tp)) {
                return false;
            }
            let next = serde_json::to_string_pretty(&graph.0).expect("patch JSON");
            self.keep(source, next);
            self.reset_transient();
            return true;
        }
        let Some(id) = self.selected.clone() else {
            return false;
        };
        let Ok(mut graph) = Graph::parse(source, name) else {
            return false;
        };
        if graph.block(&id).is_none() {
            return false;
        }
        graph.remove(&id);
        let next = serde_json::to_string_pretty(&graph.0).expect("patch JSON");
        self.keep(source, next);
        self.reset_transient();
        true
    }

    pub(super) fn history_shortcuts(
        &mut self,
        ctx: &egui::Context,
        source: &mut String,
        name: &str,
    ) {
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
        // In a text field, Delete edits the text.
        let typing = egui::text_edit::TextEditState::load(ctx, focused.id).is_some();
        let handled = ctx.input_mut(|input| {
            if !input.focused {
                return false;
            }
            if !typing
                && [egui::Key::Delete, egui::Key::Backspace]
                    .into_iter()
                    .any(|key| input.consume_key(egui::Modifiers::NONE, key))
            {
                self.remove_selected(source, name);
                return true;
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
                        egui::Key::Enter if !typing => self.run_requested = true,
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
        can_run: bool,
    ) {
        if self.window_open {
            let mut open = true;
            let title = format!(
                "Patch — {}",
                if name.is_empty() { "Tool patch" } else { name }
            );
            egui::Window::new(title)
                .id(egui::Id::new("ndms.patch-editor-window"))
                .default_size(egui::vec2(1180.0, 720.0))
                .min_size(egui::vec2(720.0, 420.0))
                .open(&mut open)
                .show(ui.ctx(), |ui| {
                    let area = ui
                        .scope_builder(
                            egui::UiBuilder::new().sense(egui::Sense::focusable_noninteractive()),
                            |ui| {
                                self.show_window_contents(ui, source, name, session, tools, can_run)
                            },
                        )
                        .response;
                    self.focus_area = Some(area.id);
                });
            self.window_open = open;
            if !self.window_open {
                self.browser_drag = None;
            }
            if ui.button(loc("Close patch window")).clicked() {
                self.window_open = false;
                self.browser_drag = None;
            }
            return;
        }
        let area = ui
            .scope_builder(
                egui::UiBuilder::new().sense(egui::Sense::focusable_noninteractive()),
                |ui| self.show_graph(ui, source, name, session, tools, can_run),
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

    fn show_window_contents(
        &mut self,
        ui: &mut Ui,
        source: &mut String,
        name: &str,
        session: &ProjectSession,
        tools: &[Arc<CallableTool>],
        can_run: bool,
    ) {
        self.refresh_preview(source, tools);
        let run_ok = can_run && self.preview.as_ref().is_some_and(Result::is_ok);
        ui.horizontal_wrapped(|ui| {
            ui.strong(if name.is_empty() { "Tool patch" } else { name });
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
            ui.toggle_value(&mut self.show_script, loc("Show as script"));
            if ui
                .add_enabled(run_ok, egui::Button::new(loc("Run")))
                .on_hover_text(ui.ctx().format_shortcut(&egui::KeyboardShortcut::new(
                    egui::Modifiers::COMMAND,
                    egui::Key::Enter,
                )))
                .clicked()
            {
                self.run_requested = true;
            }
        });
        ui.separator();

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
        let users: Vec<_> = tools
            .iter()
            .map(|t| t.declaration().mcp_name().replacen("user_", "user.", 1))
            .collect();
        let all_kinds: Vec<&str> = BLOCK_KINDS
            .iter()
            .map(String::as_str)
            .chain(users.iter().map(String::as_str))
            .collect();

        let mut place_block: Option<(String, Option<Pos2>)> = None;
        egui::SidePanel::left("ndms.patch-window-browser")
            .exact_width(230.0)
            .resizable(false)
            .show_inside(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text(loc("Find a block"))
                        .desired_width(210.0),
                );
                let query = self.search.trim().to_lowercase().replace([' ', '_'], "");
                egui::ScrollArea::vertical()
                    .id_salt("ndms.patch-browser-scroll")
                    .show(ui, |ui| {
                        let groups = [
                            ("Events", "event."),
                            ("Logic", "logic."),
                            ("Values", "value."),
                            ("Lists", "list."),
                            ("Operations", "op."),
                            ("Your tools", "user."),
                        ];
                        let mut any = false;
                        for (group_name, prefix) in groups {
                            let items: Vec<&str> = all_kinds
                                .iter()
                                .copied()
                                .filter(|kind| kind.starts_with(prefix))
                                .filter(|kind| {
                                    query.is_empty()
                                        || kind.to_lowercase().replace('_', "").contains(&query)
                                        || palette_title(kind)
                                            .to_lowercase()
                                            .replace(' ', "")
                                            .contains(&query)
                                })
                                .collect();
                            if items.is_empty() {
                                continue;
                            }
                            any = true;
                            let folded =
                                query.is_empty() && self.folded_groups.contains(group_name);
                            let caret = if folded { "▸" } else { "▾" };
                            let header = format!("{caret} {group_name} ({})", items.len());
                            if ui.selectable_label(false, header).clicked()
                                && !self.folded_groups.remove(group_name)
                            {
                                self.folded_groups.insert(group_name.to_owned());
                            }
                            if folded {
                                continue;
                            }
                            for kind in items {
                                let response = ui
                                    .add(
                                        egui::Button::new(palette_title(kind))
                                            .frame(false)
                                            .sense(egui::Sense::click_and_drag()),
                                    )
                                    .on_hover_text(kind);
                                if response.is_pointer_button_down_on()
                                    && self.browser_drag.is_none()
                                    && let Some(pos) = ui.input(|i| i.pointer.press_origin())
                                {
                                    self.browser_drag = Some((kind.to_owned(), pos, false));
                                }
                                if response.clicked() {
                                    // Nota.App/Scripting/PatchEditor.cs 395: click places at centre - (80, 30).
                                    let at = self.board.center() - egui::vec2(80.0, 30.0);
                                    place_block = Some((kind.to_owned(), Some(at)));
                                    self.browser_drag = None;
                                }
                            }
                        }
                        if !any {
                            ui.label(theme::secondary(loc("Nothing found")));
                        }
                    });
            });

        if self.show_script
            && let Some(Ok(script)) = &self.preview
        {
            egui::SidePanel::right("ndms.patch-window-script")
                .exact_width(380.0)
                .resizable(false)
                .show_inside(ui, |ui| {
                    egui::ScrollArea::both()
                        .id_salt("tool-patch-window-preview")
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(egui::RichText::new(script).monospace())
                                    .selectable(true)
                                    .extend(),
                            )
                        });
                });
        }

        if let Some(Err(error)) = &self.preview {
            egui::TopBottomPanel::bottom("ndms.patch-window-problem").show_inside(ui, |ui| {
                ui.colored_label(theme::DANGER, super::super::display_source(error));
            });
        }

        egui::CentralPanel::default().show_inside(ui, |ui| {
            changed |= self.board(ui, &mut graph, tools);
            if let Some(id) = self.selected.clone() {
                changed |= self.inspector(ui, &mut graph, &id, session, tools);
            }
        });

        // Handle browser drag release (Nota.App/Scripting/PatchEditor.cs 151-158, 389).
        if let Some((kind, origin, mut active)) = self.browser_drag.clone() {
            let (pos, released) = ui.input(|i| {
                (
                    i.pointer.interact_pos().or_else(|| i.pointer.hover_pos()),
                    i.pointer.primary_released(),
                )
            });
            if let Some(pos) = pos {
                if !active && origin.distance(pos) > 6.0 {
                    active = true;
                    self.browser_drag = Some((kind.clone(), origin, true));
                }
                if released {
                    self.browser_drag = None;
                    if active && let Some(at) = self.board.screen_to_board(pos) {
                        place_block = Some((kind, Some(at)));
                    }
                }
            } else if released {
                self.browser_drag = None;
            }
        }

        if let Some((kind, at)) = place_block {
            match graph.add_at(&kind, at, tools) {
                Ok(id) => {
                    self.selected = Some(id);
                    self.selected_wire = None;
                    self.field = None;
                    changed = true;
                }
                Err(error) => self.error = Some(error),
            }
        }
        if changed {
            self.commit_graph(source, &graph, tools);
        }
    }

    fn refresh_preview(&mut self, source: &str, tools: &[Arc<CallableTool>]) {
        if self.preview.is_none() && (!source.is_empty() || self.show_script) {
            self.preview = Some(
                preview_tool_patch_with_tools(source, tools).map_err(|error| error.to_string()),
            );
            self.block_errors = tool_patch_errors(source, tools);
        }
    }

    fn commit_graph(&mut self, source: &mut String, graph: &Graph, tools: &[Arc<CallableTool>]) {
        let next = serde_json::to_string_pretty(&graph.0).expect("patch JSON");
        if next == *source {
            self.error = None;
        } else if Fingerprint::of(&next).is_ok() {
            self.keep(source, next);
            self.error = None;
            self.failed = None;
            self.preview = None;
            self.block_errors.clear();
            self.refresh_preview(source, tools);
        } else {
            self.error = Some("Edited patch exceeds its source size limit.");
        }
    }

    fn show_graph(
        &mut self,
        ui: &mut Ui,
        source: &mut String,
        name: &str,
        session: &ProjectSession,
        tools: &[Arc<CallableTool>],
        can_run: bool,
    ) {
        self.refresh_preview(source, tools);
        let run_ok = can_run && self.preview.as_ref().is_some_and(Result::is_ok);
        ui.horizontal_wrapped(|ui| {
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
            if ui
                .add_enabled(run_ok, egui::Button::new(loc("Run")))
                .on_hover_text(ui.ctx().format_shortcut(&egui::KeyboardShortcut::new(
                    egui::Modifiers::COMMAND,
                    egui::Key::Enter,
                )))
                .clicked()
            {
                self.run_requested = true;
            }
            if ui.button(loc("Open patch window")).clicked() {
                self.window_open = true;
            }
        });
        if let Some(id) = &self.failed {
            ui.colored_label(theme::role("Danger"), format!("Failed block {id}"));
        }
        let mut graph = match Graph::parse(source, name) {
            Ok(graph) => graph,
            Err(error) => {
                ui.colored_label(
                    theme::role("Danger"),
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
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text(loc("Find a block"))
                    .desired_width(120.),
            );
            let query = self.search.trim().to_lowercase().replace([' ', '_'], "");
            let matches: Vec<_> = BLOCK_KINDS
                .iter()
                .chain(&users)
                .filter(|kind| {
                    query.is_empty()
                        || kind.to_lowercase().replace('_', "").contains(&query)
                        || palette_title(kind)
                            .to_lowercase()
                            .replace(' ', "")
                            .contains(&query)
                })
                .collect();
            if !matches.contains(&&self.palette) {
                self.palette = matches
                    .first()
                    .map_or_else(String::new, |kind| (*kind).clone());
            }
            egui::ComboBox::from_id_salt("tool-patch-block-kind")
                .selected_text(if matches.is_empty() {
                    "No matches"
                } else {
                    palette_title(&self.palette)
                })
                .show_ui(ui, |ui| {
                    for kind in &matches {
                        if ui
                            .selectable_label(&self.palette == *kind, palette_title(kind))
                            .on_hover_text(kind.as_str())
                            .clicked()
                        {
                            self.palette.clone_from(kind);
                        }
                    }
                });
            if ui
                .add_enabled(!matches.is_empty(), egui::Button::new(loc("Add block")))
                .clicked()
            {
                match graph.add(&self.palette, tools) {
                    Ok(id) => {
                        self.board.reveal = true;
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
        changed |= self.board(ui, &mut graph, tools);
        if let Some(id) = self.selected.clone() {
            changed |= self.inspector(ui, &mut graph, &id, session, tools);
        }
        if !graph.wires().is_empty() {
            ui.collapsing(loc("Connections"), |ui| {
                let mut remove = None;
                for (index, wire) in graph.wires().iter().enumerate() {
                    ui.push_id(index, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let from = wire["from"].as_str().unwrap_or_default();
                            let to = wire["to"].as_str().unwrap_or_default();
                            ui.label(format!("{from} → {to}"));
                            if ui.button(loc("Remove connection")).clicked() {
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
            if next == *source {
                self.error = None;
            } else if Fingerprint::of(&next).is_ok() {
                self.keep(source, next);
                self.error = None;
                self.failed = None;
                self.preview = None;
                self.block_errors.clear();
                self.show_script = false;
            } else {
                self.error = Some("Edited patch exceeds its source size limit.");
            }
        }
        if let Some(error) = self.error {
            ui.colored_label(theme::role("Danger"), error);
        }
        if ui.button(loc("Show as script")).clicked() {
            self.show_script = true;
        }
        self.refresh_preview(source, tools);
        match &self.preview {
            Some(Ok(script)) if self.show_script => {
                egui::ScrollArea::both()
                    .id_salt("tool-patch-preview")
                    .max_height(160.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(egui::RichText::new(script).monospace())
                                .selectable(true)
                                .extend(),
                        )
                    });
            }
            Some(Err(error)) => {
                ui.colored_label(theme::role("Danger"), super::super::display_source(error));
            }
            _ => {}
        }
    }

    fn field_text(block: &Value, field: &str, tools: &[Arc<CallableTool>]) -> (String, String) {
        let value = block["params"]
            .get(field)
            .map(|value| {
                if Input::new(block, field, tools).kind == PatchValueKind::Text
                    && let Some(text) = value.as_str()
                {
                    text.to_owned()
                } else {
                    value.to_string()
                }
            })
            .unwrap_or_default();
        (field.to_owned(), value)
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
            if ui.button(loc("Remove block")).clicked() {
                self.selected = None;
            }
        });
        if self.selected.is_none() {
            graph.remove(id);
            return true;
        }
        let Some((schema, inputs)) = block_ports(kind, tools) else {
            ui.colored_label(
                theme::role("Danger"),
                loc("This block is unavailable in the tool patch compiler."),
            );
            return false;
        };
        if let Some((origin, port)) = &self.output {
            let cancel = ui
                .horizontal_wrapped(|ui| {
                    ui.label(format!("Connect {origin}.{port} to an input"));
                    ui.button(loc("Cancel connection")).clicked()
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
                    self.field = Some(Self::field_text(block, field, tools));
                }
            }
        });
        let mut update = None;
        if let Some((field, text)) = &mut self.field {
            let input = Input::new(block, field, tools);
            if let Some(value) = input.select(ui, session, block, field) {
                update = Some((field.clone(), Some(value)));
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(field.as_str());
                if input.choices.is_empty() && input.kind != PatchValueKind::Bool {
                    let edit = ui.add(
                        egui::TextEdit::singleline(text)
                            .id_salt((id, field.as_str()))
                            .hint_text(input.hint())
                            .desired_width(135.)
                            .char_limit(32 * 1024),
                    );
                    if ui.button(loc("Apply value")).clicked()
                        || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        match input.parse(text) {
                            Ok(value) => update = Some((field.clone(), Some(value))),
                            Err(reason) => self.error = Some(reason),
                        }
                    }
                }
                if ui.button(loc("Clear value")).clicked() {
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
        let text = graph.add("value.text", &[]).unwrap();
        let callable = graph.add("user.measure", &tools).unwrap();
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
        let number = graph.add("value.number", &[]).unwrap();
        graph
            .connect(
                (&number, "out"),
                (&callable, "amount"),
                WireKind::Value,
                &tools,
            )
            .unwrap();

        let another_call = graph.add("user.measure", &tools).unwrap();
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
        let run = graph.add("event.run", &[]).unwrap();
        let first = graph.add("logic.print", &[]).unwrap();
        let last = graph.add("logic.print", &[]).unwrap();
        graph.set_field(&first, "value", Some(json!("first")));
        graph.set_field(&last, "value", Some(json!("last")));
        assert!(graph.add("event.run", &[]).is_err());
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
