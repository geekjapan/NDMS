// SPDX-License-Identifier: AGPL-3.0-only

use std::f64::consts::{E, PI, TAU};

use crate::{format::Site, intrinsics};

use super::{
    Compiler, Diagnostic, Expr, Expression, Global, Kind, Local, Op, Position, Role,
    syntax::Property,
};

impl Compiler<'_> {
    pub(super) fn fixed(&self, expr: &Expr) -> Result<f64, Diagnostic> {
        self.evaluate_constant(expr, None)
            .filter(|value| value.is_finite())
            .ok_or_else(|| expr.at.error("expected a finite fixed number"))
    }

    pub(super) fn evaluate_constant(
        &self,
        expr: &Expr,
        binding: Option<(&str, f64)>,
    ) -> Option<f64> {
        let numeric = |expr| self.evaluate_constant(expr, binding);
        Some(match &expr.kind {
            Expression::Number(value) => *value,
            Expression::Boolean(value) => f64::from(*value),
            Expression::Name(name) => {
                if let Some((identifier, value)) = binding
                    && identifier == name
                {
                    return Some(value);
                }
                if self.local(name).is_some() {
                    return None;
                }
                match self.globals.get(name) {
                    Some(Global::Constant(value)) => *value,
                    None => named_constant(name)?,
                    _ => return None,
                }
            }
            Expression::Member(object, field) if is_name(object, "Math") => math_constant(field)?,
            Expression::Unary(operator, value) => match *operator {
                "+" => numeric(value)?,
                "-" => -numeric(value)?,
                "!" => f64::from(numeric(value)? == 0.0),
                _ => return None,
            },
            Expression::Binary(operator, left, right) => {
                let (a, b) = (numeric(left)?, numeric(right)?);
                match *operator {
                    "+" => a + b,
                    "-" => a - b,
                    "*" => a * b,
                    "/" => {
                        if b == 0.0 {
                            0.0
                        } else {
                            a / b
                        }
                    }
                    "%" => {
                        if b == 0.0 {
                            0.0
                        } else {
                            a % b
                        }
                    }
                    "**" => a.powf(b),
                    _ => return None,
                }
            }
            Expression::Call(callee, args) => {
                let name = callee_name(callee)?;
                if self.functions.contains_key(name) {
                    return None;
                }
                let (op, count) = builtin(name)?;
                if args.len() != count {
                    return None;
                }
                let a = numeric(&args[0])?;
                let b = || numeric(args.get(1)?);
                match op {
                    Op::Sin => a.sin(),
                    Op::Cos => a.cos(),
                    Op::Tan => a.tan(),
                    Op::Tanh => a.tanh(),
                    Op::Exp => a.exp(),
                    Op::Log => {
                        if a > 0.0 {
                            a.ln()
                        } else {
                            0.0
                        }
                    }
                    Op::Sqrt => a.max(0.0).sqrt(),
                    Op::Abs => a.abs(),
                    Op::Floor => a.floor(),
                    Op::Ceil => a.ceil(),
                    Op::Round => a.round(),
                    Op::Pow => a.powf(b()?),
                    Op::Min => a.min(b()?),
                    Op::Max => a.max(b()?),
                    Op::Clamp => a.min(numeric(&args[2])?).max(b()?),
                    Op::Wrap => {
                        let b = b()?;
                        if b == 0.0 {
                            0.0
                        } else {
                            a - b * (a / b).floor()
                        }
                    }
                    _ => return None,
                }
            }
            _ => return None,
        })
    }

    pub(super) fn expression(&mut self, expr: &Expr) -> Result<usize, Diagnostic> {
        if let Some(value) = self.evaluate_constant(expr, None) {
            if !value.is_finite() {
                return Err(expr.at.error("DSP constant expression is not finite"));
            }
            return self.constant(value);
        }
        match &expr.kind {
            Expression::Name(name) => self.name(name, expr.at),
            Expression::Unary(operator, value) => {
                let value = self.expression(value)?;
                if *operator == "+" {
                    return Ok(value);
                }
                let dest = self.temp()?;
                self.emit(
                    if *operator == "-" { Op::Neg } else { Op::Not },
                    dest,
                    value,
                    0,
                    0,
                )?;
                Ok(dest)
            }
            Expression::Binary(operator, left, right) => {
                self.binary(expr.at, operator, left, right)
            }
            Expression::Conditional(test, yes, no) => {
                let dest = self.temp()?;
                let top = self.frame.top;
                let condition = self.expression(test)?;
                let jump = self.emit(Op::Jz, condition, 0, 0, 0)?;
                self.frame.top = top;
                self.put_expr(dest, yes)?;
                let skip = self.emit(Op::Jmpf, 0, 0, 0, 0)?;
                self.patch_jump(jump);
                self.put_expr(dest, no)?;
                self.patch_jump(skip);
                Ok(dest)
            }
            Expression::Call(callee, args) => self.call(expr.at, callee, args, 1),
            Expression::Member(object, field) => self.member(expr.at, object, field),
            Expression::Index(object, index) => {
                let buffer = self.table_index(object)?;
                let key = self.expression(index)?;
                let dest = self.temp()?;
                self.emit(Op::Tat, dest, key, 0, buffer)?;
                Ok(dest)
            }
            Expression::Text(_) => Err(expr.at.error("text is only allowed in names and labels")),
            Expression::List(_) | Expression::Object(_) | Expression::Lambda(_) => Err(expr
                .at
                .error("objects, lists and functions are not DSP numbers")),
            Expression::Number(_) | Expression::Boolean(_) => unreachable!("literals fold"),
        }
    }

    fn binary(
        &mut self,
        at: Position,
        operator: &str,
        left: &Expr,
        right: &Expr,
    ) -> Result<usize, Diagnostic> {
        let (op, swap) = binary_op(operator).ok_or_else(|| at.error("unsupported DSP operator"))?;
        if matches!(op, Op::Add | Op::Sub | Op::Mul) {
            let right_constant = self.evaluate_constant(right, None);
            let left_constant = if op != Op::Sub && right_constant.is_none() {
                self.evaluate_constant(left, None)
            } else {
                None
            };
            if let Some((other, value)) = right_constant
                .map(|value| (left, if op == Op::Sub { -value } else { value }))
                .or_else(|| left_constant.map(|value| (right, value)))
            {
                let source = self.expression(other)?;
                let dest = self.temp()?;
                let index = self.constant_index(value)?;
                self.emit(
                    if op == Op::Mul { Op::Mulc } else { Op::Addc },
                    dest,
                    source,
                    0,
                    index,
                )?;
                return Ok(dest);
            }
        }
        let a = self.expression(left)?;
        let b = self.expression(right)?;
        let dest = self.temp()?;
        let (a, b) = if swap { (b, a) } else { (a, b) };
        self.emit(op, dest, a, b, 0)?;
        Ok(dest)
    }

    fn name(&mut self, name: &str, at: Position) -> Result<usize, Diagnostic> {
        if let Some(local) = self.local(name) {
            return match local {
                Local::Value { register, .. } => Ok(register),
                _ => Err(at.error("event values can be read by field or passed to send()")),
            };
        }
        match self.globals.get(name).copied() {
            Some(Global::Parameter { slot, table }) => {
                let register = self.load(Op::Ldp, slot)?;
                if let Some(table) = table {
                    let dest = self.temp()?;
                    self.emit(Op::Tat, dest, register, 0, table)?;
                    Ok(dest)
                } else {
                    Ok(register)
                }
            }
            Some(Global::State(slot)) => self.load(Op::Lds, slot),
            Some(Global::Voice(slot)) if self.frame.role.is_voice() => self.load(Op::Ldv, slot),
            Some(Global::Constant(value)) => self.constant(value),
            Some(_) => Err(at.error(format!("{name:?} is not a number in this entry"))),
            None => {
                let global = match name {
                    "sr" => 0,
                    "bpm" => 1,
                    "beat" => 2,
                    "playing" => 3,
                    _ => return Err(at.error(format!("unknown DSP name {name:?}"))),
                };
                self.load(Op::Ldg, global)
            }
        }
    }

    fn member(&mut self, at: Position, object: &Expr, field: &str) -> Result<usize, Diagnostic> {
        let Expression::Name(name) = &object.kind else {
            return Err(at.error("DSP member access requires a named record, table or sample"));
        };
        if self.frame.role.is_voice() && name == "note" {
            let index = ["pitch", "hz", "velocity", "gate", "pressure", "slide"]
                .iter()
                .position(|key| *key == field)
                .ok_or_else(|| at.error(format!("unknown voice note field {field:?}")))?;
            return self.load(Op::Ldev, index);
        }
        match self.local(name) {
            Some(Local::Incoming) => self.load(Op::Ldev, event_field(at, field)?),
            Some(Local::Tick) => {
                let index = match field {
                    "from" => 6,
                    "to" => 7,
                    _ => return Err(at.error("tick has only from and to fields")),
                };
                self.load(Op::Ldev, index)
            }
            Some(Local::Record(start)) => Ok(start + event_field(at, field)?),
            _ => match self.globals.get(name) {
                Some(Global::Sample(slot)) if matches!(field, "length" | "rate") => {
                    let slot = *slot;
                    self.sample_call(at, slot, field, &[], 1)
                }
                _ => Err(at.error(format!("unknown DSP member {name}.{field}"))),
            },
        }
    }

    fn load(&mut self, op: Op, index: usize) -> Result<usize, Diagnostic> {
        let dest = self.temp()?;
        self.emit(op, dest, 0, 0, index)?;
        Ok(dest)
    }

    fn table_index(&self, object: &Expr) -> Result<usize, Diagnostic> {
        if let Expression::Name(name) = &object.kind
            && let Some(Global::Buffer(index)) = self.globals.get(name)
            && self.image.buffers[*index].table
        {
            return Ok(*index);
        }
        Err(object.at.error("only a declared table can be indexed"))
    }

    pub(super) fn assign(
        &mut self,
        target: &Expr,
        operator: &str,
        expr: &Expr,
    ) -> Result<(), Diagnostic> {
        let value = self.expression(expr)?;
        let value = if let Some(operator) = operator
            .strip_suffix('=')
            .filter(|operator| !operator.is_empty())
        {
            let (op, _) =
                binary_op(operator).ok_or_else(|| target.at.error("unsupported DSP assignment"))?;
            let current = self.expression(target)?;
            let dest = self.temp()?;
            self.emit(op, dest, current, value, 0)?;
            dest
        } else {
            value
        };
        match &target.kind {
            Expression::Name(name) => {
                if let Some(local) = self.local(name) {
                    return match local {
                        Local::Value {
                            register,
                            mutable: true,
                        } => self.move_value(register, value),
                        _ => Err(target.at.error(format!("{name:?} is read-only"))),
                    };
                }
                let (op, slot) = match self.globals.get(name) {
                    Some(Global::State(slot)) => (Op::Sts, *slot),
                    Some(Global::Voice(slot)) if self.frame.role.is_voice() => (Op::Stv, *slot),
                    Some(_) => {
                        return Err(target
                            .at
                            .error(format!("{name:?} is read-only in this entry")));
                    }
                    None => return Err(target.at.error(format!("unknown DSP name {name:?}"))),
                };
                self.emit(op, value, 0, 0, slot)?;
            }
            Expression::Index(object, index) => {
                let table = self.table_index(object)?;
                let key = self.expression(index)?;
                self.emit(Op::Tset, value, key, 0, table)?;
            }
            _ => {
                return Err(target
                    .at
                    .error("only mutable numbers and table positions can be assigned"));
            }
        }
        Ok(())
    }

    pub(super) fn call(
        &mut self,
        at: Position,
        callee: &Expr,
        args: &[Expr],
        wanted: usize,
    ) -> Result<usize, Diagnostic> {
        if let Expression::Member(object, member) = &callee.kind
            && let Expression::Name(name) = &object.kind
        {
            match self.globals.get(name).copied() {
                Some(Global::Buffer(index)) => {
                    return self.buffer_call(at, index, member, args, wanted);
                }
                Some(Global::Sample(index)) => {
                    return self.sample_call(at, index, member, args, wanted);
                }
                _ => {}
            }
        }
        let name = callee_name(callee).ok_or_else(|| at.error("expected a named DSP function"))?;
        if let Some(function) = self.functions.get(name).copied() {
            one_result(at, wanted)?;
            return self.inline_call(at, name, function, args);
        }
        if let Some((op, arity)) = builtin(name) {
            one_result(at, wanted)?;
            if args.len() != arity {
                return Err(at.error(format!("{name} takes {arity} arguments")));
            }
            let values = args
                .iter()
                .map(|expr| self.expression(expr))
                .collect::<Result<Vec<_>, _>>()?;
            let dest = self.temp()?;
            if op == Op::Clamp {
                self.move_value(dest, values[0])?;
                self.emit(op, dest, values[1], values[2], 0)?;
            } else {
                self.emit(op, dest, values[0], values.get(1).copied().unwrap_or(0), 0)?;
            }
            return Ok(dest);
        }
        match name {
            "send" => {
                let [event] = args else {
                    return Err(at.error("send takes one note"));
                };
                if wanted != 0 {
                    return Err(at.error("send returns no value"));
                }
                let base = self.record(event)?;
                self.emit(Op::Send, base, 0, 0, 0)?;
                return Ok(base);
            }
            "smooth" if args.len() == 1 => {
                one_result(at, wanted)?;
                let [
                    Expr {
                        kind: Expression::Name(name),
                        ..
                    },
                ] = args
                else {
                    return Err(at.error("smooth takes one numeric parameter"));
                };
                let Some(Global::Parameter { slot, table: None }) = self.globals.get(name) else {
                    return Err(at.error("smooth takes one numeric parameter"));
                };
                let slot = *slot;
                let parameter = self
                    .image
                    .params
                    .iter_mut()
                    .find(|parameter| usize::from(parameter.slot) == slot)
                    .expect("parameter symbol has a metadata entry");
                parameter.smoothed = true;
                return self.load(Op::Ldps, slot);
            }
            "ms" | "beats" => {
                one_result(at, wanted)?;
                let [arg] = args else {
                    return Err(at.error(format!("{name} takes one number")));
                };
                let arg = self.expression(arg)?;
                let sr = self.load(Op::Ldg, 0)?;
                let dest = self.temp()?;
                self.emit(Op::Mul, dest, arg, sr, 0)?;
                let factor = self.constant_index(if name == "ms" { 0.001 } else { 60.0 })?;
                self.emit(Op::Mulc, dest, dest, 0, factor)?;
                if name == "beats" {
                    let bpm = self.load(Op::Ldg, 1)?;
                    self.emit(Op::Div, dest, dest, bpm, 0)?;
                }
                return Ok(dest);
            }
            "mix" => {
                one_result(at, wanted)?;
                let [a, b, t] = args else {
                    return Err(at.error("mix takes three numbers"));
                };
                let a = self.expression(a)?;
                let b = self.expression(b)?;
                let t = self.expression(t)?;
                let difference = self.temp()?;
                self.emit(Op::Sub, difference, b, a, 0)?;
                let dest = self.temp()?;
                self.move_value(dest, a)?;
                self.emit(Op::Fma, dest, difference, t, 0)?;
                return Ok(dest);
            }
            _ => {}
        }
        let intrinsic = intrinsics::find_by_name(name)
            .ok_or_else(|| at.error(format!("unknown DSP function {name:?}")))?;
        self.intrinsic(at, intrinsic, None, args, wanted)
    }

    fn intrinsic(
        &mut self,
        at: Position,
        intrinsic: &intrinsics::Intrinsic,
        first: Option<f64>,
        args: &[Expr],
        wanted: usize,
    ) -> Result<usize, Diagnostic> {
        let supplied = args.len() + usize::from(first.is_some());
        let outputs = usize::from(intrinsic.outputs);
        if intrinsic.test_only
            || !intrinsic.is_supported()
            || intrinsic.kinds & (1 << self.image.kind as u8) == 0
        {
            return Err(at.error(format!(
                "intrinsic {:?} is unavailable for this device",
                intrinsic.name
            )));
        }
        if supplied < intrinsic.required() || supplied > intrinsic.args.len() {
            return Err(at.error(format!(
                "{} accepts {} to {} arguments",
                intrinsic.name,
                intrinsic.required(),
                intrinsic.args.len()
            )));
        }
        if wanted > outputs || (wanted == 1 && outputs > 1) {
            return Err(at.error(format!("{} returns {outputs} values", intrinsic.name)));
        }
        let count = intrinsic.args.len();
        let base = self.registers(count)?;
        for index in 0..count {
            if index == 0
                && let Some(first) = first
            {
                self.put_constant(base, first)?;
            } else if let Some(arg) = args.get(index - usize::from(first.is_some())) {
                self.put_expr(base + index, arg)?;
            } else {
                let default = intrinsic.args[index]
                    .default
                    .ok_or_else(|| at.error("missing required intrinsic argument"))?;
                self.put_constant(base + index, default)?;
            }
        }
        let outputs = self.registers(outputs.max(1))?;
        let site = self.image.sites.len();
        let size = usize::from(intrinsic.state);
        self.image.sites.push(Site {
            intrinsic: intrinsic.id,
            offset: self.site_slots,
            size,
        });
        self.site_slots += size;
        self.emit(Op::Call, if count > 0 { base } else { 0 }, outputs, 0, site)?;
        Ok(outputs)
    }

    fn sample_call(
        &mut self,
        at: Position,
        slot: usize,
        member: &str,
        args: &[Expr],
        wanted: usize,
    ) -> Result<usize, Diagnostic> {
        let name = match member {
            "play" if wanted == 2 => "samplePlay2",
            "play" => "samplePlay",
            "read" => "sampleRead",
            "length" => "sampleLength",
            "rate" => "sampleRate",
            _ => return Err(at.error("samples support play, read, length and rate")),
        };
        let intrinsic = intrinsics::find_by_name(name)
            .ok_or_else(|| at.error("sample intrinsic is unavailable"))?;
        self.intrinsic(at, intrinsic, Some(slot as f64), args, wanted)
    }

    fn buffer_call(
        &mut self,
        at: Position,
        index: usize,
        method: &str,
        args: &[Expr],
        wanted: usize,
    ) -> Result<usize, Diagnostic> {
        one_result(at, wanted)?;
        let buffer = &self.image.buffers[index];
        let op = match (buffer.table, method, args.len()) {
            (false, "read", 1 | 2) => Op::Bread,
            (false, "write", 1 | 2) => Op::Bwrite,
            (true, "at", 1) => Op::Tat,
            _ => return Err(at.error("use buffer.read(delay[, channel]), buffer.write(value[, channel]) or table.at(index)")),
        };
        let channel = args
            .get(1)
            .map(|arg| self.fixed(arg))
            .transpose()?
            .unwrap_or(0.0);
        if channel.fract() != 0.0 || !(0.0..buffer.channels as f64).contains(&channel) {
            return Err(at.error("buffer channel is out of range"));
        }
        let value = self.expression(&args[0])?;
        if op == Op::Bwrite {
            self.emit(op, value, 0, channel as usize, index)?;
            Ok(value)
        } else {
            let dest = self.temp()?;
            self.emit(op, dest, value, channel as usize, index)?;
            Ok(dest)
        }
    }

    pub(super) fn record_expression(&self, expr: &Expr) -> bool {
        if self.image.kind != Kind::Midi {
            return false;
        }
        match &expr.kind {
            Expression::Object(_) => true,
            Expression::Call(callee, _) => {
                matches!(callee_name(callee), Some("noteOn" | "noteOff"))
            }
            Expression::Name(name) => {
                matches!(self.local(name), Some(Local::Incoming | Local::Record(_)))
            }
            _ => false,
        }
    }

    pub(super) fn record(&mut self, expr: &Expr) -> Result<usize, Diagnostic> {
        if self.image.kind != Kind::Midi
            || !matches!(
                self.frame.role,
                Role::OnNote | Role::OnNoteOff | Role::OnTick
            )
        {
            return Err(expr
                .at
                .error("MIDI note records belong to MIDI event methods"));
        }
        let base = self.registers(6)?;
        self.put_record(base, expr)?;
        Ok(base)
    }

    fn put_record(&mut self, base: usize, expr: &Expr) -> Result<(), Diagnostic> {
        match &expr.kind {
            Expression::Name(name) => match self.local(name) {
                Some(Local::Incoming) => {
                    for index in 0..6 {
                        self.emit(Op::Ldev, base + index, 0, 0, index)?;
                    }
                }
                Some(Local::Record(source)) => {
                    for index in 0..6 {
                        self.move_value(base + index, source + index)?;
                    }
                }
                _ => {
                    return Err(expr
                        .at
                        .error("send expects a note, a note copy, noteOn(...) or noteOff(...)"));
                }
            },
            Expression::Object(fields) => {
                let Some((Property::Spread(source), fields)) = fields.split_first() else {
                    return Err(expr
                        .at
                        .error("a MIDI note copy starts with { ...note, ... }"));
                };
                if !matches!(source.kind, Expression::Name(_)) {
                    return Err(source.at.error("a MIDI note copy requires a named note"));
                }
                self.put_record(base, source)?;
                let mut written = [false; 6];
                for property in fields {
                    let Property::Field(at, name, value) = property else {
                        return Err(expr.at.error("a MIDI note copy updates named fields"));
                    };
                    if matches!(name.as_str(), "channel" | "id") {
                        return Err(at.error(format!("MIDI note {name} is read-only")));
                    }
                    let field = event_field(*at, name)?;
                    if written[field] {
                        return Err(at.error(format!("duplicate MIDI field {name:?}")));
                    }
                    written[field] = true;
                    self.put_expr(base + field, value)?;
                }
            }
            Expression::Call(callee, args)
                if matches!(callee_name(callee), Some("noteOn" | "noteOff")) =>
            {
                let on = callee_name(callee) == Some("noteOn");
                if !(1..=if on { 3 } else { 2 }).contains(&args.len()) {
                    return Err(expr
                        .at
                        .error("noteOn(pitch, velocity, at) or noteOff(pitch, at) expected"));
                }
                self.put_constant(base, f64::from(on))?;
                self.put_expr(base + 1, &args[0])?;
                if on && let Some(velocity) = args.get(1) {
                    self.put_expr(base + 2, velocity)?;
                } else {
                    self.put_constant(base + 2, f64::from(on))?;
                }
                self.put_constant(base + 3, 1.0)?;
                if let Some(at) = args.get(if on { 2 } else { 1 }) {
                    self.put_expr(base + 4, at)?;
                } else {
                    self.put_constant(base + 4, 0.0)?;
                }
                self.put_constant(base + 5, 0.0)?;
            }
            _ => {
                return Err(expr
                    .at
                    .error("send expects a note, a note copy, noteOn(...) or noteOff(...)"));
            }
        }
        Ok(())
    }
}

