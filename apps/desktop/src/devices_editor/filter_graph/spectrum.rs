// SPDX-License-Identifier: AGPL-3.0-only
// Instrument output spectrum follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::f32::consts::TAU;

use eframe::egui::{Id, Ui};

use super::response::Filter;

pub(crate) const SPECTRUM_SAMPLES: usize = 2048;
pub(super) const BANDS: usize = 128;
/// How long the pinned graph waits between two readings, in seconds.
const READING: f64 = 0.033;

pub(super) fn bands(rate: f64, samples: &[f32], filter: &Filter) -> Option<[f32; BANDS]> {
    spectrum_bands(rate, samples, |x| filter.axis_hz(x))
}

#[derive(Clone)]
struct Heard {
    bands: [f32; BANDS],
    read: f64,
}

/// The bands a graph shows: quick to rise, slow to fall, and gone once all are near the floor
/// (FilterGraphBase.cs:371-376). Without a signal to read they are hidden at once.
pub(super) fn follow(
    ui: &Ui,
    graph: Id,
    signal: Option<(f64, &[f32])>,
    filter: &Filter,
) -> Option<[f32; BANDS]> {
    let (rate, samples) = signal.filter(|(_, samples)| samples.len() >= SPECTRUM_SAMPLES)?;
    let key = graph.with("spectrum");
    let now = ui.input(|input| input.time);
    let mut heard = ui.data(|data| data.get_temp(key)).unwrap_or(Heard {
        bands: [-120.0; BANDS],
        read: f64::NEG_INFINITY,
    });
    // Two frames at 60 Hz are a little longer than one reading.
    if now - heard.read >= READING - 0.001 {
        heard.settle(bands(rate, samples, filter));
        heard.read = now;
        ui.data_mut(|data| data.insert_temp(key, heard.clone()));
    }
    let shown = heard.bands.iter().any(|&db| db > -88.0);
    if shown {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(READING));
    }
    shown.then_some(heard.bands)
}

impl Heard {
    fn settle(&mut self, signal: Option<[f32; BANDS]>) {
        let signal = signal.unwrap_or([-120.0; BANDS]);
        for (shown, db) in self.bands.iter_mut().zip(signal) {
            *shown += (db - *shown) * if db > *shown { 0.6 } else { 0.15 };
        }
    }
}

pub(crate) fn spectrum_bands<const N: usize>(
    rate: f64,
    samples: &[f32],
    hz: impl Fn(f64) -> f64,
) -> Option<[f32; N]> {
    let bins = magnitudes(rate, samples)?;
    Some(std::array::from_fn(|band| {
        let index_at = |edge| hz(edge as f64 / N as f64) * SPECTRUM_SAMPLES as f64 / rate;
        let from = (index_at(band).floor() as usize).max(1);
        let to = (index_at(band + 1).ceil() as usize).min(SPECTRUM_SAMPLES / 2 - 1);
        peak(bins.get(from..=to))
    }))
}

/// The bands of Nota Remote's display, which leave the bin at their upper edge to the next one
/// (DisplaySpectrum.cs, `Update`).
pub(crate) fn display_bands(rate: f64, samples: &[f32]) -> Option<[f32; 64]> {
    let last = SPECTRUM_SAMPLES / 2;
    let bins = magnitudes(rate, samples)?;
    Some(std::array::from_fn(|band| {
        let index_at =
            |edge| 20. * 1000_f64.powf(edge as f64 / 64.) * SPECTRUM_SAMPLES as f64 / rate;
        let from = (index_at(band) as usize).clamp(1, last - 1);
        let to = (index_at(band + 1).ceil() as usize).clamp(from + 1, last);
        peak(bins.get(from..to))
    }))
}

fn peak(bins: Option<&[f32]>) -> f32 {
    let peak = bins.unwrap_or_default().iter().copied().fold(0.0, f32::max);
    let magnitude = peak * (4.0 / (SPECTRUM_SAMPLES - 1) as f32);
    20.0 * magnitude.max(1e-6).log10()
}

/// Hann-windowed bin magnitudes, or none for silence.
fn magnitudes(rate: f64, samples: &[f32]) -> Option<Vec<f32>> {
    if !rate.is_finite() || rate <= 0.0 {
        return None;
    }
    let samples = samples.last_chunk::<SPECTRUM_SAMPLES>()?;
    if !samples.iter().all(|sample| sample.is_finite())
        || !samples.iter().any(|sample| sample.abs() > 1e-5)
    {
        return None;
    }

    let mut bins = [[0.0; 2]; SPECTRUM_SAMPLES];
    for (i, &sample) in samples.iter().enumerate() {
        let index = i.reverse_bits() >> (usize::BITS - SPECTRUM_SAMPLES.trailing_zeros());
        let window = 0.5 - 0.5 * (TAU * i as f32 / (SPECTRUM_SAMPLES - 1) as f32).cos();
        bins[index][0] = sample * window;
    }
    let mut size = 2;
    while size <= SPECTRUM_SAMPLES {
        let half = size / 2;
        for i in 0..half {
            let (sin, cos) = (-TAU * i as f32 / size as f32).sin_cos();
            for chunk in bins.chunks_exact_mut(size) {
                let [re, im] = chunk[i + half];
                let rotated = [re * cos - im * sin, re * sin + im * cos];
                let [re, im] = chunk[i];
                chunk[i] = [re + rotated[0], im + rotated[1]];
                chunk[i + half] = [re - rotated[0], im - rotated[1]];
            }
        }
        size *= 2;
    }

    let bins = bins[..SPECTRUM_SAMPLES / 2].iter();
    Some(bins.map(|&[re, im]| re.hypot(im)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_band_stops_below_the_bin_at_its_upper_edge() {
        // At 48 kHz band 34 ends inside bin 37, so its upper edge rounds up to bin 38.
        // A tone in bin 39 reaches bin 38 at half its height.
        let tone: Vec<_> = (0..SPECTRUM_SAMPLES)
            .map(|i| (TAU * 39.0 * i as f32 / SPECTRUM_SAMPLES as f32).sin())
            .collect();
        let phone = display_bands(48_000.0, &tone).unwrap();
        assert!(phone[35].abs() < 0.1 && phone[34] < -60.0, "{phone:?}");
        let card: [f32; 64] = spectrum_bands(48_000.0, &tone, |x| 20.0 * 1000_f64.powf(x)).unwrap();
        assert!((card[34] + 6.0).abs() < 0.1, "{card:?}");
    }
}
