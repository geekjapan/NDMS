// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DevicePatchCompiler.Lowering.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write;

use ndms_custom::{
    Kind,
    compiler::{self, Diagnostic, FormulaEdit, LoweredFormula},
};

use super::{
    Block, DevicePatch, Parameter, Wire,
    catalog::{self, Definition, Operation, Port, Signal},
    error,
};

pub(super) struct Lowered<'a> {
    pub text: String,
    origins: Vec<Option<Origin<'a>>>,
}

struct Origin<'a> {
    block: &'a str,
    source_line: usize,
    edits: Vec<FormulaEdit>,
}

impl Lowered<'_> {
    pub(super) fn map(&self, mut diagnostic: Diagnostic) -> Diagnostic {
        let Some(Some(origin)) = self.origins.get(diagnostic.line.saturating_sub(1)) else {
            return diagnostic;
        };
        diagnostic.message = format!("{}: {}", origin.block, diagnostic.message);
        diagnostic.line = origin.source_line.max(1);
        if origin.source_line == 0 {
            diagnostic.column = 1;
            return diagnostic;
        }
        let mut shift = 0;
        for edit in &origin.edits {
            let start = edit.column.saturating_add_signed(shift);
            if diagnostic.column < start {
                break;
            }
            if diagnostic.column < start + edit.lowered {
                diagnostic.column = edit.column;
                return diagnostic;
            }
            shift += edit.lowered as isize - edit.original as isize;
        }
        diagnostic.column = diagnostic.column.saturating_add_signed(-shift);
        diagnostic
    }
}

#[derive(Default)]
struct Lines<'a>(Vec<(String, Option<Origin<'a>>)>);

impl<'a> Lines<'a> {
    fn add(&mut self, text: impl AsRef<str>, block: Option<&'a str>, start: usize) {
        self.add_edited(text.as_ref(), block, start, Vec::new());
    }

    fn formula(&mut self, formula: LoweredFormula, block: &'a str) {
        self.add_edited(&formula.body, Some(block), 1, formula.edits);
    }

    fn add_edited(
        &mut self,
        text: &str,
        block: Option<&'a str>,
        start: usize,
        edits: Vec<FormulaEdit>,
    ) {
        let mut edits = edits.into_iter().peekable();
        self.0
            .extend(text.split('\n').enumerate().map(|(offset, line)| {
                let origin = block.map(|block| {
                    let source_line = if start == 0 { 0 } else { start + offset };
                    let mut line_edits = Vec::new();
                    while edits.peek().is_some_and(|edit| edit.line == source_line) {
                        line_edits.push(edits.next().expect("peeked edit"));
                    }
                    Origin {
                        block,
                        source_line,
                        edits: line_edits,
                    }
                });
                (line.to_owned(), origin)
            }));
    }

    fn finish(self) -> Lowered<'a> {
        let mut text = String::new();
        let origins = self
            .0
            .into_iter()
            .map(|(line, origin)| {
                writeln!(text, "{line}").expect("writing to String");
                origin
            })
            .collect();
        Lowered { text, origins }
    }
}

#[derive(Clone)]
enum Value {
    Control(String),
    Audio([String; 2]),
    Midi(String),
}

impl Value {
    fn signal(&self) -> Signal {
        match self {
            Self::Control(_) => Signal::Control,
            Self::Audio(_) => Signal::Audio,
            Self::Midi(_) => Signal::Midi,
        }
    }

    fn at(&self, channel: usize) -> &str {
        match self {
            Self::Control(value) | Self::Midi(value) => value,
            Self::Audio(values) => &values[channel],
        }
    }
}

#[derive(Clone, Copy)]
struct Edge<'a> {
    from: usize,
    port: &'a str,
    wire: &'a Wire,
}

