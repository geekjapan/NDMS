// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DAW ToolStepView, Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{Turn, valid_text};
use crate::settings::loc;
use crate::theme;
use eframe::egui::{self, Ui};
use ndms_assistant::SkillNote;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const MAX_RESULT: usize = 64 * 1024;
const SKILL: &str = "get_skill";
const MAX_SUBJECT_CHARS: usize = 40;
/// How much of an earlier step a later request repeats.
const MAX_NOTE_CHARS: usize = 600;

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Step {
    tool: String,
    arguments: Value,
    read_only: bool,
    outcome: Outcome,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
enum Outcome {
    #[serde(skip)]
    Running,
    Completed {
        result: Value,
        duration_ms: u64,
    },
    Failed {
        error: String,
    },
}

impl Turn {
    pub(in super::super) fn tool(
        question: String,
        tool: String,
        arguments: Value,
        read_only: bool,
    ) -> Self {
        Self {
            question,
            answer: String::new(),
            before_tools: false,
            summary: false,
            guides: Vec::new(),
            step: Some(Step {
                tool,
                arguments,
                read_only,
                outcome: Outcome::Running,
            }),
        }
    }

    /// A skill that goes along with the request, shown as the call it stands for.
    pub(in super::super) fn skill(question: String, skill: &SkillNote) -> Self {
        let mut turn = Self::tool(question, SKILL.into(), json!({"id":skill.id}), true);
        turn.finish_tool(Ok(json!({"title":skill.title,"version":skill.version})), 0);
        turn
    }

    pub(in super::super) fn finish_tool(
        &mut self,
        result: Result<Value, String>,
        duration_ms: u64,
    ) {
        let step = self.step.as_mut().expect("tool turn");
        step.outcome = match result {
            Ok(result) => {
                let result = if result.to_string().len() > MAX_RESULT {
                    Value::String("Result too large to keep in chat.".into())
                } else {
                    result
                };
                Outcome::Completed {
                    result,
                    duration_ms,
                }
            }
            Err(error) => Outcome::Failed {
                error: if valid_text(&error, 4096) {
                    error
                } else {
                    "The tool failed.".into()
                },
            },
        };
    }
}

impl Step {
    pub(super) fn valid(&self) -> bool {
        valid_text(&self.tool, 96)
            && self.arguments.is_object()
            && self.arguments.to_string().len() <= 16 * 1024
            && match &self.outcome {
                Outcome::Running => false,
                Outcome::Completed { result, .. } => result.to_string().len() <= MAX_RESULT,
                Outcome::Failed { error } => valid_text(error, 4096),
            }
    }

    pub(super) fn is_skill(&self, id: &str) -> bool {
        self.tool == SKILL && self.arguments["id"] == id
    }

    /// What the call works on, for its row: a skill's title, or a name or query it passes.
    fn subject(&self) -> Option<&str> {
        let title = match &self.outcome {
            Outcome::Completed { result, .. } if self.tool == SKILL => &result["title"],
            _ => &Value::Null,
        };
        [
            title,
            &self.arguments["name"],
            &self.arguments["query"],
            &self.arguments["id"],
        ]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|text| (1..=MAX_SUBJECT_CHARS).contains(&text.chars().count()))
    }

    pub(super) fn for_model(&self) -> String {
        let outcome = match &self.outcome {
            Outcome::Running => "stopped".into(),
            Outcome::Completed { result, .. } => result.to_string(),
            Outcome::Failed { error } => format!("error: {error}"),
        };
        let cut = |text: &str| match text.char_indices().nth(MAX_NOTE_CHARS) {
            Some((end, _)) => format!("{}… (cut)", &text[..end]),
            None => text.to_owned(),
        };
        format!(
            "(called {} {} → {})",
            self.tool,
            cut(&self.arguments.to_string()),
            cut(&outcome)
        )
    }

    pub(super) fn show(&self, ui: &mut Ui) {
        let id = ui.make_persistent_id(("tool-step", &self.tool));
        let mut expanded = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or_default();
        let mut title = self.tool.replace('_', " ");
        if let Some(first) = title.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        let running = matches!(self.outcome, Outcome::Running);
        let now = ui.input(|input| input.time);
        let appeared = ui.data_mut(|d| {
            let key = id.with("appeared");
            let start = d.get_temp::<f64>(key).or_else(|| running.then_some(now));
            if let Some(start) = start {
                d.insert_temp(key, start);
            }
            start
        });
        if let Some(start) = appeared {
            let progress = ((now - start) / 0.2).clamp(0., 1.) as f32;
            if progress < 1. {
                let remaining = (1. - progress).powi(3);
                ui.add_space(6. * remaining);
                ui.multiply_opacity(1. - remaining);
                ui.ctx().request_repaint();
            }
        }
        let settled = ui
            .ctx()
            .animate_bool_with_time(id.with("settled"), !running, 0.16);
        ui.horizontal_wrapped(|ui| {
            if ui.small_button(if expanded { "▼" } else { "▶" }).clicked() {
                expanded = !expanded;
            }
            if running {
                ui.add(egui::Spinner::new().size(12.));
            } else {
                // ToolStepView.cs:118-119.
                let (icon, color) = if matches!(self.outcome, Outcome::Failed { .. }) {
                    ("✕", theme::role("Warning"))
                } else {
                    ("✓", theme::role("Success"))
                };
                ui.label(
                    egui::RichText::new(icon)
                        .size(9. + 5. * settled)
                        .color(theme::mix(theme::role("TextTertiary"), color, settled)),
                );
            }
            // ToolStepView.cs:62-63,119
            let faint = theme::role("TextTertiary");
            let kind = if self.read_only { "Read" } else { "Edit" };
            ui.label(theme::secondary(kind).color(faint));
            let title = egui::RichText::new(title).color(theme::role("TextSecondary"));
            if ui.add(egui::Button::new(title).frame(false)).clicked() {
                expanded = !expanded;
            }
            if let Some(subject) = self.subject() {
                ui.label(theme::secondary(subject));
            }
            match &self.outcome {
                Outcome::Running => ui.label(theme::secondary(loc("Running")).color(faint)),
                Outcome::Completed { duration_ms, .. } => {
                    ui.label(theme::secondary(format!("{duration_ms} ms")).color(faint))
                }
                Outcome::Failed { error } => {
                    let mut message: String = error.chars().take(80).collect();
                    if message.len() < error.len() {
                        message.push('…');
                    }
                    ui.colored_label(theme::role("Warning"), message)
                }
            };
        });
        ui.data_mut(|d| d.insert_temp(id, expanded));
        if !expanded {
            return;
        }
        let pretty = |v: &Value| serde_json::to_string_pretty(v).expect("JSON value");
        let arguments = pretty(&self.arguments);
        let details = match &self.outcome {
            Outcome::Running => None,
            Outcome::Completed { result, .. } => Some(("Result", pretty(result))),
            Outcome::Failed { error } => Some(("Error", error.clone())),
        };
        theme::panel(theme::WELL, 6, 4).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(id)
                .max_height(260.)
                .show(ui, |ui| {
                    ui.monospace(&self.tool);
                    ui.strong(loc("Arguments"));
                    ui.monospace(&arguments);
                    if let Some((title, value)) = &details {
                        ui.strong(*title);
                        ui.monospace(value);
                    }
                });
            if ui.add(theme::quiet_button(loc("Copy tool call"))).clicked() {
                let mut text = format!(
                    "`{}`\n\n**Arguments**\n\n```json\n{arguments}\n```",
                    self.tool
                );
                if let Some((title, value)) = details {
                    text.push_str(&format!("\n\n**{title}**\n\n```\n{value}\n```"));
                }
                ui.ctx().copy_text(text);
            }
        });
    }
}
