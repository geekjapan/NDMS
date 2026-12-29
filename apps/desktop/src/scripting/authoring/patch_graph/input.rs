// SPDX-License-Identifier: AGPL-3.0-only
// Input types and choices adapted from Nota DAW Team and contributors (2026).

use super::{
    Arc, CallableTool, ParameterKind, ProjectSession, Ui, Value, egui, json, user_tool_declaration,
};
use ndms_scripts::PatchValueKind::{self, *};

pub(super) struct Input {
    pub kind: PatchValueKind,
    pub choices: Vec<String>,
    track: bool,
}

impl Input {
    pub(super) fn new(block: &Value, field: &str, tools: &[Arc<CallableTool>]) -> Self {
        let kind = block["type"].as_str().expect("checked type");
        let parameter = user_tool_declaration(kind, tools).and_then(|t| t.params.get(field));
        let definition = kind
            .strip_prefix("op.")
            .and_then(|name| ndms_mcp::Toolsets::default().definition(name));
        let schema = definition
            .as_ref()
            .map(|tool| &tool["inputSchema"]["properties"][field]);
        let value = if let Some(parameter) = parameter {
            parameter.kind.into()
        } else if let Some(schema) = schema {
            let t = &schema["type"];
            match t.as_str().or_else(|| {
                t.as_array()?
                    .iter()
                    .filter_map(Value::as_str)
                    .find(|s| *s != "null")
            }) {
                Some("integer") => Integer,
                Some("number") => Number,
                Some("string") => Text,
                Some("boolean") => Bool,
                Some("array") => List,
                _ => Any,
            }
        } else if kind == "value.param" && field == "default" {
            match block["params"]["kind"].as_str() {
                Some("text") => Text,
                Some("yesNo") => Bool,
                Some("int" | "track") => Integer,
                _ => Number,
            }
        } else {
            PatchValueKind::builtin(kind, field)
        };
        let track = parameter.is_some_and(|p| p.kind == ParameterKind::Track)
            || kind == "value.track"
            || (kind == "value.param" && field == "default" && block["params"]["kind"] == "track")
            || ((kind.starts_with("event.") || kind.starts_with("op."))
                && matches!(field, "trackId" | "track"));
        let choices: &[&str] = match (kind, field) {
            ("logic.math", "op") => &["+", "−", "×", "÷", "mod", "min", "max", "power"],
            ("logic.compare", "op") => &["=", "≠", "<", "≤", ">", "≥"],
            ("logic.if", "op") => &["is yes", "=", "≠", "<", "≤", ">", "≥"],
            ("value.param", "kind") => &["number", "int", "yesNo", "text", "track"],
            (event, "onStop") if event.starts_with("event.") => &["restore", "keep"],
            _ => &[],
        };

        let choices = choices
            .iter()
            .copied()
            .chain(
                parameter
                    .and_then(|p| p.options.as_deref())
                    .unwrap_or_default()
                    .iter()
                    .map(String::as_str),
            )
            .chain(
                schema
                    .and_then(|p| p["enum"].as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            )
            .map(str::to_owned)
            .collect();
        Self {
            kind: value,
            choices,
            track,
        }
    }

    pub(super) fn hint(&self) -> &'static str {
        match self.kind {
            Number => "Number",
            Integer => "Integer",
            Text => "Text",
            List => "JSON list",
            Bool => "Yes or no",
            Any => "Value or JSON",
        }
    }

    pub(super) fn parse(&self, text: &str) -> Result<Value, &'static str> {
        if self.kind == Text {
            return Ok(json!(text));
        }
        let raw = text.trim();
        match self.kind {
            Number | Integer => {
                let normalized = raw.replace('−', "-");
                if let Ok(n) = normalized.parse::<i64>() {
                    return Ok(json!(n));
                }
                let n = normalized
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .ok_or("Enter a finite number.")?;
                if self.kind == Integer {
                    if n.abs() > 9_007_199_254_740_991. {
                        return Err("Integer is out of range.");
                    }
                    Ok(json!(n.round_ties_even() as i64))
                } else {
                    Ok(json!(n))
                }
            }
            List => serde_json::from_str::<Vec<Value>>(raw)
                .map(Value::Array)
                .map_err(|_| "Enter a JSON list."),
            _ => match serde_json::from_str(raw) {
                Ok(value) => Ok(value),
                Err(_) if raw.starts_with(['[', '{']) => Err("Enter a valid JSON list or object."),
                Err(_) => Ok(json!(text)),
            },
        }
    }

    pub(super) fn select(
        &self,
        ui: &mut Ui,
        session: &ProjectSession,
        block: &Value,
        field: &str,
    ) -> Option<Value> {
        let current = &block["params"][field];
        if self.track {
            let tracks = session.document().manifest()["tracks"].as_array()?;
            let mut selected = None;
            egui::ScrollArea::vertical()
                .max_height(110.0)
                .id_salt("patch-track")
                .show_rows(
                    ui,
                    ui.spacing().interact_size.y,
                    tracks.len(),
                    |ui, range| {
                        for index in range {
                            let Some(id) = session
                                .track_id(index)
                                .and_then(|id| u32::try_from(u64::from(id)).ok())
                            else {
                                continue;
                            };
                            let name = tracks[index]["name"].as_str().unwrap_or_default();
                            if ui
                                .selectable_label(current == id, format!("{id} · {name}"))
                                .clicked()
                            {
                                selected = Some(json!(id));
                            }
                        }
                    },
                );
            return selected;
        }

        if self.kind != Bool && self.choices.is_empty() {
            return None;
        }
        ui.horizontal_wrapped(|ui| {
            let mut selected = None;
            if self.kind == Bool {
                for (label, value) in [("Yes", true), ("No", false)] {
                    if ui.selectable_label(current == value, label).clicked() {
                        selected = Some(json!(value));
                    }
                }
            }
            for choice in &self.choices {
                if ui
                    .selectable_label(current == choice.as_str(), choice)
                    .clicked()
                {
                    selected = Some(json!(choice));
                }
            }
            selected
        })
        .inner
    }
}
