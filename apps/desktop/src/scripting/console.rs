// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::VecDeque;
use std::time::Duration;

use eframe::egui::{RichText, ScrollArea, Ui};

use super::{OUTPUT_LIMIT, display_source, theme};

#[derive(Default)]
pub(super) struct Console {
    rows: VecDeque<(String, bool)>,
    pub(super) displayed: bool,
    /// How long the last run took.
    pub(super) took: Option<Duration>,
}

impl Console {
    /// How a run ended and how long it took (Nota.App/Scripting/ScriptsPanel.cs 520-556).
    pub(super) fn record_run(&mut self, log: &[String], result: &str) {
        match self.took.take() {
            Some(took) => self.record(log, &format!("{result} · {} ms", took.as_millis()), false),
            None => self.record(log, result, false),
        }
    }

    pub(super) fn record(&mut self, log: &[String], summary: &str, failed: bool) {
        let stamp = chrono::Local::now().format("%H:%M:%S");
        let mut remaining = OUTPUT_LIMIT;
        for (text, error) in log
            .iter()
            .map(|line| (line.as_str(), false))
            .chain([(summary, failed)])
        {
            let end = text.floor_char_boundary(remaining.min(text.len()));
            let short = if end < text.len() { " …" } else { "" };
            self.rows.push_back((
                format!("{stamp}  {}{short}", display_source(&text[..end])),
                error,
            ));
            remaining = remaining.saturating_sub(end + 1);
            if end < text.len() || remaining == 0 {
                self.rows
                    .push_back(("Output shortened to 8 KiB.".into(), false));
                break;
            }
        }
        while self.rows.len() > 200 {
            self.rows.pop_front();
        }
        self.displayed = true;
    }

    /// What an event handler logged. A quiet handler leaves no line.
    pub(super) fn event(&mut self, name: &str, log: &[String], error: Option<&str>) {
        let mut lines: Vec<_> = log.iter().map(|line| format!("{name}: {line}")).collect();
        let failed = error.is_some();
        lines.extend(error.map(|error| format!("{name}: {error}")));
        if let Some(last) = lines.pop() {
            let displayed = self.displayed;
            self.record(&lines, &last, failed);
            self.displayed = displayed;
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui) {
        if self.rows.is_empty() {
            return;
        }
        ui.horizontal(|ui| {
            ui.label(loc("Console"));
            if ui.small_button(loc("Clear console")).clicked() {
                self.rows.clear();
            }
        });
        ScrollArea::vertical()
            .id_salt("script-console")
            .max_height(96.)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for (line, error) in &self.rows {
                    let label = RichText::new(line).monospace();
                    ui.label(if *error {
                        label.color(theme::role("Danger"))
                    } else {
                        label
                    });
                }
            });
    }
}
