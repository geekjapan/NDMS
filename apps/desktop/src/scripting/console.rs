// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::VecDeque;
use std::time::Duration;

use eframe::egui::{RichText, ScrollArea, Ui};

use super::{OUTPUT_LIMIT, theme};

/// Nota.App/Scripting/ScriptsPanel.cs 31.
const MAX_ROWS: usize = 200;

#[derive(Default)]
pub(super) struct Console {
    rows: VecDeque<Row>,
    pub(super) displayed: bool,
    /// How long the last run took.
    pub(super) took: Option<Duration>,
}

struct Row {
    time: String,
    text: String,
    kind: Kind,
}

/// Nota.Scripting/Runtime/RunModel.cs 11.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Log,
    Warn,
    Error,
    Summary,
    Notice,
}

impl Kind {
    /// The inks of Nota.App/Scripting/ScriptsPanel.cs 536-542.
    fn ink(self) -> eframe::egui::Color32 {
        match self {
            Self::Error => theme::role("Danger"),
            Self::Warn => theme::role("Warning"),
            Self::Summary => theme::role("TextPrimary"),
            Self::Log | Self::Notice => theme::role("TextMuted"),
        }
    }
}

/// The lines of a run or an event, and which of them `warn` wrote.
#[derive(Clone, Copy, Default)]
pub(super) struct Log<'a> {
    pub(super) lines: &'a [String],
    pub(super) warnings: &'a [usize],
}

impl<'a> From<&'a ndms_scripts::RunResult> for Log<'a> {
    fn from(outcome: &'a ndms_scripts::RunResult) -> Self {
        Self {
            lines: &outcome.log,
            warnings: &outcome.warnings,
        }
    }
}

impl<'a> From<&'a ndms_scripts::SourceDiagnostic> for Log<'a> {
    fn from(diagnostic: &'a ndms_scripts::SourceDiagnostic) -> Self {
        Self {
            lines: &diagnostic.log,
            warnings: &diagnostic.warnings,
        }
    }
}

/// The text as the script wrote it, in any language. Characters that do not show, or that turn the
/// text around them, are written out.
fn readable(text: &str) -> String {
    let mut readable = String::with_capacity(text.len());
    for character in text.chars() {
        let hidden = matches!(
            character,
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
        );
        if hidden || character.is_control() && character != '\n' {
            readable.extend(character.escape_default());
        } else {
            readable.push(character);
        }
    }
    readable
}

impl Console {
    /// How a run ended and how long it took (Nota.App/Scripting/ScriptsPanel.cs 520-556).
    pub(super) fn record_run(&mut self, log: Log<'_>, result: &str) {
        self.lines(log, None);
        self.displayed = true;
        let end = result.floor_char_boundary(OUTPUT_LIMIT.min(result.len()));
        let short = if end < result.len() { " …" } else { "" };
        let took = self
            .took
            .take()
            .map_or_else(String::new, |took| format!(" · {} ms", took.as_millis()));
        self.push(&format!("{}{short}{took}", &result[..end]), Kind::Summary);
        if end < result.len() {
            self.push("Output shortened to 8 KiB.", Kind::Notice);
        }
    }

    pub(super) fn record_failure(&mut self, log: Log<'_>, error: &str) {
        self.lines(log, None);
        self.push(error, Kind::Error);
        self.displayed = true;
    }

    /// What an event handler logged. A quiet handler leaves no line.
    pub(super) fn event(&mut self, name: &str, log: Log<'_>, error: Option<&str>) {
        self.lines(log, Some(name));
        if let Some(error) = error {
            self.push(&format!("{name}: {error}"), Kind::Error);
        }
    }

    fn lines(&mut self, log: Log<'_>, name: Option<&str>) {
        // Only the last rows stay, so a long log need not be formatted whole.
        let skip = log.lines.len().saturating_sub(MAX_ROWS);
        for (index, line) in log.lines.iter().enumerate().skip(skip) {
            let kind = if log.warnings.contains(&index) {
                Kind::Warn
            } else {
                Kind::Log
            };
            match name {
                Some(name) => self.push(&format!("{name}: {line}"), kind),
                None => self.push(line, kind),
            }
        }
    }

    fn push(&mut self, text: &str, kind: Kind) {
        self.rows.push_back(Row {
            time: chrono::Local::now().format("%H:%M:%S").to_string(),
            text: readable(text),
            kind,
        });
        while self.rows.len() > MAX_ROWS {
            self.rows.pop_front();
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
                for row in &self.rows {
                    if row.kind == Kind::Notice {
                        ui.label(theme::secondary(&row.text));
                        continue;
                    }
                    let label = RichText::new(format!("{}  {}", row.time, row.text)).monospace();
                    let label = label.color(row.kind.ink());
                    ui.label(if row.kind == Kind::Summary {
                        label.strong()
                    } else {
                        label
                    });
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(console: &Console) -> Vec<(&str, eframe::egui::Color32)> {
        console
            .rows
            .iter()
            .map(|row| (row.text.as_str(), row.kind.ink()))
            .collect()
    }

    // ScriptsPanel.cs 536-558: each kind has its ink, a line keeps its length and 200 rows stay.
    #[test]
    fn f2310_the_console_colours_warnings_and_keeps_long_lines_whole() {
        let mut console = Console::default();
        let long = "x".repeat(20_000);
        let lines = ["ready".to_owned(), "low battery".to_owned(), long.clone()];
        let log = Log {
            lines: &lines,
            warnings: &[1],
        };
        console.took = Some(Duration::from_millis(12));
        console.record_run(log, "42");
        assert_eq!(
            rows(&console),
            [
                ("ready", theme::MUTED),
                ("low battery", theme::WARNING),
                (long.as_str(), theme::MUTED),
                ("42 · 12 ms", theme::INK),
            ]
        );
        assert!(console.displayed);

        let mut console = Console::default();
        console.record_failure(log, "stopped");
        assert_eq!(rows(&console).last(), Some(&("stopped", theme::DANGER)));
        console.event("Watch", log, Some("late"));
        assert_eq!(
            rows(&console)[4..],
            [
                ("Watch: ready", theme::MUTED),
                ("Watch: low battery", theme::WARNING),
                (format!("Watch: {long}").as_str(), theme::MUTED),
                ("Watch: late", theme::DANGER),
            ]
        );

        console.event("曲", Log::default(), Some("音量\n\u{202e}\u{7}"));
        assert_eq!(
            rows(&console).last().unwrap().0,
            "曲: 音量\n\\u{202e}\\u{7}"
        );

        let lines: Vec<_> = (0..500).map(|line| line.to_string()).collect();
        let log = Log {
            lines: &lines,
            warnings: &[499],
        };
        console.record_run(log, "null");
        assert_eq!(console.rows.len(), 200);
        assert_eq!(rows(&console)[0].0, "301");
        assert_eq!(rows(&console)[198], ("499", theme::WARNING));
    }
}
