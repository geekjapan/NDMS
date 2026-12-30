// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ModelResponder.SkillsFor, Copyright (c) 2026 Nota DAW Team and contributors.
// See AUTHORS.

//! The skills that go along with a request because it names their genre, job or device.

use crate::settings::loc;
use std::time::{Duration, Instant};

use eframe::egui::Ui;
use ndms_assistant::SkillNote;
use ndms_mcp::SkillSource;

use super::{super::history::History, LocalPanel};

/// More would crowd out the project and the tools.
const MAX_ATTACHED: usize = 2;
/// How far back a follow-up looks for the genre or job it belongs to.
const LOOK_BACK: usize = 3;
/// An installed or removed skill shows up after this long.
const FRESH: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(in super::super) struct Skills {
    pub source: SkillSource,
    requests: Vec<String>,
    found: Vec<SkillNote>,
    checked: Option<Instant>,
}

impl Skills {
    pub fn new(source: SkillSource) -> Self {
        Self {
            source,
            ..Self::default()
        }
    }

    /// The skills of the first request that names any.
    fn named_in(&mut self, requests: Vec<String>) -> Vec<SkillNote> {
        if self.requests != requests || self.checked.is_none_or(|at| at.elapsed() >= FRESH) {
            self.found = requests
                .iter()
                .map(|request| self.source.named_in(request))
                .find(|found| !found.is_empty())
                .unwrap_or_default();
            self.requests = requests;
            self.checked = Some(Instant::now());
        }
        self.found.clone()
    }
}

impl LocalPanel {
    /// Show the skills the request names and return those that go along. A follow-up takes them
    /// from the earlier messages only when the model reads those too.
    pub(super) fn choose_skills(
        &mut self,
        ui: &mut Ui,
        request: &str,
        history: Option<&History>,
    ) -> Vec<SkillNote> {
        if request.is_empty() {
            return Vec::new();
        }
        let mut requests = vec![request.to_owned()];
        if let Some(history) = history.filter(|_| self.include_earlier) {
            requests.extend(history.requests().take(LOOK_BACK));
        }
        let mut attached = Vec::new();
        for skill in self.skills.named_in(requests) {
            let mut on = !self.link.skill_off(&skill.id);
            if on && attached.len() == MAX_ATTACHED {
                continue;
            }
            if ui
                .checkbox(&mut on, format!("Attach skill {}", skill.title))
                .on_hover_text(
                    loc("Reference notes from Nota for what this request names. A skill you turn off goes along with no request."),
                )
                .changed()
            {
                self.status = self.link.set_skill_off(&skill.id, !on);
            }
            if on && attached.len() < MAX_ATTACHED {
                attached.push(skill);
            }
        }
        attached
    }
}
