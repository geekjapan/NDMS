// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// SamplerModView.cs and SamplerModel.cs at ea4778c2.

use eframe::egui::{Align2, Color32, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};

use super::{Chain, Controls};
use crate::theme::{self, MUTED, WELL, role};

pub(super) const SHAPES: [&str; 5] = ["Sine", "Tri", "Saw", "Sqr", "S&H"];
pub(super) const DIVISIONS: [&str; 8] = ["2/1", "1/1", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"];

pub(super) fn show(
    ui: &mut Ui,
    chain: Chain<'_>,
    controls: Controls<'_>,
    live: Option<ndms_instruments::LfoPlayback>,
) {
    let width = ui.available_width().max(1.);
    let stacked = width < 330.;
    let (rect, _) = ui.allocate_exact_size(
        vec2(width, if stacked { 154. } else { 74. }),
        Sense::hover(),
    );
    let (lfo, pitch) = if stacked {
        (
            rect.with_max_y(rect.center().y - 3.),
            rect.with_min_y(rect.center().y + 3.),
        )
    } else {
        let split = rect.left() + ((width - 6.) * 0.55).floor();
        (rect.with_max_x(split), rect.with_min_x(split + 6.))
    };
    // SamplerModView.cs:59-132.
    let graph = |rect: Rect, title: &str, value: &str, color: Color32| {
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3., theme::color(WELL));
        let plot = rect.shrink2(vec2(8., 14.));
        painter.hline(
            plot.x_range(),
            plot.center().y,
            Stroke::new(1., role("VizGrid")),
        );
        painter.text(
            rect.left_top() + vec2(6., 2.),
            Align2::LEFT_TOP,
            title,
            theme::readable(10.),
            role("TextTertiary"),
        );
        painter.text(
            rect.right_top() + vec2(-6., 2.),
            Align2::RIGHT_TOP,
            value,
            theme::numeric(10.),
            color,
        );
        (painter, plot)
    };
    let shape = SHAPES[(controls.value(32) * 4.).round() as usize];
    let rate = if controls.value(31) >= 0.5 {
        DIVISIONS[(controls.value(30) * 7.).round() as usize].to_owned()
    } else {
        format!("{:.2} Hz", 0.05 * 600_f64.powf(controls.value(30)))
    };
    let (painter, plot) = graph(lfo, &format!("LFO · {shape}"), &rate, role("Teal"));
    painter.vline(
        plot.center().x,
        plot.y_range(),
        Stroke::new(1., role("VizGrid")),
    );
    // Use effective controls for both rack and track previews without opening the state file on repaint.
    let params: Vec<_> = controls.params.iter().map(|param| param.value()).collect();
    let instrument = serde_json::json!({"kind":super::KIND,"sampler":{"params":params}});
    let mut samples = [0.; 128];
    if let Ok((count, position)) = ndms_instruments::instrument_lfo_preview(
        chain.session.document(),
        &instrument,
        None,
        [0; 3],
        live,
        &mut samples,
    ) && count > 1
    {
        let points = samples[..count]
            .iter()
            .enumerate()
            .map(|(i, sample)| {
                pos2(
                    plot.left() + plot.width() * i as f32 / count as f32,
                    plot.center().y - sample * plot.height() * 0.5,
                )
            })
            .collect();
        painter.add(Shape::line(points, Stroke::new(1.5, role("Teal"))));
        if position.phase >= 0. {
            painter.circle(
                pos2(
                    plot.left() + plot.width() * position.phase,
                    plot.center().y - position.value * plot.height() * 0.5,
                ),
                3.5,
                role("AccentBright"),
                Stroke::new(1.5, role("SurfaceCard")),
            );
            ui.ctx().request_repaint();
        }
    }

    let amount = (controls.value(40) - 0.5) * 96.;
    let label = if amount.abs() < 0.05 {
        "0 st".to_owned()
    } else {
        format!("{amount:+.1} st").replace('-', "−")
    };
    let active = amount.abs() > 0.48;
    let color = role(if active {
        "AccentBright"
    } else {
        "TextTertiary"
    });
    let (painter, plot) = graph(pitch, "Pitch env", &label, color);
    // The time controls already store the logarithmic fractions used by the graph.
    let attack = controls.value(38).clamp(0.04, 0.9) as f32 * 0.45;
    let decay = controls.value(39).clamp(0.05, 0.95) as f32 * 0.5;
    let base = plot.left_center();
    let peak = base
        + vec2(
            plot.width() * attack,
            -amount as f32 / 48. * plot.height() * 0.5,
        );
    let end = pos2(peak.x + plot.width() * decay, base.y);
    let ink = if active { color } else { role("TextSecondary") };
    painter.add(Shape::convex_polygon(
        vec![base, peak, end],
        color.gamma_multiply_u8(0x20),
        Stroke::NONE,
    ));
    painter.add(Shape::line(
        vec![base, peak, end, plot.right_center()],
        Stroke::new(1.5, ink),
    ));
    let attack_ms = 0.5 * 8000_f64.powf(controls.value(38));
    let decay_ms = 2. * 3000_f64.powf(controls.value(39));
    painter.text(
        pitch.center_bottom() - vec2(0., 2.),
        Align2::CENTER_BOTTOM,
        format!("A {attack_ms:.1} ms · D {decay_ms:.1} ms"),
        theme::numeric(10.),
        theme::color(MUTED),
    );
}
