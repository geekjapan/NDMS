// SPDX-License-Identifier: AGPL-3.0-only

use std::fmt::Write;

use crate::format::{Buffer, Curve, MAX_PARAMETERS, MAX_SAMPLES, MAX_VOICES, Parameter};

use super::{
    Compiler, Diagnostic, Expr, Expression, Function, Global, Kind, MAX_STATE_BYTES, Position,
    Role, Statement, syntax,
};
use syntax::Property;

#[derive(Clone, Copy)]
enum Part<'a> {
    Field(&'a Expr),
    Method(&'a Function),
}

impl<'a> Part<'a> {
    fn position(self) -> Position {
        match self {
            Self::Field(expr) => expr.at,
            Self::Method(function) => function.at,
        }
    }

    fn field(self) -> Result<&'a Expr, Diagnostic> {
        match self {
            Self::Field(expr) => Ok(expr),
            Self::Method(function) => Err(function.at.error("expected a value, not a method")),
        }
    }

    fn method(self) -> Result<&'a Function, Diagnostic> {
        match self {
            Self::Method(function) => Ok(function),
            Self::Field(expr) => Err(expr.at.error("expected a DSP method")),
        }
    }
}

fn object(expr: &Expr) -> Result<Vec<(&str, Part<'_>)>, Diagnostic> {
    let Expression::Object(properties) = &expr.kind else {
        return Err(expr.at.error("expected an object with named parts"));
    };
    let mut result = Vec::with_capacity(properties.len());
    let mut names = std::collections::HashSet::new();
    for property in properties {
        let (at, name, part) = match property {
            Property::Field(at, name, value) => {
                let part = if let Expression::Lambda(function) = &value.kind {
                    Part::Method(function)
                } else {
                    Part::Field(value)
                };
                (*at, name, part)
            }
            Property::Method(at, name, function) => (*at, name, Part::Method(function)),
            Property::Spread(expr) => return Err(expr.at.error("this object cannot use a spread")),
        };
        if !names.insert(name) {
            return Err(at.error(format!("duplicate member {name:?}")));
        }
        result.push((name.as_str(), part));
    }
    Ok(result)
}

fn part<'a>(parts: &[(&str, Part<'a>)], key: &str) -> Option<Part<'a>> {
    parts
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, part)| *part)
}

fn text(expr: &Expr) -> Result<&str, Diagnostic> {
    if let Expression::Text(text) = &expr.kind {
        Ok(text)
    } else {
        Err(expr.at.error("expected text"))
    }
}

fn short_text(value: &str, at: Position) -> Result<String, Diagnostic> {
    if value.len() > 255 {
        return Err(at.error("DSP parameter labels and units are limited to 255 UTF-8 bytes"));
    }
    Ok(value.to_owned())
}

fn card(expr: &Expr) -> Result<String, Diagnostic> {
    if !matches!(expr.kind, Expression::Object(_)) {
        return Err(expr.at.error("card expects a literal layout object"));
    }
    let mut json = String::new();
    card_value(&mut json, expr)?;
    Ok(json)
}

fn card_value(json: &mut String, expr: &Expr) -> Result<(), Diagnostic> {
    match &expr.kind {
        Expression::Object(_) => {
            json.push('{');
            for (index, (name, part)) in object(expr)?.into_iter().enumerate() {
                if index != 0 {
                    json.push(',');
                }
                card_string(json, name);
                json.push(':');
                card_value(json, part.field()?)?;
            }
            json.push('}');
        }
        Expression::List(elements) => {
            json.push('[');
            for (index, element) in elements.iter().enumerate() {
                if index != 0 {
                    json.push(',');
                }
                card_value(json, element)?;
            }
            json.push(']');
        }
        Expression::Text(value) => card_string(json, value),
        Expression::Boolean(value) => json.push_str(if *value { "true" } else { "false" }),
        Expression::Number(value) => write!(json, "{value}").expect("writing to a String"),
        Expression::Name(value) if value == "null" => json.push_str("null"),
        Expression::Unary("-", value) if matches!(value.kind, Expression::Number(_)) => {
            json.push('-');
            card_value(json, value)?;
        }
        _ => return Err(expr.at.error("card metadata accepts literal values only")),
    }
    Ok(())
}

