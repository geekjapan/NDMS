// SPDX-License-Identifier: AGPL-3.0-only

mod expression;
mod metadata;
pub(super) use metadata::{module_card, module_name};

use std::collections::{HashMap, HashSet};

use crate::format::{
    Entry, Image, Instr, Kind, MAX_REGISTERS, MAX_STATE_BYTES, Op, Role, SourceLocation,
};

use super::{
    Diagnostic, Position,
    syntax::{self, Expr, Expression, Function, Statement, Stmt},
};

const MAX_CODE: usize = 65_536;
const MAX_INLINE_DEPTH: usize = 16;

pub(super) struct Lowered<'a> {
    pub image: Image,
    pub name: String,
    pub card: Option<String>,
    pub slots: Vec<u32>,
    pub sample_names: Vec<&'a str>,
}

pub(super) fn build<'a>(
    module: &'a syntax::Module,
    prior_slots: &[u32],
    mark_entries: bool,
) -> Result<Lowered<'a>, Diagnostic> {
    Compiler::new(prior_slots, mark_entries).build(module)
}

#[derive(Clone, Copy)]
enum Global {
    Constant(f64),
    Parameter { slot: usize, table: Option<usize> },
    State(usize),
    Voice(usize),
    Buffer(usize),
    Sample(usize),
}

#[derive(Clone, Copy)]
enum Local {
    Value { register: usize, mutable: bool },
    Incoming,
    Tick,
    Record(usize),
}

struct Inline {
    result: usize,
    loop_depth: usize,
    exits: Vec<usize>,
}

struct Frame {
    role: Role,
    at: Position,
    top: usize,
    maximum: usize,
    loop_depth: usize,
    scopes: Vec<HashMap<String, Local>>,
    calls: Vec<String>,
    inline: Vec<Inline>,
}

impl Frame {
    fn new(role: Role, at: Position) -> Self {
        Self {
            role,
            at,
            top: 0,
            maximum: 0,
            loop_depth: 0,
            scopes: vec![HashMap::new()],
            calls: Vec::new(),
            inline: Vec::new(),
        }
    }
}

struct Compiler<'a> {
    image: Image,
    frame: Frame,
    globals: HashMap<String, Global>,
    constants: HashMap<u64, usize>,
    slots: Vec<u32>,
    functions: HashMap<&'a str, &'a Function>,
    sample_names: Vec<&'a str>,
    buffer_bytes: usize,
    site_slots: usize,
    sidechain: bool,
    mark_entries: bool,
}

impl<'a> Compiler<'a> {
    fn new(prior_slots: &[u32], mark_entries: bool) -> Self {
        Self {
            image: Image {
                kind: Kind::Audio,
                voices: 0,
                latency: 0,
                params: Vec::new(),
                constants: Vec::new(),
                device_state: Vec::new(),
                voice_state: Vec::new(),
                buffers: Vec::new(),
                sites: Vec::new(),
                site_slots: 0,
                entries: [None; 10],
                code: Vec::new(),
                lines: Vec::new(),
                fingerprint: [0; 32],
                compiler_version: 1,
            },
            frame: Frame::new(Role::Init, Position::START),
            globals: HashMap::new(),
            constants: HashMap::new(),
            slots: prior_slots.to_vec(),
            functions: HashMap::new(),
            sample_names: Vec::new(),
            buffer_bytes: 0,
            site_slots: 0,
            sidechain: false,
            mark_entries,
        }
    }

