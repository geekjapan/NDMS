// SPDX-License-Identifier: AGPL-3.0-only
// Live measurements follow CompressorDeviceBody and CompGrHistoryView at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::Ui;

use super::Panel;

const GR_TICKS: usize = 240;
const CREST_TICKS: usize = 18;

pub(super) fn level(linear: f32) -> String {
    let db = 20. * linear.log10();
    if db > -99. {
        format!("{db:.1}")
    } else {
        "−∞".into()
    }
}

pub(super) fn reduction(db: f32) -> String {
    if db > 0.05 {
        format!("−{db:.1}")
    } else {
        "0.0".into()
    }
}

// The card samples GR at 60 Hz. The engine's millisecond ring belongs to Motion.
#[derive(Clone)]
pub(super) struct Readings {
    pub history: [f32; GR_TICKS],
    peaks: [[f32; 2]; CREST_TICKS],
    tick: u64,
}

impl Readings {
    fn id(ui: &Ui, panel: &Panel<'_>) -> eframe::egui::Id {
        ui.id()
            .with(("compressor-meter", panel.stamp.generation, panel.card.id))
    }
    pub fn update(ui: &Ui, panel: &Panel<'_>) -> Self {
        if panel.scope.len() >= super::HEADER && ui.is_rect_visible(ui.available_rect_before_wrap())
        {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(16));
        }
        let id = Self::id(ui, panel);
        let tick = (ui.input(|i| i.time) * 60.).round() as u64 + 1;
        let mut data = ui.data(|d| d.get_temp::<Self>(id)).unwrap_or(Self {
            history: [0.; GR_TICKS],
            peaks: [[0.; 2]; CREST_TICKS],
            tick: tick - 1,
        });
        let elapsed = tick.saturating_sub(data.tick);
        if elapsed > 0 {
            let gr = (elapsed as usize).min(data.history.len());
            let pk = (elapsed as usize).min(data.peaks.len());
            let header = panel.scope.get(..5).unwrap_or(&[0.; 5]);
            data.history.rotate_left(gr);
            data.history[GR_TICKS - gr..].fill(header[4].max(0.));
            data.peaks.rotate_left(pk);
            data.peaks[CREST_TICKS - pk..].fill([header[0], header[1]]);
            data.tick = tick;
        }
        data
    }

    pub fn save(self, ui: &Ui, panel: &Panel<'_>) {
        let id = Self::id(ui, panel);
        ui.data_mut(|d| d.insert_temp(id, self));
    }

    pub fn peak(&self) -> f32 {
        self.history.iter().copied().fold(0., f32::max)
    }

    pub fn summary(&self, scope: &[f32]) -> String {
        let (sum, count) = self
            .history
            .iter()
            .filter(|&&v| v > 0.05)
            .fold((0., 0usize), |(sum, n), &v| (sum + v, n + 1));
        let crest = |i: usize| {
            let peak = self.peaks.iter().map(|pair| pair[i]).fold(0., f32::max);
            let rms = scope[i + 2];
            if peak > 1e-5 && rms > 1e-5 {
                format!("{:.1}", 20. * (peak / rms).log10())
            } else {
                "–".into()
            }
        };
        format!(
            "GR avg {} · peak {} dB · crest {} → {}",
            reduction(sum / count.max(1) as f32),
            reduction(self.peak()),
            crest(0),
            crest(1)
        )
    }
}

pub(super) fn window(panel: &Panel<'_>) -> usize {
    let want = 4. * (panel.value(2) + panel.value(3) + panel.value(17));
    [300, 600, 1000, 1500]
        .into_iter()
        .find(|&ms| ms as f64 >= want)
        .unwrap_or(2000)
}

pub(super) fn hits(trace: &[f32]) -> usize {
    let mut armed = true;
    let mut count = 0;
    for &v in trace {
        if armed && v > 1. {
            count += 1;
            armed = false;
        } else if v < 0.5 {
            armed = true;
        }
    }
    count
}

// Count a sustained reduction as one hit, but only time a rise that began
// inside the window. A flat top contributes to hold, not to rise or recovery.
pub(super) fn timing(trace: &[f32]) -> String {
    let mut armed = false;
    let mut onset = None;
    for (i, &v) in trace.iter().enumerate() {
        if v < 0.5 {
            armed = true;
        } else if armed && v > 1. {
            onset = Some(i);
            armed = false;
        }
    }
    let Some(mut start) = onset else {
        let held = trace.iter().copied().fold(0., f32::max);
        return if held > 1. {
            format!("Reduction held near −{held:.1} dB")
        } else {
            "No reduction".into()
        };
    };
    while start > 0 && trace[start - 1] >= 0.5 {
        start -= 1;
    }
    let mut peak = start;
    while peak + 1 < trace.len() && trace[peak + 1] >= trace[peak] {
        peak += 1;
    }
    let mut reach = start;
    if peak + 1 == trace.len() {
        reach = peak;
    } else {
        while reach < peak && trace[reach] < 0.9 * trace[peak] {
            reach += 1;
        }
    }
    let mut end = peak;
    let recovered = 0.37 * trace[peak];
    while end + 1 < trace.len() && trace[end] > recovered && trace[end + 1] <= trace[end] + 0.5 {
        end += 1;
    }
    let recovery = if trace[end] <= recovered {
        format!("{:.1} ms", (end - peak) as f32)
    } else {
        "–".into()
    };
    let count = hits(trace);
    format!(
        "Rise {:.1} ms · Recovery {recovery} · {count} hit{}",
        ((reach - start) as f32).max(0.5),
        if count == 1 { "" } else { "s" }
    )
}