fn card_string(json: &mut String, value: &str) {
    json.push('"');
    for character in value.chars() {
        match character {
            '"' | '\\' => {
                json.push('\\');
                json.push(character);
            }
            control if control <= '\u{001f}' => {
                write!(json, "\\u{:04x}", u32::from(control)).expect("writing to a String");
            }
            character => json.push(character),
        }
    }
    json.push('"');
}

pub(in crate::compiler) fn module_name(
    module: &syntax::Module,
) -> Result<Option<&str>, Diagnostic> {
    device_name(&object(&module.device)?)
}

pub(in crate::compiler) fn module_card(
    module: &syntax::Module,
) -> Result<Option<String>, Diagnostic> {
    part(&object(&module.device)?, "card")
        .map(|part| card(part.field()?))
        .transpose()
}

fn device_name<'a>(parts: &[(&str, Part<'a>)]) -> Result<Option<&'a str>, Diagnostic> {
    part(parts, "name")
        .map(|name| text(name.field()?))
        .transpose()
}

impl<'a> Compiler<'a> {
    pub(super) fn device(
        &mut self,
        module: &'a syntax::Module,
    ) -> Result<(String, Option<String>), Diagnostic> {
        let parts = object(&module.device)?;
        let find = |key| part(&parts, key);
        let kind = find("kind").map(Part::field).transpose()?;
        self.image.kind = match kind.map(text).transpose()? {
            None | Some("audio") => Kind::Audio,
            Some("midi") => Kind::Midi,
            Some("instrument") => Kind::Instrument,
            Some(_) => {
                return Err(kind
                    .expect("kind was supplied")
                    .at
                    .error("kind is audio, midi or instrument"));
            }
        };
        let allowed: &[&str] = match self.image.kind {
            Kind::Audio => &["inputs", "latency", "block", "process"],
            Kind::Midi => &["onNote", "onNoteOff", "onTick"],
            Kind::Instrument => &["voices", "voice"],
        };
        for (key, value) in &parts {
            if !matches!(*key, "kind" | "name" | "params" | "init" | "card")
                && !allowed.contains(key)
            {
                return Err(value
                    .position()
                    .error(format!("unsupported member {key:?} for this device kind")));
            }
        }

        let name = device_name(&parts)?.unwrap_or("Custom").to_owned();
        let card = find("card").map(|part| card(part.field()?)).transpose()?;
        for (name, function) in &module.helpers {
            if self.functions.insert(name.as_str(), function).is_some() {
                return Err(function.at.error(format!("duplicate helper {name:?}")));
            }
        }
        for declaration in &module.declarations {
            self.global_declaration(declaration)?;
        }
        if let Some(params) = find("params") {
            self.params(params.field()?)?;
        }
        if let Some(inputs) = find("inputs") {
            for (name, value) in object(inputs.field()?)? {
                match (name, &value.field()?.kind) {
                    ("sidechain", Expression::Boolean(enabled)) => self.sidechain = *enabled,
                    _ => {
                        return Err(value
                            .position()
                            .error("inputs accepts sidechain: true or false"));
                    }
                }
            }
        }
        if let Some(latency) = find("latency") {
            self.image.latency = self
                .fixed(latency.field()?)?
                .round_ties_even()
                .clamp(0.0, f64::from(1 << 20)) as u32;
        }
        let init = find("init").map(Part::method).transpose()?;
        if let Some(init) = init {
            self.implicit_state(init, false)?;
        }
        let mut voice = Vec::new();
        if self.image.kind == Kind::Instrument {
            let voices = find("voices")
                .map(|voices| self.fixed(voices.field()?))
                .transpose()?
                .unwrap_or(8.0);
            if voices.fract() != 0.0 || !(1.0..=MAX_VOICES as f64).contains(&voices) {
                return Err(find("voices")
                    .map_or(module.device.at, Part::position)
                    .error("voices is a whole number from 1 to 64"));
            }
            self.image.voices = voices as usize;
            let Some(value) = find("voice") else {
                return Err(module
                    .device
                    .at
                    .error("instrument requires voice: { process() { ... } }"));
            };
            voice = object(value.field()?)?;
            for (key, entry) in &voice {
                if !matches!(*key, "noteOn" | "noteOff" | "process") {
                    return Err(entry
                        .position()
                        .error(format!("unknown voice method {key:?}")));
                }
            }
            if part(&voice, "process").is_none() {
                return Err(value
                    .position()
                    .error("instrument voice requires process()"));
            }
            if let Some(note_on) = part(&voice, "noteOn") {
                self.implicit_state(note_on.method()?, true)?;
            }
        }
        if let Some(init) = init {
            self.enter(Role::Init, Some(init))?;
        }
        match self.image.kind {
            Kind::Audio => {
                if let Some(block) = find("block") {
                    self.enter(Role::Block, Some(block.method()?))?;
                }
                self.enter(
                    Role::Process,
                    find("process").map(Part::method).transpose()?,
                )?;
            }
            Kind::Midi => {
                for (name, role) in [
                    ("onTick", Role::OnTick),
                    ("onNote", Role::OnNote),
                    ("onNoteOff", Role::OnNoteOff),
                ] {
                    if let Some(method) = find(name) {
                        self.enter(role, Some(method.method()?))?;
                    }
                }
            }
            Kind::Instrument => {
                for (name, role) in [
                    ("noteOn", Role::VoiceOn),
                    ("noteOff", Role::VoiceOff),
                    ("process", Role::VoiceProcess),
                ] {
                    if let Some(method) = part(&voice, name) {
                        self.enter(role, Some(method.method()?))?;
                    }
                }
            }
        }
        Ok((name, card))
    }

