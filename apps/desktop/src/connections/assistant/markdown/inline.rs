// SPDX-License-Identifier: AGPL-3.0-only
// Inline formatting from Nota MarkdownView.cs at ea4778c2. See AUTHORS.

use std::borrow::Cow;

use eframe::egui::{self, FontId, Stroke, TextFormat, Ui};

use super::{followable, link};

fn code_span(text: &str) -> Option<(&str, &str)> {
    let body = text.trim_start_matches('`');
    let ticks = text.len() - body.len();
    if ticks == 0 {
        return None;
    }
    let mut rest = body;
    while let Some(start) = rest.find('`') {
        let end = &rest[start..];
        rest = end.trim_start_matches('`');
        if end.len() - rest.len() == ticks {
            return Some((&body[..body.len() - end.len()], rest));
        }
    }
    None
}

pub(super) fn split_unescaped<'a>(text: &'a str, marker: &str) -> Option<(&'a str, &'a str)> {
    let first = marker.chars().next()?;
    let mut rest = text;
    while let Some(i) = rest.find([first, '`', '\\']) {
        rest = &rest[i..];
        if let Some(next) = rest.strip_prefix(marker) {
            return Some((&text[..text.len() - rest.len()], next));
        }
        rest = if let Some(escaped) = rest.strip_prefix('\\') {
            let mut chars = escaped.chars();
            chars.next();
            chars.as_str()
        } else if let Some((_, next)) = code_span(rest) {
            next
        } else if rest.starts_with('`') {
            rest.trim_start_matches('`')
        } else {
            &rest[first.len_utf8()..]
        };
    }
    None
}

pub(super) fn cells(line: &str) -> impl Iterator<Item = &str> {
    let line = line.trim();
    let mut line = line.strip_prefix('|').unwrap_or(line);
    std::iter::from_fn(move || {
        if line.is_empty() {
            return None;
        }
        let (cell, rest) = split_unescaped(line, "|").unwrap_or((line, ""));
        line = rest;
        Some(cell.trim())
    })
}

/// The web address at the start of `text`, as written. `www.` stands for `https://www.`.
fn bare_url(text: &str) -> Option<&str> {
    let scheme = if text.starts_with("www.") {
        ""
    } else {
        "https://"
    };
    text.strip_prefix(scheme)?;
    let mut depth = 0;
    let end = text
        .find(|c: char| match c {
            '(' => {
                depth += 1;
                false
            }
            ')' if depth > 0 => {
                depth -= 1;
                false
            }
            ')' | ']' | '}' | '>' | '<' | '"' | '\'' | '`' | '*' | '。' | '、' | '，' | '）' => {
                true
            }
            _ => c.is_whitespace() || c.is_control(),
        })
        .unwrap_or(text.len());
    let url = text[..end].trim_end_matches(['.', ',', ':', ';', '!', '?']);
    let host = url.strip_prefix(scheme)?.split(['/', '?', '#']).next()?;
    let named = !scheme.is_empty() || host["www.".len().min(host.len())..].contains('.');
    (named && !host.is_empty() && !host.contains(['@', '\\'])).then_some(url)
}

/// `before` is the character in front of `text`, and `open` the marks still waiting for their
/// pair, which a bare address must not swallow.
fn hyperlink<'a>(
    text: &'a str,
    before: Option<char>,
    open: &[Piece<'_>],
) -> Option<(&'a str, Cow<'a, str>, &'a str)> {
    if let Some(start) = text.strip_prefix('[').or_else(|| text.strip_prefix("![")) {
        let end = start.find(['[', ']'])?;
        let dest = start[end..].strip_prefix("](")?;
        let (url, rest) = dest.split_once(')')?;
        // A picture is a link to it, named by its address when it has no other text.
        let label = if end == 0 && text.starts_with('!') {
            url
        } else {
            &start[..end]
        };
        return Some((label, transcode(url), rest));
    }
    if let Some(start) = text.strip_prefix("<https://") {
        let (_, rest) = start.split_once('>')?;
        let url = &text[1..text.len() - rest.len() - 1];
        return (bare_url(url) == Some(url)).then_some((url, url.into(), rest));
    }
    if !text.starts_with(['h', 'w'])
        || before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '/' | '.' | '@'))
    {
        return None;
    }
    let mut url = bare_url(text)?;
    for (symbol, mark) in [('~', "~~"), ('_', "_")] {
        if open
            .iter()
            .any(|piece| matches!(piece, Piece::Mark(m) if m.symbol == symbol && m.opens))
        {
            url = url.trim_end_matches(mark);
        }
    }
    let target = if url.starts_with("www.") {
        format!("https://{url}").into()
    } else {
        url.into()
    };
    Some((url, target, &text[url.len()..]))
}

