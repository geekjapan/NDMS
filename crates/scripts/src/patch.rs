// SPDX-License-Identifier: AGPL-3.0-only
// Patch document and port conventions adapted from Nota DAW Team and contributors (2026).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::ScriptError;
use crate::wire::{
    DESTROY_OPERATIONS, EDIT_OPERATIONS, MAX_EDITS, MAX_SOURCE, READ_OPERATIONS, operation_fields,
};

pub const MAX_TOOL_PATCH_BLOCKS: usize = 512;
pub const MAX_TOOL_PATCH_WIRES: usize = 2048;

#[derive(Clone, Copy)]
pub struct ToolPatchPorts {
    pub event_input: bool,
    pub event_outputs: &'static [&'static str],
    pub value_inputs: &'static [&'static str],
    pub value_outputs: &'static [&'static str],
    pub inline_fields: &'static [&'static str],
}

const fn ports(
    event_input: bool,
    event_outputs: &'static [&'static str],
    value_inputs: &'static [&'static str],
    value_outputs: &'static [&'static str],
    inline_fields: &'static [&'static str],
) -> ToolPatchPorts {
    ToolPatchPorts {
        event_input,
        event_outputs,
        value_inputs,
        value_outputs,
        inline_fields,
    }
}

const BINARY: ToolPatchPorts = ports(false, &[], &["a", "b"], &["out"], &[]);
const OPERATOR: ToolPatchPorts = ports(false, &[], &["a", "b"], &["out"], &["op"]);
const LITERAL: ToolPatchPorts = ports(false, &[], &[], &["out"], &["value"]);

const BUILTIN_BLOCKS: &[(&str, ToolPatchPorts)] = &[
    ("event.run", ports(false, &["fired"], &[], &[], &[])),
    (
        "logic.if",
        ports(true, &["yes", "no"], &["value", "than"], &[], &["op"]),
    ),
    ("logic.print", ports(true, &["done"], &["value"], &[], &[])),
    ("logic.math", OPERATOR),
    ("logic.compare", OPERATOR),
    ("logic.and", BINARY),
    ("logic.or", BINARY),
    ("logic.not", ports(false, &[], &["a"], &["out"], &[])),
    (
        "value.get",
        ports(false, &[], &["from", "path"], &["out"], &[]),
    ),
    ("value.number", LITERAL),
    ("value.text", LITERAL),
    ("value.yesNo", LITERAL),
    ("value.track", LITERAL),
    (
        "value.param",
        ports(
            false,
            &[],
            &[],
            &["out"],
            &["name", "kind", "min", "max", "default"],
        ),
    ),
];

const EVENTS: &[(&str, &[&str])] = &[
    ("transportStart", &["onStop"]),
    ("transportStop", &["onStop"]),
    ("bar", &["onStop"]),
    ("beat", &["onStop"]),
    ("section", &["section", "onStop"]),
    ("tempo", &["onStop"]),
    ("macro", &["track", "param", "onStop"]),
    ("param", &["track", "device", "param", "onStop"]),
    ("midiNote", &["pitch", "onStop"]),
    ("midiCc", &["cc", "onStop"]),
    ("selection", &["onStop"]),
    ("clipLaunch", &["onStop"]),
    ("sceneLaunch", &["onStop"]),
];

/// Blocks supported by the inert Nota tool patch compiler.
pub fn tool_patch_block_kinds() -> impl Iterator<Item = String> {
    BUILTIN_BLOCKS
        .iter()
        .map(|(kind, _)| (*kind).to_owned())
        .chain(EVENTS.iter().map(|(event, _)| format!("event.{event}")))
        .chain(
            EDIT_OPERATIONS
                .iter()
                .chain(DESTROY_OPERATIONS)
                .chain(READ_OPERATIONS)
                .chain(crate::theme::READ_OPERATIONS)
                .chain(crate::live::READ_OPERATIONS)
                .map(|(operation, _)| format!("op.{operation}")),
        )
}