    fn global_declaration(&mut self, binding: &syntax::Binding) -> Result<(), Diagnostic> {
        let value = binding.value.as_ref();
        let global = if binding.mutable {
            let initial = value
                .map(|expr| self.fixed(expr))
                .transpose()?
                .unwrap_or(0.0);
            let slot = self.image.device_state.len();
            self.image.device_state.push(initial);
            Global::State(slot)
        } else if let Some(Expr {
            kind: Expression::Call(callee, args),
            at,
            ..
        }) = value
            && let Expression::Name(name) = &callee.kind
        {
            match name.as_str() {
                "buffer" => {
                    if args.len() > 2 {
                        return Err(at.error("buffer takes (seconds, channels)"));
                    }
                    let seconds = args
                        .first()
                        .map(|arg| self.fixed(arg))
                        .transpose()?
                        .unwrap_or(1.0);
                    let channels = args
                        .get(1)
                        .map(|arg| self.fixed(arg))
                        .transpose()?
                        .unwrap_or(1.0);
                    if seconds <= 0.0 || !matches!(channels, 1.0 | 2.0) {
                        return Err(
                            at.error("buffer requires positive seconds and one or two channels")
                        );
                    }
                    let buffer = self.add_buffer(
                        Buffer {
                            table: false,
                            channels: channels as usize,
                            size: seconds,
                            initial: Vec::new(),
                        },
                        *at,
                    )?;
                    Global::Buffer(buffer)
                }
                "table" => Global::Buffer(self.table(args, *at)?),
                "sample" => {
                    let slot = self
                        .globals
                        .values()
                        .filter(|symbol| matches!(symbol, Global::Sample(_)))
                        .count();
                    if self.image.kind != Kind::Instrument
                        || !args.is_empty()
                        || slot >= MAX_SAMPLES
                    {
                        return Err(
                            at.error("sample() is available for up to eight instrument slots")
                        );
                    }
                    Global::Sample(slot)
                }
                _ => Global::Constant(self.fixed(value.expect("call expression"))?),
            }
        } else {
            Global::Constant(
                self.fixed(value.ok_or_else(|| binding.at.error("a constant needs a value"))?)?,
            )
        };
        self.assign_global(&binding.name, global, binding.at)
    }

    fn add_buffer(&mut self, buffer: Buffer, at: Position) -> Result<usize, Diagnostic> {
        let frames = buffer
            .length(48_000.0)
            .map_err(|error| at.error(error.to_string()))?;
        let bytes = frames * buffer.channels * size_of::<f32>();
        if self.buffer_bytes + bytes > MAX_STATE_BYTES {
            return Err(at.error("DSP buffers and tables exceed 1 MiB"));
        }
        self.buffer_bytes += bytes;
        let index = self.image.buffers.len();
        self.image.buffers.push(buffer);
        Ok(index)
    }

