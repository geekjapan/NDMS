// SPDX-License-Identifier: AGPL-3.0-only
// Patch document and port conventions adapted from Nota DAW Team and contributors (2026).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::wire::{DESTROY_OPERATIONS, MAX_SOURCE, Operation, READ_OPERATIONS, project_operations};
use crate::{CallableTool, ParameterKind, ScriptError, ToolAccess, ToolDeclaration};

pub const MAX_TOOL_PATCH_BLOCKS: usize = 512;
pub const MAX_TOOL_PATCH_WIRES: usize = 2048;
/// Box visits while one patch is lowered. A box can be reached along many paths.
const MAX_VISITS: usize = 4 * 1024;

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
    (
        "logic.forEach",
        ports(true, &["each", "done"], &["list"], &["item", "index"], &[]),
    ),
    (
        "logic.repeat",
        ports(true, &["each", "done"], &["times"], &["index"], &[]),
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
        "value.random",
        ports(false, &[], &["min", "max"], &["out"], &[]),
    ),
    (
        "list.make",
        ports(false, &[], &["a", "b", "c", "d"], &["out"], &[]),
    ),
    ("list.range", ports(false, &[], &["count"], &["out"], &[])),
    ("list.length", ports(false, &[], &["list"], &["out"], &[])),
    (
        "list.get",
        ports(false, &[], &["list", "index"], &["out"], &[]),
    ),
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

fn run_operations() -> impl Iterator<Item = &'static Operation> {
    [
        crate::host_tools::READ_OPERATIONS,
        crate::host_tools::CHANGE_OPERATIONS,
        crate::host_tools::DESTROY_OPERATIONS,
        crate::controller::CHANGE_OPERATIONS,
        crate::controller::DESTROY_OPERATIONS,
        crate::playback::SESSION_OPERATIONS,
        crate::playback::RECORDER_OPERATIONS,
        crate::theme::CHANGE_OPERATIONS,
        crate::theme::DESTROY_OPERATIONS,
        crate::theme::RENDER_OPERATIONS,
        crate::tool_draft::OPERATIONS,
        crate::factory_kits::OPERATIONS,
        crate::mosaic::import::OPERATIONS,
        crate::sample_info::import::OPERATIONS,
        crate::sample_info::library::READ_OPERATIONS,
    ]
    .into_iter()
    .flatten()
    .chain([
        &crate::mosaic::LOAD_OPERATION,
        &crate::sample_info::library::SIMILAR,
        &crate::project_history::ANNOTATE_OPERATION,
        &crate::project_history::SAVE_OPERATION,
        &crate::project_history::SWITCH_OPERATION,
    ])
}

pub(crate) fn is_operation(name: &str) -> bool {
    project_operations()
        .chain(run_operations())
        .any(|(operation, _)| *operation == name)
}

fn operation_fields(operation: &str) -> Option<&'static [&'static str]> {
    crate::wire::operation_fields(operation).or_else(|| {
        run_operations()
            .find(|(name, _)| *name == operation)
            .map(|(_, fields)| *fields)
    })
}

