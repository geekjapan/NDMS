// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::sync::Arc;

use eframe::egui::{self, RichText, Ui};

use crate::theme;

/// The same table limit as Nota. Larger edits list every old line, then every new line.
const MAX_CELLS: usize = 4_000_000;
const CONTEXT: usize = 3;
const MAX_LINE_CHARS: usize = 2_000;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change<'a> {
    Removed(usize, &'a str),
    Added(usize, &'a str),
}

fn changes<'a>(before: &'a str, after: &'a str) -> Vec<Change<'a>> {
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
    let removed = |i: usize| Change::Removed(head + i + 1, before[i]);
    let added = |j: usize| Change::Added(head + j + 1, after[j]);

    let width = after.len() + 1;
    let cells = (before.len() + 1).saturating_mul(width);
    if cells > MAX_CELLS {
        return (0..before.len())
            .map(removed)
            .chain((0..after.len()).map(added))
            .collect();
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
    let mut result = Vec::new();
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
            result.push(removed(i));
            i += 1;
        } else {
            result.push(added(j));
            j += 1;
        }
    }
    result
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Removed(String),
    Added(String),
    Same(String),
    Skipped(usize),
}

struct Diff {
    rows: Vec<Row>,
    added: usize,
    removed: usize,
}

fn line(prefix: char, number: usize, text: &str) -> String {
    let text = text.trim_end_matches('\n');
    let mut chars = text.chars();
    let shown: String = chars.by_ref().take(MAX_LINE_CHARS).collect();
    let shown = super::super::display_source(&shown);
    match chars.count() {
        0 => format!("{prefix} {number:>4} {shown}"),
        hidden => format!("{prefix} {number:>4} {shown}… {hidden} more characters"),
    }
}

impl Diff {
    /// Every change with the lines around it. Unchanged stretches fold into one row.
    fn new(before: &str, after: &str) -> Self {
        let changes = changes(before, after);
        let lines: Vec<_> = after.split_inclusive('\n').collect();
        let count = |added| {
            changes
                .iter()
                .filter(|change| matches!(change, Change::Added(..)) == added)
                .count()
        };
        let (added, removed) = (count(true), count(false));
        let mut rows = Vec::new();
        // The next line of the draft to account for, from 0.
        let mut next = 0;
        let mut offset = 0isize;
        let same = |rows: &mut Vec<Row>, next: usize, until: usize, last: bool| {
            let lead = if next == 0 { 0 } else { CONTEXT };
            let trail = if last { 0 } else { CONTEXT };
            if until - next <= lead + trail + 1 {
                rows.extend((next..until).map(|at| Row::Same(line(' ', at + 1, lines[at]))));
                return;
            }
            rows.extend((next..next + lead).map(|at| Row::Same(line(' ', at + 1, lines[at]))));
            rows.push(Row::Skipped(until - next - lead - trail));
            rows.extend((until - trail..until).map(|at| Row::Same(line(' ', at + 1, lines[at]))));
        };
        for change in changes {
            match change {
                Change::Added(number, text) => {
                    same(&mut rows, next, number - 1, false);
                    rows.push(Row::Added(line('+', number, text)));
                    next = number;
                    offset += 1;
                }
                Change::Removed(number, text) => {
                    let at = (number - 1).saturating_add_signed(offset);
                    same(&mut rows, next, at.max(next), false);
                    rows.push(Row::Removed(line('-', number, text)));
                    next = at.max(next);
                    offset -= 1;
                }
            }
        }
        same(&mut rows, next, lines.len(), true);
        Self {
            rows,
            added,
            removed,
        }
    }
}

pub(super) fn show(ui: &mut Ui, original: &str, draft: &str) {
    show_changes(ui, "Changes from saved source", original, draft);
}

