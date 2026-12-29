// SPDX-License-Identifier: AGPL-3.0-only
// Manual index and walkthrough design from Nota ea4778c2. See AUTHORS.

use eframe::egui::{self, OpenUrl, Response, ScrollArea, Ui};
use ndms_assistant::{ManualHit, ManualTopic, manual_topic};

use crate::theme;

use super::{AssistantAction, AssistantPanel, markdown};

pub(super) fn turn(question: &str, hits: &[ManualHit]) -> super::history::Turn {
    let answer = if hits.is_empty() {
        "No manual topics matched.".into()
    } else {
        hits.iter()
            .take(3)
            .map(|hit| format!("**{}**\n\n{}", hit.title, hit.excerpt))
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    super::history::Turn::message(question.to_owned(), answer)
}

#[derive(Default)]
pub(super) struct Reader {
    topic: Option<ManualTopic>,
    back: Vec<ManualTopic>,
    walk: Option<(ManualTopic, usize)>,
    entered: bool,
    fallback: Option<&'static str>,
}

impl Reader {
    pub(super) fn anchor(&self) -> Option<&'static str> {
        self.walk
            .map(|(topic, step)| topic.steps[step].anchor.as_str())
    }

    pub(super) fn end_walk(&mut self) {
        self.walk = None;
        self.fallback = None;
    }

    pub(super) fn begin(&mut self, topic: ManualTopic) -> AssistantAction {
        self.walk = Some((topic, 0));
        self.entered = true;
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

    fn show_walk(
        &mut self,
        ui: &mut Ui,
        guidance: Option<&str>,
        key: &str,
    ) -> Option<AssistantAction> {
        let (topic, step) = self.walk?;
        let count = topic.steps.len();
        let mut action = None;
        theme::panel(theme::WELL, 10, 8).show(ui, |ui| {
            ui.label(theme::strong(format!("Step {} of {count}", step + 1), 14.0));
            if let Some(link) = markdown::show(ui, &topic.steps[step].text) {
                self.follow(ui, &link);
                return;
            }
            if let Some(guidance) = guidance {
                ui.label(theme::secondary(guidance));
            }
            if !key.is_empty() {
                ui.label(theme::strong(key, 12.0));
            }
            ui.horizontal_wrapped(|ui| {
                let back = ui
                    .add_enabled(step > 0, egui::Button::new("Back"))
                    .clicked();
                let next = (step + 1 < count).then(|| ui.button("Next"));
                let done = ui.button("Done");
                if std::mem::take(&mut self.entered) {
                    let button = next.as_ref().unwrap_or(&done);
                    button.request_focus();
                    button.scroll_to_me(None);
                }
                let next = next.is_some_and(|next| next.clicked());
                if done.clicked() {
                    self.end_walk();
                } else if back || next {
                    self.walk = Some((topic, if next { step + 1 } else { step - 1 }));
                    self.entered = true;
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
                if markdown::link(ui, link) {
                    ui.ctx().open_url(OpenUrl::same_tab(hit.source));
                }
            });
            if let Some(link) = markdown::show(ui, content) {
                self.follow(ui, &link);
            }
        });
        action
    }
}

impl AssistantPanel {
    pub(crate) fn set_manual_language(&mut self, translation: &crate::settings::Translation) {
        let language = translation
            .manual_folder()
            .strip_suffix('/')
            .unwrap_or("en");
        if self.manual_language != language {
            self.manual_language = language;
            self.search_results = None;
            self.manual_reader = Reader::default();
            self.manual_guidance = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn start_manual_topic(&mut self, reference: &str) -> AssistantAction {
        self.manual_reader
            .begin(manual_topic(reference).expect("bundled manual topic"))
    }

    pub(crate) fn manual_anchor(&self) -> Option<&'static str> {
        self.manual_reader.anchor()
    }

    pub(crate) fn end_manual_walk(&mut self) {
        self.manual_reader.end_walk();
        self.manual_guidance = None;
    }

    pub(crate) fn manual_highlight(&self) -> Option<&'static str> {
        self.manual_anchor()
            .map(|a| self.manual_reader.fallback.unwrap_or(a))
    }

    pub(crate) fn set_manual_key(&mut self, key: String) {
        self.manual_key = key;
    }

    pub(crate) fn set_manual_guidance(
        &mut self,
        guidance: Option<&'static str>,
        fallback: Option<&'static str>,
    ) {
        self.manual_reader.fallback = fallback;
        self.manual_guidance = guidance;
    }

    /// Shows the current step. It stays out of the scrolling part of the pane.
    pub(crate) fn show_manual_step(&mut self, ui: &mut Ui) -> Option<AssistantAction> {
        self.manual_reader
            .show_walk(ui, self.manual_guidance, &self.manual_key)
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
            if markdown::link(ui, "Browse manual") {
                let query = ndms_assistant::manual_query_prefix(&self.search);
                reader.follow(
                    ui,
                    &ndms_assistant::manual_home(query, self.manual_language),
                );
            }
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
    outline_rect(ui, response.rect, anchor);
}

pub(crate) fn current_anchor(ctx: &egui::Context) -> Option<&'static str> {
    ctx.data(|data| data.get_temp::<&'static str>(egui::Id::new("manual-anchor")))
}

/// Points a step at the button that shows its panel while the panel itself has no room.
pub(crate) fn redirect(ctx: &egui::Context, from: &str, to: &'static str) {
    if current_anchor(ctx) == Some(from) {
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("manual-anchor"), to));
    }
}

pub(crate) fn outline_rect(ui: &Ui, rect: egui::Rect, anchor: &str) {
    outline_with(ui.painter(), rect, anchor);
}

/// Outlines a main-window panel after its contents have been drawn.
pub(crate) fn outline_panel(ctx: &egui::Context, rect: egui::Rect, anchor: &str) {
    outline_with(
        &ctx.layer_painter(egui::LayerId::background()),
        rect,
        anchor,
    );
}

fn outline_with(painter: &egui::Painter, rect: egui::Rect, anchor: &str) {
    let current = match current_anchor(painter.ctx()) {
        Some("cmd:view.arrangement") => Some("ui:view.arrangement"),
        Some("cmd:view.session") => Some("ui:view.session"),
        Some("cmd:view.modular") => Some("ui:view.modular"),
        Some("cmd:view.mixer") => Some("ui:transport.mixer"),
        Some("ui:browser.collapse" | "cmd:view.toggleBrowser") => Some("ui:browser"),
        Some("ui:detail.devices") => Some("ui:detail"),
        Some("cmd:transport.loop") => Some("ui:transport.loop"),
        current => current,
    };
    if current != Some(anchor) {
        return;
    }
    let rect = rect.intersect(painter.clip_rect());
    if rect.is_positive() {
        painter.rect_stroke(
            rect,
            3.0,
            egui::Stroke::new(2.0, theme::color(theme::AMBER)),
            egui::StrokeKind::Inside,
        );
    }
}

#[cfg(test)]
pub(crate) fn outlines(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
    shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect)
                if rect.stroke.color == theme::color(theme::AMBER) && rect.stroke.width == 2.0 =>
            {
                Some(rect.rect)
            }
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Action, ActionRequest, NodeId, Role};

    #[test]
    fn f2024_no_match_opens_the_selected_manual_home_offline() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let mut panel = AssistantPanel {
            manual_language: "fr",
            search: "qwzx florbidity zamboni".into(),
            ..Default::default()
        };
        panel.dispatch(AssistantAction::Search, None, true);
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        panel.show_ask(ui);
                    });
                },
            )
            .platform_output
        };
        let first = frame(vec![]);
        assert!(first.commands.is_empty());
        let target = first
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, n)| n.label() == Some("Browse manual"))
            .unwrap()
            .0;
        let clicked = frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target,
            data: None,
        })]);
        assert!(clicked.commands.is_empty());
        let opened = frame(vec![]);
        assert!(opened.commands.is_empty());
        assert!(
            opened
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .any(|(_, n)| n.value() == Some("Documentation de Nota"))
        );
    }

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