/// Blocks supported by the inert Nota tool patch compiler.
pub fn tool_patch_block_kinds() -> impl Iterator<Item = String> {
    BUILTIN_BLOCKS
        .iter()
        .map(|(kind, _)| (*kind).to_owned())
        .chain(EVENTS.iter().map(|(event, _)| format!("event.{event}")))
        .chain(
            project_operations()
                .chain(run_operations())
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PatchValueKind {
    Any,
    Integer,
    Number,
    Bool,
    Text,
    List,
}

impl From<ParameterKind> for PatchValueKind {
    fn from(kind: ParameterKind) -> Self {
        match kind {
            ParameterKind::Number => Self::Number,
            ParameterKind::Int
            | ParameterKind::Track
            | ParameterKind::Clip
            | ParameterKind::Device => Self::Integer,
            ParameterKind::Bool => Self::Bool,
            ParameterKind::Text | ParameterKind::Choice => Self::Text,
        }
    }
}

fn output_kind(
    kind: &str,
    port: &str,
    params: Option<&Map<String, Value>>,
) -> Option<PatchValueKind> {
    use PatchValueKind::*;
    Some(match (kind, port) {
        ("value.number" | "value.track" | "value.random" | "logic.math" | "list.length", "out")
        | ("logic.forEach" | "logic.repeat", "index") => Number,
        ("list.make" | "list.range", "out") => List,
        ("value.yesNo" | "logic.compare" | "logic.and" | "logic.or" | "logic.not", "out") => Bool,
        ("value.text", "out") => Text,
        ("value.param", "out") => match params
            .and_then(|params| params.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("number")
        {
            "number" | "int" | "track" => Number,
            "yesNo" => Bool,
            "text" => Text,
            _ => return None,
        },
        ("event.section", "name") => Text,
        ("event.section", "entering") | ("event.midiNote", "on") => Bool,
        ("event.selection", "tracks" | "clips") => List,
        (event, _)
            if event
                .strip_prefix("event.")
                .and_then(crate::listeners::event_fields)
                .is_some_and(|fields| fields.contains(&port)) =>
        {
            Number
        }
        _ => return None,
    })
}

/// Check a known output against the callable user's parameter declaration.
/// Dynamic values (such as action results) are checked by the called tool.
pub fn tool_patch_value_wire_error(
    from_kind: &str,
    from_port: &str,
    from_params: Option<&Map<String, Value>>,
    to_port: &str,
    to_tool: &ToolDeclaration,
) -> Option<&'static str> {
    PatchValueKind::from(to_tool.params.get(to_port)?.kind).wire_error(
        from_kind,
        from_port,
        from_params,
    )
}

impl PatchValueKind {
    /// Fixed ports from Nota's logic, event and value boxes. Operation schemas and
    /// callable tools are supplied by the editor's current catalogue.
    pub fn builtin(kind: &str, field: &str) -> Self {
        use PatchValueKind::*;
        match (kind, field) {
            ("logic.math", "a" | "b")
            | ("value.random" | "value.param", "min" | "max")
            | ("value.number", "value") => Number,
            ("logic.repeat", "times")
            | ("list.range", "count")
            | ("list.get", "index")
            | ("value.track", "value") => Integer,
            ("logic.not" | "logic.or" | "logic.and", "a" | "b") | ("value.yesNo", "value") => Bool,
            ("value.text", "value")
            | ("value.get", "path")
            | ("value.param", "name" | "kind")
            | ("logic.if" | "logic.compare" | "logic.math", "op") => Text,
            ("logic.forEach" | "list.length" | "list.get", "list") => List,
            (event, "section" | "onStop") if event.starts_with("event.") => Text,
            (event, _) if event.starts_with("event.") => Integer,
            _ => Any,
        }
    }

    /// Dynamic results are checked at execution. Boolean outputs can also
    /// feed numeric inputs, as in Nota's ToolBlocks.Refuse.
    pub fn wire_error(
        self,
        kind: &str,
        port: &str,
        params: Option<&Map<String, Value>>,
    ) -> Option<&'static str> {
        use PatchValueKind::*;
        let from = output_kind(kind, port, params)?;
        if self == from
            || self == Any
            || (matches!(self, Integer | Number) && matches!(from, Number | Bool))
        {
            return None;
        }
        Some(match self {
            Number | Integer => "this input needs a number or Yes/No value",
            Bool => "this input needs a Yes/No value",
            Text => "this input needs a text value",
            List => "this input needs a list value",
            Any => return None,
        })
    }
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
    tools: BTreeMap<String, &'a ToolDeclaration>,
    flow: BTreeMap<Endpoint<'a>, Vec<&'a str>>,
    values: BTreeMap<Endpoint<'a>, Endpoint<'a>>,
    visit_budget: usize,
    /// The most that a reached block does (Nota.Scripting/Patches/ToolPatchCompiler.cs 118).
    changes: bool,
    destructive: bool,
    origins: Option<Vec<(usize, &'a str)>>,
}

#[derive(Clone)]
struct FlowScope<'a> {
    event: &'a str,
    path: Vec<&'a str>,
    ran: BTreeSet<&'a str>,
    loops: BTreeSet<&'a str>,
}

impl<'a> FlowScope<'a> {
    fn new(event: &'a str) -> Self {
        Self {
            event,
            path: Vec::new(),
            ran: BTreeSet::new(),
            loops: BTreeSet::new(),
        }
    }

    fn binding(&mut self, id: &'a str) -> String {
        let declaration = if self.ran.insert(id) { "let " } else { "" };
        format!("{declaration}{}", result_id(id))
    }
}

pub(crate) fn compile(source: &str) -> Result<String, ScriptError> {
    let (script, _, _) = lower(source, false, &[], None)?;
    script.ok_or(ScriptError::Input("patch requires unsupported user tools"))
}

/// Check and name an inert tool patch without loading or evaluating JavaScript.
pub fn validate_tool_patch(source: &str) -> Result<String, ScriptError> {
    check(source, false, &[]).map(|(_, name)| name)
}

/// Check a saved patch for inert review, including unresolved Nota user tool blocks.
pub fn validate_reviewable_tool_patch(source: &str) -> Result<String, ScriptError> {
    check(source, true, &[]).map(|(_, name)| name)
}

/// Lower a validated tool patch to JavaScript for display without running it.
pub fn preview_tool_patch(source: &str) -> Result<String, ScriptError> {
    let (script, _) = check(source, false, &[])?;
    script.ok_or(ScriptError::Input("patch requires unsupported user tools"))
}

/// Lower a tool patch using the exact declarations from explicit local publications.
pub fn preview_tool_patch_with_tools(
    source: &str,
    tools: &[Arc<CallableTool>],
) -> Result<String, ScriptError> {
    let (script, _) = check(source, false, tools)?;
    script.ok_or(ScriptError::Input("patch requires unavailable user tools"))
}

fn check(
    source: &str,
    review: bool,
    tools: &[Arc<CallableTool>],
) -> Result<(Option<String>, String), ScriptError> {
    crate::Fingerprint::of(source)?;
    let (script, meta, _) = lower(source, review, tools, None)?;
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

/// Collect the first compilation error for every broken box in a tool patch (F2344-11,
/// Nota.Scripting/Patches/ToolPatchCompiler.cs 81-110).
pub fn tool_patch_errors(source: &str, tools: &[Arc<CallableTool>]) -> BTreeMap<String, String> {
    let mut errors = BTreeMap::new();
    if crate::Fingerprint::of(source).is_err() {
        return errors;
    }
    let Ok(patch) = serde_json::from_str::<Patch>(source) else {
        return errors;
    };
    if patch.format != "nota.patch"
        || patch.format_version != 1
        || patch.kind != "tool"
        || patch.blocks.len() > MAX_TOOL_PATCH_BLOCKS
        || patch.wires.len() > MAX_TOOL_PATCH_WIRES
    {
        return errors;
    }
    let mut graph = Graph {
        blocks: BTreeMap::new(),
        tools: BTreeMap::new(),
        flow: BTreeMap::new(),
        values: BTreeMap::new(),
        visit_budget: MAX_VISITS,
        changes: false,
        destructive: false,
        origins: None,
    };
    for tool in tools {
        graph
            .tools
            .insert(tool.declaration().mcp_name(), tool.declaration());
    }
    let mut record = |id: &str, reason: String| {
        if !id.is_empty() {
            errors.entry(id.to_owned()).or_insert(reason);
        }
    };
    let mut events = Vec::new();
    let mut parameters = Map::new();
    let mut run = None;
    for block in &patch.blocks {
        if block.id.is_empty()
            || block.id.len() > 128
            || graph.blocks.insert(&block.id, block).is_some()
        {
            record(
                &block.id,
                invalid(&block.id, "invalid or duplicate block id").to_string(),
            );
            continue;
        }
        match block.kind.as_str() {
            "event.run" if run.replace(block.id.as_str()).is_none() => (),
            "event.run" => record(
                &block.id,
                invalid(&block.id, "multiple On run blocks").to_string(),
            ),
            event
                if event
                    .strip_prefix("event.")
                    .is_some_and(crate::listeners::supported_event) =>
            {
                events.push(block);
            }
            "value.param" => match parameter(block) {
                Ok((name, value)) => {
                    if parameters.insert(name.to_owned(), value).is_some() || parameters.len() > 16
                    {
                        record(
                            &block.id,
                            invalid(&block.id, "duplicate or excessive parameters").to_string(),
                        );
                    }
                }
                Err(error) => record(&block.id, error.to_string()),
            },
            other if tool_patch_ports(other).is_some() => (),
            other if user_tool_block(other) => {
                if graph.user_tool(other).is_none() {
                    record(
                        &block.id,
                        invalid(&block.id, "user tool is unavailable").to_string(),
                    );
                }
            }
            _ => record(
                &block.id,
                invalid(&block.id, "unsupported block type").to_string(),
            ),
        }
    }
    let mut seen = BTreeSet::new();
    for wire in &patch.wires {
        let (Ok(source), Ok(target)) = (endpoint(&wire.from), endpoint(&wire.to)) else {
            continue;
        };
        let (Ok(from), Ok(to)) = (graph.block(source.0), graph.block(target.0)) else {
            continue;
        };
        if source.0 == target.0 || !seen.insert((source, target)) {
            record(
                target.0,
                invalid(target.0, "duplicate or self-referencing wire").to_string(),
            );
            continue;
        }
        let outputs = tool_patch_ports(&from.kind);
        let inputs = tool_patch_ports(&to.kind);
        let user_input = graph.user_tool(&to.kind);
        if outputs.map_or(source.1 == "done", |ports| {
            ports.event_outputs.contains(&source.1)
        }) && target.1 == "run"
            && inputs.is_none_or(|ports| ports.event_input)
        {
            graph.flow.entry(source).or_default().push(target.0);
        } else if outputs.map_or(source.1 == "result", |ports| {
            ports.value_outputs.contains(&source.1)
        }) && match (inputs, user_input) {
            (Some(ports), _) => ports.value_inputs.contains(&target.1),
            (None, Some(tool)) => tool.params.contains_key(target.1),
            (None, None) => true,
        } {
            let expected = user_input
                .and_then(|tool| tool.params.get(target.1))
                .map_or_else(
                    || PatchValueKind::builtin(&to.kind, target.1),
                    |parameter| parameter.kind.into(),
                );
            if let Some(reason) = expected.wire_error(&from.kind, source.1, Some(&from.params)) {
                record(target.0, invalid(target.0, reason).to_string());
                continue;
            }
            if graph.values.insert(target, source).is_some() {
                record(
                    target.0,
                    invalid(target.0, "a value input has more than one wire").to_string(),
                );
            }
        } else {
            record(
                target.0,
                invalid(target.0, "unsupported or incompatible wire ports").to_string(),
            );
        }
    }
    for block in &patch.blocks {
        if let Some(tool) = graph.user_tool(&block.kind) {
            let inline = block
                .params
                .iter()
                .filter(|(name, _)| {
                    !graph
                        .values
                        .contains_key(&(block.id.as_str(), name.as_str()))
                })
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
            if let Err(reason) = tool.validate_arguments(&inline) {
                record(&block.id, invalid(&block.id, reason).to_string());
            }
        }
    }
    if let Some(run_id) = run {
        graph.collect_flow((run_id, "fired"), &mut FlowScope::new(run_id), &mut errors);
    }
    for event in events {
        graph.collect_flow(
            (&event.id, "fired"),
            &mut FlowScope::new(&event.id),
            &mut errors,
        );
    }
    errors
}

/// Find the box that emitted a one-based JavaScript source line. Never
/// inject labels or IDs into executable script text to recover a location.
pub fn tool_patch_block_at(
    source: &str,
    tools: &[Arc<CallableTool>],
    line: usize,
) -> Option<String> {
    crate::Fingerprint::of(source).ok()?;
    lower(source, false, tools, Some(line)).ok()?.2
}

fn lower(
    source: &str,
    review: bool,
    tools: &[Arc<CallableTool>],
    line: Option<usize>,
) -> Result<(Option<String>, Meta, Option<String>), ScriptError> {
    let patch: Patch = serde_json::from_str(source)?;
    if patch.format != "nota.patch" || patch.format_version != 1 || patch.kind != "tool" {
        return Err(ScriptError::Input("expected a Nota v1 tool patch"));
    }
    if patch.blocks.len() > MAX_TOOL_PATCH_BLOCKS || patch.wires.len() > MAX_TOOL_PATCH_WIRES {
        return Err(ScriptError::Input("patch exceeds its block or wire limit"));
    }
    let mut graph = Graph {
        blocks: BTreeMap::new(),
        tools: BTreeMap::new(),
        flow: BTreeMap::new(),
        values: BTreeMap::new(),
        visit_budget: MAX_VISITS,
        changes: false,
        destructive: false,
        origins: line.map(|_| Vec::new()),
    };
    for tool in tools {
        if graph
            .tools
            .insert(tool.declaration().mcp_name(), tool.declaration())
            .is_some()
        {
            return Err(ScriptError::Input("duplicate callable user tool name"));
        }
    }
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
            other if user_tool_block(other) => {
                if graph.user_tool(other).is_none() {
                    if review {
                        unresolved = true;
                    } else {
                        return Err(invalid(&block.id, "user tool is unavailable"));
                    }
                }
            }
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
        let user_input = graph.user_tool(&to.kind);
        if outputs.map_or(source.1 == "done", |ports| {
            ports.event_outputs.contains(&source.1)
        }) && target.1 == "run"
            && inputs.is_none_or(|ports| ports.event_input)
        {
            graph.flow.entry(source).or_default().push(target.0);
        } else if outputs.map_or(source.1 == "result", |ports| {
            ports.value_outputs.contains(&source.1)
        }) && match (inputs, user_input) {
            (Some(ports), _) => ports.value_inputs.contains(&target.1),
            (None, Some(tool)) => tool.params.contains_key(target.1),
            (None, None) => true,
        } {
            let expected = user_input
                .and_then(|tool| tool.params.get(target.1))
                .map_or_else(
                    || PatchValueKind::builtin(&to.kind, target.1),
                    |parameter| parameter.kind.into(),
                );
            if let Some(reason) = expected.wire_error(&from.kind, source.1, Some(&from.params)) {
                return Err(invalid(target.0, reason));
            }
            if graph.values.insert(target, source).is_some() {
                return Err(invalid(target.0, "a value input has more than one wire"));
            }
        } else {
            return Err(invalid(target.0, "unsupported or incompatible wire ports"));
        }
    }
    for block in &patch.blocks {
        if let Some(tool) = graph.user_tool(&block.kind) {
            let inline = block
                .params
                .iter()
                .filter(|(name, _)| {
                    !graph
                        .values
                        .contains_key(&(block.id.as_str(), name.as_str()))
                })
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
            tool.validate_arguments(&inline)
                .map_err(|reason| invalid(&block.id, reason))?;
        }
    }
    if unresolved {
        return Ok((None, patch.meta, None));
    }
    let mut output = String::new();
    if let Some(run) = run {
        let name = if patch.meta.name.is_empty() {
            "Patch tool"
        } else {
            &patch.meta.name
        };
        let mut body = String::new();
        graph.follow((run, "fired"), &mut FlowScope::new(run), &mut body)?;
        let access = if graph.destructive {
            "destroy"
        } else if graph.changes {
            "change"
        } else {
            "read"
        };
        writeln!(
            output,
            "tool({{name:{},description:{},can:'{access}',params:{},run(args){{",
            json!(name),
            json!(patch.meta.description),
            Value::Object(parameters)
        )
        .unwrap();
        if let Some(map) = &mut graph.origins {
            for (offset, _) in map {
                *offset += output.len();
            }
        }
        output.push_str(&body);
        output.push_str("}});\n");
    }
    for event in events {
        let kind = event.kind.strip_prefix("event.").unwrap();
        writeln!(output, "on({}, function(ev) {{", json!(kind)).unwrap();
        graph.follow(
            (&event.id, "fired"),
            &mut FlowScope::new(&event.id),
            &mut output,
        )?;
        writeln!(output, "}}, {});", Value::Object(event.params.clone())).unwrap();
    }
    if output.len() > MAX_SOURCE {
        return Err(ScriptError::Input("compiled source exceeds its size limit"));
    }
    let origin = line.and_then(|line| {
        let offset = match line {
            0 => return None,
            1 => 0,
            _ => crate::javascript_line_breaks(&output).nth(line - 2)?,
        };
        graph
            .origins?
            .into_iter()
            .find_map(|(start, id)| (start == offset).then(|| id.to_owned()))
    });
    Ok((Some(output), patch.meta, origin))
}

impl<'a> Graph<'a> {
    fn user_tool(&self, kind: &str) -> Option<&'a ToolDeclaration> {
        let slug = kind.strip_prefix("user.")?;
        self.tools.get(&format!("user_{slug}")).copied()
    }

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

    fn collect_flow(
        &mut self,
        from: Endpoint<'a>,
        scope: &mut FlowScope<'a>,
        errors: &mut BTreeMap<String, String>,
    ) {
        for id in self.flow.get(&from).cloned().unwrap_or_default() {
            if let Err(error) = self.charge(id, scope.path.len()) {
                errors
                    .entry(id.to_owned())
                    .or_insert_with(|| error.to_string());
                continue;
            }
            if scope.path.contains(&id) {
                errors
                    .entry(id.to_owned())
                    .or_insert_with(|| invalid(id, "event wires form a cycle").to_string());
                continue;
            }
            let Ok(block) = self.block(id) else {
                continue;
            };
            scope.path.push(id);
            let mut single_out = String::new();
            let mut check_scope = scope.clone();
            if let Err(error) =
                self.check_single_block(id, block, &mut check_scope, &mut single_out)
            {
                let target = error_block_id(&error).unwrap_or(id);
                errors
                    .entry(target.to_owned())
                    .or_insert_with(|| error.to_string());
            }
            match block.kind.as_str() {
                "logic.repeat" | "logic.forEach" => {
                    let mut inner = scope.clone();
                    inner.loops.insert(id);
                    self.collect_flow((id, "each"), &mut inner, errors);
                    self.collect_flow((id, "done"), scope, errors);
                }
                "logic.if" => {
                    self.collect_flow((id, "yes"), &mut scope.clone(), errors);
                    self.collect_flow((id, "no"), &mut scope.clone(), errors);
                }
                _ => {
                    scope.ran.insert(id);
                    self.collect_flow((id, "done"), scope, errors);
                }
            }
            scope.path.pop();
        }
    }

    fn check_single_block(
        &mut self,
        id: &'a str,
        block: &'a Block,
        scope: &mut FlowScope<'a>,
        out: &mut String,
    ) -> Result<(), ScriptError> {
        let saved_flow = std::mem::take(&mut self.flow);
        let result = match block.kind.as_str() {
            "logic.print" => {
                let _ = self.expr(id, "value", scope, &mut Vec::new(), json!(""))?;
                Ok(())
            }
            "logic.repeat" => {
                let _ = self.expr(id, "times", scope, &mut Vec::new(), json!(4))?;
                Ok(())
            }
            "logic.forEach" => {
                let _ = self.expr(id, "list", scope, &mut Vec::new(), Value::Null)?;
                Ok(())
            }
            "logic.if" => {
                let value = self.expr(id, "value", scope, &mut Vec::new(), json!(false))?;
                if block
                    .params
                    .get("op")
                    .and_then(Value::as_str)
                    .unwrap_or("is yes")
                    != "is yes"
                {
                    let than = self.expr(id, "than", scope, &mut Vec::new(), json!(0))?;
                    let _ = compare(block, &value, &than)?;
                }
                Ok(())
            }
            _ => {
                // Temporarily run follow on a synthetic single edge with empty downstream flow.
                self.flow.insert(("__check__", "go"), vec![id]);
                scope.path.pop();
                let res = self.follow(("__check__", "go"), scope, out);
                scope.path.push(id);
                res
            }
        };
        self.flow = saved_flow;
        result
    }

    fn follow(
        &mut self,
        from: Endpoint<'a>,
        scope: &mut FlowScope<'a>,
        out: &mut String,
    ) -> Result<(), ScriptError> {
        for id in self.flow.get(&from).cloned().unwrap_or_default() {
            self.charge(id, scope.path.len())?;
            if scope.path.contains(&id) {
                return Err(invalid(id, "event wires form a cycle"));
            }
            scope.path.push(id);
            if let Some(map) = &mut self.origins {
                map.push((out.len(), id));
            }
            let block = self.block(id)?;
            match block.kind.as_str() {
                "logic.print" => {
                    let value = self.expr(id, "value", scope, &mut Vec::new(), json!(""))?;
                    writeln!(out, "log({value});").unwrap();
                    self.follow((id, "done"), scope, out)?;
                }
                "logic.repeat" | "logic.forEach" => {
                    let name = result_id(id);
                    let length = if block.kind == "logic.forEach" {
                        let list = self.expr(id, "list", scope, &mut Vec::new(), Value::Null)?;
                        writeln!(out, "{{ const list_{name} = ({list}) || [];").unwrap();
                        format!("list_{name}.length")
                    } else {
                        let times = self.expr(id, "times", scope, &mut Vec::new(), json!(4))?;
                        writeln!(out, "{{ const n_{name} = Math.max(0,Math.floor({times}));")
                            .unwrap();
                        format!("n_{name}")
                    };
                    writeln!(
                        out,
                        "for (let i_{name} = 0; i_{name} < {length}; i_{name}++) {{"
                    )
                    .unwrap();
                    let mut inner = scope.clone();
                    inner.loops.insert(id);
                    self.follow((id, "each"), &mut inner, out)?;
                    out.push_str("}}\n");
                    self.follow((id, "done"), scope, out)?;
                }
                "logic.if" => {
                    let value = self.expr(id, "value", scope, &mut Vec::new(), json!(false))?;
                    let condition = if block
                        .params
                        .get("op")
                        .and_then(Value::as_str)
                        .unwrap_or("is yes")
                        == "is yes"
                    {
                        value
                    } else {
                        let than = self.expr(id, "than", scope, &mut Vec::new(), json!(0))?;
                        compare(block, &value, &than)?
                    };
                    writeln!(out, "if({condition}){{").unwrap();
                    self.follow((id, "yes"), &mut scope.clone(), out)?;
                    out.push_str("}else{\n");
                    self.follow((id, "no"), &mut scope.clone(), out)?;
                    out.push_str("}\n");
                }
                kind if user_tool_block(kind) => {
                    let tool = self
                        .user_tool(kind)
                        .ok_or_else(|| invalid(id, "user tool is unavailable"))?;
                    let changes = tool.can != ToolAccess::Read;
                    let mut arguments = Vec::new();
                    for (field, parameter) in &tool.params {
                        if block.params.contains_key(field)
                            || self.values.contains_key(&(id, field.as_str()))
                        {
                            let mut value =
                                self.expr(id, field, scope, &mut Vec::new(), Value::Null)?;
                            if matches!(
                                PatchValueKind::from(parameter.kind),
                                PatchValueKind::Number | PatchValueKind::Integer
                            ) && let Some(&(source, port)) =
                                self.values.get(&(id, field.as_str()))
                            {
                                let source = self.block(source)?;
                                if output_kind(&source.kind, port, Some(&source.params))
                                    == Some(PatchValueKind::Bool)
                                {
                                    value = format!("Number({value})");
                                }
                            }
                            arguments.push(format!("[{}]:{value}", json!(field)));
                        }
                    }
                    writeln!(
                        out,
                        "{} = nota.{}({{{}}});",
                        scope.binding(id),
                        tool.mcp_name(),
                        arguments.join(",")
                    )
                    .unwrap();
                    self.changes |= changes;
                    self.follow((id, "done"), scope, out)?;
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
                        .chain(crate::controller::DESTROY_OPERATIONS)
                        .chain(crate::theme::DESTROY_OPERATIONS)
                        .chain(crate::host_tools::DESTROY_OPERATIONS)
                        .any(|(name, _)| *name == operation)
                        || operation == "switch_version"
                        || (operation == "move_device_to_track"
                            && !self.values.contains_key(&(id, "chain"))
                            && block.params.get("chain").and_then(Value::as_str)
                                == Some("instrument"));
                    self.destructive |= destructive;
                    self.changes |= !READ_OPERATIONS.iter().any(|(name, _)| *name == operation);
                    if self.block(scope.event)?.kind != "event.run" {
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
                            "rename_track" | "set_track_color" | "set_track_volume"
                            | "set_track_pan" | "set_track_mute" | "set_track_solo"
                            | "set_send" | "set_tempo" | "set_loop" | "set_master_volume"
                            | "set_device_params" | "set_device_bypass" | "set_macro" => None,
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
                                ) | ("create_midi_output_role", "outputUid")
                                    | (
                                        "export_master" | "export_stems",
                                        "bitDepth" | "format" | "bitrateKbps" | "startBeat"
                                    )
                                    | ("convert_audio_to_midi", "mode")
                                    | ("set_controller", "profileId" | "enabled" | "pickup")
                                    | (
                                        "get_controller_focus" | "step_controller_device",
                                        "portUid"
                                    )
                                    | ("draft_user_tool" | "draft_tool_patch", "id" | "request")
                                    | ("draft_custom_device", "request")
                                    | ("read_user_tool", "id")
                                    | ("list_downloads", "filter" | "refresh")
                                    | ("install_downloads", "update")
                                    | ("load_mosaic_preset", "trackId" | "folder" | "chain")
                                    | ("import_sfz", "trackId" | "controllers")
                                    | ("import_sf2", "trackId" | "preset")
                                    | ("search_samples", _)
                                    | ("find_similar_samples", "count")
                                    | (
                                        "add_sampler_track"
                                            | "add_grain_track"
                                            | "load_sampler_sample"
                                            | "load_grain_sample",
                                        "rootNote" | "detectRoot"
                                    )
                                    | ("load_chain_sample", "rootNote")
                                    | ("launch_slot", "velocity")
                                    | ("back_to_arrangement", "trackId")
                                    | ("get_theme", "look")
                                    | ("preview_theme", "surfaces" | "accent" | "look")
                                    | ("save_theme", "overwrite")
                                    | ("move_device_to_track", "atIndex" | "copy")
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
                                    | ("annotate_version", "label" | "note" | "starred")
                                    | ("save_version", "note")
                                    | ("switch_version", "discardUnsavedChanges")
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
                        let result = self.expr(id, field, scope, &mut Vec::new(), Value::Null)?;
                        arguments.push(format!("{}:{result}", json!(field)));
                    }
                    writeln!(
                        out,
                        "{} = nota.{operation}({{{}}});",
                        scope.binding(id),
                        arguments.join(",")
                    )
                    .unwrap();
                    self.follow((id, "done"), scope, out)?;
                }
            }
            scope.path.pop();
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
        scope: &FlowScope<'a>,
        path: &mut Vec<&'a str>,
        default: Value,
    ) -> Result<String, ScriptError> {
        if let Some((source, output)) = self.values.get(&(id, port)).copied() {
            self.value(source, output, scope, path)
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
        scope: &FlowScope<'a>,
        path: &mut Vec<&'a str>,
    ) -> Result<String, ScriptError> {
        self.charge(id, path.len())?;
        if path.contains(&id) {
            return Err(invalid(id, "value wires form a cycle"));
        }
        path.push(id);
        let block = self.block(id)?;
        let result = match block.kind.as_str() {
            "value.number" => self.expr(id, "value", scope, path, json!(0))?,
            "value.text" => self.expr(id, "value", scope, path, json!(""))?,
            "value.yesNo" => self.expr(id, "value", scope, path, json!(true))?,
            "value.track" => self.expr(id, "value", scope, path, json!(1))?,
            "value.param" if self.block(scope.event)?.kind == "event.run" => {
                format!("args[{}]", json!(parameter(block)?.0))
            }
            "logic.repeat" | "logic.forEach" if scope.loops.contains(id) => {
                let name = result_id(id);
                if output == "index" {
                    format!("i_{name}")
                } else {
                    format!("list_{name}[i_{name}]")
                }
            }
            "value.random" => {
                let min = self.expr(id, "min", scope, path, json!(0))?;
                let max = self.expr(id, "max", scope, path, json!(1))?;
                format!("((lo,hi)=>lo+Math.random()*(hi-lo))({min},{max})")
            }
            "list.make" => {
                let mut items = Vec::new();
                for key in ["a", "b", "c", "d"] {
                    if self.values.contains_key(&(id, key))
                        || block.params.get(key).is_some_and(|v| !v.is_null())
                    {
                        items.push(self.expr(id, key, scope, path, Value::Null)?);
                    }
                }
                format!("[{}]", items.join(","))
            }
            "list.range" => {
                let count = self.expr(id, "count", scope, path, json!(4))?;
                format!("(n=>{{const r=[];for(let i=0;i<n;i++)r.push(i);return r;}})({count})")
            }
            "list.length" | "list.get" => {
                let list = self.expr(id, "list", scope, path, Value::Null)?;
                if block.kind == "list.length" {
                    format!("(({list})||[]).length")
                } else {
                    let index = self.expr(id, "index", scope, path, json!(0))?;
                    format!("(({list})||[])[{index}]")
                }
            }
            "value.get" => {
                let value = self.expr(id, "from", scope, path, Value::Null)?;
                let key = self.expr(id, "path", scope, path, json!(""))?;
                format!("String({key}).split('.').reduce((value,key)=>value?.[key],{value})")
            }
            "logic.math" | "logic.compare" | "logic.and" | "logic.or" | "logic.not" => {
                let a = self.expr(id, "a", scope, path, json!(0))?;
                let b = self.expr(id, "b", scope, path, json!(0))?;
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
                        "−" => format!("(({a})-({b}))"),
                        "×" => format!("(({a})*({b}))"),
                        "÷" => format!("(({a})/({b}))"),
                        "min" => format!("Math.min({a},{b})"),
                        "max" => format!("Math.max({a},{b})"),
                        "power" => format!("Math.pow({a},{b})"),
                        "mod" => format!("((a,b)=>((a%b)+b)%b)({a},{b})"),
                        _ => return Err(invalid(id, "unsupported math operation")),
                    },
                }
            }
            event_kind
                if id == scope.event
                    && event_kind != "event.run"
                    && event_kind.starts_with("event.") =>
            {
                format!("ev[{}]", json!(output))
            }
            action if action.starts_with("op.") || user_tool_block(action) => {
                if !scope.ran.contains(id) {
                    return Err(invalid(
                        id,
                        "result is used before this block runs on this path",
                    ));
                }
                result_id(id)
            }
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
        "=" => "==",
        "≠" => "!=",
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

fn error_block_id(error: &ScriptError) -> Option<&str> {
    let ScriptError::Rejected(message) = error else {
        return None;
    };
    let rest = message.strip_prefix("patch block \"")?;
    let (id, _) = rest.split_once("\": ")?;
    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    // F2344-4: version operations (HistoryTools.cs 48, 64, 85) compile in tool patches with
    // optional fields and destroy safety for switch_version.
    #[test]
    fn f2344_version_operations_compile_in_tool_patches() {
        let kinds: Vec<_> = tool_patch_block_kinds().collect();
        for op in [
            "op.annotate_version",
            "op.save_version",
            "op.switch_version",
        ] {
            assert!(kinds.contains(&op.to_owned()), "missing {op}");
        }
        let save_patch = json!({
            "format": "nota.patch", "formatVersion": 1, "kind": "tool",
            "meta": {"name": "Snapshot"},
            "blocks": [
                {"id": "run", "type": "event.run", "params": {}},
                {"id": "save", "type": "op.save_version", "params": {}},
                {"id": "note", "type": "op.annotate_version", "params": {"versionId": "v1", "starred": true}}
            ],
            "wires": [
                {"from": "run.fired", "to": "save.run"},
                {"from": "save.done", "to": "note.run"}
            ]
        });
        let script = preview_tool_patch(&save_patch.to_string()).unwrap();
        assert!(script.contains("can:'change'"), "{script}");
        assert!(script.contains("nota.save_version({})"), "{script}");
        assert!(script.contains("nota.annotate_version("), "{script}");

        let switch_patch = json!({
            "format": "nota.patch", "formatVersion": 1, "kind": "tool",
            "meta": {"name": "Rewind"},
            "blocks": [
                {"id": "run", "type": "event.run", "params": {}},
                {"id": "sw", "type": "op.switch_version", "params": {"versionId": "v1"}}
            ],
            "wires": [{"from": "run.fired", "to": "sw.run"}]
        });
        let script = preview_tool_patch(&switch_patch.to_string()).unwrap();
        assert!(script.contains("can:'destroy'"), "{script}");
        assert!(
            script.contains("nota.switch_version({\"versionId\":\"v1\"})"),
            "{script}"
        );
    }

    // F2344-11 (ToolPatchCompiler.cs 81-110): every broken box in a patch gets an error entry.
    #[test]
    fn f2344_tool_patch_errors_marks_every_broken_box() {
        let broken = json!({
            "format": "nota.patch", "formatVersion": 1, "kind": "tool",
            "meta": {"name": "Two errors"},
            "blocks": [
                {"id": "run", "type": "event.run", "params": {}},
                {"id": "a", "type": "op.set_tempo", "params": {}},
                {"id": "b", "type": "op.rename_track", "params": {}},
                {"id": "c", "type": "op.not_a_real_op", "params": {}}
            ],
            "wires": [
                {"from": "run.fired", "to": "a.run"},
                {"from": "a.done", "to": "b.run"}
            ]
        });
        let errors = tool_patch_errors(&broken.to_string(), &[]);
        assert!(errors.contains_key("a"), "{errors:?}");
        assert!(errors.contains_key("b"), "{errors:?}");
        assert!(errors.contains_key("c"), "{errors:?}");
        assert!(!errors.contains_key("run"), "{errors:?}");
    }
}
