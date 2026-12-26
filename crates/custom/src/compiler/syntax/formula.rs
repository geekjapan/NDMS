// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DevicePatchCompiler.Formula.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::{HashMap, HashSet};

use super::{Diagnostic, Expression, Located, Parser, Statement, Stmt, Token, lex};

pub struct LoweredFormula {
    pub body: String,
    pub state: Vec<(usize, String, String)>,
    pub edits: Vec<FormulaEdit>,
}

pub struct FormulaEdit {
    pub line: usize,
    pub column: usize,
    pub original: usize,
    pub lowered: usize,
}

/// Parses formula statements before substituting the graph's scoped names and signal values.
pub fn lower_formula(
    source: &str,
    prefix: &str,
    inputs: &[(&str, &str)],
    outputs: &[String],
) -> Result<LoweredFormula, Diagnostic> {
    let mut parser = Parser {
        tokens: lex(source)?,
        index: 0,
    };
    for token in &parser.tokens {
        if let Token::Name(name) = &token.token
            && (name.starts_with('$') || name == "send")
        {
            return Err(token.at.error("This name is unavailable in a formula"));
        }
    }
    let mut bindings: HashMap<_, _> = inputs
        .iter()
        .map(|&(name, value)| (name, format!("({value})")))
        .collect();
    bindings.extend(
        outputs
            .iter()
            .map(|name| (name.as_str(), format!("{prefix}{name}"))),
    );
    let inlet_names: HashSet<_> = inputs.iter().map(|(name, _)| *name).collect();
    let port_names: HashSet<_> = bindings.keys().copied().collect();
    let mut statements = Vec::new();
    while parser.current() != &Token::End {
        let start = parser.index;
        let statement = parser.statement(0)?;
        statements.push((start, parser.index, statement));
    }

    let mut local_names = HashSet::new();
    for (_, _, statement) in &statements {
        check_statement(statement, &port_names, &inlet_names, &mut local_names)?;
    }
    bindings.extend(
        local_names
            .into_iter()
            .map(|name| (name, format!("{prefix}{name}"))),
    );

    let mut lifted = Vec::new();
    let mut body = String::new();
    let mut edits = Vec::new();
    let mut used = 0;
    for (start, end, statement) in &statements {
        let Statement::Local(name, true, initial) = &statement.kind else {
            continue;
        };
        let tokens = &parser.tokens[*start..*end];
        let first = tokens[0].offset;
        let last = parser.tokens[*end].offset;
        body.push_str(&rewrite(
            source,
            &parser.tokens,
            used,
            first,
            &bindings,
            &mut edits,
        ));
        body.extend(
            source[first..last]
                .chars()
                .map(|ch| if ch == '\n' { ch } else { ' ' }),
        );
        used = last;
        let initial = if initial.is_some() {
            let equals = start + 2;
            let last_token = &parser.tokens[end - 1];
            let expression_end = if last_token.token == Token::Symbol(";") {
                last_token.offset
            } else {
                last
            };
            rewrite(
                source,
                &parser.tokens,
                parser.tokens[equals + 1].offset,
                expression_end,
                &bindings,
                &mut Vec::new(),
            )
        } else {
            "0".into()
        };
        lifted.push((statement.at.line, bindings[name.as_str()].clone(), initial));
    }
    body.push_str(&rewrite(
        source,
        &parser.tokens,
        used,
        source.len(),
        &bindings,
        &mut edits,
    ));
    Ok(LoweredFormula {
        body,
        state: lifted,
        edits,
    })
}

fn check_statement<'a>(
    statement: &'a Stmt,
    ports: &HashSet<&str>,
    inlets: &HashSet<&str>,
    locals: &mut HashSet<&'a str>,
) -> Result<(), Diagnostic> {
    let mut declare = |name: &'a str| {
        if ports.contains(name) {
            Err(statement
                .at
                .error(format!("{name:?} is a box port, not a local variable")))
        } else {
            locals.insert(name);
            Ok(())
        }
    };
    match &statement.kind {
        Statement::Block(statements) => {
            for statement in statements {
                check_statement(statement, ports, inlets, locals)?;
            }
        }
        Statement::Local(name, _, _) => declare(name)?,
        Statement::Destructure(names, _) => {
            for name in names {
                declare(name)?;
            }
        }
        Statement::If(_, yes, no) => {
            check_statement(yes, ports, inlets, locals)?;
            if let Some(no) = no {
                check_statement(no, ports, inlets, locals)?;
            }
        }
        Statement::For { counter, body, .. } => {
            declare(counter)?;
            check_statement(body, ports, inlets, locals)?;
        }
        Statement::Assign(target, _, _) => {
            if let Expression::Name(name) = &target.kind
                && inlets.contains(name.as_str())
            {
                return Err(target.at.error(format!("{name:?} is a read-only input")));
            }
        }
        Statement::Return(_) => {
            return Err(statement
                .at
                .error("Assign formula outputs instead of returning a value"));
        }
        Statement::Effect(_) | Statement::Empty => {}
    }
    Ok(())
}

fn rewrite(
    source: &str,
    tokens: &[Located],
    start: usize,
    end: usize,
    bindings: &HashMap<&str, String>,
    edits: &mut Vec<FormulaEdit>,
) -> String {
    let mut result = String::new();
    let mut copied = start;
    let first = tokens.partition_point(|token| token.offset < start);
    for (index, token) in tokens
        .iter()
        .enumerate()
        .skip(first)
        .take_while(|(_, token)| token.offset < end)
    {
        if let Token::Name(name) = &token.token
            && !index
                .checked_sub(1)
                .is_some_and(|previous| tokens[previous].token == Token::Symbol("."))
            && let Some(replacement) = bindings.get(name.as_str())
        {
            result.push_str(&source[copied..token.offset]);
            result.push_str(replacement);
            edits.push(FormulaEdit {
                line: token.at.line,
                column: token.at.column,
                original: name.len(),
                lowered: replacement.encode_utf16().count(),
            });
            copied = token.offset + name.len();
        }
    }
    result.push_str(&source[copied..end]);
    result
}