pub(super) fn lower(patch: &DevicePatch, kind: Kind) -> Result<Lowered<'_>, Diagnostic> {
    if let Some(script) = patch
        .blocks
        .iter()
        .find(|block| block.block_type == "script")
    {
        if patch.blocks.len() != 1 || !patch.wires.is_empty() {
            return Err(box_error(script, "A script box stands alone"));
        }
        let mut lines = Lines::default();
        lines.add(&script.source, Some(&script.id), 1);
        return Ok(lines.finish());
    }
    let catalogue = catalog::definitions(kind);
    let mut graph = Graph::new(patch, kind, &catalogue)?;
    let order = graph.order()?;
    for &index in &order {
        if matches!(graph.defs[index].operation, Operation::Delay) {
            graph.delay_read(index);
        }
    }
    for &index in &order {
        graph.emit(index)?;
    }
    for &index in &order {
        if matches!(graph.defs[index].operation, Operation::Delay) {
            graph.delay_write(index)?;
        }
    }
    graph.assemble()
}

struct Graph<'a, 'c> {
    patch: &'a DevicePatch,
    kind: Kind,
    defs: Vec<&'c Definition>,
    inputs: Vec<HashMap<&'a str, Edge<'a>>>,
    outputs: Vec<HashMap<&'a str, Value>>,
    parameters: HashSet<&'a str>,
    top: Lines<'a>,
    voice_init: Lines<'a>,
    early: Lines<'a>,
    body: Lines<'a>,
    late: Lines<'a>,
    audio_return: Option<Value>,
}