/// Ports and parameters for authoring a supported block.
pub fn tool_patch_ports(kind: &str) -> Option<ToolPatchPorts> {
    if let Some((_, schema)) = BUILTIN_BLOCKS.iter().find(|(name, _)| *name == kind) {
        return Some(*schema);
    }
    if let Some(event) = kind.strip_prefix("event.") {
        let outputs = crate::listeners::event_fields(event)?;
        let fields = EVENTS
            .iter()
            .find(|(name, _)| *name == event)
            .map_or(&[][..], |(_, fields)| *fields);
        return Some(ports(false, &["fired"], &[], outputs, fields));
    }
    operation_fields(kind.strip_prefix("op.")?)
        .map(|fields| ports(true, &["done"], fields, &["result"], &[]))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Patch {
    format: String,
    format_version: u32,
    kind: String,
    #[serde(default)]
    meta: Meta,
    blocks: Vec<Block>,
    wires: Vec<Wire>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Meta {
    name: String,
    description: String,
}

#[derive(Deserialize)]
struct Block {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    params: Map<String, Value>,
}

#[derive(Deserialize)]
struct Wire {
    from: String,
    to: String,
}

type Endpoint<'a> = (&'a str, &'a str);

struct Graph<'a> {
    blocks: BTreeMap<&'a str, &'a Block>,
    flow: BTreeMap<Endpoint<'a>, Vec<&'a str>>,
    values: BTreeMap<Endpoint<'a>, Endpoint<'a>>,
    visit_budget: usize,
    destructive: bool,
}

pub(crate) fn compile(source: &str) -> Result<String, ScriptError> {
    let (script, _) = lower(source, false)?;
    script.ok_or(ScriptError::Input("patch requires unsupported user tools"))
}

/// Check and name an inert tool patch without loading or evaluating JavaScript.
pub fn validate_tool_patch(source: &str) -> Result<String, ScriptError> {
    check(source, false).map(|(_, name)| name)
}

/// Check a saved patch for inert review, including unresolved Nota user tool blocks.
pub fn validate_reviewable_tool_patch(source: &str) -> Result<(), ScriptError> {
    check(source, true).map(|_| ())
}

/// Lower a validated tool patch to JavaScript for display without running it.
pub fn preview_tool_patch(source: &str) -> Result<String, ScriptError> {
    let (script, _) = check(source, false)?;
    script.ok_or(ScriptError::Input("patch requires unsupported user tools"))
}

fn check(source: &str, review: bool) -> Result<(Option<String>, String), ScriptError> {
    crate::Fingerprint::of(source)?;
    let (script, meta) = lower(source, review)?;
    let name = meta.name.trim();
    if name.encode_utf16().count() > 48
        || name.chars().any(char::is_control)
        || meta.description.chars().count() > 400
    {
        return Err(ScriptError::Input("invalid patch name or description"));
    }
    Ok((
        script,
        if name.is_empty() { "Patch tool" } else { name }.to_owned(),
    ))
}

fn lower(source: &str, review: bool) -> Result<(Option<String>, Meta), ScriptError> {
    let patch: Patch = serde_json::from_str(source)?;
    if patch.format != "nota.patch" || patch.format_version != 1 || patch.kind != "tool" {
        return Err(ScriptError::Input("expected a Nota v1 tool patch"));
    }
    if patch.blocks.len() > MAX_TOOL_PATCH_BLOCKS || patch.wires.len() > MAX_TOOL_PATCH_WIRES {
        return Err(ScriptError::Input("patch exceeds its block or wire limit"));
    }
    let mut graph = Graph {
        blocks: BTreeMap::new(),
        flow: BTreeMap::new(),
        values: BTreeMap::new(),
        visit_budget: MAX_EDITS * 4,
        destructive: false,
    };
    let mut events = Vec::new();
    let mut parameters = Map::new();
    let mut run = None;
    let mut unresolved = false;
    for block in &patch.blocks {
        if block.id.is_empty()
            || block.id.len() > 128
            || graph.blocks.insert(&block.id, block).is_some()
        {
            return Err(invalid(&block.id, "invalid or duplicate block id"));
        }
        match block.kind.as_str() {
            "event.run" if run.replace(block.id.as_str()).is_none() => (),
            "event.run" => return Err(invalid(&block.id, "multiple On run blocks")),
            event
                if event
                    .strip_prefix("event.")
                    .is_some_and(crate::listeners::supported_event) =>
            {
                events.push(block)
            }
            "value.param" => {
                let (name, parameter) = parameter(block)?;
                if parameters.insert(name.to_owned(), parameter).is_some() || parameters.len() > 16
                {
                    return Err(invalid(&block.id, "duplicate or excessive parameters"));
                }
            }
            other if tool_patch_ports(other).is_some() => (),
            other if review && user_tool_block(other) => unresolved = true,
            _ => return Err(invalid(&block.id, "unsupported block type")),
        }
    }
    if run.is_none() && events.is_empty() {
        return Err(ScriptError::Input("patch needs an On run or event block"));
    }
    let mut seen = BTreeSet::new();
    for wire in &patch.wires {
        let source = endpoint(&wire.from)?;
        let target = endpoint(&wire.to)?;
        let from = graph.block(source.0)?;
        let to = graph.block(target.0)?;
        if source.0 == target.0 || !seen.insert((source, target)) {
            return Err(invalid(target.0, "duplicate or self-referencing wire"));
        }
        let outputs = tool_patch_ports(&from.kind);
        let inputs = tool_patch_ports(&to.kind);
        if outputs.map_or(source.1 == "done", |ports| {
            ports.event_outputs.contains(&source.1)
        }) && target.1 == "run"
            && inputs.is_none_or(|ports| ports.event_input)
        {
            graph.flow.entry(source).or_default().push(target.0);
        } else if outputs.map_or(source.1 == "result", |ports| {
            ports.value_outputs.contains(&source.1)
        }) && inputs.map_or(target.1 != "run", |ports| {
            ports.value_inputs.contains(&target.1)
        }) {
            if graph.values.insert(target, source).is_some() {
                return Err(invalid(target.0, "a value input has more than one wire"));
            }
        } else {
            return Err(invalid(target.0, "unsupported or incompatible wire ports"));
        }
    }
    if unresolved {
        return Ok((None, patch.meta));
    }
    let mut output = String::new();
    if let Some(run) = run {
        let name = if patch.meta.name.is_empty() {
            "Patch tool"
        } else {
            &patch.meta.name
        };
        let mut body = String::new();
        graph.follow((run, "fired"), run, &mut Vec::new(), &mut body)?;
        let access = if graph.destructive {
            "destroy"
        } else {
            "change"
        };
        writeln!(
            output,
            "tool({{name:{},description:{},can:'{access}',params:{},run(args){{",
            json!(name),
            json!(patch.meta.description),
            Value::Object(parameters)
        )
        .unwrap();
        output.push_str(&body);
        output.push_str("}});\n");
    }
    for event in events {
        let kind = event.kind.strip_prefix("event.").unwrap();
        writeln!(output, "on({}, function(ev) {{", json!(kind)).unwrap();
        graph.follow(
            (&event.id, "fired"),
            &event.id,
            &mut Vec::new(),
            &mut output,
        )?;
        writeln!(output, "}}, {});", Value::Object(event.params.clone())).unwrap();
    }
    if output.len() > MAX_SOURCE {
        return Err(ScriptError::Input("compiled source exceeds its size limit"));
    }
    Ok((Some(output), patch.meta))
}

impl<'a> Graph<'a> {
    fn block(&self, id: &str) -> Result<&'a Block, ScriptError> {
        self.blocks
            .get(id)
            .copied()
            .ok_or_else(|| invalid(id, "wire refers to a missing block"))
    }

    fn charge(&mut self, id: &str, depth: usize) -> Result<(), ScriptError> {
        if self.visit_budget == 0 || depth >= 64 {
            return Err(invalid(
                id,
                "patch expansion exceeds its work or depth limit",
            ));
        }
        self.visit_budget -= 1;
        Ok(())
    }

    fn follow(
        &mut self,
        from: Endpoint<'a>,
        event: &'a str,
        path: &mut Vec<&'a str>,
        out: &mut String,
    ) -> Result<(), ScriptError> {
        for id in self.flow.get(&from).cloned().unwrap_or_default() {
            self.charge(id, path.len())?;
            if path.contains(&id) {
                return Err(invalid(id, "event wires form a cycle"));
            }
            path.push(id);
            let block = self.block(id)?;
            match block.kind.as_str() {
                "logic.print" => {
                    let value = self.expr(id, "value", event, &mut Vec::new(), json!(""))?;
                    writeln!(out, "log({value});").unwrap();
                    self.follow((id, "done"), event, path, out)?;
                }
                "logic.if" => {
                    let value = self.expr(id, "value", event, &mut Vec::new(), json!(false))?;
                    let condition = if block
                        .params
                        .get("op")
                        .and_then(Value::as_str)
                        .unwrap_or("is yes")
                        == "is yes"
                    {
                        value
                    } else {
                        let than = self.expr(id, "than", event, &mut Vec::new(), json!(0))?;
                        compare(block, &value, &than)?
                    };
                    writeln!(out, "if({condition}){{").unwrap();
                    self.follow((id, "yes"), event, path, out)?;
                    out.push_str("}else{\n");
                    self.follow((id, "no"), event, path, out)?;
                    out.push_str("}\n");
                }
                operation => {
                    let operation = operation
                        .strip_prefix("op.")
                        .ok_or_else(|| invalid(id, "unsupported action"))?;
                    let fields = operation_fields(operation)
                        .ok_or_else(|| invalid(id, "unknown operation"))?;
                    let rhythm_edit = crate::rhythm::is_edit(operation);
                    if block
                        .params
                        .keys()
                        .any(|field| !fields.contains(&field.as_str()))
                    {
                        return Err(invalid(id, "unknown operation argument"));
                    }
                    let destructive = DESTROY_OPERATIONS
                        .iter()
                        .any(|(name, _)| *name == operation)
                        || (operation == "move_device_to_track"
                            && !self.values.contains_key(&(id, "chain"))
                            && block.params.get("chain").and_then(Value::as_str)
                                == Some("instrument"));
                    self.destructive |= destructive;
                    if self.block(event)?.kind != "event.run" {
                        let issue = match operation {
                            _ if crate::mosaic::is_edit(operation) => {
                                Some("Mosaic edits require an On run block")
                            }
                            _ if rhythm_edit => Some("Rhythm edits require an On run block"),
                            "set_device_sidechain" | "set_instrument_sidechain" => {
                                Some("sidechain edits require an On run block")
                            }
                            _ if destructive => Some("destructive edits require an On run block"),
                            _ if operation.contains("_midi_rack_")
                                && !matches!(
                                    operation,
                                    "get_midi_rack_macros" | "list_midi_rack_mappings"
                                ) =>
                            {
                                Some("MIDI rack edits require an On run block")
                            }
                            "add_audio_track"
                            | "add_instrument_track"
                            | "add_return_track"
                            | "add_group_track"
                            | "group_tracks" => Some("track creation requires an On run block"),
                            "set_twin_pattern"
                            | "twin_pattern_to_clip"
                            | "set_twin_route"
                            | "copy_twin_side"
                            | "copy_twin_part"
                            | "set_twin_morph_side" => Some("Twin edits require an On run block"),
                            "set_track_instrument" | "move_device_to_track" => {
                                Some("device edits require an On run block")
                            }
                            "set_record_input"
                            | "set_track_input"
                            | "set_input_channels"
                            | "set_track_midi_input"
                            | "set_track_monitor"
                            | "set_track_arm" => Some("track input edits require an On run block"),
                            "set_sampler_root" | "set_grain_root" => {
                                Some("sample root edits require an On run block")
                            }
                            "group_devices"
                            | "ungroup_rack"
                            | "set_macro"
                            | "set_macro_name"
                            | "set_macro_curve"
                            | "add_macro_mapping"
                            | "set_mapping_range"
                            | "set_chain_mix"
                            | "add_rack_chain"
                            | "duplicate_rack_chain"
                            | "set_chain_instrument"
                            | "add_rack_chain_midi_fx"
                            | "move_rack_chain_midi_fx"
                            | "set_rack_chain_midi_fx_bypass"
                            | "set_chain_name"
                            | "set_chain_trigger_note"
                            | "set_chain_zone"
                            | "set_rack_glide"
                            | "set_rack_mono"
                            | "set_rack_volume"
                            | "set_effect_rack_chain_mix"
                            | "set_effect_rack_chain_select"
                            | "set_effect_rack_drywet"
                            | "set_effect_rack_mode"
                            | "set_effect_rack_volume"
                            | "add_effect_rack_chain"
                            | "duplicate_effect_rack_chain"
                            | "set_effect_rack_chain_instrument"
                            | "set_effect_rack_macro"
                            | "add_effect_rack_mapping" => {
                                Some("rack edits require an On run block")
                            }
                            "set_pad_choke" | "set_pad_tune" | "set_pad_decay"
                            | "set_kit_swing" | "set_kit_humanize" => {
                                Some("drum kit edits require an On run block")
                            }
                            "set_session_clip" | "arrangement_clip_to_session" => {
                                Some("session clip edits require an On run block")
                            }
                            "set_scene"
                            | "insert_scene"
                            | "capture_scene"
                            | "duplicate_scene"
                            | "move_scene"
                            | "set_launch_quant"
                            | "set_session_follow"
                            | "set_session_record_length"
                            | "set_session_slot_stop_button"
                            | "set_session_slot_take_length"
                            | "set_session_slot_landing_rule" => {
                                Some("session settings require an On run block")
                            }
                            // These edits can be staged by the worker in an event handler.
                            "add_midi_clip"
                            | "add_notes"
                            | "set_clip_controller"
                            | "move_clip"
                            | "trim_clip"
                            | "rename_track"
                            | "set_track_color"
                            | "set_track_volume"
                            | "set_track_pan"
                            | "set_track_mute"
                            | "set_track_solo"
                            | "set_send"
                            | "set_tempo"
                            | "set_loop" => None,
                            _ if READ_OPERATIONS.iter().any(|(name, _)| *name == operation) => None,
                            _ => Some("this edit requires an On run block"),
                        };
                        if let Some(issue) = issue {
                            return Err(invalid(id, issue));
                        }
                    }
                    if operation == "set_device_params"
                        && !["values", "raw"].iter().any(|field| {
                            self.values.contains_key(&(id, *field))
                                || block
                                    .params
                                    .get(*field)
                                    .is_some_and(|value| !value.is_null())
                        })
                    {
                        return Err(invalid(id, "device edits need values or raw"));
                    }
                    let mut arguments = Vec::new();
                    for field in fields {
                        if !self.values.contains_key(&(id, field))
                            && !block.params.contains_key(*field)
                        {
                            let optional_mosaic = match operation {
                                "set_mosaic_group" => !matches!(*field, "trackId" | "group"),
                                "set_mosaic_zone" => !matches!(*field, "trackId" | "zone"),
                                _ => false,
                            };
                            if optional_mosaic {
                                continue;
                            }
                            if matches!(
                                (operation, *field),
                                (
                                    "group_devices",
                                    "midiFirst"
                                        | "midiCount"
                                        | "withInstrument"
                                        | "fxFirst"
                                        | "fxCount"
                                ) | ("move_device_to_track", "atIndex" | "copy")
                                    | ("ungroup_rack", "index")
                                    | ("get_rhythm", "bank")
                                    | (
                                        "set_device_sidechain" | "set_instrument_sidechain",
                                        "sourcePart"
                                    )
                                    | ("set_device_sidechain", "tapPre" | "gainDb")
                                    | ("set_track_midi_input", "uid" | "channel" | "inputs")
                                    | ("set_rhythm_step", "velocity" | "accent")
                                    | ("get_twin_pattern", "pattern")
                                    | ("set_twin_pattern", "pattern" | "play")
                                    | ("twin_pattern_to_clip", "pattern" | "startBar")
                                    | ("copy_twin_side" | "set_twin_morph_side", "part")
                                    | ("add_session_midi_clip", "lengthBeats")
                                    | ("add_effect_rack_chain", "instrumentKind")
                                    | ("add_midi_rack_chain", "name")
                                    | (
                                        "set_midi_rack_chain_mix",
                                        "mute" | "solo" | "transpose" | "velScale"
                                    )
                                    | (
                                        "set_midi_rack_chain_zone",
                                        "keyLo" | "keyHi" | "velLo" | "velHi" | "selLo" | "selHi"
                                    )
                                    | ("set_midi_rack_output", "merge" | "thru")
                                    | ("set_midi_rack_macro", "name" | "value")
                                    | ("add_midi_rack_mapping", "min" | "max")
                                    | ("set_midi_rack_mapping", "min" | "max" | "curve")
                                    | ("get_rack", "nestedChain")
                                    | ("set_macro_curve" | "set_mapping_range", "deviceIndex")
                                    | (
                                        "add_macro_mapping" | "add_effect_rack_mapping",
                                        "rangeMin" | "rangeMax"
                                    )
                                    | ("copy_session_slot", "move")
                                    | ("set_session_slot_take_length", "bars" | "beats")
                                    | (
                                        "set_session_slot_landing_rule",
                                        "targetScene" | "quantBeats"
                                    )
                            ) || crate::rhythm::control_input_optional(operation, field)
                                || (operation == "set_twin_route" && *field != "trackId")
                                || (operation == "set_session_clip"
                                    && !matches!(*field, "trackId" | "scene"))
                                || (operation == "set_scene" && *field != "scene")
                                || (matches!(
                                    operation,
                                    "set_device_params" | "describe_device" | "get_device_state"
                                ) && *field != "device")
                            {
                                continue;
                            }
                            return Err(invalid(id, "missing operation input"));
                        }
                        let result = self.expr(id, field, event, &mut Vec::new(), Value::Null)?;
                        arguments.push(format!("{}:{result}", json!(field)));
                    }
                    writeln!(
                        out,
                        "const {} = nota.{operation}({{{}}});",
                        result_id(id),
                        arguments.join(",")
                    )
                    .unwrap();
                    self.follow((id, "done"), event, path, out)?;
                }
            }
            path.pop();
            if out.len() > MAX_SOURCE {
                return Err(invalid(id, "compiled source exceeds its size limit"));
            }
        }
        Ok(())
    }

    fn expr(
        &mut self,
        id: &'a str,
        port: &str,
        event: &'a str,
        path: &mut Vec<&'a str>,
        default: Value,
    ) -> Result<String, ScriptError> {
        if let Some((source, output)) = self.values.get(&(id, port)).copied() {
            self.value(source, output, event, path)
        } else {
            Ok(self
                .block(id)?
                .params
                .get(port)
                .unwrap_or(&default)
                .to_string())
        }
    }

    fn value(
        &mut self,
        id: &'a str,
        output: &'a str,
        event: &'a str,
        path: &mut Vec<&'a str>,
    ) -> Result<String, ScriptError> {
        self.charge(id, path.len())?;
        if path.contains(&id) {
            return Err(invalid(id, "value wires form a cycle"));
        }
        path.push(id);
        let block = self.block(id)?;
        let result = match block.kind.as_str() {
            "value.number" => self.expr(id, "value", event, path, json!(0))?,
            "value.text" => self.expr(id, "value", event, path, json!(""))?,
            "value.yesNo" => self.expr(id, "value", event, path, json!(true))?,
            "value.track" => self.expr(id, "value", event, path, json!(1))?,
            "value.param" if self.block(event)?.kind == "event.run" => {
                format!("args[{}]", json!(parameter(block)?.0))
            }
            "value.get" => {
                let value = self.expr(id, "from", event, path, Value::Null)?;
                let key = self.expr(id, "path", event, path, json!(""))?;
                format!("String({key}).split('.').reduce((value,key)=>value?.[key],{value})")
            }
            "logic.math" | "logic.compare" | "logic.and" | "logic.or" | "logic.not" => {
                let a = self.expr(id, "a", event, path, json!(0))?;
                let b = self.expr(id, "b", event, path, json!(0))?;
                match block.kind.as_str() {
                    "logic.compare" => compare(block, &a, &b)?,
                    "logic.and" => format!("(!!({a})&&!!({b}))"),
                    "logic.or" => format!("(!!({a})||!!({b}))"),
                    "logic.not" => format!("!({a})"),
                    _ => match block
                        .params
                        .get("op")
                        .and_then(Value::as_str)
                        .unwrap_or("+")
                    {
                        op @ ("+" | "-" | "*" | "/") => format!("(({a}){op}({b}))"),
                        "min" => format!("Math.min({a},{b})"),
                        "max" => format!("Math.max({a},{b})"),
                        "power" => format!("Math.pow({a},{b})"),
                        "mod" => format!("((({a})%({b})+({b}))%({b}))"),
                        _ => return Err(invalid(id, "unsupported math operation")),
                    },
                }
            }
            event_kind
                if id == event && event_kind != "event.run" && event_kind.starts_with("event.") =>
            {
                format!("ev[{}]", json!(output))
            }
            action if action.starts_with("op.") => result_id(id),
            _ => return Err(invalid(id, "value is not available in this handler")),
        };
        path.pop();
        if result.len() > MAX_SOURCE {
            return Err(invalid(id, "expanded patch value exceeds size limit"));
        }
        Ok(result)
    }
}

