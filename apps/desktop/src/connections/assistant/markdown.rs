// SPDX-License-Identifier: AGPL-3.0-only
// Assistant replies and manual rendering from Nota ea4778c2. See AUTHORS.

use eframe::egui::{self, Color32, FontId, OpenUrl, RichText, ScrollArea, TextFormat, Ui};

use crate::{theme, workspace_ui::documentation::reference_url};

pub(super) fn reply(ui: &mut Ui, answer: &str) {
    if let Some(target) = show(ui, answer)
        && let Some(url) = reference_url(&target)
    {
        ui.ctx().open_url(OpenUrl::same_tab(url));
    }
    if ui
        .add(theme::quiet_button("Copy reply"))
        .on_hover_text("Copy the original Markdown")
        .clicked()
    {
        ui.ctx().copy_text(answer.to_owned());
    }
}

pub(super) fn show(ui: &mut Ui, markdown: &str) -> Option<String> {
    let mut lines = markdown.lines().peekable();
    let mut target = None;
    while let Some(line) = lines.next() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("```") {
            let code = lines
                .by_ref()
                .take_while(|line| !line.trim_start().starts_with("```"))
                .collect::<Vec<_>>()
                .join("\n");
            theme::panel(theme::WELL, 6, 5).show(ui, |ui| {
                ui.label(RichText::new(code).monospace());
            });
        } else if line.starts_with('|') && lines.peek().is_some_and(|line| table_separator(line)) {
            lines.next();
            let rows = std::iter::once(line).chain(std::iter::from_fn(|| {
                lines.next_if(|line| line.trim_start().starts_with('|'))
            }));
            let columns = line.trim_matches('|').split('|').count() as f32;
            let cell_width = ((ui.available_width() - 12.0 * columns) / columns).clamp(80.0, 140.0);
            ui.push_id(ui.next_auto_id(), |ui| {
                ScrollArea::horizontal().show(ui, |ui| {
                    egui::Grid::new("markdown-table")
                        .striped(true)
                        .show(ui, |ui| {
                            for (row, line) in rows.enumerate() {
                                for cell in line.trim().trim_matches('|').split('|') {
                                    ui.allocate_ui(egui::vec2(cell_width, 0.0), |ui| {
                                        target =
                                            inline(ui, cell.trim(), row == 0).or(target.take());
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
                        && !["```", "- ", "* "]
                            .iter()
                            .any(|prefix| line.starts_with(prefix))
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

fn table_separator(line: &str) -> bool {
    let line = line.trim();
    line.starts_with('|')
        && line.contains('-')
        && line.bytes().all(|c| matches!(c, b'|' | b'-' | b':' | b' '))
}

fn inline(ui: &mut Ui, mut text: &str, bold: bool) -> Option<String> {
    let mut target = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        while let Some(start) = text.find('[') {
            let Some((label, link)) = text[start + 1..].split_once("](") else {
                break;
            };
            let Some((url, rest)) = link.split_once(')') else {
                break;
            };
            if label.contains('[') {
                styled(ui, &text[..start + 1], bold);
                text = &text[start + 1..];
                continue;
            }
            let image = text[..start].ends_with('!');
            let end = if image { start - 1 } else { start };
            styled(ui, &text[..end], bold);
            if image {
                styled(ui, label, bold);
            } else if self::link(ui, &label.replace("**", "").replace('`', "")) {
                target = Some(url.to_owned());
            }
            text = rest;
        }
        styled(ui, text, bold);
    });
    target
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

fn styled(ui: &mut Ui, mut text: &str, default_bold: bool) {
    if text.is_empty() {
        return;
    }
    let mut bold = default_bold;
    let mut italic = false;
    let mut code = false;
    let mut job = egui::text::LayoutJob::default();
    let spacing = ui.visuals().widgets.inactive.bg_fill;
    let color = ui.visuals().text_color();
    while !text.is_empty() {
        if let Some(rest) = text.strip_prefix('`') {
            code = !code;
            text = rest;
        } else if !code && let Some(rest) = text.strip_prefix("**") {
            bold = !bold;
            text = rest;
        } else if !code && let Some(rest) = text.strip_prefix('*') {
            italic = !italic;
            text = rest;
        } else if let Some((tag, rest)) = text.strip_prefix('<').and_then(|s| s.split_once('>')) {
            text = rest;
            if tag.eq_ignore_ascii_case("kbd") {
                if let Some((key, rest)) = text.split_once("</kbd>") {
                    job.append(
                        key,
                        0.0,
                        TextFormat {
                            font_id: FontId::monospace(12.0),
                            background: spacing,
                            color,
                            ..Default::default()
                        },
                    );
                    text = rest;
                }
            } else if let Some(keys) = tag
                .strip_prefix("Kbd keys=\"")
                .and_then(|s| s.split_once('"'))
            {
                job.append(
                    keys.0,
                    0.0,
                    TextFormat {
                        font_id: FontId::monospace(12.0),
                        background: spacing,
                        color,
                        ..Default::default()
                    },
                );
            }
        } else {
            let len = text
                .char_indices()
                .skip(1)
                .find(|&(_, c)| matches!(c, '*' | '`' | '<'))
                .map_or(text.len(), |(i, _)| i);
            let format = TextFormat {
                font_id: if code {
                    FontId::monospace(12.0)
                } else {
                    FontId::proportional(if bold { 14.0 } else { 13.0 })
                },
                background: if code { spacing } else { Color32::TRANSPARENT },
                color: if bold {
                    ui.visuals().strong_text_color()
                } else {
                    color
                },
                italics: italic,
                ..Default::default()
            };
            job.append(&text[..len], 0.0, format);
            text = &text[len..];
        }
    }
    if !job.text.is_empty() {
        ui.label(job);
    }
}