/// The marks of Nota's Markdown (MarkdownPipeline.cs 14-18). `^`, `++` and `==` are emphasis too,
/// and one `~` strikes like two (MarkdownView.cs 266-274).
const MARKS: [char; 6] = ['*', '_', '~', '^', '+', '='];

#[derive(Clone, Copy, Default)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
}

/// A run of one of the [MARKS] that may start or end an emphasis.
#[derive(Clone, Copy)]
struct Mark {
    symbol: char,
    /// The marks not used by an emphasis. They read as plain text.
    count: usize,
    opens: bool,
    closes: bool,
}

impl Mark {
    fn new(symbol: char, count: usize, before: Option<char>, after: Option<char>) -> Self {
        let space = |c: Option<char>| c.is_none_or(char::is_whitespace);
        let mark = |c: Option<char>| c.is_some_and(is_punctuation);
        let left = !space(after) && (!mark(after) || space(before) || mark(before));
        let right = !space(before) && (!mark(before) || space(after) || mark(after));
        // An underscore inside a word, as in `file_name`, is part of the word.
        let word = symbol == '_';
        Self {
            symbol,
            count,
            opens: left && (!word || !right || mark(before)),
            closes: right && (!word || !left || mark(after)),
        }
    }

    /// How many marks on each side make one emphasis between `self` and `closer`.
    fn pair(self, closer: Self) -> Option<usize> {
        if !self.opens || !closer.closes || self.symbol != closer.symbol {
            return None;
        }
        let sum = self.count + closer.count;
        if (self.closes || closer.opens)
            && sum.is_multiple_of(3)
            && !(self.count.is_multiple_of(3) && closer.count.is_multiple_of(3))
        {
            return None;
        }
        match (self.symbol, self.count.min(closer.count)) {
            (_, 0) | ('+' | '=', 1) => None,
            (_, 1) | ('^', _) => Some(1),
            _ => Some(2),
        }
    }
}

/// The character that `&amp;`, `&#39;` or `&#x27;` at the start of `text` stands for.
fn entity(text: &str) -> Option<(char, &str)> {
    let (name, rest) = text.strip_prefix('&')?.split_once(';')?;
    let c = if let Some(number) = name.strip_prefix('#') {
        let (digits, radix) = match number.strip_prefix(['x', 'X']) {
            Some(hex) => (hex, 16),
            None => (number, 10),
        };
        if !(1..=7).contains(&digits.len()) || !digits.chars().all(|c| c.is_digit(radix)) {
            return None;
        }
        u32::from_str_radix(digits, radix)
            .ok()
            .and_then(char::from_u32)
            .filter(|c| *c != '\0')
            .unwrap_or(char::REPLACEMENT_CHARACTER)
    } else {
        ENTITIES.iter().find(|(known, _)| *known == name)?.1
    };
    Some((c, rest))
}

/// `text` with its entities replaced.
fn transcode(text: &str) -> Cow<'_, str> {
    let mut done = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        let (c, after) = entity(&rest[at..]).unwrap_or(('&', &rest[at + 1..]));
        done += &rest[..at];
        done.push(c);
        rest = after;
    }
    if done.is_empty() {
        text.into()
    } else {
        (done + rest).into()
    }
}

