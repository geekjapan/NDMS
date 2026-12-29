// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota StrataDeviceBody at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{AMBER, Button, DANGER, GRID, LAYERS, Panel, Sense, Ui, WELL, egui, saved};

const ACTIONS: [&str; 6] = ["Record", "Overdub", "Play", "Stop", "Undo layer", "Clear"];

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>, small: bool) {
    let scope = panel.scope.get(..35);
    let live = scope.is_some() && panel.card.value["bypassed"] != true;
    let mode = scope.map_or(0, |s| s[0] as u32);
    let count = scope.map_or(0, |s| s[3] as usize);
    let counting = scope.is_some_and(|s| s[30] > 0.0);
    let pending = scope.and_then(|s| usize::try_from(s[33] as i32).ok());

    let mut bars = 0;
    let mut beats = 4;
    let mut phase = 0.0;
    if let Some(s) = scope {
        if count > 0 && mode != 1 {
            bars = (s[1] as u32).max(1);
            beats = (s[32] as u32).max(1);
            phase = s[2].clamp(0.0, 1.0);
        }
    } else if let Some(reference) = panel.card.value["state"].as_str()
        && let Some(saved_bars) = saved::bars(ui, panel, reference)
    {
        bars = saved_bars;
        beats = panel.session.document().manifest()["transport"]["timeSigNumerator"]
            .as_u64()
            .unwrap_or(4)
            .clamp(1, 32) as u32;
    }

    let total = bars.saturating_mul(beats);
    ui.horizontal_wrapped(|ui| {
        if let Some(s) = scope.filter(|_| counting) {
            ui.strong(format!("−{:.0}", s[30]));
            ui.label("Count-in");
        } else if mode == 1 {
            ui.colored_label(DANGER, "Recording first loop");
        } else if total > 0 {
            let beat = ((phase * total as f32) as u32).min(total - 1);
            ui.strong(format!("{}.{}", beat / beats + 1, beat % beats + 1));
            ui.weak(format!(
                "of {bars} {}",
                if bars == 1 { "bar" } else { "bars" }
            ));
            if let Some(s) = scope {
                ui.label(format!("{:.1} BPM", s[31]));
            }
        } else {
            ui.strong("–");
        }
    });
    let (ticks, group) = match total {
        0 => (16, 4),
        1..=32 => (total, beats),
        _ => (bars.min(32), 4),
    };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 18.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3, WELL);
    for i in 0..ticks {
        let x = rect.left() + rect.width() * (i as f32 + 0.5) / ticks as f32;
        let lit = matches!(mode, 2 | 3) && i <= (phase * ticks as f32) as u32;
        let width = if i % group == 0 { 2.0 } else { 1.0 };
        painter.vline(
            x,
            rect.shrink(2.0).y_range(),
            (width, if lit { AMBER } else { GRID }),
        );
    }

    let add = count < LAYERS && mode != 3;
    let enabled = [
        !counting && add,
        !counting && add,
        !counting && count > 0 && mode != 2,
        count > 0 && mode != 4,
        count > 0,
        count > 0,
    ];
    let width = ((ui.available_width() - ui.spacing().item_spacing.x) / 2.0).max(0.0);
    ui.horizontal_wrapped(|ui| {
        for (id, name) in ACTIONS.iter().take(if small { 4 } else { 6 }).enumerate() {
            let active = [1, 3, 2, 4].get(id) == Some(&mode);
            let mut button = Button::new(*name).selected(active);
            if small {
                button = button.min_size(egui::vec2(width, 24.0));
            }
            if pending == Some(id) {
                button = button.stroke((1.0, AMBER));
            }
            if ui.add_enabled(live && enabled[id], button).clicked() {
                panel.device_action(id as u32, 0, 0.0);
            }
        }
    });
    if let Some(name) = pending.and_then(|id| ACTIONS.get(id)) {
        ui.weak(format!("Queued · {name}"));
    } else if !live {
        ui.weak("Start playback with Strata enabled");
    } else if counting {
        ui.weak("Stop to cancel count-in");
    }
}