fn result_id(id: &str) -> String {
    let mut result = String::from("patch_");
    for byte in id.as_bytes() {
        write!(result, "{byte:02x}").unwrap();
    }
    result
}

fn parameter(block: &Block) -> Result<(&str, Value), ScriptError> {
    let read = |key, default| block.params.get(key).cloned().unwrap_or(default);
    let name = block
        .params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("amount");
    let kind = block
        .params
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("number");
    let value = match kind {
        "number" | "int" => {
            json!({"type":kind,"min":read("min",json!(0)), "max":read("max",json!(1)), "default":read("default",json!(0))})
        }
        "yesNo" => json!({"type":"bool","default":read("default",json!(false))}),
        "text" => json!({"type":"text","default":read("default",json!(""))}),
        "track" => json!({"type":"track"}),
        _ => return Err(invalid(&block.id, "unsupported parameter kind")),
    };
    Ok((name, value))
}

fn compare(block: &Block, a: &str, b: &str) -> Result<String, ScriptError> {
    let operator = match block
        .params
        .get("op")
        .and_then(Value::as_str)
        .unwrap_or("=")
    {
        "=" => "===",
        "≠" => "!==",
        "≤" => "<=",
        "≥" => ">=",
        op @ ("<" | ">") => op,
        _ => return Err(invalid(&block.id, "unsupported comparison")),
    };
    Ok(format!("(({a}){operator}({b}))"))
}

fn user_tool_block(kind: &str) -> bool {
    kind.strip_prefix("user.").is_some_and(|slug| {
        !slug.is_empty()
            && slug
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    })
}

fn endpoint(endpoint: &str) -> Result<Endpoint<'_>, ScriptError> {
    endpoint
        .rsplit_once('.')
        .filter(|(id, port)| !id.is_empty() && !port.is_empty())
        .ok_or(ScriptError::Input("invalid patch wire endpoint"))
}

fn invalid(id: &str, issue: &str) -> ScriptError {
    ScriptError::Rejected(format!("patch block {id:?}: {issue}"))
}