/// The names that replies use. HTML has over 2,000, and the others stay as they are written.
const ENTITIES: [(&str, char); 36] = [
    ("amp", '&'),
    ("lt", '<'),
    ("gt", '>'),
    ("quot", '"'),
    ("apos", '\''),
    ("nbsp", '\u{a0}'),
    ("ensp", '\u{2002}'),
    ("emsp", '\u{2003}'),
    ("thinsp", '\u{2009}'),
    ("ndash", '–'),
    ("mdash", '—'),
    ("hellip", '…'),
    ("lsquo", '‘'),
    ("rsquo", '’'),
    ("ldquo", '“'),
    ("rdquo", '”'),
    ("laquo", '«'),
    ("raquo", '»'),
    ("bull", '•'),
    ("middot", '·'),
    ("times", '×'),
    ("divide", '÷'),
    ("plusmn", '±'),
    ("deg", '°'),
    ("micro", 'µ'),
    ("le", '≤'),
    ("ge", '≥'),
    ("ne", '≠'),
    ("larr", '←'),
    ("uarr", '↑'),
    ("rarr", '→'),
    ("darr", '↓'),
    ("harr", '↔'),
    ("copy", '©'),
    ("reg", '®'),
    ("trade", '™'),
];

fn is_punctuation(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(c, '\u{2010}'..='\u{2027}' | '\u{3001}'..='\u{3003}' | '\u{3008}'..='\u{3011}')
        || matches!(
            c,
            '（' | '）' | '，' | '．' | '：' | '；' | '！' | '？' | '「' | '」'
        )
}

enum Piece<'a> {
    Text(&'a str),
    Char(char),
    Code(&'a str),
    Link {
        label: &'a str,
        target: Cow<'a, str>,
    },
    Mark(Mark),
}

/// Longer runs of prose than any reply has. Past it, marks stay as they are written.
const MAX_MARKS: usize = 512;

fn pieces(line: &str) -> Vec<(Piece<'_>, Style)> {
    let mut pieces = Vec::new();
    let mut marks = 0;
    let mut text = line;
    while !text.is_empty() {
        let before = line[..line.len() - text.len()].chars().next_back();
        let first = text.chars().next().expect("text is not empty");
        if let Some((literal, rest)) = code_span(text) {
            pieces.push(Piece::Code(literal));
            text = rest;
        } else if first == '`' {
            let rest = text.trim_start_matches('`');
            pieces.push(Piece::Text(&text[..text.len() - rest.len()]));
            text = rest;
        } else if let Some(escaped) = text.strip_prefix('\\')
            && escaped
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_punctuation)
        {
            pieces.push(Piece::Text(&escaped[..1]));
            text = &escaped[1..];
        } else if let Some((c, rest)) = entity(text) {
            pieces.push(Piece::Char(c));
            text = rest;
        } else if MARKS.contains(&first) {
            let rest = text.trim_start_matches(first);
            let count = text.len() - rest.len();
            marks += 1;
            pieces.push(if marks > MAX_MARKS {
                Piece::Text(&text[..count])
            } else {
                Piece::Mark(Mark::new(first, count, before, rest.chars().next()))
            });
            text = rest;
        } else if let Some((label, target, rest)) = hyperlink(text, before, &pieces) {
            pieces.push(if !followable(&target) {
                Piece::Text(label)
            } else {
                Piece::Link { label, target }
            });
            text = rest;
        } else if let Some((tag, rest)) = text.strip_prefix('<').and_then(|s| s.split_once('>')) {
            text = rest;
            if tag.eq_ignore_ascii_case("kbd")
                && let Some((key, rest)) = text.split_once("</kbd>")
            {
                pieces.push(Piece::Code(key));
                text = rest;
            } else if let Some((keys, _)) = tag
                .strip_prefix("Kbd keys=\"")
                .and_then(|s| s.split_once('"'))
            {
                pieces.push(Piece::Code(keys));
            }
        } else {
            let len = text
                .char_indices()
                .skip(1)
                .find(|&(i, c)| {
                    matches!(c, '`' | '<' | '[' | '!' | '&' | '\\')
                        || MARKS.contains(&c)
                        || (c == 'h' && text[i..].starts_with("https://"))
                        || (c == 'w' && text[i..].starts_with("www."))
                })
                .map_or(text.len(), |(i, _)| i);
            pieces.push(Piece::Text(&text[..len]));
            text = &text[len..];
        }
    }
    emphasize(pieces)
}