    fn table(&mut self, args: &[Expr], at: Position) -> Result<usize, Diagnostic> {
        let size = match args {
            [size] | [size, _] => self.fixed(size)?,
            _ => return Err(at.error("table takes (size, optional index => value)")),
        };
        if size.fract() != 0.0 || !(1.0..=65_536.0).contains(&size) {
            return Err(at.error("a table has 1 to 65,536 entries"));
        }
        let index = self.add_buffer(
            Buffer {
                table: true,
                channels: 1,
                size,
                initial: Vec::new(),
            },
            at,
        )?;
        if let Some(fill) = args.get(1) {
            let Expression::Lambda(function) = &fill.kind else {
                return Err(fill.at.error("table fill expects index => value"));
            };
            let [name] = function.params.as_slice() else {
                return Err(fill.at.error("table fill expects one index"));
            };
            let [statement] = function.body.as_slice() else {
                return Err(fill
                    .at
                    .error("table fill expects a single returned expression"));
            };
            let Statement::Return(Some(value)) = &statement.kind else {
                return Err(fill
                    .at
                    .error("table fill expects a single returned expression"));
            };
            let mut initial = Vec::with_capacity(size as usize);
            for item in 0..size as usize {
                let value = self
                    .evaluate_constant(value, Some((name, item as f64)))
                    .map(|value| value as f32)
                    .filter(|value| value.is_finite())
                    .ok_or_else(|| {
                        value
                            .at
                            .error("table fill must produce finite fixed numbers")
                    })?;
                initial.push(value);
            }
            self.image.buffers[index].initial = initial;
        }
        Ok(index)
    }

