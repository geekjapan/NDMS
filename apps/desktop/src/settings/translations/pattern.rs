// SPDX-License-Identifier: AGPL-3.0-only
// Composite formats adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use super::{Language, Pack, Translation};
use std::fmt::Write;

const MAX_OUTPUT: usize = 64 * 1024;

pub(super) fn indices(text: &str) -> Option<u16> {
    parse(text, None).map(|(indices, _)| indices)
}

#[derive(Clone, Copy)]
enum Arguments<'a> {
    Text(&'a [&'a str]),
    Count(usize),
}

fn parse(mut text: &str, args: Option<Arguments<'_>>) -> Option<(u16, String)> {
    let mut used = 0;
    let mut output = String::new();
    while let Some(at) = text.find(['{', '}']) {
        if args.is_some() {
            output.push_str(&text[..at]);
        }
        text = &text[at..];
        if text.starts_with("{{") || text.starts_with("}}") {
            if args.is_some() {
                output.push_str(&text[..1]);
            }
            text = &text[2..];
            continue;
        }
        let (field, rest) = text.strip_prefix('{')?.split_once('}')?;
        text = rest;
        let (field, format) = field.split_once(':').unwrap_or((field, ""));
        let (index, width) = field.split_once(',').unwrap_or((field, "0"));
        let index = index.trim_end();
        if !index.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let index = index.parse::<usize>().ok().filter(|&n| n <= 9)?;
        used |= 1 << index;
        let width = width
            .trim()
            .parse::<i16>()
            .ok()
            .filter(|n| (-256..=256).contains(n))?;
        let decimals = match format {
            "" | "0" => 0,
            f => {
                let digits = f.strip_prefix("0.")?;
                if !(1..=9).contains(&digits.len()) || !digits.bytes().all(|b| b == b'0') {
                    return None;
                }
                digits.len()
            }
        };
        if let Some(args) = args {
            let number;
            let value = match args {
                Arguments::Text(values) => *values.get(index)?,
                Arguments::Count(n) if index == 0 => {
                    number = if decimals == 0 {
                        n.to_string()
                    } else {
                        format!("{n}.{}", "0".repeat(decimals))
                    };
                    &number
                }
                Arguments::Count(_) => return None,
            };
            if output.len().checked_add(value.len())? > MAX_OUTPUT {
                return None;
            }
            let pad = usize::from(width.unsigned_abs());
            if width < 0 {
                write!(output, "{value:<pad$}").ok()?;
            } else {
                write!(output, "{value:>pad$}").ok()?;
            }
        }
    }
    if args.is_some() {
        if output.len().checked_add(text.len())? > MAX_OUTPUT {
            return None;
        }
        output.push_str(text);
    }
    Some((used, output))
}

impl Translation {
    pub(crate) fn format(&self, english: &str, args: &[&str]) -> String {
        render(english, self.text(english), Arguments::Text(args))
    }

    pub(crate) fn count(&self, english: &str, one: &str, n: usize) -> String {
        counted(
            self.pack.as_ref(),
            |label| self.text(label),
            [english, one],
            n,
        )
    }
}

impl Language {
    pub(crate) fn format(self, english: &str, args: &[&str]) -> String {
        render(english, self.text(english), Arguments::Text(args))
    }

    pub(crate) fn count(self, english: &str, one: &str, n: usize) -> String {
        counted(
            super::running().1,
            |label| self.text(label),
            [english, one],
            n,
        )
    }
}

fn counted<'a>(
    pack: Option<&'a Pack>,
    text: impl Fn(&'a str) -> &'a str,
    [english, one]: [&'a str; 2],
    n: usize,
) -> String {
    let fallback = if n == 1 { one } else { english };
    let translated = match pack {
        Some(pack) if pack.0.labels.contains_key(english) => (n == 1
            || n == 0 && pack.0.zero_is_one)
            .then(|| pack.0.singular.get(english))
            .flatten()
            .map_or_else(|| text(english), String::as_str),
        _ => text(fallback),
    };
    render(fallback, translated, Arguments::Count(n))
}

fn render(english: &str, translated: &str, args: Arguments<'_>) -> String {
    parse(translated, Some(args))
        .or_else(|| parse(english, Some(args)))
        .map_or_else(|| english.to_owned(), |(_, s)| s)
}