impl<'a, 'c> Graph<'a, 'c> {
    fn new(
        patch: &'a DevicePatch,
        kind: Kind,
        catalogue: &'c [Definition],
    ) -> Result<Self, Diagnostic> {
        let mut by_id = HashMap::with_capacity(patch.blocks.len());
        let mut defs = Vec::with_capacity(patch.blocks.len());
        let mut counts = HashMap::new();
        let mut parameters = HashSet::new();
        for parameter in &patch.params {
            if !identifier(&parameter.id) || !parameters.insert(parameter.id.as_str()) {
                return Err(error(format!(
                    "Invalid or duplicate parameter id {:?}",
                    parameter.id
                )));
            }
        }
        for (index, block) in patch.blocks.iter().enumerate() {
            if block.id.trim().is_empty() || block.id.chars().any(char::is_control) {
                return Err(box_error(
                    block,
                    "A box needs an id without control characters",
                ));
            }
            if by_id.insert(block.id.as_str(), index).is_some() {
                return Err(box_error(block, "Two boxes have this id"));
            }
            let def = catalogue
                .iter()
                .find(|item| item.key == block.block_type)
                .ok_or_else(|| {
                    box_error(
                        block,
                        format!("Unsupported box type {:?}", block.block_type),
                    )
                })?;
            let count = counts.entry(def.key.as_str()).or_insert(0);
            *count += 1;
            if *count > 1
                && matches!(
                    def.operation,
                    Operation::AudioIn
                        | Operation::AudioOut
                        | Operation::MidiIn
                        | Operation::VoiceNote
                )
            {
                return Err(box_error(block, "A patch has one of this box"));
            }
            if matches!(def.operation, Operation::Formula) {
                let mut seen = HashSet::new();
                if block.outputs.is_empty() {
                    return Err(box_error(block, "A formula needs at least one output"));
                }
                for name in block.inputs.iter().chain(&block.outputs) {
                    if !identifier(name) || !seen.insert(name) {
                        return Err(box_error(
                            block,
                            format!("Invalid or duplicate formula port {name:?}"),
                        ));
                    }
                }
            }
            if matches!(def.operation, Operation::Parameter)
                && let Some(ids) = block.params.get("ids")
            {
                let ids = ids
                    .as_array()
                    .ok_or_else(|| box_error(block, "ids must be a list of parameter ids"))?;
                for id in ids {
                    if id.as_str().is_none_or(|id| !parameters.contains(id)) {
                        return Err(box_error(block, format!("Unknown parameter id {id}")));
                    }
                }
            }
            defs.push(def);
        }
        let required = if kind == Kind::Midi {
            "midi.out"
        } else {
            "audio.out"
        };
        if !counts.contains_key(required) {
            return Err(error(format!("The patch needs an {required} box")));
        }
        let mut graph = Self {
            patch,
            kind,
            defs,
            parameters,
            inputs: vec![HashMap::new(); patch.blocks.len()],
            outputs: vec![HashMap::new(); patch.blocks.len()],
            top: Lines::default(),
            voice_init: Lines::default(),
            early: Lines::default(),
            body: Lines::default(),
            late: Lines::default(),
            audio_return: None,
        };
        for wire in &patch.wires {
            let endpoint = |selector: &'a str| {
                let (id, port) = selector.rsplit_once('.')?;
                Some((*by_id.get(id)?, port))
            };
            let (Some((from, output)), Some((to, input))) =
                (endpoint(&wire.from), endpoint(&wire.to))
            else {
                return Err(wire_error(wire, "A wire joins two boxes using block.port"));
            };
            if !graph.has_output(from, output) {
                return Err(wire_error(wire, "The source box has no such output"));
            }
            let dest = &patch.blocks[to];
            let def = graph.defs[to];
            if !(def.inputs.iter().any(|port| port.name == input)
                || matches!(def.operation, Operation::Formula)
                    && dest.inputs.iter().any(|name| name == input))
            {
                return Err(wire_error(wire, "The destination box has no such input"));
            }
            if graph.inputs[to]
                .insert(
                    input,
                    Edge {
                        from,
                        port: output,
                        wire,
                    },
                )
                .is_some()
            {
                return Err(wire_error(wire, "This input already has a wire"));
            }
        }
        Ok(graph)
    }

    fn has_output(&self, index: usize, port: &str) -> bool {
        let block = &self.patch.blocks[index];
        let def = self.defs[index];
        match def.operation {
            Operation::Formula => block.outputs.iter().any(|name| name == port),
            Operation::Parameter => self.has_parameter(block, port),
            _ => def.outputs.iter().any(|p| p.name == port),
        }
    }

    fn has_parameter(&self, block: &Block, port: &str) -> bool {
        self.parameters.contains(port)
            && block.params.get("ids").is_none_or(|ids| {
                ids.as_array()
                    .is_some_and(|ids| ids.iter().any(|value| value.as_str() == Some(port)))
            })
    }

    fn order(&self) -> Result<Vec<usize>, Diagnostic> {
        let mut needs = vec![0; self.defs.len()];
        let mut next = vec![Vec::new(); self.defs.len()];
        for (to, connections) in self.inputs.iter().enumerate() {
            if matches!(self.defs[to].operation, Operation::Delay) {
                continue;
            }
            needs[to] = connections.len();
            for edge in connections.values() {
                next[edge.from].push(to);
            }
        }
        let mut ready: VecDeque<_> = needs
            .iter()
            .enumerate()
            .filter(|(_, n)| **n == 0)
            .map(|(index, _)| index)
            .collect();
        let mut order = Vec::with_capacity(needs.len());
        while let Some(index) = ready.pop_front() {
            order.push(index);
            for &to in &next[index] {
                needs[to] -= 1;
                if needs[to] == 0 {
                    ready.push_back(to);
                }
            }
        }
        if let Some(index) = needs.iter().position(|need| *need != 0) {
            return Err(box_error(
                &self.patch.blocks[index],
                "A wire may loop back only through Delay 1 sample (audio.delay)",
            ));
        }
        Ok(order)
    }

    fn line(&mut self, index: usize, text: impl AsRef<str>) {
        self.body.add(text, Some(&self.patch.blocks[index].id), 0);
    }

    fn state(&mut self, index: usize, line: usize, name: &str, initial: &str) {
        let (lines, decl) = if self.kind == Kind::Instrument {
            (&mut self.voice_init, "")
        } else {
            (&mut self.top, "let ")
        };
        lines.add(
            format!("{decl}{name} = {initial};"),
            Some(&self.patch.blocks[index].id),
            line,
        );
    }

    fn delay_read(&mut self, index: usize) {
        let outs = std::array::from_fn(|channel| {
            let state = format!("$z{index}_{channel}");
            let out = format!("$b{index}_{channel}");
            self.state(index, 0, &state, "0");
            self.early.add(
                format!("const {out} = {state};"),
                Some(&self.patch.blocks[index].id),
                0,
            );
            out
        });
        self.outputs[index].insert("out", Value::Audio(outs));
    }

    fn delay_write(&mut self, index: usize) -> Result<(), Diagnostic> {
        let input = self.input(index, &self.defs[index].inputs[0])?;
        for channel in 0..2 {
            self.late.add(
                format!("$z{index}_{channel} = {};", input.at(channel)),
                Some(&self.patch.blocks[index].id),
                0,
            );
        }
        Ok(())
    }

    fn wire_value(
        &self,
        index: usize,
        port: &str,
        target: Signal,
    ) -> Result<Option<Value>, Diagnostic> {
        let Some(edge) = self.inputs[index].get(port) else {
            return Ok(None);
        };
        let value = &self.outputs[edge.from][edge.port];
        let actual = value.signal();
        if actual != target && !(actual == Signal::Control && target == Signal::Audio) {
            return Err(wire_error(
                edge.wire,
                format!("A {actual:?} output cannot go into a {target:?} input"),
            ));
        }
        Ok(Some(value.clone()))
    }

    fn numeric(&self, index: usize, port: &str) -> Result<Option<f64>, Diagnostic> {
        let block = &self.patch.blocks[index];
        block
            .params
            .get(port)
            .map(|value| {
                value
                    .as_f64()
                    .filter(|value| value.is_finite())
                    .ok_or_else(|| box_error(block, format!("{port:?} must be a finite number")))
            })
            .transpose()
    }

    fn input(&self, index: usize, port: &Port) -> Result<Value, Diagnostic> {
        self.named_input(index, port.name, port.signal, port.default)
    }

    fn named_input(
        &self,
        index: usize,
        name: &str,
        signal: Signal,
        default: Option<f64>,
    ) -> Result<Value, Diagnostic> {
        if let Some(value) = self.wire_value(index, name, signal)? {
            return Ok(value);
        }
        if signal != Signal::Midi
            && let Some(value) = self.numeric(index, name)?.or(default)
        {
            return Ok(Value::Control(value.to_string()));
        }
        if signal == Signal::Audio {
            return Ok(Value::Control("0".into()));
        }
        Err(box_error(
            &self.patch.blocks[index],
            format!(
                "{name:?} needs a wire{}",
                if signal == Signal::Midi {
                    " from Notes in"
                } else {
                    " or a value"
                }
            ),
        ))
    }

    fn emit(&mut self, index: usize) -> Result<(), Diagnostic> {
        let def = self.defs[index];
        let block = &self.patch.blocks[index];
        match def.operation {
            Operation::AudioIn => {
                self.outputs[index].insert("out", Value::Audio(["$left".into(), "$right".into()]));
            }
            Operation::AudioOut => self.audio_return = Some(self.input(index, &def.inputs[0])?),
            Operation::Gain => {
                let input = self.input(index, &def.inputs[0])?;
                let amount = self.input(index, &def.inputs[1])?;
                let outputs = std::array::from_fn(|channel| {
                    let name = format!("$b{index}_{channel}");
                    self.line(
                        index,
                        format!(
                            "const {name} = ({}) * ({});",
                            input.at(channel),
                            amount.at(0)
                        ),
                    );
                    name
                });
                self.outputs[index].insert("out", Value::Audio(outputs));
            }
            Operation::MidiIn => {
                self.outputs[index].insert("note", Value::Midi("$note".into()));
                self.outputs[index].insert("pitch", Value::Control("$note.pitch".into()));
                self.outputs[index].insert("velocity", Value::Control("$note.velocity".into()));
            }
            Operation::MidiOut => {
                let note = self.input(index, &def.inputs[0])?;
                let note = note.at(0);
                let mut record = format!("...{note}");
                for port in &def.inputs[1..] {
                    if self.inputs[index].contains_key(port.name)
                        || block.params.contains_key(port.name)
                    {
                        let value = self.input(index, port)?;
                        let value = value.at(0);
                        if port.name == "delay" {
                            write!(record, ", at: {note}.at + ({value})")
                                .expect("writing to String");
                        } else {
                            write!(record, ", {}: {value}", port.name).expect("writing to String");
                        }
                    }
                }
                self.line(index, format!("send({{ {record} }});"));
            }
            Operation::VoiceNote => {
                for port in &def.outputs {
                    self.outputs[index]
                        .insert(port.name, Value::Control(format!("note.{}", port.name)));
                }
            }
            Operation::Number => {
                let number = self.numeric(index, "value")?.unwrap_or(0.0);
                self.outputs[index].insert("out", Value::Control(number.to_string()));
            }
            Operation::Parameter => {
                for parameter in &self.patch.params {
                    if self.has_parameter(block, &parameter.id) {
                        self.outputs[index]
                            .insert(&parameter.id, Value::Control(parameter.id.clone()));
                    }
                }
            }
            Operation::Intrinsic(intrinsic) => {
                let inputs = def
                    .inputs
                    .iter()
                    .map(|port| self.input(index, port))
                    .collect::<Result<Vec<_>, _>>()?;
                self.emit_intrinsic(index, intrinsic.name, &inputs);
            }
            Operation::Formula => self.emit_formula(index)?,
            Operation::Delay | Operation::Script => {}
        }
        Ok(())
    }

    fn emit_intrinsic(&mut self, index: usize, name: &str, inputs: &[Value]) {
        let def = self.defs[index];
        let stereo = def.outputs[0].signal == Signal::Audio;
        let names = |channel| {
            (0..def.outputs.len())
                .map(|port| format!("$b{index}_{port}_{channel}"))
                .collect::<Vec<_>>()
        };
        let left = names(0);
        let right = if stereo { names(1) } else { Vec::new() };
        for (channel, outputs) in [&left, &right].into_iter().enumerate() {
            if outputs.is_empty() {
                continue;
            }
            let args = inputs
                .iter()
                .map(|value| value.at(channel))
                .collect::<Vec<_>>()
                .join(", ");
            let lhs = if outputs.len() == 1 {
                outputs[0].clone()
            } else {
                format!("[{}]", outputs.join(", "))
            };
            self.line(index, format!("const {lhs} = {name}({args});"));
        }
        for (port, output) in def.outputs.iter().enumerate() {
            let value = if stereo {
                Value::Audio([left[port].clone(), right[port].clone()])
            } else {
                Value::Control(left[port].clone())
            };
            self.outputs[index].insert(output.name, value);
        }
    }

    fn emit_formula(&mut self, index: usize) -> Result<(), Diagnostic> {
        let block = &self.patch.blocks[index];
        let stereo = self.inputs[index]
            .values()
            .any(|edge| self.outputs[edge.from][edge.port].signal() == Signal::Audio);
        let signal = if stereo {
            Signal::Audio
        } else {
            Signal::Control
        };
        let inputs = block
            .inputs
            .iter()
            .map(|input| self.named_input(index, input, signal, None))
            .collect::<Result<Vec<_>, _>>()?;
        let mut outputs = Vec::new();
        for channel in 0..if stereo { 2 } else { 1 } {
            let prefix = format!("$f{index}_{channel}_");
            let channel_names = block
                .outputs
                .iter()
                .map(|port| format!("{prefix}{port}"))
                .collect::<Vec<_>>();
            let bindings = block
                .inputs
                .iter()
                .zip(&inputs)
                .map(|(name, value)| (name.as_str(), value.at(channel)))
                .collect::<Vec<_>>();
            let formula =
                compiler::lower_formula(&block.formula, &prefix, &bindings, &block.outputs)
                    .map_err(|mut diagnostic| {
                        diagnostic.message = format!("{}: {}", block.id, diagnostic.message);
                        diagnostic
                    })?;
            for (line, name, initial) in &formula.state {
                self.state(index, *line, name, initial);
            }
            for name in &channel_names {
                self.line(index, format!("let {name} = 0;"));
            }
            self.line(index, "{");
            self.body.formula(formula, &block.id);
            self.line(index, "}");
            outputs.push(channel_names);
        }
        for (port, name) in block.outputs.iter().enumerate() {
            let value = if stereo {
                Value::Audio([outputs[0][port].clone(), outputs[1][port].clone()])
            } else {
                Value::Control(outputs[0][port].clone())
            };
            self.outputs[index].insert(name, value);
        }
        Ok(())
    }

    fn assemble(self) -> Result<Lowered<'a>, Diagnostic> {
        let mut lines = self.top;
        let kind = match self.kind {
            Kind::Audio => "audio",
            Kind::Midi => "midi",
            Kind::Instrument => "instrument",
        };
        lines.add(
            format!(
                "export default device({{ kind: \"{kind}\", name: {},",
                quote(self.patch.name())
            ),
            None,
            1,
        );
        if !self.patch.params.is_empty() {
            lines.add("params: {", None, 1);
            for parameter in &self.patch.params {
                lines.add(
                    format!("{}: {},", parameter.id, parameter_call(parameter)),
                    None,
                    1,
                );
            }
            lines.add("},", None, 1);
        }
        if let Some(card) = &self.patch.card {
            lines.add(format!("card: {},", quote_json(card)), None, 1);
        }
        match self.kind {
            Kind::Audio => lines.add("process($left, $right) {", None, 1),
            Kind::Midi => lines.add("onNote($note) {", None, 1),
            Kind::Instrument => {
                let voices = self.patch.voices.unwrap_or(8).clamp(1, 64);
                lines.add(format!("voices: {voices}, voice: {{"), None, 1);
                if !self.voice_init.0.is_empty() {
                    lines.add("noteOn() {", None, 1);
                    lines.0.extend(self.voice_init.0);
                    lines.add("},", None, 1);
                }
                lines.add("process() {", None, 1);
            }
        }
        lines.0.extend(self.early.0);
        lines.0.extend(self.body.0);
        lines.0.extend(self.late.0);
        if let Some(output) = &self.audio_return {
            lines.add(
                format!("return [{}, {}];", output.at(0), output.at(1)),
                None,
                1,
            );
        }
        lines.add(
            if self.kind == Kind::Instrument {
                "} }});"
            } else {
                "} });"
            },
            None,
            1,
        );
        Ok(lines.finish())
    }
}

