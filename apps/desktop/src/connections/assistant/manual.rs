// SPDX-License-Identifier: AGPL-3.0-only
// Manual index and walkthrough design from Nota ea4778c2. See AUTHORS.

use eframe::egui::{
    self, Color32, FontId, OpenUrl, Response, RichText, ScrollArea, TextFormat, Ui,
};
use ndms_assistant::{ManualHit, ManualTopic, manual_topic};

use crate::theme;

use super::{AssistantAction, AssistantPanel};

#[derive(Default)]
pub(super) struct Reader {
    topic: Option<ManualTopic>,
    back: Vec<ManualTopic>,
    walk: Option<(ManualTopic, usize)>,
}

impl Reader {
    pub(super) fn anchor(&self) -> Option<&'static str> {
        self.walk
            .map(|(topic, step)| topic.steps[step].anchor.as_str())
    }

    pub(super) fn end_walk(&mut self) {
        self.walk = None;
    }

    fn begin(&mut self, topic: ManualTopic) -> AssistantAction {
        self.walk = Some((topic, 0));
        AssistantAction::Guide(self.anchor().unwrap())
    }

    fn follow(&mut self, ui: &Ui, target: &str) {
        if let Some(topic) = manual_topic(target) {
            if self
                .topic
                .is_some_and(|current| current.hit.source == topic.hit.source)
            {
                return;
            }
            if let Some(previous) = self.topic.replace(topic) {
                self.back.push(previous);
            }
            self.end_walk();
        } else if let Some(url) = crate::workspace_ui::documentation::reference_url(target) {
            ui.ctx().open_url(OpenUrl::same_tab(url));
        }
    }

    fn show_walk(&mut self, ui: &mut Ui, guidance: Option<&str>) -> Option<AssistantAction> {
        let (topic, step) = self.walk?;
        let count = topic.steps.len();
        let mut action = None;
        theme::panel(theme::WELL, 10, 8).show(ui, |ui| {
            ui.label(theme::strong(format!("Step {} of {count}", step + 1), 14.0));
            if let Some(link) = markdown(ui, &topic.steps[step].text) {
                self.follow(ui, &link);
                return;
            }
            if let Some(guidance) = guidance {
                ui.label(theme::secondary(guidance));
            }
            ui.horizontal_wrapped(|ui| {
                let back = ui
                    .add_enabled(step > 0, egui::Button::new("Back"))
                    .clicked();
                let next = step + 1 < count && ui.button("Next").clicked();
                if ui.button("Done").clicked() {
                    self.end_walk();
                } else if back || next {
                    self.walk = Some((topic, if next { step + 1 } else { step - 1 }));
                    action = self.anchor().map(AssistantAction::Guide);
                }
            });
        });
        action
    }

    fn show_result(
        &mut self,
        ui: &mut Ui,
        hit: ManualHit,
        expanded: bool,
    ) -> Option<AssistantAction> {
        let topic = self
            .topic
            .filter(|_| expanded)
            .or_else(|| manual_topic(hit.source));
        let mut action = None;
        theme::panel(theme::WELL, 10, 8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(theme::strong(hit.title, 14.0));
            let content = if expanded {
                topic.map_or(hit.excerpt, |topic| topic.markdown)
            } else {
                hit.excerpt
            };
            ui.horizontal_wrapped(|ui| {
                if let Some(topic) = topic {
                    if !expanded && ui.button("Read section").clicked() {
                        self.follow(ui, topic.hit.source);
                    }
                    if !topic.steps.is_empty() && ui.button("Show me").clicked() {
                        action = Some(self.begin(topic));
                    }
                }
                if ui.button("Copy Markdown").clicked() {
                    ui.ctx().copy_text(content.to_owned());
                }
                let link = if topic.is_some() {
                    "Open in manual"
                } else {
                    "Nota reference"
                };
                if manual_link(ui, link) {
                    ui.ctx().open_url(OpenUrl::same_tab(hit.source));
                }
            });
            if let Some(link) = markdown(ui, content) {
                self.follow(ui, &link);
            }
        });
        action
    }
}

