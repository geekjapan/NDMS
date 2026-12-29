// SPDX-License-Identifier: AGPL-3.0-only
// PreviewPlayer.cs, PreviewWaveform. Copyright (c) 2026 Nota DAW Team and contributors.

use std::sync::{Arc, LazyLock};

use eframe::egui::{self, Pos2, Rect, Stroke, Ui, pos2};
use ndms_io::SamplePreview;
use rustfft::{Fft, FftPlanner, num_complex::Complex32};

use crate::{settings::Translation, theme};

pub(super) const WINDOW: usize = 2048;
const LOW: f32 = 30.;
const HIGH: f32 = 20_000.;
const FLOOR: f32 = -72.;

fn x_fraction(hz: f32) -> f32 {
    (hz / LOW).ln() / (HIGH / LOW).ln()
}

pub(super) fn draw(ui: &Ui, plot: Rect, voice: Option<&SamplePreview>) {
    let tr = &Translation::shared(ui.ctx());
    // PreviewPlayer.cs:1068-1146.
    let painter = ui.painter_at(plot);
    for (hz, label) in [(100., "100"), (1000., "1k"), (10_000., "10k")] {
        let x = plot.left() + plot.width() * x_fraction(hz);
        painter.vline(x, plot.y_range(), Stroke::new(0.5, theme::role("VizGrid")));
        painter.text(
            pos2(x + 2., plot.bottom()),
            egui::Align2::LEFT_BOTTOM,
            label,
            egui::FontId::proportional(9.),
            theme::role("TextAxis"),
        );
    }
    let mut samples = [0.; WINDOW];
    if let Some(rate) = voice.and_then(|voice| voice.read_scope(&mut samples)) {
        painter.add(egui::Shape::line(
            curve(&samples, rate, plot),
            Stroke::new(1.5, theme::role("VizInk")),
        ));
    } else {
        painter.text(
            plot.center(),
            egui::Align2::CENTER_CENTER,
            tr.text("Play to see the spectrum"),
            egui::TextStyle::Small.resolve(ui.style()),
            theme::role("TextTertiary"),
        );
    }
}

pub(super) fn curve(samples: &[f32; WINDOW], rate: u32, plot: Rect) -> Vec<Pos2> {
    static FFT: LazyLock<Arc<dyn Fft<f32>>> =
        LazyLock::new(|| FftPlanner::new().plan_fft_forward(WINDOW));
    static HANN: LazyLock<[f32; WINDOW]> = LazyLock::new(|| {
        std::array::from_fn(|i| {
            0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (WINDOW - 1) as f32).cos()
        })
    });
    let mut bins: [_; WINDOW] = std::array::from_fn(|i| Complex32::new(samples[i] * HANN[i], 0.));
    FFT.process(&mut bins);
    let db: [f32; WINDOW / 2] =
        std::array::from_fn(|i| 20. * (bins[i].norm() * 4. / WINDOW as f32 + 1e-9).log10());
    let columns = (plot.width() / 2.).max(2.) as usize;
    let bin = |column| {
        let hz = LOW * (HIGH / LOW).powf(column as f32 / columns as f32);
        hz * WINDOW as f32 / rate as f32
    };
    (0..=columns)
        .map(|column| {
            let start = bin(column);
            let lo = (start as usize).clamp(1, db.len() - 2);
            let hi = (bin(column + 1) as usize).clamp(lo, db.len() - 1);
            // Use the loudest bin per column. Interpolate where a low-frequency
            // bin spans more than one column.
            let level = if lo == hi {
                egui::lerp(db[lo]..=db[lo + 1], (start - lo as f32).clamp(0., 1.))
            } else {
                db[lo..=hi].iter().copied().fold(FLOOR, f32::max)
            };
            pos2(
                plot.left() + plot.width() * column as f32 / columns as f32,
                plot.top() + plot.height() * (level / FLOOR).clamp(0., 1.),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_spectrum_tracks_the_output_rate_and_gain_on_log_axes() {
        let plot = Rect::from_min_max(pos2(0., 0.), pos2(600., 72.));
        let tone = std::array::from_fn(|i| (std::f32::consts::TAU * i as f32 / 16.).sin() * 0.25);
        for rate in [32_000, 48_000] {
            let peak = curve(&tone, rate, plot)
                .into_iter()
                .min_by(|a, b| a.y.total_cmp(&b.y))
                .unwrap();
            assert!((peak.x - plot.width() * x_fraction(rate as f32 / 16.)).abs() <= 4.);
            assert!((peak.y - 12.04).abs() < 0.1, "{peak:?}");
        }
        assert!(
            curve(&[0.; WINDOW], 48_000, plot)
                .iter()
                .all(|p| p.y == plot.bottom())
        );
    }
}
