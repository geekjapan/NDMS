// SPDX-License-Identifier: AGPL-3.0-only
// Time labels follow Nota RulerLabels.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{Align2, Painter, Rangef, Rect, Stroke, pos2};

use crate::theme::{MUTED, SUBTLE, color, numeric};

pub(crate) fn time_text(seconds: f64, decimals: usize) -> String {
    let scale = 10_u64.pow(decimals as u32);
    let units = (seconds.max(0.0) * scale as f64).round() as u64;
    let whole = units / scale;
    let minutes = whole / 60;
    let seconds = whole % 60;
    if decimals == 0 {
        format!("{minutes}:{seconds:02}")
    } else {
        let frac = units % scale;
        format!("{minutes}:{seconds:02}.{frac:0decimals$}")
    }
}

pub(crate) fn paint(
    painter: &Painter,
    rect: Rect,
    start: f64,
    end: f64,
    x_at_seconds: impl Fn(f64) -> f32,
) {
    let reverse = x_at_seconds(end) < x_at_seconds(start);
    let start = start.max(0.0);
    if end <= start || !end.is_finite() || rect.width() <= 0.0 {
        return;
    }
    let minimum_step = (end - start) * 57.0 / f64::from(rect.width());
    let steps = [
        0.001, 0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0,
        60.0, 120.0, 300.0, 600.0, 1200.0, 1800.0, 3600.0,
    ];
    let step = steps
        .into_iter()
        .find(|&step| step >= minimum_step)
        .unwrap_or_else(|| (minimum_step / 3600.0).ceil() * 3600.0);
    let decimals = if step >= 1.0 {
        0
    } else if step >= 0.1 && step != 0.25 {
        1
    } else if step >= 0.01 {
        2
    } else {
        3
    };
    let from = (start / step).ceil() as u64;
    let to = (end / step).floor() as u64;
    let mut label_right = f32::NEG_INFINITY;
    for index in from..=to {
        let index = if reverse { to - (index - from) } else { index };
        let seconds = index as f64 * step;
        let x = x_at_seconds(seconds);
        if !rect.x_range().contains(x) || x < label_right {
            continue;
        }
        painter.vline(
            x,
            Rangef::new(rect.bottom() - 6.0, rect.bottom()),
            Stroke::new(1.0, color(SUBTLE)),
        );
        let label = painter.text(
            pos2(x + 4.0, rect.top() + 1.0),
            Align2::LEFT_TOP,
            time_text(seconds, decimals),
            numeric(10.0),
            color(MUTED),
        );
        label_right = label.right() + 8.0;
    }
}
