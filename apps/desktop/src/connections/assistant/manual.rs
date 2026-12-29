// SPDX-License-Identifier: AGPL-3.0-only
// Manual index and walkthrough design from Nota ea4778c2. See AUTHORS.

use crate::settings::loc;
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
            .map(citation)
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    super::history::Turn::message(question.to_owned(), answer)
}

/// The link that starts a section's walkthrough. The manual's own section name follows it.
pub(super) const SHOW_ME: &str = "nota:showme/";
const QUOTE_LENGTH: usize = 600;

/// NDMS's own questions. The bundled English manual answers each with a walkthrough.
const EXAMPLES: [&str; 3] = [
    "How do I write a few notes?",
    "How do I record a guitar?",
    "How do I export a song?",
];

/// One section of an answer, as AssistantReply.From in Nota ea4778c2 writes it.
fn citation(hit: &ManualHit) -> String {
    let title = hit.title.replace('[', "\\[").replace(']', "\\]");
    let Some(topic) = manual_topic(hit.source) else {
        return format!(
            "### {title}\n\n{}\n\n[Nota reference]({})",
            quote(hit.excerpt),
            hit.source
        );
    };
    let section = topic.reference;
    let mut answer = format!(
        "### {title}\n\n{}\n\n[Open in manual](nota-manual:{section})",
        quote(topic.markdown)
    );
    if !topic.steps.is_empty() {
        answer.push_str(&format!(" · [Show me]({SHOW_ME}{section})"));
    }
    answer
}

/// The section whose steps a link in an answer starts.
pub(super) fn walkthrough(link: &str) -> Option<ManualTopic> {
    let section = link.strip_prefix(SHOW_ME)?;
    manual_topic(&format!("nota-manual:{section}")).filter(|topic| !topic.steps.is_empty())
}

/// Whole blocks while they fit, else the first one up to the end of a sentence.
fn quote(markdown: &str) -> String {
    let mut blocks = Vec::<String>::new();
    let (mut open, mut fence) = (false, false);
    for line in markdown.lines() {
        fence ^= line.trim_start().starts_with("```");
        if !fence && line.trim().is_empty() {
            open = false;
        } else if open {
            let block = blocks.last_mut().expect("an open block");
            block.push('\n');
            block.push_str(line);
        } else {
            blocks.push(line.to_owned());
            open = true;
        }
    }
    let length = |text: &str| text.chars().count();
    let mut quoted = String::new();
    for block in &blocks {
        let block = block.trim_end();
        if quoted.is_empty() {
            let prose = !["```", "|", ">"].iter().any(|mark| block.starts_with(mark));
            if prose && length(block) > QUOTE_LENGTH {
                return cut_at_sentence(block);
            }
        } else if length(&quoted) + length(block) > QUOTE_LENGTH {
            quoted.push_str("\n\n…");
            break;
        } else {
            quoted.push_str("\n\n");
        }
        quoted.push_str(block);
    }
    quoted
}