fn named_constant(name: &str) -> Option<f64> {
    match name {
        "pi" => Some(PI),
        "tau" => Some(TAU),
        "e" => Some(E),
        _ => None,
    }
}

fn math_constant(name: &str) -> Option<f64> {
    match name {
        "PI" => Some(PI),
        "E" => Some(E),
        _ => None,
    }
}

fn is_name(expr: &Expr, expected: &str) -> bool {
    matches!(&expr.kind, Expression::Name(name) if name == expected)
}

fn callee_name(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        Expression::Name(name) => Some(name),
        Expression::Member(object, field) if is_name(object, "Math") => Some(field),
        _ => None,
    }
}

fn one_result(at: Position, wanted: usize) -> Result<(), Diagnostic> {
    if wanted > 1 {
        return Err(at.error("this function returns one number"));
    }
    Ok(())
}

fn event_field(at: Position, name: &str) -> Result<usize, Diagnostic> {
    match name {
        "pitch" => Ok(1),
        "velocity" => Ok(2),
        "channel" => Ok(3),
        "at" => Ok(4),
        "id" => Ok(5),
        _ => Err(at.error(format!("unknown MIDI note field {name:?}"))),
    }
}

fn binary_op(operator: &str) -> Option<(Op, bool)> {
    Some(match operator {
        "+" => (Op::Add, false),
        "-" => (Op::Sub, false),
        "*" => (Op::Mul, false),
        "/" => (Op::Div, false),
        "%" => (Op::Mod, false),
        "**" => (Op::Pow, false),
        "<" => (Op::Lt, false),
        "<=" => (Op::Le, false),
        ">" => (Op::Lt, true),
        ">=" => (Op::Le, true),
        "==" | "===" => (Op::Eq, false),
        "!=" | "!==" => (Op::Ne, false),
        "&&" => (Op::And, false),
        "||" => (Op::Or, false),
        _ => return None,
    })
}

fn builtin(name: &str) -> Option<(Op, usize)> {
    Some(match name {
        "sin" => (Op::Sin, 1),
        "cos" => (Op::Cos, 1),
        "tan" => (Op::Tan, 1),
        "tanh" => (Op::Tanh, 1),
        "exp" => (Op::Exp, 1),
        "log" => (Op::Log, 1),
        "sqrt" => (Op::Sqrt, 1),
        "abs" => (Op::Abs, 1),
        "floor" => (Op::Floor, 1),
        "ceil" => (Op::Ceil, 1),
        "round" => (Op::Round, 1),
        "pow" => (Op::Pow, 2),
        "min" => (Op::Min, 2),
        "max" => (Op::Max, 2),
        "wrap" => (Op::Wrap, 2),
        "fold" => (Op::Fold, 2),
        "clamp" => (Op::Clamp, 3),
        _ => return None,
    })
}