fn identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && !matches!(
            name,
            "const"
                | "let"
                | "var"
                | "if"
                | "else"
                | "for"
                | "while"
                | "do"
                | "return"
                | "true"
                | "false"
                | "null"
                | "export"
                | "default"
                | "function"
                | "send"
        )
}

fn parameter_call(parameter: &Parameter) -> String {
    if !parameter.choices.is_empty() {
        return format!(
            "choice({}, {})",
            quote_json(&parameter.choices),
            parameter.default.round_ties_even()
        );
    }
    let range = format!(
        "{}, {}, {}",
        parameter.default, parameter.min, parameter.max
    );
    match parameter.unit.as_str() {
        "%" if parameter.min == 0.0 && parameter.max == 1.0 => {
            format!("percent({})", parameter.default * 100.0)
        }
        "Hz" => format!("hz({range})"),
        "dB" => format!("db({range})"),
        "ms" => format!("ms({range})"),
        "toggle" => format!("toggle({})", parameter.default >= 0.5),
        "int" => format!("int({range})"),
        "" => format!("number({range})"),
        unit => format!("number({range}, {})", quote(unit)),
    }
}

fn quote(text: &str) -> String {
    quote_json(text)
}

fn quote_json(value: impl serde::Serialize) -> String {
    serde_json::to_string(&value).expect("serializing JSON literals")
}

fn box_error(block: &Block, message: impl std::fmt::Display) -> Diagnostic {
    error(format!("{}: {message}", block.id))
}

fn wire_error(wire: &Wire, message: impl std::fmt::Display) -> Diagnostic {
    error(format!("{} → {}: {message}", wire.from, wire.to))
}
