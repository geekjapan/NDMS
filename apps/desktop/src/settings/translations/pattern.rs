// SPDX-License-Identifier: AGPL-3.0-only
// Composite formats adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use super::Translation;
use std::fmt::Write;

const MAX_OUTPUT: usize = 64 * 1024;

pub(super) fn indices(text: &str) -> Option<u16> {
    parse(text, None).map(|(indices, _)| indices)
}

fn parse(mut text: &str, args: Option<&[&str]>) -> Option<(u16, String)> {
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
            let arg = *args.get(index)?;
            if output.len().checked_add(arg.len())? > MAX_OUTPUT {
                return None;
            }
            let number;
            let value = if decimals != 0
                && let Ok(n) = arg.parse::<f64>()
            {
                number = format!("{n:.decimals$}");
                &number
            } else {
                arg
            };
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
        self.render(english, self.text(english), args)
    }

    pub(super) fn count(&self, english: &str, one: &str, n: usize) -> String {
        let fallback = if n == 1 { one } else { english };
        let translated = match &self.pack {
            Some(pack) if pack.0.labels.contains_key(english) => {
                if (n == 1 || n == 0 && pack.0.zero_is_one)
                    && let Some(single) = pack.0.singular.get(english)
                {
                    single
                } else {
                    self.text(english)
                }
            }
            _ => self.text(fallback),
        };
        self.render(fallback, translated, &[&n.to_string()])
    }

    fn render(&self, english: &str, translated: &str, args: &[&str]) -> String {
        parse(translated, Some(args))
            .or_else(|| parse(english, Some(args)))
            .map_or_else(|| english.to_owned(), |(_, s)| s)
    }
}
