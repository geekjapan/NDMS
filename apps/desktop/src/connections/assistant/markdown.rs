// SPDX-License-Identifier: AGPL-3.0-only
// Assistant replies and manual rendering from Nota ea4778c2. See AUTHORS.

use crate::settings::loc;
use std::borrow::Cow;

use eframe::egui::{self, OpenUrl, RichText, ScrollArea, Ui};

use crate::{theme, workspace_ui::documentation::reference_url};

mod inline;
use inline::{cells, inline, split_unescaped};

/// Draws an answer with its copy button. Pages open in the browser; the link to a walkthrough
/// is returned.
pub(super) fn reply(ui: &mut Ui, answer: &str) -> Option<String> {
    let mut target = show(ui, answer);
    if let Some(url) = target.as_deref().and_then(reference_url) {
        ui.ctx().open_url(OpenUrl::same_tab(url));
        target = None;
    }
    if ui
        .add(theme::quiet_button(loc("Copy reply")))
        .on_hover_text(crate::settings::loc("Copy the original Markdown"))
        .clicked()
    {
        ui.ctx().copy_text(answer.to_owned());
    }
    target
}

fn followable(target: &str) -> bool {
    target.starts_with(super::manual::SHOW_ME) || reference_url(target).is_some()
}

pub(super) fn show(ui: &mut Ui, markdown: &str) -> Option<String> {
    let lines: Vec<_> = markdown.lines().map(expand_indent).collect();
    let lines: Vec<_> = lines.iter().map(AsRef::as_ref).collect();
    blocks(ui, &lines, 0)
}

/// Deeper lists and quotes than this read as plain lines.
const MAX_DEPTH: usize = 12;

fn blocks(ui: &mut Ui, lines: &[&str], depth: usize) -> Option<String> {
    let mut at = 0;
    let mut target = None;
    while let Some(&line) = lines.get(at) {
        if indent(line) >= CODE_INDENT && !line.trim().is_empty() {
            let end = run(lines, at, |line| {
                indent(line) >= CODE_INDENT || line.trim().is_empty()
            });
            let code: Vec<_> = lines[at..end]
                .iter()
                .map(|line| line.get(CODE_INDENT..).unwrap_or_default())
                .collect();
            show_code(ui, code.join("\n").trim_end());
            at = end;
            continue;
        }
        let line = line.trim();
        if line.is_empty() {
            at += 1;
        } else if let Some(fence) = fence(line) {
            let end = run(lines, at + 1, |line| {
                !line
                    .trim()
                    .strip_prefix(fence)
                    .is_some_and(|rest| rest.bytes().all(|b| b == fence.as_bytes()[0]))
            });
            show_code(ui, &lines[at + 1..end].join("\n"));
            at = end + 1;
        } else if is_rule(line) {
            ui.separator();
            at += 1;
        } else if line.starts_with('>') && depth < MAX_DEPTH {
            let end = run(lines, at, |line| line.trim_start().starts_with('>'));
            let quote: Vec<_> = lines[at..end]
                .iter()
                .map(|line| {
                    let line = &line.trim_start()[1..];
                    line.strip_prefix(' ').unwrap_or(line)
                })
                .collect();
            let label = match quote[0].trim() {
                "[!NOTE]" => "Note",
                "[!TIP]" => "Tip",
                "[!IMPORTANT]" => "Important",
                "[!WARNING]" | "[!CAUTION]" => "Caution",
                "[!DANGER]" => "Danger",
                _ => "",
            };
            theme::panel(theme::WELL, 8, 6).show(ui, |ui| {
                if !label.is_empty() {
                    ui.label(theme::strong(label, 13.0));
                }
                let body = &quote[usize::from(!label.is_empty())..];
                target = blocks(ui, body, depth + 1).or(target.take());
            });
            at = end;
        } else if let Some(first) = Marker::parse(lines[at]).filter(|_| depth < MAX_DEPTH) {
            let mut number = first.number;
            while let Some(marker) = lines.get(at).and_then(|line| Marker::parse(line))
                && marker.symbol == first.symbol
            {
                let (item, end) = marker.item(lines, at);
                ui.horizontal_top(|ui| {
                    ui.label(theme::secondary(match &mut number {
                        Some(number) => {
                            let label = format!("{number}.");
                            *number += 1;
                            label
                        }
                        None => "•".into(),
                    }));
                    ui.vertical(|ui| {
                        target = blocks(ui, &item, depth + 1).or(target.take());
                    });
                });
                at = end;
            }
        } else if is_table(lines, at) {
            let end = run(lines, at + 2, has_pipe);
            let rows = std::iter::once(line).chain(lines[at + 2..end].iter().copied());
            target = show_table(ui, rows, cells(line).count()).or(target);
            at = end;
        } else if line.starts_with('#') {
            let heading = line.trim_start_matches('#').trim_start();
            target = inline(ui, heading, true).or(target);
            at += 1;
        } else {
            let end = (at + 1..lines.len())
                .find(|&next| underlines(lines[next]) || !continues_paragraph(lines, next))
                .unwrap_or(lines.len());
            let heading = lines.get(end).is_some_and(|line| underlines(line));
            target = inline(ui, &paragraph(&lines[at..end]), heading).or(target);
            at = end + usize::from(heading);
        }
    }
    target
}