/// Pairs the marks the way CommonMark does and styles the pieces between each pair.
fn emphasize(pieces: Vec<Piece<'_>>) -> Vec<(Piece<'_>, Style)> {
    let mut pieces: Vec<_> = pieces
        .into_iter()
        .map(|piece| (piece, Style::default()))
        .collect();
    let mut open: Vec<usize> = Vec::new();
    for at in 0..pieces.len() {
        let Piece::Mark(mut closer) = pieces[at].0 else {
            continue;
        };
        while closer.count > 0
            && let Some((depth, opener, used)) =
                open.iter().enumerate().rev().find_map(|(depth, &from)| {
                    let Piece::Mark(opener) = pieces[from].0 else {
                        return None;
                    };
                    Some((depth, opener, opener.pair(closer)?))
                })
        {
            let from = open[depth];
            for (_, style) in &mut pieces[from + 1..at] {
                match (closer.symbol, used) {
                    ('~', _) => style.strike = true,
                    (_, 2) => style.bold = true,
                    _ => style.italic = true,
                }
            }
            let left = opener.count - used;
            pieces[from].0 = Piece::Mark(Mark {
                count: left,
                ..opener
            });
            open.truncate(depth + usize::from(left > 0));
            closer.count -= used;
        }
        pieces[at].0 = Piece::Mark(closer);
        if closer.opens && closer.count > 0 {
            open.push(at);
        }
    }
    pieces.retain(|(piece, _)| !matches!(piece, Piece::Mark(Mark { count: 0, .. })));
    pieces
}

fn plain(text: &str) -> String {
    pieces(text)
        .into_iter()
        .map(|(piece, _)| match piece {
            Piece::Text(text) | Piece::Code(text) => text.into(),
            Piece::Char(c) => c.into(),
            Piece::Link { label, .. } => label.into(),
            Piece::Mark(mark) => mark.symbol.to_string().repeat(mark.count),
        })
        .collect()
}

#[cfg(test)]
pub(super) fn targets(text: &str) -> Vec<String> {
    pieces(text)
        .into_iter()
        .filter_map(|(piece, _)| match piece {
            Piece::Link { target, .. } => Some(target.into_owned()),
            _ => None,
        })
        .collect()
}

pub(super) fn inline(ui: &mut Ui, line: &str, strong: bool) -> Option<String> {
    let mut target = None;
    // A wrapped row starts as high as a button, which would set the text below its list marker.
    let button = std::mem::take(&mut ui.spacing_mut().interact_size.y);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let mut job = egui::text::LayoutJob::default();
        let code = TextFormat {
            font_id: FontId::monospace(12.0),
            background: ui.visuals().widgets.inactive.bg_fill,
            color: ui.visuals().text_color(),
            ..Default::default()
        };
        for (piece, style) in pieces(line) {
            let bold = strong || style.bold;
            let color = if bold {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().text_color()
            };
            let format = TextFormat {
                font_id: FontId::proportional(if bold { 14.0 } else { 13.0 }),
                color,
                italics: style.italic,
                strikethrough: if style.strike {
                    Stroke::new(1.0, color)
                } else {
                    Stroke::NONE
                },
                ..Default::default()
            };
            match piece {
                Piece::Text(text) => job.append(text, 0.0, format),
                Piece::Char(c) => job.append(c.encode_utf8(&mut [0; 4]), 0.0, format),
                Piece::Code(text) => job.append(text, 0.0, code.clone()),
                Piece::Mark(mark) => {
                    job.append(&mark.symbol.to_string().repeat(mark.count), 0.0, format);
                }
                Piece::Link {
                    label,
                    target: destination,
                } => {
                    if !job.text.is_empty() {
                        ui.label(std::mem::take(&mut job));
                    }
                    let label = if destination.ends_with(label) {
                        label.into()
                    } else {
                        plain(label)
                    };
                    if link(ui, &label) {
                        target = Some(destination.into_owned());
                    }
                }
            }
        }
        if !job.text.is_empty() {
            ui.label(job);
        }
    });
    ui.spacing_mut().interact_size.y = button;
    target
}