pub(in crate::scripting) fn show_changes(ui: &mut Ui, title: &str, original: &str, draft: &str) {
    egui::CollapsingHeader::new(title)
        .default_open(true)
        .show(ui, |ui| {
            if original == draft {
                ui.label(loc("Source is unchanged."));
                return;
            }
            // Compare once per edit, not once per frame.
            let key = egui::Id::new((original, draft)).value();
            let cache = ui.id().with("script-draft-lines");
            let diff = ui
                .data(|data| data.get_temp::<(u64, Arc<Diff>)>(cache))
                .filter(|(cached, _)| *cached == key)
                .map(|(_, diff)| diff)
                .unwrap_or_else(|| {
                    let diff = Arc::new(Diff::new(original, draft));
                    ui.data_mut(|data| data.insert_temp(cache, (key, diff.clone())));
                    diff
                });
            ui.label(format!(
                "{} added, {} removed lines",
                diff.added, diff.removed
            ));
            let height = ui.text_style_height(&egui::TextStyle::Monospace);
            egui::ScrollArea::both()
                .id_salt("script-draft-diff")
                .max_height(200.0)
                .show_rows(ui, height, diff.rows.len(), |ui, range| {
                    for row in &diff.rows[range] {
                        let (text, color) = match row {
                            Row::Removed(text) => (text.clone(), theme::color(theme::DANGER)),
                            Row::Added(text) => (text.clone(), theme::color(theme::GREEN)),
                            Row::Same(text) => (text.clone(), theme::color(theme::MUTED)),
                            Row::Skipped(count) => (
                                format!("… {count} unchanged lines"),
                                theme::color(theme::MUTED),
                            ),
                        };
                        ui.add(
                            egui::Label::new(RichText::new(text).monospace().color(color)).extend(),
                        );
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
            vec![
                Change::Added(2, "inserted\n"),
                Change::Removed(3, "c\n"),
                Change::Removed(4, "last"),
                Change::Added(4, "c \n"),
                Change::Added(5, "last\n"),
            ]
        );
    }

    #[test]
    fn f2331_a_long_replacement_lists_every_changed_line() {
        for lines in [600, 2_500] {
            let before = "original\n".repeat(lines);
            let after = "proposal\n".repeat(lines);
            let changes = changes(&before, &after);
            assert_eq!(changes.len(), lines * 2);
            assert_eq!(changes[0], Change::Removed(1, "original\n"));
            assert_eq!(changes[lines], Change::Added(1, "proposal\n"));
            let diff = Diff::new(&before, &after);
            assert_eq!((diff.added, diff.removed), (lines, lines));
            assert_eq!(diff.rows.len(), lines * 2);
        }
    }

    #[test]
    fn f2331_distant_changes_keep_their_context_and_fold_the_rest() {
        let before: String = (1..=1_000).map(|n| format!("line {n}\n")).collect();
        let after = before
            .replace("line 10\n", "")
            .replace("line 900\n", "edited\nextra\n");
        let diff = Diff::new(&before, &after);
        assert_eq!((diff.added, diff.removed), (2, 2));
        let same = |at: usize, text: &str| Row::Same(format!("  {at:>4} {text}"));
        assert_eq!(
            diff.rows,
            [
                Row::Skipped(6),
                same(7, "line 7"),
                same(8, "line 8"),
                same(9, "line 9"),
                Row::Removed("-   10 line 10".into()),
                same(10, "line 11"),
                same(11, "line 12"),
                same(12, "line 13"),
                Row::Skipped(883),
                same(896, "line 897"),
                same(897, "line 898"),
                same(898, "line 899"),
                Row::Removed("-  900 line 900".into()),
                Row::Added("+  899 edited".into()),
                Row::Added("+  900 extra".into()),
                same(901, "line 901"),
                same(902, "line 902"),
                same(903, "line 903"),
                Row::Skipped(97),
            ]
        );
    }

    #[test]
    fn f2331_a_long_line_says_how_much_is_hidden() {
        let diff = Diff::new("", &"x".repeat(MAX_LINE_CHARS + 7));
        let [Row::Added(text)] = diff.rows.as_slice() else {
            panic!("{:?}", diff.rows)
        };
        assert!(text.ends_with("x… 7 more characters"));
    }
}