const CODE_INDENT: usize = 4;

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Writes the tabs before the text as spaces, so every indent counts the same way.
fn expand_indent(line: &str) -> Cow<'_, str> {
    let text = line.trim_start_matches([' ', '\t']);
    let lead = &line[..line.len() - text.len()];
    if !lead.contains('\t') {
        return line.into();
    }
    let width = lead.bytes().fold(0, |width, byte| match byte {
        b'\t' => (width / CODE_INDENT + 1) * CODE_INDENT,
        _ => width + 1,
    });
    format!("{:width$}{text}", "").into()
}

/// The end of the lines from `at` that all pass `keep`.
fn run(lines: &[&str], at: usize, keep: impl Fn(&str) -> bool) -> usize {
    lines[at..]
        .iter()
        .position(|line| !keep(line))
        .map_or(lines.len(), |count| at + count)
}

/// The start of a list item: `-`, `*`, `+`, `1.` or `1)`.
struct Marker {
    symbol: char,
    number: Option<u32>,
    /// Columns before the item's own text. Lines indented this far belong to the item.
    content: usize,
}

impl Marker {
    fn parse(line: &str) -> Option<Self> {
        let lead = indent(line);
        let text = &line[lead..];
        if lead >= CODE_INDENT || is_rule(text) {
            return None;
        }
        let digits = text.len() - text.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let symbol = text[digits..].chars().next()?;
        let number = match (digits, symbol) {
            (0, '-' | '*' | '+') => None,
            (1..=9, '.' | ')') => Some(text[..digits].parse().ok()?),
            _ => return None,
        };
        let rest = &text[digits + 1..];
        let gap = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        if gap == 0 && !rest.is_empty() {
            return None;
        }
        // A wide gap is an indented code block inside the item.
        let gap = if rest.trim().is_empty() || gap > CODE_INDENT {
            1
        } else {
            gap
        };
        Some(Self {
            symbol,
            number,
            content: lead + digits + 1 + gap,
        })
    }

    /// The item's lines without the marker and its indent, and where the next block starts.
    fn item<'a>(&self, lines: &[&'a str], at: usize) -> (Vec<&'a str>, usize) {
        let mut item = vec![lines[at].get(self.content..).unwrap_or_default()];
        let mut end = at + 1;
        let mut code = fence(item[0].trim()).is_some();
        for (next, line) in lines.iter().enumerate().skip(at + 1) {
            if line.trim().is_empty() {
                item.push("");
                continue;
            }
            if indent(line) >= self.content {
                item.push(&line[self.content..]);
            } else if end == next
                && !code
                && continues_paragraph(lines, next)
                && !underlines(line)
                && Self::parse(line).is_none()
            {
                item.push(line.trim_start());
            } else {
                break;
            }
            code ^= fence(line.trim()).is_some();
            end = next + 1;
        }
        item.truncate(end - at);
        (item, end)
    }
}

