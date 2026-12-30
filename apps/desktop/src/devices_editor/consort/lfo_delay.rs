// SPDX-License-Identifier: AGPL-3.0-only
// Delay tap display follows ConsortViews.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use crate::settings::loc;

pub(super) fn show(
    ui: &mut Ui,
    controls: &mut Controls<'_, '_>,
    params: &[Parameter],
    patch: &Patch,
) {
    let Some(
        [
            wave,
            rate,
            sync,
            pitch,
            cut,
            pwm,
            dest,
            time,
            spacing,
            feedback,
            mix,
            ping,
            digital,
        ],
    ) = params.get(54..67)
    else {
        return;
    };
    ui.horizontal_wrapped(|ui| {
        ui.strong(loc("LFO"));
        patch.indicator(ui, &[O(1)]);
        patch.indicator(ui, &[I(1)]);
        controls.options(ui, wave);
    });
    ui.horizontal_wrapped(|ui| {
        controls.field(ui, rate, "Rate");
        controls.toggle(ui, sync, "Sync");
        controls.options(ui, dest);
    });
    ui.horizontal_wrapped(|ui| {
        controls.field(ui, pitch, "Pitch");
        controls.field(ui, cut, "Cutoff");
        controls.field(ui, pwm, "PWM");
    });
    ui.separator();
    let left = 20. * 75f64.powf(time.value());
    let right = (left + (spacing.value() - 0.5) * 1000.).clamp(5., 2000.);
    let is_digital = digital.value() > 0.5;
    ui.horizontal_wrapped(|ui| {
        ui.strong(if is_digital {
            "Delay · digital"
        } else {
            "Analog delay · BBD"
        });
        ui.label(format!("L {left:.0} · R {right:.0} ms"));
        controls.options(ui, ping);
        controls.toggle(ui, digital, "Digital");
    });
    taps(
        ui,
        [left, right],
        feedback.value(),
        mix.value(),
        ping.value() > 0.5,
        is_digital,
    );
    ui.horizontal_wrapped(|ui| {
        controls.field(ui, time, "Time");
        controls.field(ui, spacing, "Spacing");
        controls.field(ui, feedback, "Feedback");
        controls.field(ui, mix, "Mix");
    });
}

fn taps(ui: &mut Ui, times: [f64; 2], feedback: f64, mix: f64, ping: bool, digital: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 78.), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3., theme::color(theme::WELL));
    let mid = rect.center().y;
    painter.hline(
        rect.x_range(),
        mid,
        Stroke::new(1., theme::role("BorderDefault")),
    );
    let span = [
        250., 500., 750., 1000., 1500., 2000., 3000., 4000., 5000., 6000., 8000., 10000.,
    ]
    .into_iter()
    .find(|&ms| ms >= times[0].max(times[1]) * 4.2 * 1.08)
    .unwrap_or(10000.);
    let mut elapsed = 0.;
    // ConsortViews.cs:278
    let colors = [theme::role("TextTertiary"), theme::role("VizInk")];
    for i in 0..16 {
        let ch = i % 2;
        let (t, repeats) = if ping {
            elapsed += times[ch];
            (elapsed, i)
        } else {
            (times[ch] * (1 + i / 2) as f64, i / 2)
        };
        let amp = mix.max(0.15) * feedback.powi(repeats as i32);
        let height = 26. * (1. + amp.max(1e-9).log10() * (20. / 48.)).clamp(0., 1.) as f32;
        if t > span || height < 1. {
            continue;
        }
        let x = rect.left() + 7. + (rect.width() - 14.) * (t / span) as f32;
        let y = if ch == 0 { mid - 3. - height } else { mid + 3. };
        painter.rect_filled(
            egui::Rect::from_min_size(egui::pos2(x - 1.5, y), egui::vec2(3., height)),
            0.,
            colors[ch],
        );
    }
    let font = egui::FontId::monospace(10.);
    let area = rect.shrink(3.);
    painter.text(
        area.left_top(),
        egui::Align2::LEFT_TOP,
        "L",
        font.clone(),
        colors[0],
    );
    painter.text(
        area.left_bottom(),
        egui::Align2::LEFT_BOTTOM,
        "R",
        font.clone(),
        colors[1],
    );
    let mode = if digital { "digital" } else { "compander on" };
    painter.text(
        area.right_top(),
        egui::Align2::RIGHT_TOP,
        format!("fb {:.0}% · {mode}", feedback * 100.),
        font.clone(),
        theme::role("TextSecondary"),
    );
    let axis = if span < 1000. {
        format!("{span} ms")
    } else {
        format!("{} s", span / 1000.)
    };
    painter.text(
        area.right_bottom(),
        egui::Align2::RIGHT_BOTTOM,
        axis,
        font,
        theme::role("TextDisabled"),
    );
}
