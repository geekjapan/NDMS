// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DevicePatchView.cs and PatchInspector.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::{HashMap, HashSet};

use eframe::egui::{Stroke, Ui};
use ndms_custom::Kind;
use ndms_session::device_patch::DevicePatch;

use super::{Editor, project_focus, theme};

#[derive(Default)]
pub(super) struct Feedback {
    marks: HashMap<String, &'static str>,
    summary: Option<String>,
    diagnostic: Option<String>,
    problems: Vec<String>,
}

impl Feedback {
    pub(super) fn check(
        source: &str,
        kind: Kind,
        patch: &DevicePatch,
        applied: Option<&DevicePatch>,
    ) -> Self {
        let mut feedback = Self::default();
        if let Some(original) = applied {
            let mut before: HashMap<_, _> = original.blocks.iter().map(|b| (&b.id, b)).collect();
            let (mut added, mut changed) = (0, 0);
            for block in &patch.blocks {
                // DevicePatchView.cs:302-303
                let color = match before.remove(&block.id) {
                    Some(old) if old == block => continue,
                    Some(_) => {
                        changed += 1;
                        "Steel"
                    }
                    None => {
                        added += 1;
                        "AccentBright"
                    }
                };
                feedback.marks.insert(block.id.clone(), color);
            }
            let previous: HashSet<_> = original.wires.iter().collect();
            let current = patch.wires.iter().collect();
            let wires = previous.symmetric_difference(&current).count();
            let removed = before.len();
            if added + changed + removed + wires > 0 {
                feedback.summary = Some(format!(
                    "{added} new · {changed} changed · {removed} removed · {wires} wire changes"
                ));
            }
        }
        if let Err(error) = super::super::validate(source, kind) {
            let message = error
                .split_once(": ")
                .map_or(error.as_str(), |(_, message)| message);
            for block in &patch.blocks {
                let named = message
                    .strip_prefix(&block.id)
                    .is_some_and(|s| s.starts_with(": "));
                let wired = message.split_once(" → ").is_some_and(|(from, rest)| {
                    let to = rest.split_once(": ").map_or(rest, |(to, _)| to);
                    [from, to]
                        .iter()
                        .any(|s| s.rsplit_once('.').is_some_and(|(id, _)| id == block.id))
                });
                if named || wired {
                    feedback.problems.push(block.id.clone());
                    feedback.marks.insert(block.id.clone(), "Danger");
                }
            }
            feedback.diagnostic = Some(error);
        }
        feedback
    }

    pub(super) fn stroke(&self, id: &str) -> Option<Stroke> {
        self.marks
            .get(id)
            .map(|&color| Stroke::new(2.0, theme::role(color)))
    }
}

impl Editor {
    pub(in super::super) fn new(applied: Option<&str>) -> Self {
        Self {
            applied: applied
                .filter(|s| DevicePatch::looks_like(s))
                .and_then(|s| DevicePatch::parse(s).ok()),
            ..Self::default()
        }
    }

    pub(super) fn feedback(&mut self, ui: &mut Ui) {
        let Some(feedback) = &self.feedback else {
            return;
        };
        if let Some(summary) = &feedback.summary {
            ui.label(summary);
        }
        if let Some(error) = &feedback.diagnostic {
            ui.colored_label(theme::role("Danger"), error);
            ui.horizontal_wrapped(|ui| {
                for id in &feedback.problems {
                    let show = ui.button(format!("Show problem in {id}"));
                    if project_focus(ui, show).clicked() {
                        self.reveal = Some(id.clone());
                    }
                }
            });
        }
        if let Some(error) = &self.error
            && Some(error) != feedback.diagnostic.as_ref()
        {
            // PatchBoard.cs:74
            ui.colored_label(theme::role("Danger"), error);
        }
    }
}
