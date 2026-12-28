// SPDX-License-Identifier: AGPL-3.0-only

use super::{Diagnostic, Position};

mod formula;
pub use formula::{FormulaEdit, LoweredFormula, lower_formula};

const MAX_SOURCE_BYTES: usize = 262_144;
const MAX_TOKENS: usize = 32_768;
const MAX_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Name(String),
    Number(f64),
    Text(String),
    Symbol(&'static str),
    End,
}

struct Located {
    offset: usize,
    token: Token,
    at: Position,
}

fn lex(source: &str) -> Result<Vec<Located>, Diagnostic> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(Position::START.error("DSP source exceeds 256 KiB"));
    }
    const SYMBOLS: &[&str] = &[
        "===", "!==", "...", "**=", "<=", ">=", "==", "!=", "&&", "||", "**", "++", "--", "+=",
        "-=", "*=", "/=", "%=", "=>", "(", ")", "{", "}", "[", "]", ".", ",", ":", ";", "+", "-",
        "*", "/", "%", "!", "?", "<", ">", "=",
    ];
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut at = Position::START;

    while let Some(&byte) = bytes.get(index) {
        if tokens.len() >= MAX_TOKENS {
            return Err(at.error("too many DSP source tokens"));
        }
        let start = index;
        let position = at;
        let token = match byte {
            b' ' | b'\t' | b'\r' | b'\n' => {
                index += 1;
                None
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                None
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                let Some(end) = source[index + 2..].find("*/") else {
                    return Err(at.error("unterminated comment"));
                };
                index += end + 4;
                None
            }
            b'\'' | b'"' => {
                let (text, end) = string(source, index, at)?;
                index = end;
                Some(Token::Text(text))
            }
            _ if identifier_start(byte) => {
                index += 1;
                while bytes
                    .get(index)
                    .is_some_and(|&b| identifier_start(b) || b.is_ascii_digit())
                {
                    index += 1;
                }
                Some(Token::Name(source[start..index].into()))
            }
            _ if byte.is_ascii_digit()
                || (byte == b'.' && bytes.get(index + 1).is_some_and(u8::is_ascii_digit)) =>
            {
                let read_digits = |index: &mut usize| {
                    while bytes.get(*index).is_some_and(u8::is_ascii_digit) {
                        *index += 1;
                    }
                };
                read_digits(&mut index);
                if bytes.get(index) == Some(&b'.') {
                    index += 1;
                    read_digits(&mut index);
                }
                if matches!(bytes.get(index), Some(b'e' | b'E')) {
                    index += 1;
                    if matches!(bytes.get(index), Some(b'+' | b'-')) {
                        index += 1;
                    }
                    read_digits(&mut index);
                }
                let number = source[start..index]
                    .parse::<f64>()
                    .ok()
                    .filter(|number| number.is_finite())
                    .ok_or_else(|| at.error("expected a finite decimal number"))?;
                Some(Token::Number(number))
            }
            _ => {
                let symbol = SYMBOLS
                    .iter()
                    .copied()
                    .find(|symbol| source[index..].starts_with(symbol))
                    .ok_or_else(|| at.error("character is outside the DSP source language"))?;
                index += symbol.len();
                Some(Token::Symbol(symbol))
            }
        };
        for character in source[start..index].chars() {
            if character == '\n' {
                at.line += 1;
                at.column = 1;
            } else {
                at.column += character.len_utf16();
            }
        }
        if let Some(token) = token {
            tokens.push(Located {
                offset: start,
                token,
                at: position,
            });
        }
    }
    tokens.push(Located {
        offset: source.len(),
        token: Token::End,
        at,
    });
    Ok(tokens)
}

fn identifier_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn string(source: &str, start: usize, at: Position) -> Result<(String, usize), Diagnostic> {
    let delimiter = source.as_bytes()[start] as char;
    let mut text = String::new();
    let mut chars = source[start + 1..].char_indices();
    while let Some((index, character)) = chars.next() {
        match character {
            c if c == delimiter => return Ok((text, start + index + 2)),
            '\n' | '\r' => break,
            '\\' => {
                let escaped = match chars.next().map(|(_, c)| c) {
                    Some('n') => '\n',
                    Some('r') => '\r',
                    Some('t') => '\t',
                    Some(c @ ('\\' | '"' | '\'')) => c,
                    _ => return Err(at.error("unsupported string escape")),
                };
                text.push(escaped);
            }
            c => text.push(c),
        }
    }
    Err(at.error("unterminated string"))
}