/// The lines of a paragraph as one text. A line that ends in two spaces or a backslash breaks.
fn paragraph(lines: &[&str]) -> String {
    let mut text = String::new();
    for (at, line) in lines.iter().enumerate() {
        let words = line.trim();
        if at + 1 == lines.len() {
            text += words;
        } else if (words.len() - words.trim_end_matches('\\').len()) % 2 == 1 {
            text += &words[..words.len() - 1];
            text.push('\n');
        } else {
            text += words;
            text.push(if line.ends_with("  ") { '\n' } else { ' ' });
        }
    }
    text
}

/// Whether `line` makes a heading of the paragraph above it.
fn underlines(line: &str) -> bool {
    let marks = line.trim();
    indent(line) < CODE_INDENT
        && !marks.is_empty()
        && (marks.bytes().all(|b| b == b'=') || marks.bytes().all(|b| b == b'-'))
}

fn continues_paragraph(lines: &[&str], at: usize) -> bool {
    let line = lines[at].trim();
    !line.is_empty()
        && !line.starts_with(['#', '>'])
        && fence(line).is_none()
        && !is_rule(line)
        && !is_table(lines, at)
        // Text such as "1986. A good year" goes on, as in CommonMark.
        && Marker::parse(lines[at])
            .is_none_or(|marker| marker.number.is_some_and(|number| number != 1))
}

fn is_rule(line: &str) -> bool {
    let mut marks = line.chars().filter(|c| !c.is_whitespace());
    let Some(first @ ('-' | '*' | '_')) = marks.next() else {
        return false;
    };
    let mut count = 1;
    marks.all(|mark| {
        count += 1;
        mark == first
    }) && count >= 3
}

fn has_pipe(line: &str) -> bool {
    split_unescaped(line, "|").is_some()
}

fn is_table(lines: &[&str], at: usize) -> bool {
    let Some(separator) = lines.get(at + 1) else {
        return false;
    };
    has_pipe(lines[at])
        && has_pipe(separator)
        && cells(separator).count() == cells(lines[at]).count()
        && cells(separator).all(|cell| {
            let dashes = cell.strip_prefix(':').unwrap_or(cell);
            let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
            !dashes.is_empty() && dashes.bytes().all(|byte| byte == b'-')
        })
}

fn show_table<'a>(
    ui: &mut Ui,
    rows: impl Iterator<Item = &'a str>,
    columns: usize,
) -> Option<String> {
    let mut target = None;
    let columns = columns.max(1) as f32;
    let cell_width = ((ui.available_width() - 12.0 * columns) / columns).clamp(80.0, 140.0);
    ui.push_id(ui.next_auto_id(), |ui| {
        ScrollArea::horizontal().show(ui, |ui| {
            egui::Grid::new("markdown-table")
                .striped(true)
                .show(ui, |ui| {
                    for (row, line) in rows.enumerate() {
                        for cell in cells(line) {
                            ui.vertical(|ui| {
                                ui.set_width(cell_width);
                                target = inline(ui, cell, row == 0).or(target.take());
                            });
                        }
                        ui.end_row();
                    }
                });
        });
    });
    target
}

fn show_code(ui: &mut Ui, code: &str) {
    theme::panel(theme::WELL, 6, 5).show(ui, |ui| {
        ui.label(RichText::new(code).monospace());
    });
}

fn fence(line: &str) -> Option<&str> {
    let marker = line.chars().next()?;
    if !matches!(marker, '`' | '~') {
        return None;
    }
    let count = line.len() - line.trim_start_matches(marker).len();
    (count >= 3).then_some(&line[..count])
}

pub(super) fn link(ui: &mut Ui, label: &str) -> bool {
    let text = RichText::new(label)
        .color(ui.visuals().hyperlink_color)
        .underline();
    let response = ui.add(
        egui::Label::new(text)
            .selectable(false)
            .sense(egui::Sense::click()),
    );
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Link, ui.is_enabled(), label));
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

#[cfg(test)]
mod tests;
