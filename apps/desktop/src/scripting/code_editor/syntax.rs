// SPDX-License-Identifier: AGPL-3.0-only
// Syntax weights follow Nota DAW at ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::{borrow::Cow, ops::Range};

use eframe::egui::{
    Color32, FontFamily, FontId, TextStyle, Ui,
    text::{LayoutJob, TextFormat},
};

use crate::theme;

pub(super) struct EditorFonts {
    pub regular: FontId,
    semibold: FontId,
}

impl EditorFonts {
    pub(super) fn resolve(ui: &Ui) -> Self {
        let mono = TextStyle::Monospace.resolve(ui.style());
        ui.fonts(|fonts| {
            let resolve = |name: &'static str| {
                let family = FontFamily::Name(name.into());
                if fonts.definitions().families.contains_key(&family) {
                    FontId::new(mono.size, family)
                } else {
                    mono.clone()
                }
            };
            Self {
                regular: resolve(theme::SCRIPT_REGULAR),
                semibold: resolve(theme::SCRIPT_SEMIBOLD),
            }
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ink {
    Plain,
    Comment,
    String,
    Number,
    Keyword,
    Nota,
}

impl Ink {
    fn color(self, dark: bool) -> Color32 {
        match (self, dark) {
            (Self::Plain, _) => Color32::PLACEHOLDER,
            (Self::Comment, true) => theme::SUBTLE,
            (Self::String, true) => Color32::from_rgb(123, 196, 186),
            (Self::Number, true) => theme::AMBER,
            (Self::Keyword, true) => Color32::from_rgb(222, 153, 175),
            (Self::Nota, true) => theme::SOLO,
            (Self::Comment, false) => Color32::from_rgb(97, 102, 110),
            (Self::String, false) => Color32::from_rgb(40, 112, 106),
            (Self::Number, false) => Color32::from_rgb(150, 75, 22),
            (Self::Keyword, false) => Color32::from_rgb(153, 63, 91),
            (Self::Nota, false) => Color32::from_rgb(54, 95, 148),
        }
    }
}

pub(super) fn job(
    fonts: &EditorFonts,
    dark: bool,
    source: &str,
    range: Range<usize>,
    display: impl Fn(&str) -> Cow<'_, str>,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mut append = |start: usize, end: usize, ink: Ink| {
        let start = start.max(range.start);
        let end = end.min(range.end);
        if start < end {
            let font = match ink {
                Ink::Keyword | Ink::Nota => &fonts.semibold,
                _ => &fonts.regular,
            };
            let format = TextFormat::simple(font.clone(), ink.color(dark));
            job.append(&display(&source[start..end]), 0.0, format);
        }
    };

    // Scan from the beginning so a review page can start inside a multiline token.
    let mut plain_start = 0;
    let mut offset = 0;
    while offset < range.end {
        let (len, ink) = token(&source[offset..]);
        if ink != Ink::Plain {
            append(plain_start, offset, Ink::Plain);
            append(offset, offset + len, ink);
            plain_start = offset + len;
        }
        offset += len;
    }
    append(plain_start, offset, Ink::Plain);
    job
}

// shortcut: this matches the editor's lexical styling without parsing expressions, upgrade if
// regex literals or template substitutions need their own highlighting.
fn token(source: &str) -> (usize, Ink) {
    let first = source.chars().next().unwrap();
    if source.starts_with("//") {
        return (
            source.find(is_line_break).unwrap_or(source.len()),
            Ink::Comment,
        );
    }
    if let Some(comment) = source.strip_prefix("/*") {
        return (
            comment.find("*/").map_or(source.len(), |end| end + 4),
            Ink::Comment,
        );
    }
    if matches!(first, '"' | '\'' | '`') {
        return (string_len(source, first), Ink::String);
    }
    if first.is_ascii_digit()
        || (first == '.' && source.as_bytes().get(1).is_some_and(u8::is_ascii_digit))
    {
        let end = number_len(source);
        let suffix = &source[end..];
        if suffix.starts_with(is_identifier) {
            return (end + identifier_len(suffix), Ink::Plain);
        }
        return (end, Ink::Number);
    }
    if !is_identifier(first) {
        return (first.len_utf8(), Ink::Plain);
    }
    let len = identifier_len(source);
    match &source[..len] {
        "nota" => {
            if let Some(member) = source[len..].strip_prefix('.')
                && member.starts_with(|ch: char| is_identifier(ch) && !ch.is_ascii_digit())
            {
                return (len + 1 + identifier_len(member), Ink::Nota);
            }
            (len, Ink::Plain)
        }
        "const" | "let" | "var" | "function" | "return" | "if" | "else" | "for" | "while"
        | "do" | "of" | "in" | "new" | "throw" | "try" | "catch" | "finally" | "break"
        | "continue" | "switch" | "case" | "default" | "export" | "true" | "false" | "null"
        | "undefined" | "typeof" | "this" => (len, Ink::Keyword),
        _ => (len, Ink::Plain),
    }
}

fn is_identifier(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$') || (!ch.is_ascii() && !ch.is_whitespace())
}

fn identifier_len(source: &str) -> usize {
    source.find(|ch| !is_identifier(ch)).unwrap_or(source.len())
}

fn is_line_break(ch: char) -> bool {
    matches!(ch, '\r' | '\n' | '\u{2028}' | '\u{2029}')
}

fn string_len(source: &str, quote: char) -> usize {
    let mut chars = source.char_indices().skip(1).peekable();
    while let Some((offset, ch)) = chars.next() {
        match ch {
            '\\' if chars.next().is_some_and(|(_, next)| next == '\r') => {
                chars.next_if(|&(_, next)| next == '\n');
            }
            ch if ch == quote => return offset + 1,
            ch if quote != '`' && matches!(ch, '\r' | '\n') => return offset,
            _ => {}
        }
    }
    source.len()
}

fn number_len(source: &str) -> usize {
    let digits = |text: &str, radix| {
        text.find(|ch: char| !ch.is_digit(radix))
            .unwrap_or(text.len())
    };
    if let [b'0', prefix, ..] = source.as_bytes() {
        let radix = match prefix {
            b'x' | b'X' => 16,
            b'o' | b'O' => 8,
            b'b' | b'B' => 2,
            _ => 0,
        };
        if radix > 0 {
            let end = digits(&source[2..], radix);
            if end > 0 {
                return end + 2;
            }
        }
    }
    let mut end = digits(source, 10);
    if let Some(fraction) = source[end..].strip_prefix('.') {
        end += 1 + digits(fraction, 10);
    }
    if let Some(exponent) = source[end..].strip_prefix(['e', 'E']) {
        let magnitude = exponent.strip_prefix(['-', '+']).unwrap_or(exponent);
        let len = digits(magnitude, 10);
        if len > 0 {
            end += 1 + (exponent.len() - magnitude.len()) + len;
        }
    }
    end
}