    fn params(&mut self, expr: &Expr) -> Result<(), Diagnostic> {
        for (name, part) in object(expr)? {
            let expr = part.field()?;
            if self.image.params.len() == MAX_PARAMETERS {
                return Err(expr.at.error("a DSP device has at most 64 parameters"));
            }
            let mut parameter = expr;
            if let Expression::Call(callee, args) = &expr.kind
                && let Expression::Member(inner, member) = &callee.kind
                && member == "describe"
            {
                let [description] = args.as_slice() else {
                    return Err(expr.at.error("describe takes one label"));
                };
                text(description)?;
                parameter = inner;
            }
            let Expression::Call(callee, args) = &parameter.kind else {
                return Err(parameter.at.error("expected a DSP parameter helper"));
            };
            let Expression::Name(helper) = &callee.kind else {
                return Err(callee.at.error("expected a named DSP parameter helper"));
            };
            let mut choices = Vec::new();
            let mut table = None;
            let field = |index, default| {
                args.get(index)
                    .map(|arg| self.fixed(arg))
                    .transpose()
                    .map(|value| value.unwrap_or(default))
            };
            let maximum_arity = match helper.as_str() {
                "number" => 4,
                "db" | "hz" | "ms" | "int" => 3,
                "choice" => 2,
                _ => 1,
            };
            if args.len() > maximum_arity {
                return Err(parameter
                    .at
                    .error(format!("{helper} takes at most {maximum_arity} arguments")));
            }
            let (minimum, maximum, default, curve, unit) = match helper.as_str() {
                "percent" => (0.0, 1.0, field(0, 0.0)? / 100.0, Curve::Linear, "%"),
                "db" => (
                    field(1, -60.0)?,
                    field(2, 12.0)?,
                    field(0, 0.0)?,
                    Curve::Linear,
                    "dB",
                ),
                "hz" => (
                    field(1, 20.0)?,
                    field(2, 20_000.0)?,
                    field(0, 1000.0)?,
                    Curve::Exponential,
                    "Hz",
                ),
                "ms" => (
                    field(1, 0.0)?,
                    field(2, 2_000.0)?,
                    field(0, 100.0)?,
                    Curve::Linear,
                    "ms",
                ),
                "cents" => (-1200.0, 1200.0, field(0, 0.0)?, Curve::Linear, "ct"),
                "number" => (
                    field(1, 0.0)?,
                    field(2, 1.0)?,
                    field(0, 0.0)?,
                    Curve::Linear,
                    args.get(3).map(text).transpose()?.unwrap_or(""),
                ),
                "int" => (
                    field(1, 0.0)?,
                    field(2, 127.0)?,
                    field(0, 0.0)?,
                    Curve::Stepped,
                    "",
                ),
                "toggle" => (
                    0.0,
                    1.0,
                    f64::from(field(0, 0.0)? != 0.0),
                    Curve::Toggle,
                    "",
                ),
                "choice" => {
                    let Some(Expr {
                        kind: Expression::List(labels),
                        ..
                    }) = args.first()
                    else {
                        return Err(parameter.at.error("choice expects a list of text labels"));
                    };
                    if !(1..=255).contains(&labels.len()) {
                        return Err(parameter.at.error("choice accepts 1 to 255 labels"));
                    }
                    for label in labels {
                        choices.push(short_text(text(label)?, label.at)?);
                    }
                    let default = match args.get(1) {
                        Some(Expr {
                            kind: Expression::Text(label),
                            ..
                        }) => choices
                            .iter()
                            .position(|choice| choice == label)
                            .unwrap_or(0) as f64,
                        _ => field(1, 0.0)?,
                    };
                    (0.0, (choices.len() - 1) as f64, default, Curve::Stepped, "")
                }
                "noteValue" => {
                    let default = args.first().map(text).transpose()?.unwrap_or("1/8");
                    let values = [
                        ("1/1", 4.0),
                        ("1/2", 2.0),
                        ("1/4", 1.0),
                        ("1/8", 0.5),
                        ("1/16", 0.25),
                        ("1/32", 0.125),
                        ("1/2.", 3.0),
                        ("1/4.", 1.5),
                        ("1/8.", 0.75),
                        ("1/16.", 0.375),
                        ("1/4t", 2.0 / 3.0),
                        ("1/8t", 1.0 / 3.0),
                        ("1/16t", 1.0 / 6.0),
                    ];
                    let index = values
                        .iter()
                        .position(|(value, _)| *value == default)
                        .ok_or_else(|| parameter.at.error("unknown noteValue label"))?;
                    choices = values
                        .iter()
                        .map(|(value, _)| (*value).to_owned())
                        .collect();
                    table = Some(self.add_buffer(
                        Buffer {
                            table: true,
                            channels: 1,
                            size: values.len() as f64,
                            initial: values.iter().map(|(_, beats)| *beats).collect(),
                        },
                        parameter.at,
                    )?);
                    (
                        0.0,
                        (values.len() - 1) as f64,
                        index as f64,
                        Curve::Stepped,
                        "",
                    )
                }
                _ => {
                    return Err(parameter
                        .at
                        .error(format!("unknown DSP parameter helper {helper:?}")));
                }
            };
            if maximum < minimum || !(maximum - minimum).is_finite() {
                return Err(parameter.at.error("invalid parameter range"));
            }
            let id = name
                .as_bytes()
                .iter()
                .fold(2_166_136_261_u32, |hash, byte| {
                    (hash ^ u32::from(*byte)).wrapping_mul(16_777_619)
                });
            if self.image.params.iter().any(|slot| slot.id == id) {
                return Err(parameter
                    .at
                    .error("parameter name has a conflicting stable ID"));
            }
            let slot = if let Some(slot) = self.slots.iter().position(|prior| *prior == id) {
                slot
            } else {
                if self.slots.len() == MAX_PARAMETERS {
                    return Err(parameter.at.error("all automation slots are reserved"));
                }
                let slot = self.slots.len();
                self.slots.push(id);
                slot
            };
            self.assign_global(name, Global::Parameter { slot, table }, parameter.at)?;
            self.image.params.push(Parameter {
                id,
                slot: slot as u8,
                curve,
                smoothed: false,
                minimum,
                maximum,
                default: default.clamp(minimum, maximum),
                smoothing_ms: 20.0,
                name: short_text(name, parameter.at)?,
                unit: short_text(unit, parameter.at)?,
                choices,
            });
        }
        Ok(())
    }
}
