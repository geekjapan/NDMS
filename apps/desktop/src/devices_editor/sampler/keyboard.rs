// SPDX-License-Identifier: AGPL-3.0-only
// SamplerKeysView in SamplerViews.cs at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use eframe::egui::{self, Align2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use super::PERCENT;
use crate::{
    editor::note_name,
    theme::{self, AMBER, GRID, INK, LINE, MUTED, PANEL, SOLO, WELL},
};

const KEYS: u8 = 49;
const PAD: f32 = 4.0;
const HEIGHT: f32 = 72.0;

/// Four octaves from a C, moved so that the root stays in view.
pub(super) fn lowest(root: u8) -> u8 {
    let mut low = 36;
    while root < low + 3 && low > 0 {
        low -= 12;
    }
    while root > low + 45 && low < 79 {
        low += 12;
    }
    low
}

/// The keyboard around the root. `natural` plays the sample at its own pitch and `playing`
/// sounds now. Returns the key that was clicked.
pub(in crate::devices_editor) fn show(
    ui: &mut Ui,
    root: u8,
    natural: Option<f64>,
    playing: Option<f32>,
    keytrack: Option<f64>,
) -> Option<u8> {
    let low = lowest(root);
    let size = vec2(ui.available_width().max(1.0), HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let name = format!("Root key {}", note_name(root));
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &name)
    });
    let width = (rect.width() - 2.0 * PAD) / f32::from(KEYS);
    let key_at = |x: f32| {
        let key = ((x - rect.left() - PAD) / width).floor();
        (0.0..f32::from(KEYS))
            .contains(&key)
            .then(|| (low + key as u8).min(127))
    };
    let picked = response
        .interact_pointer_pos()
        .filter(|_| response.clicked())
        .and_then(|at| key_at(at.x));

    let painter = ui.painter_at(rect);
    let [amber, line, ink, muted, panel, well, teal, grid] =
        [AMBER, LINE, INK, MUTED, PANEL, WELL, SOLO, GRID].map(theme::color);
    painter.rect(rect, 3, well, Stroke::new(1.0, line), StrokeKind::Inside);
    let bottom = rect.bottom() - PAD;
    let tall = bottom - rect.top() - 18.0;
    let hovered = response.hover_pos().and_then(|at| key_at(at.x));
    for index in 0..KEYS {
        let note = low + index;
        if note > 127 {
            break;
        }
        let black = matches!(note % 12, 1 | 3 | 6 | 8 | 10);
        let height = if black { tall * 0.62 } else { tall };
        let key = Rect::from_min_size(
            pos2(
                rect.left() + PAD + f32::from(index) * width + 1.0,
                bottom - height,
            ),
            vec2((width - 2.0).max(1.0), height),
        );
        let fill = if note == root {
            amber
        } else if playing == Some(f32::from(note)) {
            teal
        } else if black {
            well
        } else {
            panel
        };
        let edge = if note == root {
            Stroke::NONE
        } else if natural == Some(f64::from(note)) || hovered == Some(note) {
            Stroke::new(1.0, muted)
        } else {
            Stroke::new(1.0, grid)
        };
        painter.rect(key, 2, fill, edge, StrokeKind::Inside);
        if note == root || note.is_multiple_of(12) {
            let color = if note == root { well } else { ink };
            painter.text(
                pos2(key.center().x, key.bottom() - 2.0),
                Align2::CENTER_BOTTOM,
                note_name(note),
                theme::numeric(8.0),
                color,
            );
        }
    }
    let hint = "Click a key to make it the root";
    let corner = rect.left_top() + vec2(5.0, 2.0);
    if let Some(keytrack) = keytrack {
        // SamplerViews.cs:687 and `device.sampler.range_root_keytrack`.
        let caption = format!(
            "range {} — {} · root {} · keytrack {}",
            note_name(low),
            note_name((low + 48).min(127)),
            note_name(root),
            PERCENT.format(keytrack)
        );
        let taken = painter.text(
            corner,
            Align2::LEFT_TOP,
            caption,
            theme::numeric(9.0),
            muted,
        );
        let galley = painter.layout_no_wrap(hint.to_owned(), theme::readable(9.0), muted);
        let left = rect.right() - 5.0 - galley.size().x;
        if taken.right() + 8.0 < left {
            painter.galley(pos2(left, rect.top() + 2.0), galley, muted);
        }
        response.on_hover_text(
            "Click a key to make it the root — the key that plays the sample as recorded",
        );
    } else {
        let range = format!("{}–{}", note_name(low), note_name((low + 48).min(127)));
        painter.text(corner, Align2::LEFT_TOP, range, theme::numeric(9.0), muted);
        if rect.width() > 260.0 {
            let corner = rect.right_top() + vec2(-5.0, 2.0);
            painter.text(corner, Align2::RIGHT_TOP, hint, theme::readable(9.0), muted);
        }
        response.on_hover_text(hint);
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::lowest;

    #[test]
    fn the_keyboard_follows_the_root_an_octave_at_a_time() {
        // SamplerViews.cs:623-627.
        for (root, low) in [
            (0, 0),
            (14, 0),
            (15, 12),
            (38, 24),
            (39, 36),
            (81, 36),
            (82, 48),
        ] {
            assert_eq!(lowest(root), low, "root {root}");
        }
        assert_eq!(lowest(127), 84);
    }
}
