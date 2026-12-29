// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, RichText, Ui};

use crate::theme;

const MAX_CELLS: usize = 256 * 1024;
const MAX_ROWS: usize = 200;
const MAX_LINE_CHARS: usize = 240;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change<'a> {
    Removed(usize, &'a str),
    Added(usize, &'a str),
}

fn changes<'a>(before: &'a str, after: &'a str) -> (Vec<Change<'a>>, bool) {
    let before: Vec<_> = before.split_inclusive('\n').collect();
    let after: Vec<_> = after.split_inclusive('\n').collect();
    let head = before
        .iter()
        .zip(&after)
        .take_while(|(a, b)| a == b)
        .count();
    let tail = before[head..]
        .iter()
        .rev()
        .zip(after[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let before = &before[head..before.len() - tail];
    let after = &after[head..after.len() - tail];

    let mut result = Vec::new();
    let width = after.len() + 1;
    let cells = (before.len() + 1).saturating_mul(width);
    if cells > MAX_CELLS {
        result.extend(
            before
                .iter()
                .take(MAX_ROWS)
                .enumerate()
                .map(|(i, line)| Change::Removed(head + i + 1, line)),
        );
        result.extend(
            after
                .iter()
                .take(MAX_ROWS)
                .enumerate()
                .map(|(i, line)| Change::Added(head + i + 1, line)),
        );
        return (result, true);
    }

    let mut lcs = vec![0u16; cells];
    for (i, old) in before.iter().enumerate().rev() {
        for (j, new) in after.iter().enumerate().rev() {
            let cell = i * width + j;
            lcs[cell] = if old == new {
                lcs[cell + width + 1] + 1
            } else {
                lcs[cell + width].max(lcs[cell + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < before.len() || j < after.len() {
        if let (Some(old), Some(new)) = (before.get(i), after.get(j))
            && old == new
        {
            i += 1;
            j += 1;
        } else if i < before.len()
            && (j == after.len() || lcs[(i + 1) * width + j] >= lcs[i * width + j + 1])
        {
            result.push(Change::Removed(head + i + 1, before[i]));
            i += 1;
        } else {
            result.push(Change::Added(head + j + 1, after[j]));
            j += 1;
        }
        if result.len() > MAX_ROWS {
            result.pop();
            return (result, true);
        }
    }
    (result, false)
}

pub(super) fn show(ui: &mut Ui, original: &str, draft: &str) {
    show_changes(ui, "Changes from saved source", original, draft);
}

pub(in crate::scripting) fn show_changes(ui: &mut Ui, title: &str, original: &str, draft: &str) {
    egui::CollapsingHeader::new(title)
        .default_open(true)
        .show(ui, |ui| {
            if original == draft {
                ui.label("Source is unchanged.");
                return;
            }
            let (changes, limited) = changes(original, draft);
            if limited {
                ui.label("Limited preview. Review the full source for remaining changes.");
            }
            egui::ScrollArea::vertical()
                .id_salt("script-draft-diff")
                .max_height(200.0)
                .show(ui, |ui| {
                    for change in changes {
                        let (prefix, color, number, line) = match change {
                            Change::Removed(number, line) => ('-', theme::DANGER, number, line),
                            Change::Added(number, line) => ('+', theme::GREEN, number, line),
                        };
                        let mut chars = line.chars();
                        let mut shown = super::super::display_source(
                            chars
                                .by_ref()
                                .take(MAX_LINE_CHARS)
                                .collect::<String>()
                                .as_str(),
                        );
                        if chars.next().is_some() {
                            shown.push('…');
                        }
                        let text =
                            format!("{} {number:>4} {}", prefix, shown.trim_end_matches('\n'));
                        ui.label(RichText::new(text).monospace().color(color));
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insertion_and_whitespace_are_visible_without_rewriting_source() {
        assert_eq!(
            changes("a\r\nb\nc\nlast", "a\r\ninserted\nb\nc \nlast\n"),
            (
                vec![
                    Change::Added(2, "inserted\n"),
                    Change::Removed(3, "c\n"),
                    Change::Removed(4, "last"),
                    Change::Added(4, "c \n"),
                    Change::Added(5, "last\n"),
                ],
                false,
            )
        );
    }

    #[test]
    fn large_replace_marks_preview_limited_and_shows_both_sides() {
        let before = "original\n".repeat(600);
        let after = "proposal\n".repeat(600);
        let (preview, limited) = changes(&before, &after);
        assert!(limited);
        assert_eq!(preview.len(), MAX_ROWS * 2);
        assert_eq!(preview[0], Change::Removed(1, "original\n"));
        assert_eq!(preview[MAX_ROWS], Change::Added(1, "proposal\n"));
    }
}
