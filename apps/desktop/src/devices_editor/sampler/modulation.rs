// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// SamplerModView.cs and SamplerModel.cs at ea4778c2.

use eframe::egui::{Align2, Color32, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};

use super::{ATTACK, Fields, KIND, OCTAVES, PERCENT, RELEASE, Target, Unit, dimmed, row};
use crate::theme::{self, MUTED, WELL, role};

const SHAPES: [&str; 5] = ["Sine", "Tri", "Saw", "Sqr", "S&H"];
const RATE: Unit = Unit::Hertz(0.05, 30.0);
const DIVISIONS: [&str; 8] = ["2/1", "1/1", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"];

pub(super) fn show(ui: &mut Ui, fields: &mut Fields<'_>, target: Target<'_>) {
    preview(ui, fields, target.lfo());
    let synced = fields.on("lfosync");
    ui.horizontal_wrapped(|ui| {
        fields.chips(ui, "lfoshape", "LFO", &SHAPES);
        fields.toggle(ui, "lfosync", "Sync");
        fields.toggle(ui, "lforetrig", "Retrig");
    });
    row(ui, |ui| {
        if synced {
            fields.scrolled_menu(ui, "lforate", "Rate", &DIVISIONS);
        } else {
            fields.number(ui, "lforate", "Rate", RATE);
        }
        fields.number(ui, "lfopitch", "→ Pitch", Unit::Range(-24.0, 24.0, "st", 1));
        fields.number(ui, "lfocutoff", "→ Cutoff", OCTAVES);
        fields.number(ui, "lfovol", "→ Volume", PERCENT);
        fields.number(ui, "lfopan", "→ Pan", PERCENT);
        fields.number(ui, "wheellfo", "Wheel", PERCENT);
    });
    row(ui, |ui| {
        fields.number(
            ui,
            "penvamt",
            "Pitch env",
            Unit::Range(-48.0, 48.0, "st", 1),
        );
        // Its times say nothing while the envelope moves no pitch.
        dimmed(ui, (fields.value("penvamt") - 0.5).abs() < 0.005, |ui| {
            fields.number(ui, "penvatt", "Attack", ATTACK);
            fields.number(ui, "penvdec", "Decay", RELEASE);
        });
        fields.number(ui, "panrandom", "Random pan", PERCENT);
        fields.number(ui, "spread", "Key spread", PERCENT);
    });
}

fn preview(ui: &mut Ui, fields: &Fields<'_>, live: Option<ndms_instruments::LfoPlayback>) {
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
    let shape = SHAPES[(fields.value("lfoshape") * 4.).round() as usize];
    let rate = if fields.on("lfosync") {
        DIVISIONS[(fields.value("lforate") * 7.).round() as usize].to_owned()
    } else {
        RATE.format(fields.value("lforate"))
    };
    let (painter, plot) = graph(lfo, &format!("LFO · {shape}"), &rate, role("Teal"));
    painter.vline(
        plot.center().x,
        plot.y_range(),
        Stroke::new(1., role("VizGrid")),
    );
    // Use effective controls for both rack and track previews without opening the state file on repaint.
    let params: Vec<_> = fields.params.iter().map(|param| param.value()).collect();
    let instrument = serde_json::json!({"kind":KIND,"sampler":{"params":params}});
    let mut samples = [0.; 128];
    if let Ok((count, position)) = ndms_instruments::instrument_lfo_preview(
        fields.chain.session.document(),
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

    let amount = (fields.value("penvamt") - 0.5) * 96.;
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
    let attack = fields.value("penvatt").clamp(0.04, 0.9) as f32 * 0.45;
    let decay = fields.value("penvdec").clamp(0.05, 0.95) as f32 * 0.5;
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
    painter.text(
        pitch.center_bottom() - vec2(0., 2.),
        Align2::CENTER_BOTTOM,
        format!(
            "A {} · D {}",
            ATTACK.format(fields.value("penvatt")),
            RELEASE.format(fields.value("penvdec"))
        ),
        theme::numeric(10.),
        theme::color(MUTED),
    );
}
