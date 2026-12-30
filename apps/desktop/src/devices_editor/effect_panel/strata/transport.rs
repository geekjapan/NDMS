// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota StrataDeviceBody at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{Align, FontSelection, TextStyle, text::LayoutJob};

use super::{Button, LAYERS, Loop, Panel, RichText, Sense, Ui, egui, saved};
use crate::theme::{WELL, color as themed, role};

const ACTIONS: [&str; 4] = ["Record", "Overdub", "Play", "Stop"];

fn captions(panel: &Panel<'_>, mode: u32, count: usize, counting: bool) -> [String; 4] {
    let next = count + 1;
    let when = match panel.value(3).round() as u32 {
        0 => "now",
        1 => "next bar",
        _ => "next beat",
    };
    let [record, overdub, play, stop] = if counting {
        ["", "", "", "cancel count-in"]
    } else if count == 0 {
        let start = if panel.value(4) > 0.5 {
            "after a count-in"
        } else {
            "start the loop"
        };
        [start, start, "", ""]
    } else if mode == 1 {
        [
            "close, then play",
            "close, add layer 2",
            "close, then play",
            "close, then stop",
        ]
    } else {
        let [record, overdub] = if count >= LAYERS {
            ["layers full"; 2].map(String::from)
        } else if mode == 3 {
            ["recording"; 2].map(String::from)
        } else {
            [
                format!("layer {next} · loop top"),
                format!("layer {next} · {when}"),
            ]
        };
        let play = if mode == 4 {
            "from the top"
        } else {
            "all layers"
        };
        let stop = match (mode, when) {
            (4, _) => "stopped".into(),
            (_, "now") => when.into(),
            _ => format!("at the {when}"),
        };
        return [record, overdub, play.into(), stop];
    };
    [record, overdub, play, stop].map(String::from)
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>, stored: Loop<'_>, small: bool) {
    let scope = panel.scope.get(..35);
    let live = scope.is_some() && stored.kept && panel.card.value["bypassed"] != true;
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
    } else if let Some(saved) = stored.saved
        && let Some(saved_bars) = saved::bars(ui, panel, saved)
    {
        bars = saved_bars;
        beats = panel.session.document().manifest()["transport"]["timeSigNumerator"]
            .as_u64()
            .unwrap_or(4)
            .clamp(1, 32) as u32;
    }

    let total = bars.saturating_mul(beats);
    let caption = role("TextTertiary"); // StrataDeviceBody.cs:182,506
    ui.horizontal_wrapped(|ui| {
        if let Some(s) = scope.filter(|_| counting) {
            ui.strong(format!("−{:.0}", s[30]));
            ui.colored_label(caption, loc("Count-in"));
        } else if mode == 1 {
            ui.colored_label(caption, loc("Recording first loop"));
        } else if total > 0 {
            let beat = ((phase * total as f32) as u32).min(total - 1);
            ui.strong(format!("{}.{}", beat / beats + 1, beat % beats + 1));
            ui.colored_label(
                caption,
                format!("of {bars} {}", if bars == 1 { "bar" } else { "bars" }),
            );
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
    painter.rect_filled(rect, 3, themed(WELL));
    // StrataDeviceBody.cs:505
    for i in 0..ticks {
        let x = rect.left() + rect.width() * (i as f32 + 0.5) / ticks as f32;
        let lit = matches!(mode, 2 | 3) && i <= (phase * ticks as f32) as u32;
        let width = if i % group == 0 { 2.0 } else { 1.0 };
        painter.vline(
            x,
            rect.shrink(2.0).y_range(),
            (width, role(if lit { "Accent" } else { "BorderStrong" })),
        );
    }

    let add = count < LAYERS && mode != 3;
    let enabled = [
        !counting && add,
        !counting && add,
        !counting && count > 0 && mode != 2,
        count > 0 && mode != 4,
    ];
    let mut captions = if live {
        captions(panel, mode, count, counting)
    } else {
        Default::default()
    };
    if let Some(caption) = pending.and_then(|id| captions.get_mut(id)) {
        *caption = "waiting".into();
    }
    for row in [0, 2] {
        ui.columns(2, |columns| {
            for (id, ui) in (row..).zip(columns) {
                // StrataDeviceBody.cs:210,533-540
                let on = if counting {
                    id == 0
                } else {
                    [1, 3, 2, 4][id] == mode
                };
                let [ink, bright] = if id == 0 {
                    ["Record"; 2]
                } else {
                    ["Accent", "AccentBright"]
                }
                .map(role);
                let mut text = LayoutJob::default();
                let font = || FontSelection::Style(TextStyle::Button);
                let mut name = RichText::new(ACTIONS[id]);
                if on {
                    name = name.color(bright);
                }
                name.append_to(&mut text, ui.style(), font(), Align::Center);
                if !captions[id].is_empty() {
                    RichText::new(format!("\n{}", captions[id]))
                        .small()
                        .color(caption)
                        .append_to(&mut text, ui.style(), font(), Align::Center);
                }
                let mut button = Button::new(text)
                    .selected(on)
                    .min_size(egui::vec2(ui.available_width(), 24.0))
                    .wrap();
                if on {
                    button = button.fill(ink.gamma_multiply_u8(0x24)).stroke((1.0, ink));
                } else if pending == Some(id) {
                    button = button.stroke((1.0, role("BorderBrass")));
                }
                if ui.add_enabled(live && enabled[id], button).clicked() {
                    panel.device_action(id as u32, 0, 0.0);
                }
            }
        });
    }
    if scope.is_some() && !small {
        ui.horizontal_wrapped(|ui| {
            for (id, name, ready) in [(4, "Undo layer", live), (5, "Clear", true)] {
                if ui
                    .add_enabled(ready && count > 0, Button::new(name))
                    .clicked()
                {
                    panel.device_action(id, 0, 0.0);
                }
            }
        });
    }
    if !live {
        ui.weak(if stored.kept {
            "Start playback with Strata enabled"
        } else {
            "Loop recording needs Strata on a track or in a rack"
        });
    }
}