pub(super) struct Module {
    pub declarations: Vec<Binding>,
    pub helpers: Vec<(String, Function)>,
    pub device: Expr,
}

pub(super) struct Binding {
    pub at: Position,
    pub name: String,
    pub mutable: bool,
    pub value: Option<Expr>,
}

#[derive(Clone)]
pub(super) struct Expr {
    pub at: Position,
    height: usize,
    pub kind: Expression,
}

#[derive(Clone)]
pub(super) enum Expression {
    Number(f64),
    Boolean(bool),
    Text(String),
    Name(String),
    List(Vec<Expr>),
    Object(Vec<Property>),
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Conditional(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Member(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Lambda(Box<Function>),
}

#[derive(Clone)]
pub(super) enum Property {
    Field(Position, String, Expr),
    Method(Position, String, Function),
    Spread(Expr),
}

#[derive(Clone)]
pub(super) struct Function {
    pub at: Position,
    pub params: Vec<String>,
    pub body: Vec<Stmt>,
    pub expression_body: bool,
}

#[derive(Clone)]
pub(super) struct Stmt {
    pub at: Position,
    pub kind: Statement,
}

#[derive(Clone)]
pub(super) enum Statement {
    Block(Vec<Stmt>),
    Local(String, bool, Option<Expr>),
    Return(Option<Expr>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    For {
        counter: String,
        from: Expr,
        to: Expr,
        inclusive: bool,
        body: Box<Stmt>,
    },
    Assign(Expr, &'static str, Expr),
    Destructure(Vec<String>, Expr),
    Effect(Expr),
    Empty,
}

pub(super) fn parse(source: &str) -> Result<Module, Diagnostic> {
    Parser {
        tokens: lex(source)?,
        index: 0,
    }
    .module()
}

pub(super) fn rename_device(source: &str, name: &str) -> Result<String, Diagnostic> {
    let mut parser = Parser {
        tokens: lex(source)?,
        index: 0,
    };
    let module = parser.module()?;
    super::lower::module_name(&module)?;
    let Expression::Object(properties) = module.device.kind else {
        return Err(module.device.at.error("expected a device object"));
    };
    let offset = |position| {
        parser
            .tokens
            .iter()
            .find(|token| token.at == position)
            .map(|token| token.offset)
            .ok_or_else(|| position.error("could not locate the device name"))
    };
    let literal = format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""));
    let mut renamed = source.to_owned();
    if let Some(value) = properties.iter().find_map(|property| match property {
        Property::Field(_, key, value) if key == "name" => Some(value),
        _ => None,
    }) {
        let start = offset(value.at)?;
        let (_, end) = string(source, start, value.at)?;
        renamed.replace_range(start..end, &literal);
    } else {
        let start = offset(module.device.at)? + 1;
        let comma = if properties.is_empty() { "" } else { "," };
        renamed.insert_str(start, &format!(" name: {literal}{comma} "));
    }
    Ok(renamed)
}

struct Parser {
    tokens: Vec<Located>,
    index: usize,
}

impl Parser {
    fn at(&self) -> Position {
        self.tokens[self.index].at
    }

    fn current(&self) -> &Token {
        &self.tokens[self.index].token
    }

    fn step(&mut self) -> Token {
        let token = self.current().clone();
        if token != Token::End {
            self.index += 1;
        }
        token
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.current(), Token::Name(name) if name == word)
    }

    fn word(&mut self, word: &str) -> bool {
        if self.is_word(word) {
            self.step();
            true
        } else {
            false
        }
    }

    fn symbol(&mut self, symbol: &str) -> bool {
        if matches!(self.current(), Token::Symbol(s) if *s == symbol) {
            self.step();
            true
        } else {
            false
        }
    }

    fn require(&mut self, symbol: &str) -> Result<(), Diagnostic> {
        if self.symbol(symbol) {
            Ok(())
        } else {
            Err(self.at().error(format!("expected '{symbol}'")))
        }
    }

    fn name(&mut self) -> Result<String, Diagnostic> {
        let at = self.at();
        match self.step() {
            Token::Name(name) => Ok(name),
            _ => Err(at.error("expected an identifier")),
        }
    }

    fn module(&mut self) -> Result<Module, Diagnostic> {
        let mut declarations = Vec::new();
        let mut helpers = Vec::new();
        let mut device = None;
        while self.current() != &Token::End {
            let at = self.at();
            if self.symbol(";") {
                continue;
            }
            if self.word("export") {
                if device.is_some() || !self.word("default") || !self.word("device") {
                    return Err(at.error("expected one export default device({ ... })"));
                }
                self.require("(")?;
                let expression = self.expression(0, 0)?;
                self.require(")")?;
                self.symbol(";");
                device = Some(expression);
            } else if self.word("function") {
                let name = self.name()?;
                helpers.push((name, self.method(at, 0)?));
            } else if let Some(mutable) = self.declaration_keyword() {
                let name = self.name()?;
                if self.symbol("=") {
                    if !mutable && self.word("function") {
                        helpers.push((name, self.method(at, 0)?));
                    } else {
                        let expression = self.expression(0, 0)?;
                        match expression {
                            Expr {
                                kind: Expression::Lambda(function),
                                ..
                            } if !mutable => helpers.push((name, *function)),
                            value => declarations.push(Binding {
                                at,
                                name,
                                mutable,
                                value: Some(value),
                            }),
                        }
                    }
                } else if mutable {
                    declarations.push(Binding {
                        at,
                        name,
                        mutable,
                        value: None,
                    });
                } else {
                    return Err(at.error("const requires a value"));
                }
                self.end_statement(at)?;
            } else {
                return Err(
                    at.error("only declarations and export default device({ ... }) are allowed")
                );
            }
        }
        let device =
            device.ok_or_else(|| self.at().error("expected export default device({ ... })"))?;
        Ok(Module {
            declarations,
            helpers,
            device,
        })
    }

    fn arrow_params(&mut self) -> Result<Option<Vec<String>>, Diagnostic> {
        let start = self.index;
        let parameters = match self.current() {
            Token::Name(_) => {
                let name = self.name()?;
                if self.symbol("=>") {
                    return Ok(Some(vec![name]));
                }
                self.index = start;
                return Ok(None);
            }
            Token::Symbol("(") => self.parameters(),
            _ => return Ok(None),
        };
        if let Ok(parameters) = parameters
            && self.symbol("=>")
        {
            return Ok(Some(parameters));
        }
        self.index = start;
        Ok(None)
    }

    fn declaration_keyword(&mut self) -> Option<bool> {
        if self.word("const") {
            Some(false)
        } else if self.word("let") || self.word("var") {
            Some(true)
        } else {
            None
        }
    }

    fn end_statement(&mut self, start: Position) -> Result<(), Diagnostic> {
        let previous_line = self
            .tokens
            .get(self.index.saturating_sub(1))
            .map_or(start.line, |token| token.at.line);
        if self.symbol(";")
            || matches!(self.current(), Token::Symbol("}") | Token::End)
            || self.at().line > previous_line
        {
            Ok(())
        } else {
            Err(self.at().error("expected ';'"))
        }
    }

    fn parameters(&mut self) -> Result<Vec<String>, Diagnostic> {
        self.require("(")?;
        let mut params = Vec::new();
        while !self.symbol(")") {
            let name = self.name()?;
            if params.contains(&name) {
                return Err(self.at().error("duplicate function parameter"));
            }
            if params.len() == 256 {
                return Err(self.at().error("too many function parameters"));
            }
            params.push(name);
            if !self.symbol(",") {
                self.require(")")?;
                break;
            }
        }
        Ok(params)
    }

    fn method(&mut self, at: Position, depth: usize) -> Result<Function, Diagnostic> {
        let params = self.parameters()?;
        let body = self.block(depth + 1)?;
        Ok(Function {
            at,
            params,
            body,
            expression_body: false,
        })
    }

    fn block(&mut self, depth: usize) -> Result<Vec<Stmt>, Diagnostic> {
        self.require("{")?;
        let mut body = Vec::new();
        while !self.symbol("}") {
            body.push(self.statement(depth + 1)?);
        }
        Ok(body)
    }

    fn statement(&mut self, depth: usize) -> Result<Stmt, Diagnostic> {
        let at = self.at();
        check_depth(depth, at)?;
        let kind = if self.symbol(";") {
            Statement::Empty
        } else if matches!(self.current(), Token::Symbol("{")) {
            Statement::Block(self.block(depth)?)
        } else if self.word("return") {
            let value =
                if matches!(self.current(), Token::Symbol(";" | "}")) || self.at().line > at.line {
                    None
                } else {
                    Some(self.expression(0, depth + 1)?)
                };
            self.end_statement(at)?;
            Statement::Return(value)
        } else if self.word("if") {
            self.require("(")?;
            let test = self.expression(0, depth + 1)?;
            self.require(")")?;
            let yes = Box::new(self.statement(depth + 1)?);
            let no = if self.word("else") {
                Some(Box::new(self.statement(depth + 1)?))
            } else {
                None
            };
            Statement::If(test, yes, no)
        } else if self.word("for") {
            self.for_loop(depth, at)?
        } else if ["while", "do"].iter().any(|word| self.is_word(word)) {
            return Err(at.error("this loop has no fixed bound"));
        } else if let Some(mutable) = self.declaration_keyword() {
            let kind = if self.symbol("[") {
                let mut names = Vec::new();
                loop {
                    names.push(self.name()?);
                    if self.symbol("]") {
                        break;
                    }
                    self.require(",")?;
                }
                self.require("=")?;
                Statement::Destructure(names, self.expression(0, depth + 1)?)
            } else {
                let name = self.name()?;
                let value = if self.symbol("=") {
                    Some(self.expression(0, depth + 1)?)
                } else if mutable {
                    None
                } else {
                    return Err(at.error("const requires a value"));
                };
                Statement::Local(name, mutable, value)
            };
            self.end_statement(at)?;
            kind
        } else {
            let target = self.expression(0, depth + 1)?;
            let kind = if let Token::Symbol(op @ ("=" | "+=" | "-=" | "*=" | "/=" | "%=" | "**=")) =
                self.current()
            {
                let op = *op;
                self.step();
                Statement::Assign(target, op, self.expression(0, depth + 1)?)
            } else if self.symbol("++") {
                Statement::Assign(target, "+=", leaf(at, Expression::Number(1.0)))
            } else if self.symbol("--") {
                Statement::Assign(target, "-=", leaf(at, Expression::Number(1.0)))
            } else {
                Statement::Effect(target)
            };
            self.end_statement(at)?;
            kind
        };
        Ok(Stmt { at, kind })
    }

    fn for_loop(&mut self, depth: usize, at: Position) -> Result<Statement, Diagnostic> {
        let invalid = || at.error("this loop has no fixed bound");
        self.require("(")?;
        if !matches!(self.declaration_keyword(), Some(true)) {
            return Err(invalid());
        }
        let counter = self.name()?;
        self.require("=")?;
        let from = self.expression(0, depth + 1)?;
        self.require(";")?;
        if self.name()? != counter {
            return Err(invalid());
        }
        let inclusive = if self.symbol("<=") {
            true
        } else if self.symbol("<") {
            false
        } else {
            return Err(invalid());
        };
        let to = self.expression(0, depth + 1)?;
        self.require(";")?;
        let prefix = self.symbol("++");
        if self.name()? != counter {
            return Err(invalid());
        }
        let increment =
            prefix || self.symbol("++") || self.symbol("+=") && self.step() == Token::Number(1.0);
        if !increment {
            return Err(invalid());
        }
        self.require(")")?;
        let body = Box::new(self.statement(depth + 1)?);
        Ok(Statement::For {
            counter,
            from,
            to,
            inclusive,
            body,
        })
    }

    fn expression(&mut self, minimum: u8, depth: usize) -> Result<Expr, Diagnostic> {
        let at = self.at();
        check_depth(depth, at)?;
        if minimum == 0
            && let Some(params) = self.arrow_params()?
        {
            let expression_body = !matches!(self.current(), Token::Symbol("{"));
            let body = if expression_body {
                vec![Stmt {
                    at,
                    kind: Statement::Return(Some(self.expression(0, depth + 1)?)),
                }]
            } else {
                self.block(depth + 1)?
            };
            return Ok(leaf(
                at,
                Expression::Lambda(Box::new(Function {
                    at,
                    params,
                    body,
                    expression_body,
                })),
            ));
        }
        let mut left = self.prefix(depth)?;
        loop {
            if self.symbol("(") {
                let args = self.values(")", depth + 1)?;
                let height = left.height.max(height_of(&args)) + 1;
                left = node(at, height, Expression::Call(Box::new(left), args))?;
                continue;
            }
            if self.symbol(".") {
                let name = self.name()?;
                left = node(
                    at,
                    left.height + 1,
                    Expression::Member(Box::new(left), name),
                )?;
                continue;
            }
            if self.symbol("[") {
                let index = self.expression(0, depth + 1)?;
                self.require("]")?;
                left = node(
                    at,
                    left.height.max(index.height) + 1,
                    Expression::Index(Box::new(left), Box::new(index)),
                )?;
                continue;
            }
            let Some((operator, priority, right_assoc)) = precedence(self.current()) else {
                break;
            };
            if priority < minimum {
                break;
            }
            self.step();
            let right = self.expression(priority + u8::from(!right_assoc), depth + 1)?;
            left = node(
                at,
                left.height.max(right.height) + 1,
                Expression::Binary(operator, Box::new(left), Box::new(right)),
            )?;
        }
        if minimum == 0 && self.symbol("?") {
            let yes = self.expression(0, depth + 1)?;
            self.require(":")?;
            let no = self.expression(0, depth + 1)?;
            left = node(
                at,
                left.height.max(yes.height).max(no.height) + 1,
                Expression::Conditional(Box::new(left), Box::new(yes), Box::new(no)),
            )?;
        }
        Ok(left)
    }

    fn prefix(&mut self, depth: usize) -> Result<Expr, Diagnostic> {
        let at = self.at();
        match self.step() {
            Token::Number(value) => Ok(leaf(at, Expression::Number(value))),
            Token::Text(text) => Ok(leaf(at, Expression::Text(text))),
            Token::Name(word) if word == "true" || word == "false" => {
                Ok(leaf(at, Expression::Boolean(word == "true")))
            }
            Token::Name(name) => Ok(leaf(at, Expression::Name(name))),
            Token::Symbol(op @ ("+" | "-" | "!")) => {
                let value = self.expression(9, depth + 1)?;
                node(at, value.height + 1, Expression::Unary(op, Box::new(value)))
            }
            Token::Symbol("(") => {
                let value = self.expression(0, depth + 1)?;
                self.require(")")?;
                Ok(value)
            }
            Token::Symbol("[") => {
                let values = self.values("]", depth + 1)?;
                node(at, height_of(&values) + 1, Expression::List(values))
            }
            Token::Symbol("{") => self.object(depth + 1, at),
            _ => Err(at.error("expected a DSP expression")),
        }
    }

    fn values(&mut self, end: &str, depth: usize) -> Result<Vec<Expr>, Diagnostic> {
        let mut values = Vec::new();
        while !self.symbol(end) {
            values.push(self.expression(0, depth)?);
            if !self.symbol(",") {
                self.require(end)?;
                break;
            }
        }
        Ok(values)
    }

    fn object(&mut self, depth: usize, at: Position) -> Result<Expr, Diagnostic> {
        let mut properties = Vec::new();
        let mut height = 0;
        while !self.symbol("}") {
            let key_location = self.at();
            let property = if self.symbol("...") {
                let value = self.expression(0, depth)?;
                height = height.max(value.height);
                Property::Spread(value)
            } else {
                let name = match self.step() {
                    Token::Name(name) | Token::Text(name) => name,
                    _ => return Err(key_location.error("expected a named object member")),
                };
                if self.symbol(":") && !self.word("function") {
                    let value = self.expression(0, depth)?;
                    height = height.max(value.height);
                    Property::Field(key_location, name, value)
                } else {
                    Property::Method(key_location, name, self.method(key_location, depth)?)
                }
            };
            properties.push(property);
            if !self.symbol(",") {
                self.require("}")?;
                break;
            }
        }
        node(at, height + 1, Expression::Object(properties))
    }
}

fn leaf(at: Position, kind: Expression) -> Expr {
    Expr {
        at,
        height: 1,
        kind,
    }
}

fn node(at: Position, height: usize, kind: Expression) -> Result<Expr, Diagnostic> {
    check_depth(height, at)?;
    Ok(Expr { at, height, kind })
}

fn height_of(values: &[Expr]) -> usize {
    values.iter().map(|value| value.height).max().unwrap_or(0)
}

fn check_depth(depth: usize, at: Position) -> Result<(), Diagnostic> {
    if depth > MAX_DEPTH {
        return Err(at.error("DSP syntax is nested too deeply"));
    }
    Ok(())
}

fn precedence(token: &Token) -> Option<(&'static str, u8, bool)> {
    let Token::Symbol(op) = token else {
        return None;
    };
    let priority = match *op {
        "||" => 1,
        "&&" => 2,
        "==" | "!=" | "===" | "!==" => 3,
        "<" | "<=" | ">" | ">=" => 4,
        "+" | "-" => 5,
        "*" | "/" | "%" => 6,
        "**" => 7,
        _ => return None,
    };
    Some((op, priority, *op == "**"))
}