impl AssistantPanel {
    pub(crate) fn manual_anchor(&self) -> Option<&'static str> {
        self.manual_reader.anchor()
    }

    pub(crate) fn end_manual_walk(&mut self) {
        self.manual_reader.end_walk();
        self.manual_guidance = None;
    }

    pub(crate) fn set_manual_guidance(&mut self, guidance: Option<&'static str>) {
        self.manual_guidance = guidance;
    }

    pub(super) fn show_ask(&mut self, ui: &mut Ui) -> Option<AssistantAction> {
        ui.label(theme::secondary("Search the manual included with NDMS."));
        let submit = ui
            .horizontal(|ui| {
                let input = theme::text_edit(
                    ui,
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("Search manual")
                        .char_limit(256)
                        .desired_width((ui.available_width() - 66.0).max(12.0)),
                );
                if input.changed() {
                    self.search_results = None;
                    self.manual_reader = Reader::default();
                }
                let clicked = ui
                    .add_enabled(
                        !self.search.trim().is_empty(),
                        theme::primary_button("Search"),
                    )
                    .clicked();
                clicked || (input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            })
            .inner;
        if submit && !self.search.trim().is_empty() {
            return Some(AssistantAction::Search);
        }

        let reader = &mut self.manual_reader;
        if let Some(action) = reader.show_walk(ui, self.manual_guidance) {
            return Some(action);
        }
        if let Some(topic) = reader.topic {
            let back = if reader.back.is_empty() {
                "Back to results"
            } else {
                "Back to previous topic"
            };
            if ui.button(back).clicked() {
                reader.topic = reader.back.pop();
                reader.end_walk();
            } else {
                return ScrollArea::vertical()
                    .id_salt(("manual-topic", topic.hit.source))
                    .max_height(300.0)
                    .show(ui, |ui| reader.show_result(ui, topic.hit, true))
                    .inner;
            }
        }
        let results = self.search_results.as_deref()?;
        if results.is_empty() {
            ui.label(theme::secondary("No manual topics matched."));
            return None;
        }
        ScrollArea::vertical()
            .id_salt(("manual-results", &self.search))
            .max_height(300.0)
            .show(ui, |ui| {
                let mut action = None;
                for &hit in results.iter().take(3) {
                    action = reader.show_result(ui, hit, false).or(action);
                }
                action
            })
            .inner
    }
}

pub(crate) fn outline(ui: &Ui, response: &Response, anchor: &'static str) {
    let current = ui
        .ctx()
        .data(|data| data.get_temp::<&'static str>(egui::Id::new("manual-anchor")));
    let current = match current {
        Some("ui:view.arrangement" | "cmd:view.arrangement") => Some("ui:arrangement"),
        Some("ui:view.session" | "cmd:view.session") => Some("ui:session"),
        Some("ui:view.modular" | "cmd:view.modular") => Some("ui:modular"),
        Some("ui:transport.mixer" | "cmd:view.mixer") => Some("ui:mixer"),
        Some("ui:browser.search" | "ui:browser.collapse" | "cmd:view.toggleBrowser") => {
            Some("ui:browser")
        }
        Some("ui:detail.devices") => Some("ui:detail"),
        current => current,
    };
    if current != Some(anchor) {
        return;
    }
    let rect = response.rect.intersect(ui.clip_rect());
    if rect.is_positive() {
        ui.painter().rect_stroke(
            rect,
            3.0,
            egui::Stroke::new(2.0, theme::AMBER),
            egui::StrokeKind::Inside,
        );
    }
}

// shortcut: renders the Markdown constructs present in the bundled index, use a full parser if the corpus adds more.
fn markdown(ui: &mut Ui, markdown: &str) -> Option<String> {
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
                    egui::Grid::new("manual-table")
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
            } else if manual_link(ui, &label.replace("**", "").replace('`', "")) {
                target = Some(url.to_owned());
            }
            text = rest;
        }
        styled(ui, text, bold);
    });
    target
}

fn manual_link(ui: &mut Ui, label: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Action, ActionRequest, NodeId, Role};

    #[test]
    fn f2024_bundled_manual_cross_reference_table_and_copy_stay_offline() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let topic = manual_topic("nota-manual:en/basics/projects#new-open-save").unwrap();
        let mut reader = Reader {
            topic: Some(topic),
            ..Default::default()
        };
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360.0, 750.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        reader.show_result(ui, reader.topic.unwrap().hit, true);
                    });
                },
            )
            .platform_output
        };

        fn click(id: NodeId) -> Vec<egui::Event> {
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target: id,
                data: None,
            })]
        }
        let output = frame(vec![]);
        let nodes = &output.accesskit_update.unwrap().nodes;
        assert!(nodes.iter().any(|(_, node)| node.value() == Some("⌘ N")));
        assert!(output.commands.is_empty());
        let copy = nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Copy Markdown"))
            .unwrap()
            .0;
        let output = frame(click(copy));
        assert!(output.commands.iter().any(|command| matches!(
            command,
            egui::OutputCommand::CopyText(text) if text.contains("| Command | Key |")
        )));
        let open = nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Open in manual"))
            .unwrap()
            .0;
        assert_eq!(
            frame(click(open)).commands,
            vec![egui::OutputCommand::OpenUrl(OpenUrl::same_tab(
                "https://nota-daw.github.io/nota-docs/basics/projects/#new-open-save",
            ))]
        );
        let link = nodes
            .iter()
            .find(|(_, node)| {
                node.role() == Role::Link
                    && node
                        .label()
                        .is_some_and(|label| label.split_whitespace().eq(["new", "project"]))
            })
            .unwrap_or_else(|| {
                panic!(
                    "missing bundled cross-reference; links: {:?}",
                    nodes
                        .iter()
                        .filter_map(|(_, node)| (node.role() == Role::Link).then_some(node.label()))
                        .take(30)
                        .collect::<Vec<_>>()
                )
            })
            .0;
        assert!(frame(click(link)).commands.is_empty());
        let output = frame(vec![]);
        assert!(
            output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| {
                    node.value()
                        .is_some_and(|label| label.contains("A new project"))
                })
        );
    }
}