    fn build(mut self, module: &'a syntax::Module) -> Result<Lowered<'a>, Diagnostic> {
        let (name, card) = self.device(module)?;
        Ok(Lowered {
            image: self.image,
            name,
            card,
            slots: self.slots,
            sample_names: self.sample_names,
        })
    }

    fn pc(&self) -> usize {
        self.image.code.len()
    }

    fn mark(&mut self, at: Position) {
        let line = SourceLocation {
            instruction: self.pc() as u32,
            line: at.line as u32,
            column: at.column as u32,
        };
        if let Some(last) = self.image.lines.last_mut()
            && last.instruction == line.instruction
        {
            *last = line;
        } else {
            self.image.lines.push(line);
        }
        self.frame.at = at;
    }

    fn emit(
        &mut self,
        op: Op,
        a: usize,
        b: usize,
        c: usize,
        imm: usize,
    ) -> Result<usize, Diagnostic> {
        let pc = self.pc();
        if pc == MAX_CODE {
            return Err(self
                .frame
                .at
                .error("DSP bytecode exceeds 65,536 instructions"));
        }
        self.image.code.push(Instr { op, a, b, c, imm });
        Ok(pc)
    }

    fn patch_jump(&mut self, at: usize) {
        self.image.code[at].imm = self.pc() - at;
    }

    fn registers(&mut self, count: usize) -> Result<usize, Diagnostic> {
        let start = self.frame.top;
        if start + count > MAX_REGISTERS {
            return Err(self
                .frame
                .at
                .error("DSP entry exceeds 256 working registers"));
        }
        self.frame.top += count;
        self.frame.maximum = self.frame.maximum.max(self.frame.top);
        Ok(start)
    }

    fn temp(&mut self) -> Result<usize, Diagnostic> {
        self.registers(1)
    }

    fn constant_index(&mut self, value: f64) -> Result<usize, Diagnostic> {
        if !value.is_finite() {
            return Err(self.frame.at.error("DSP constants must be finite"));
        }
        Ok(*self.constants.entry(value.to_bits()).or_insert_with(|| {
            let index = self.image.constants.len();
            self.image.constants.push(value);
            index
        }))
    }

    fn put_constant(&mut self, register: usize, value: f64) -> Result<(), Diagnostic> {
        let index = self.constant_index(value)?;
        self.emit(Op::Ldc, register, 0, 0, index)?;
        Ok(())
    }

    fn constant(&mut self, value: f64) -> Result<usize, Diagnostic> {
        let register = self.temp()?;
        self.put_constant(register, value)?;
        Ok(register)
    }

    fn move_value(&mut self, to: usize, from: usize) -> Result<(), Diagnostic> {
        if to != from {
            self.emit(Op::Mov, to, from, 0, 0)?;
        }
        Ok(())
    }

    fn declare(&mut self, at: Position, name: &str, value: Local) -> Result<(), Diagnostic> {
        if self.globals.contains_key(name)
            || self.functions.contains_key(name)
            || (self.frame.role.is_voice() && name == "note")
        {
            return Err(at.error(format!("name {name:?} is already in use")));
        }
        let scope = self
            .frame
            .scopes
            .last_mut()
            .expect("there is an entry scope");
        if scope.insert(name.to_owned(), value).is_some() {
            return Err(at.error(format!("name {name:?} is already in this scope")));
        }
        Ok(())
    }

    fn local(&self, name: &str) -> Option<Local> {
        self.frame
            .scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    fn assign_global(&mut self, name: &str, value: Global, at: Position) -> Result<(), Diagnostic> {
        if self.globals.contains_key(name) || self.functions.contains_key(name) {
            return Err(at.error(format!("name {name:?} is already in use")));
        }
        self.globals.insert(name.to_owned(), value);
        Ok(())
    }

    fn implicit_state(&mut self, function: &Function, voice: bool) -> Result<(), Diagnostic> {
        fn names<'a>(
            body: &'a [Stmt],
            locals: &mut HashSet<&'a str>,
            assigned: &mut Vec<(&'a str, Position)>,
        ) {
            for stmt in body {
                match &stmt.kind {
                    Statement::Local(name, _, _) => {
                        locals.insert(name);
                    }
                    Statement::Destructure(names, _) => {
                        locals.extend(names.iter().map(String::as_str));
                    }
                    Statement::Assign(target, _, _) => {
                        if let Expression::Name(name) = &target.kind {
                            assigned.push((name, target.at));
                        }
                    }
                    Statement::Block(body) => names(body, locals, assigned),
                    Statement::If(_, yes, no) => {
                        names(std::slice::from_ref(yes.as_ref()), locals, assigned);
                        if let Some(no) = no {
                            names(std::slice::from_ref(no.as_ref()), locals, assigned);
                        }
                    }
                    Statement::For { counter, body, .. } => {
                        locals.insert(counter);
                        names(std::slice::from_ref(body.as_ref()), locals, assigned);
                    }
                    _ => {}
                }
            }
        }
        let mut locals = function.params.iter().map(String::as_str).collect();
        let mut assigned = Vec::new();
        names(&function.body, &mut locals, &mut assigned);
        for (name, at) in assigned {
            if locals.contains(name)
                || self.globals.contains_key(name)
                || self.functions.contains_key(name)
            {
                continue;
            }
            let slots = if voice {
                &mut self.image.voice_state
            } else {
                &mut self.image.device_state
            };
            if slots.len() == MAX_STATE_BYTES / size_of::<f64>() {
                return Err(at.error("too many DSP state slots"));
            }
            let slot = slots.len();
            slots.push(0.0);
            self.assign_global(
                name,
                if voice {
                    Global::Voice(slot)
                } else {
                    Global::State(slot)
                },
                at,
            )?;
        }
        Ok(())
    }

    fn enter(&mut self, role: Role, function: Option<&Function>) -> Result<(), Diagnostic> {
        let at = function.map_or(Position::START, |function| function.at);
        self.frame = Frame::new(role, at);
        let start = self.pc();
        // Nota ea4778c2 marked statements after loading the input registers.
        if self.mark_entries {
            self.mark(at);
        }
        if let Some(function) = function {
            let allowed = match role {
                Role::Process if self.sidechain => 4,
                Role::Process => 2,
                Role::OnNote | Role::OnNoteOff | Role::OnTick => 1,
                _ => 0,
            };
            if function.params.len() > allowed {
                return Err(at.error(format!("this entry accepts at most {allowed} arguments")));
            }
            for (index, name) in function.params.iter().enumerate() {
                let value = match role {
                    Role::OnNote | Role::OnNoteOff => Local::Incoming,
                    Role::OnTick => Local::Tick,
                    _ => {
                        let register = self.temp()?;
                        self.emit(Op::Ldin, register, 0, 0, index)?;
                        Local::Value {
                            register,
                            mutable: true,
                        }
                    }
                };
                self.declare(at, name, value)?;
            }
            // Nota emitted an expression-bodied entry's implicit return without a LINE row.
            if !self.mark_entries
                && function.expression_body
                && let [
                    Stmt {
                        at,
                        kind: Statement::Return(value),
                    },
                ] = function.body.as_slice()
            {
                self.return_value(*at, value.as_ref())?;
            } else {
                for statement in &function.body {
                    self.statement(statement)?;
                }
            }
        }
        if self.pc() == start {
            self.emit(Op::Nop, 0, 0, 0, 0)?;
        }
        let end = self.pc();
        self.image
            .lines
            .retain(|line| (line.instruction as usize) < end);
        self.image.entries[role as usize] = Some(Entry {
            role,
            registers: self.frame.maximum.max(1),
            start,
            length: end - start,
            cost: 0,
        });
        Ok(())
    }

    fn statement(&mut self, stmt: &Stmt) -> Result<(), Diagnostic> {
        self.mark(stmt.at);
        let mark = self.frame.top;
        match &stmt.kind {
            Statement::Block(body) => {
                self.frame.scopes.push(HashMap::new());
                for stmt in body {
                    self.statement(stmt)?;
                }
                self.frame.scopes.pop();
            }
            Statement::Local(name, mutable, expr) => {
                let local = match expr {
                    Some(expr) if self.record_expression(expr) => Local::Record(self.record(expr)?),
                    _ => {
                        let register = self.temp()?;
                        if let Some(expr) = expr {
                            self.put_expr(register, expr)?;
                        } else {
                            self.put_constant(register, 0.0)?;
                        }
                        Local::Value {
                            register,
                            mutable: *mutable,
                        }
                    }
                };
                self.declare(stmt.at, name, local)?;
                return Ok(());
            }
            Statement::Destructure(names, expr) => {
                let Expression::Call(callee, inputs) = &expr.kind else {
                    return Err(expr
                        .at
                        .error("only an intrinsic call returns multiple numbers"));
                };
                let start = mark;
                self.registers(names.len())?;
                let outputs = self.call(expr.at, callee, inputs, names.len())?;
                for (index, name) in names.iter().enumerate() {
                    let register = start + index;
                    self.move_value(register, outputs + index)?;
                    self.declare(
                        stmt.at,
                        name,
                        Local::Value {
                            register,
                            mutable: false,
                        },
                    )?;
                }
                self.frame.top = start + names.len();
                return Ok(());
            }
            Statement::Return(value) => self.return_value(stmt.at, value.as_ref())?,
            Statement::If(condition, yes, no) => {
                let condition = self.expression(condition)?;
                let jump = self.emit(Op::Jz, condition, 0, 0, 0)?;
                self.frame.top = mark;
                self.scoped_statement(yes)?;
                if let Some(no) = no {
                    let skip = self.emit(Op::Jmpf, 0, 0, 0, 0)?;
                    self.patch_jump(jump);
                    self.scoped_statement(no)?;
                    self.patch_jump(skip);
                } else {
                    self.patch_jump(jump);
                }
            }
            Statement::For {
                counter,
                from,
                to,
                inclusive,
                body,
            } => {
                self.for_loop(stmt.at, counter, from, to, *inclusive, body)?;
            }
            Statement::Assign(target, operator, value) => self.assign(target, operator, value)?,
            Statement::Effect(expr) => {
                if let Expression::Call(callee, inputs) = &expr.kind {
                    self.call(expr.at, callee, inputs, 0)?;
                } else {
                    self.expression(expr)?;
                }
            }
            Statement::Empty => {}
        }
        self.frame.top = mark;
        Ok(())
    }

    fn scoped_statement(&mut self, stmt: &Stmt) -> Result<(), Diagnostic> {
        let mark = self.frame.top;
        self.frame.scopes.push(HashMap::new());
        self.statement(stmt)?;
        self.frame.scopes.pop();
        self.frame.top = mark;
        Ok(())
    }

    fn for_loop(
        &mut self,
        at: Position,
        name: &str,
        from: &Expr,
        to: &Expr,
        inclusive: bool,
        body: &Stmt,
    ) -> Result<(), Diagnostic> {
        let start = self.fixed(from)?;
        let end = self.fixed(to)?;
        let count = end - start + f64::from(inclusive);
        if !count.is_finite()
            || start.fract() != 0.0
            || end.fract() != 0.0
            || start.abs() >= 2_f64.powi(53)
            || end.abs() >= 2_f64.powi(53)
        {
            return Err(at.error("loop bounds must be fixed integers"));
        }
        if count <= 0.0 {
            return Ok(());
        }
        if count > 256.0 || self.frame.loop_depth >= 4 {
            return Err(at.error("loops allow at most 256 iterations and four levels"));
        }

        let index = self.temp()?;
        let begin = self.emit(Op::Loop, index, 0, 0, 0)?;
        let value = if start == 0.0 {
            index
        } else {
            let register = self.temp()?;
            let offset = self.constant_index(start)?;
            self.emit(Op::Addc, register, index, 0, offset)?;
            register
        };
        self.frame.loop_depth += 1;
        self.frame.scopes.push(HashMap::new());
        self.declare(
            at,
            name,
            Local::Value {
                register: value,
                mutable: false,
            },
        )?;
        self.scoped_statement(body)?;
        self.frame.scopes.pop();
        self.frame.loop_depth -= 1;
        if self.pc() == begin + 1 {
            self.emit(Op::Nop, 0, 0, 0, 0)?;
        }
        let length = self.pc() - begin - 1;
        self.image.code[begin].imm = (length << 16) | count as usize;
        Ok(())
    }

    fn put_expr(&mut self, dest: usize, expr: &Expr) -> Result<(), Diagnostic> {
        let mark = self.frame.top;
        let register = self.expression(expr)?;
        self.move_value(dest, register)?;
        self.frame.top = mark;
        Ok(())
    }

    fn return_value(&mut self, at: Position, value: Option<&Expr>) -> Result<(), Diagnostic> {
        if let Some(inline) = self.frame.inline.last() {
            let result = inline.result;
            if self.frame.loop_depth != inline.loop_depth {
                return Err(at.error("a helper cannot return from inside a loop"));
            }
            if let Some(expr) = value {
                self.put_expr(result, expr)?;
            }
            let jump = self.emit(Op::Jmpf, 0, 0, 0, 0)?;
            self.frame
                .inline
                .last_mut()
                .expect("inline return")
                .exits
                .push(jump);
        } else {
            let audio = matches!(self.frame.role, Role::Process | Role::VoiceProcess);
            match (audio, value) {
                (
                    true,
                    Some(Expr {
                        kind: Expression::List(channels),
                        ..
                    }),
                ) => {
                    let [left, right] = channels.as_slice() else {
                        return Err(at.error("process returns one number or [left, right]"));
                    };
                    let left = self.expression(left)?;
                    let right = self.expression(right)?;
                    self.emit(Op::Stout, left, 0, 0, 0)?;
                    self.emit(Op::Stout, right, 0, 0, 1)?;
                }
                (true, Some(sample)) => {
                    let sample = self.expression(sample)?;
                    self.emit(Op::Stout, sample, 0, 0, 0)?;
                    self.emit(Op::Stout, sample, 0, 0, 1)?;
                }
                (true, None) => return Err(at.error("process returns one number or [left, right]")),
                (false, None) => {}
                (false, Some(_)) => return Err(at.error("this DSP entry returns no value")),
            }
            self.emit(Op::Ret, 0, 0, 0, 0)?;
        }
        Ok(())
    }

    fn inline_call(
        &mut self,
        at: Position,
        name: &str,
        function: &Function,
        inputs: &[Expr],
    ) -> Result<usize, Diagnostic> {
        if self.frame.calls.iter().any(|caller| caller == name)
            || self.frame.calls.len() == MAX_INLINE_DEPTH
        {
            return Err(at.error("recursive or deeply nested DSP helper"));
        }
        if inputs.len() > function.params.len() {
            return Err(at.error(format!(
                "{name} takes at most {} arguments",
                function.params.len()
            )));
        }
        let result = self.temp()?;
        self.put_constant(result, 0.0)?;
        let mark = self.frame.top;
        let start = self.registers(function.params.len())?;
        for (index, _) in function.params.iter().enumerate() {
            if let Some(input) = inputs.get(index) {
                self.put_expr(start + index, input)?;
            } else {
                self.put_constant(start + index, 0.0)?;
            }
        }
        let outer = std::mem::replace(&mut self.frame.scopes, vec![HashMap::new()]);
        self.frame.calls.push(name.to_owned());
        self.frame.inline.push(Inline {
            result,
            loop_depth: self.frame.loop_depth,
            exits: Vec::new(),
        });
        for (index, parameter) in function.params.iter().enumerate() {
            self.declare(
                function.at,
                parameter,
                Local::Value {
                    register: start + index,
                    mutable: true,
                },
            )?;
        }
        for statement in &function.body {
            self.statement(statement)?;
        }
        let exits = self.frame.inline.pop().expect("inline return").exits;
        for exit in exits {
            self.patch_jump(exit);
        }
        self.frame.calls.pop();
        self.frame.scopes = outer;
        self.frame.top = mark;
        Ok(result)
    }
}