fn cut_at_sentence(text: &str) -> String {
    let limit = text
        .char_indices()
        .nth(QUOTE_LENGTH)
        .map_or(text.len(), |(index, _)| index);
    let head = &text[..limit];
    let sentence = [". ", ".\n", "! ", "!\n", "? ", "?\n"]
        .iter()
        .filter_map(|end| head.rfind(end))
        .max()
        .map(|end| end + 1)
        .filter(|&end| head[..end].chars().count() >= QUOTE_LENGTH / 3);
    format!("{} …", text[..sentence.unwrap_or(limit)].trim_end())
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
            ui.label(theme::strong(
                crate::settings::loc_format(
                    "Step {0} of {1}",
                    &[&(step + 1).to_string(), &count.to_string()],
                ),
                14.0,
            ));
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
                    .add_enabled(step > 0, egui::Button::new(loc("Back")))
                    .clicked();
                let next = (step + 1 < count).then(|| ui.button(loc("Next")));
                let done = ui.button(loc("Done"));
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
                    if !expanded && ui.button(loc("Read section")).clicked() {
                        self.follow(ui, topic.hit.source);
                    }
                    if !topic.steps.is_empty() && ui.button(loc("Show me")).clicked() {
                        action = Some(self.begin(topic));
                    }
                }
                if ui.button(loc("Copy Markdown")).clicked() {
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
        ui.label(theme::secondary(loc(
            "Search the manual included with NDMS.",
        )));
        // Enter asks and Shift+Enter breaks the line (Nota AssistantView.cs 73-84 and 308-327).
        let submit = ui
            .horizontal_top(|ui| {
                let width = (ui.available_width() - 66.0).max(12.0);
                let line_break =
                    egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter);
                let input = ScrollArea::vertical()
                    .id_salt("manual-question")
                    .max_width(width)
                    .max_height(140.0)
                    .show(ui, |ui| {
                        theme::text_edit(
                            ui,
                            egui::TextEdit::multiline(&mut self.question)
                                // Keeps the focus when an answer moves the field.
                                .id(egui::Id::new("manual-question"))
                                .hint_text(loc("Search manual"))
                                .char_limit(2000)
                                .desired_rows(1)
                                .desired_width(width)
                                .return_key(line_break),
                        )
                    })
                    .inner;
                let clicked = ui
                    .add_enabled(
                        !self.question.trim().is_empty(),
                        theme::primary_button("Search"),
                    )
                    .clicked();
                clicked
                    || input.has_focus()
                        && ui.input(|i| {
                            i.events.iter().any(|event| {
                                matches!(event, egui::Event::Key {
                                    key: egui::Key::Enter, pressed: true, modifiers, ..
                                } if modifiers.is_none())
                            })
                        })
            })
            .inner;
        if submit && !self.question.trim().is_empty() {
            self.search = std::mem::take(&mut self.question).trim().to_owned();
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
        // The questions are English, so they are offered where English answers come first.
        if self.search_results.is_none()
            && self.question.is_empty()
            && self.history.is_empty()
            && matches!(self.manual_language, "" | "en")
        {
            for question in EXAMPLES {
                if ui.add(theme::quiet_button(question).wrap()).clicked() {
                    self.search = question.into();
                    return Some(AssistantAction::Search);
                }
            }
        }
        let reader = &mut self.manual_reader;
        let results = self.search_results.as_deref()?;
        if results.is_empty() {
            ui.label(theme::secondary(loc("No manual topics matched.")));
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

    fn view(
        ctx: &egui::Context,
        panel: &mut AssistantPanel,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Option<AssistantAction>) {
        let mut action = None;
        let output = ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(360.0, 900.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = panel.show(ui, None, false, None);
                });
            },
        );
        (output, action)
    }

    fn press(target: NodeId) -> Vec<egui::Event> {
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target,
            data: None,
        })]
    }

    /// AssistantReply.From and Quote, and OnAssistantLink in MainWindow.Assistant.cs 412-440.
    #[test]
    fn f2024_every_answer_in_the_chat_quotes_links_and_starts_its_walkthrough() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let mut panel = AssistantPanel::default();
        for question in ["write a few notes", "tempo metronome"] {
            panel.search = question.into();
            panel.dispatch(AssistantAction::Search, None, false);
        }
        let hits = ndms_assistant::search_manual("write a few notes", 3, &Default::default());
        let hits = hits.unwrap();
        let turn = turn("write a few notes", &hits);
        let topic = manual_topic(hits[0].source).unwrap();
        assert!(!topic.steps.is_empty());
        let blocks: Vec<_> = turn.answer.split("\n\n").collect();
        assert!(blocks[0].starts_with("### ") && blocks[0].contains(" › "));
        assert_eq!(turn.answer.matches("### ").count(), 3);
        assert_eq!(
            turn.answer
                .matches("[Open in manual](nota-manual:en/")
                .count(),
            3
        );
        assert!(turn.answer.contains(" · [Show me](nota:showme/en/"));

        // Only the chat is left of the first question.
        panel.search_results = None;
        let (frame, action) = view(&ctx, &mut panel, vec![]);
        assert!(action.is_none());
        let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
        let target = nodes
            .iter()
            .filter(|(_, node)| node.role() == Role::Link && node.label() == Some("Show me"))
            .min_by(|(_, a), (_, b)| a.bounds().unwrap().y0.total_cmp(&b.bounds().unwrap().y0))
            .expect("the first answer keeps its walkthrough")
            .0;
        let (frame, action) = view(&ctx, &mut panel, press(target));
        let Some(AssistantAction::Guide(anchor)) = action else {
            panic!("the link starts no walkthrough");
        };
        assert_eq!(anchor, topic.steps[0].anchor);
        assert!(frame.platform_output.commands.is_empty());
        assert_eq!(panel.manual_anchor(), Some(topic.steps[0].anchor.as_str()));
    }

    #[test]
    fn f2024_quotes_end_at_a_block_or_a_sentence() {
        let table = format!("| Key |\n| --- |\n{}", "| `A` |\n".repeat(90));
        let table = table.trim_end();
        assert_eq!(
            quote(&format!("{table}\n\nAfter.")),
            format!("{table}\n\n…")
        );
        let sentence = "Drag the edge of the clip to make it longer. ";
        let long = sentence.repeat(20);
        let cut = quote(&long);
        assert!(cut.len() <= 602 && cut.ends_with("longer. …"), "{cut}");
        assert_eq!(quote("One.\n\n\nTwo."), "One.\n\nTwo.");
        let code = "```\na\n\nb\n```";
        assert_eq!(quote(code), code);
        assert_eq!(quote(""), "");
        let wide = "録音".repeat(400);
        assert_eq!(quote(&wide).chars().count(), 602);
    }

    /// AssistantView.EmptyState: a question that is asked with one click, in an empty chat only.
    #[test]
    fn f2024_an_empty_chat_offers_three_questions_the_manual_answers() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        for (index, question) in EXAMPLES.into_iter().enumerate() {
            let mut panel = AssistantPanel::default();
            let (frame, _) = view(&ctx, &mut panel, vec![]);
            let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
            let shown: Vec<_> = nodes
                .iter()
                .filter(|(_, node)| node.label().is_some_and(|label| EXAMPLES.contains(&label)))
                .collect();
            assert_eq!(shown.len(), 3);
            let shown = shown
                .iter()
                .find(|(_, node)| node.label() == Some(EXAMPLES[index]));
            let (_, action) = view(&ctx, &mut panel, press(shown.unwrap().0));
            assert!(matches!(action, Some(AssistantAction::Search)));
            panel.dispatch(action.unwrap(), None, false);
            let hits = panel.search_results.as_ref().unwrap();
            assert!(
                hits.iter()
                    .take(3)
                    .any(|hit| manual_topic(hit.source).is_some_and(|t| !t.steps.is_empty())),
                "{question} has a walkthrough"
            );
            assert_eq!(panel.history.previous_question(), Some(question));
            let (frame, _) = view(&ctx, &mut panel, vec![]);
            let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
            assert!(
                !nodes
                    .iter()
                    .any(|(_, node)| node.role() == Role::Button && node.label() == Some(question))
            );
        }
    }

    fn enter(modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// AssistantView.cs 73-84 and 308-327: a question may have several lines, and leaves an
    /// empty field behind. The answers stay while the next one is typed.
    #[test]
    fn f2024_enter_asks_a_question_of_several_lines_and_empties_the_field() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let mut panel = AssistantPanel::default();
        let field = |frame: egui::FullOutput| {
            let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
            let found = nodes
                .into_iter()
                .find(|(_, node)| node.placeholder() == Some("Search manual"));
            found.unwrap()
        };
        let (target, empty) = field(view(&ctx, &mut panel, vec![]).0);
        let focus = egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target,
            data: None,
        });
        view(&ctx, &mut panel, vec![focus]);
        let type_in = |panel: &mut AssistantPanel, text: &str| {
            view(&ctx, panel, vec![egui::Event::Text(text.into())]).1
        };
        assert!(type_in(&mut panel, "  write a few notes").is_none());
        let shift = egui::Modifiers::SHIFT;
        let mut held = view(&ctx, &mut panel, vec![enter(shift)]);
        assert!(held.1.is_none(), "Shift+Enter breaks the line");
        held = view(
            &ctx,
            &mut panel,
            vec![egui::Event::Text("in a clip".into())],
        );
        let height = |node: &egui::accesskit::Node| node.bounds().map(|b| b.y1 - b.y0).unwrap();
        assert!(height(&field(held.0).1) > height(&empty) + 8.0);
        assert_eq!(panel.question, "  write a few notes\nin a clip");

        let (_, action) = view(&ctx, &mut panel, vec![enter(egui::Modifiers::NONE)]);
        panel.dispatch(action.expect("Enter asks"), None, false);
        assert_eq!(panel.search, "write a few notes\nin a clip");
        let asked = panel.search_results.clone().unwrap();
        assert!(!asked.is_empty() && panel.question.is_empty());
        let (_, action) = view(&ctx, &mut panel, vec![enter(egui::Modifiers::NONE)]);
        assert!(action.is_none(), "an empty field asks nothing");
        assert!(type_in(&mut panel, "tempo").is_none());
        assert_eq!(panel.question, "tempo", "the field keeps the focus");
        assert_eq!(panel.search_results.as_ref(), Some(&asked));
    }

    /// AssistantView.Send searches on the first 2,000 characters of a pasted question.
    #[test]
    fn f2024_the_question_field_takes_two_thousand_characters() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let mut panel = AssistantPanel::default();
        let (frame, _) = view(&ctx, &mut panel, vec![]);
        let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
        let target = nodes
            .iter()
            .find(|(_, node)| node.placeholder() == Some("Search manual"))
            .unwrap()
            .0;
        view(
            &ctx,
            &mut panel,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Focus,
                target,
                data: None,
            })],
        );
        let pasted = "how do I record a guitar? ".repeat(100);
        view(&ctx, &mut panel, vec![egui::Event::Paste(pasted.clone())]);
        assert_eq!(panel.question, pasted[..2000]);
        let (_, action) = view(&ctx, &mut panel, vec![enter(egui::Modifiers::NONE)]);
        assert!(matches!(action, Some(AssistantAction::Search)));
        panel.dispatch(AssistantAction::Search, None, false);
        assert!(!panel.search_results.as_ref().unwrap().is_empty());
        assert!(panel.history.previous_question().is_some());
    }
}
