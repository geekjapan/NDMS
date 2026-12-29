// SPDX-License-Identifier: AGPL-3.0-only
// Inline formatting from Nota MarkdownView.cs at ea4778c2. See AUTHORS.

use eframe::egui::{self, FontId, Stroke, TextFormat, Ui};

use super::{link, reference_url};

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

fn split_unescaped<'a>(text: &'a str, marker: &str) -> Option<(&'a str, &'a str)> {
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
    let mut line = line.trim().strip_prefix('|').unwrap_or(line);
    std::iter::from_fn(move || {
        if line.is_empty() {
            return None;
        }
        let (cell, rest) = split_unescaped(line, "|").unwrap_or((line, ""));
        line = rest;
        Some(cell.trim())
    })
}

fn bare_url(text: &str) -> Option<&str> {
    text.strip_prefix("https://")?;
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
    let host = url
        .strip_prefix("https://")?
        .split(['/', '?', '#'])
        .next()?;
    (!host.is_empty() && !host.contains(['@', '\\'])).then_some(url)
}

fn hyperlink<'a>(text: &'a str, before: &str, strike: bool) -> Option<(&'a str, &'a str, &'a str)> {
    if let Some(start) = text.strip_prefix('[').or_else(|| text.strip_prefix("![")) {
        let end = start.find(['[', ']'])?;
        let dest = start[end..].strip_prefix("](")?;
        let (url, rest) = dest.split_once(')')?;
        return Some((&start[..end], url, rest));
    }
    if let Some(start) = text.strip_prefix("<https://") {
        let (_, rest) = start.split_once('>')?;
        let url = &text[1..text.len() - rest.len() - 1];
        return (bare_url(url) == Some(url)).then_some((url, url, rest));
    }
    if !text.starts_with('h')
        || before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '/'))
    {
        return None;
    }
    let url = bare_url(text)?;
    let url = if strike {
        url.trim_end_matches("~~")
    } else {
        url
    };
    Some((url, url, &text[url.len()..]))
}

pub(super) fn inline(ui: &mut Ui, line: &str, mut bold: bool) -> Option<String> {
    let mut target = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let mut job = egui::text::LayoutJob::default();
        let mut italic = false;
        let mut strike = false;
        let mut text = line;
        let code = TextFormat {
            font_id: FontId::monospace(12.0),
            background: ui.visuals().widgets.inactive.bg_fill,
            color: ui.visuals().text_color(),
            ..Default::default()
        };
        while !text.is_empty() {
            let color = if bold {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().text_color()
            };
            let format = TextFormat {
                font_id: FontId::proportional(if bold { 14.0 } else { 13.0 }),
                color,
                italics: italic,
                strikethrough: if strike {
                    Stroke::new(1.0, color)
                } else {
                    Stroke::NONE
                },
                ..Default::default()
            };
            if let Some((literal, rest)) = code_span(text) {
                job.append(literal, 0.0, code.clone());
                text = rest;
            } else if text.starts_with('`') {
                let rest = text.trim_start_matches('`');
                job.append(&text[..text.len() - rest.len()], 0.0, format);
                text = rest;
            } else if let Some(escaped) = text.strip_prefix('\\')
                && escaped
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_punctuation)
            {
                job.append(&escaped[..1], 0.0, format);
                text = &escaped[1..];
            } else if let Some(rest) = text.strip_prefix("**") {
                bold = !bold;
                text = rest;
            } else if let Some(rest) = text.strip_prefix('*') {
                italic = !italic;
                text = rest;
            } else if let Some(rest) = text.strip_prefix("~~")
                && (strike || split_unescaped(rest, "~~").is_some())
            {
                strike = !strike;
                text = rest;
            } else if let Some((label, url, rest)) =
                hyperlink(text, &line[..line.len() - text.len()], strike)
            {
                if text.starts_with('!') || reference_url(url).is_none() {
                    job.append(label, 0.0, format);
                } else {
                    if !job.text.is_empty() {
                        ui.label(std::mem::take(&mut job));
                    }
                    let plain;
                    let label = if label == url {
                        label
                    } else {
                        plain = label.replace("**", "").replace('`', "").replace("~~", "");
                        &plain
                    };
                    if link(ui, label) {
                        target = Some(url.to_owned());
                    }
                }
                text = rest;
            } else if let Some((tag, rest)) = text.strip_prefix('<').and_then(|s| s.split_once('>'))
            {
                text = rest;
                if tag.eq_ignore_ascii_case("kbd")
                    && let Some((key, rest)) = text.split_once("</kbd>")
                {
                    job.append(key, 0.0, code.clone());
                    text = rest;
                } else if let Some((keys, _)) = tag
                    .strip_prefix("Kbd keys=\"")
                    .and_then(|s| s.split_once('"'))
                {
                    job.append(keys, 0.0, code.clone());
                }
            } else {
                let len = text
                    .char_indices()
                    .skip(1)
                    .find(|&(i, c)| {
                        matches!(c, '*' | '`' | '<' | '[' | '!' | '~' | '\\')
                            || (c == 'h' && text[i..].starts_with("https://"))
                    })
                    .map_or(text.len(), |(i, _)| i);
                job.append(&text[..len], 0.0, format);
                text = &text[len..];
            }
        }
        if !job.text.is_empty() {
            ui.label(job);
        }
    });
    target
}
