// SPDX-License-Identifier: AGPL-3.0-only
// Assistant replies and manual rendering from Nota ea4778c2. See AUTHORS.

use eframe::egui::{self, OpenUrl, RichText, ScrollArea, Ui};

use crate::{theme, workspace_ui::documentation::reference_url};

mod inline;
use inline::{cells, inline};

/// Draws an answer with its copy button. Pages open in the browser; the link to a walkthrough
/// is returned.
pub(super) fn reply(ui: &mut Ui, answer: &str) -> Option<String> {
    let mut target = show(ui, answer);
    if let Some(url) = target.as_deref().and_then(reference_url) {
        ui.ctx().open_url(OpenUrl::same_tab(url));
        target = None;
    }
    if ui
        .add(theme::quiet_button("Copy reply"))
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
    let mut lines = markdown.lines().peekable();
    let mut target = None;
    while let Some(line) = lines.next() {
        if let Some(code) = line
            .strip_prefix("    ")
            .or_else(|| line.strip_prefix('\t'))
        {
            show_code(ui, code);
            continue;
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(fence) = fence(line) {
            let code = lines
                .by_ref()
                .take_while(|line| {
                    !line
                        .trim()
                        .strip_prefix(fence)
                        .is_some_and(|rest| rest.bytes().all(|b| b == fence.as_bytes()[0]))
                })
                .collect::<Vec<_>>()
                .join("\n");
            show_code(ui, &code);
        } else if line.starts_with('|') && lines.peek().is_some_and(|line| table_separator(line)) {
            lines.next();
            let rows = std::iter::once(line).chain(std::iter::from_fn(|| {
                lines.next_if(|line| line.trim_start().starts_with('|'))
            }));
            let columns = cells(line).count().max(1) as f32;
            let cell_width = ((ui.available_width() - 12.0 * columns) / columns).clamp(80.0, 140.0);
            ui.push_id(ui.next_auto_id(), |ui| {
                ScrollArea::horizontal().show(ui, |ui| {
                    egui::Grid::new("markdown-table")
                        .striped(true)
                        .show(ui, |ui| {
                            for (row, line) in rows.enumerate() {
                                for cell in cells(line) {
                                    ui.allocate_ui(egui::vec2(cell_width, 0.0), |ui| {
                                        target = inline(ui, cell, row == 0).or(target.take());
                                    });
                                }
                                ui.end_row();
                            }
                        });
                });
            });
        } else if let Some(quote) = line.strip_prefix('>') {
            let label = match quote.trim() {
                "[!NOTE]" => "Note",
                "[!TIP]" => "Tip",
                "[!IMPORTANT]" => "Important",
                "[!WARNING]" | "[!CAUTION]" => "Caution",
                "[!DANGER]" => "Danger",
                _ => "",
            };
            let rest =
                std::iter::from_fn(|| lines.next_if(|line| line.trim_start().starts_with('>')))
                    .map(|line| line.trim_start()[1..].trim())
                    .collect::<Vec<_>>()
                    .join(" ");
            theme::panel(theme::WELL, 8, 6).show(ui, |ui| {
                if !label.is_empty() {
                    ui.label(theme::strong(label, 13.0));
                }
                let text = if label.is_empty() {
                    format!("{} {rest}", quote.trim())
                } else {
                    rest
                };
                target = inline(ui, &text, false).or(target.take());
            });
        } else {
            let heading = line.starts_with('#');
            let line = if heading {
                line.trim_start_matches('#').trim_start()
            } else {
                line
            };
            let mut paragraph = line
                .strip_prefix("- ")
                .map_or_else(|| line.to_owned(), |s| format!("• {s}"));
            if !heading {
                while let Some(continuation) = lines.next_if(|line| {
                    let line = line.trim();
                    !line.is_empty()
                        && !line.starts_with(['#', '>', '|'])
                        && fence(line).is_none()
                        && !["- ", "* "].iter().any(|prefix| line.starts_with(prefix))
                        && line
                            .split_once(". ")
                            .is_none_or(|(n, _)| n.parse::<u16>().is_err())
                }) {
                    paragraph.push(' ');
                    paragraph.push_str(continuation.trim());
                }
            }
            target = inline(ui, &paragraph, heading).or(target);
        }
    }
    target
}

fn show_code(ui: &mut Ui, code: &str) {
    theme::panel(theme::WELL, 6, 5).show(ui, |ui| {
        ui.label(RichText::new(code).monospace());
    });
}

fn table_separator(line: &str) -> bool {
    let line = line.trim();
    line.starts_with('|')
        && line.contains('-')
        && line.bytes().all(|c| matches!(c, b'|' | b'-' | b':' | b' '))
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
