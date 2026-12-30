// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::loc;
use crate::settings::{ConnectionPage, Language};

const TICKS: u32 = 50;
const INTERVAL: Duration = Duration::from_millis(100);
const TONE_RATE: u32 = 48_000;

#[derive(Default)]
pub(super) struct Diagnostics {
    cpu: Option<Check>,
    tone: Option<ndms_io::SamplePreview>,
    tone_failed: bool,
}

struct Check {
    next: Instant,
    ticks: u32,
    sum: f32,
    peak: f32,
    start_dropouts: u64,
    dropouts: u64,
}

impl Check {
    fn start(now: Instant, dropouts: u64) -> Self {
        Self {
            next: now + INTERVAL,
            ticks: 0,
            sum: 0.0,
            peak: 0.0,
            start_dropouts: dropouts,
            dropouts: 0,
        }
    }

    fn sample(&mut self, now: Instant, load: f32, dropouts: u64) {
        if self.ticks == TICKS || now < self.next {
            return;
        }
        let load = load.clamp(0.0, 1.0);
        self.sum += load;
        self.peak = self.peak.max(load);
        self.dropouts = dropouts.saturating_sub(self.start_dropouts);
        self.ticks += 1;
        // A delayed UI frame cannot supply readings for missed callbacks.
        self.next = (self.next + INTERVAL).max(now);
    }

    fn verdict(&self) -> (&'static str, egui::Color32) {
        if self.peak > 0.9 || self.dropouts > 0 {
            ("Overloaded. Increase the buffer size.", role("Danger"))
        } else if self.peak > 0.7 {
            ("Near the limit. Consider a larger buffer.", role("Warning"))
        } else {
            ("Plenty of headroom.", role("TextSecondary")) // PreferencesWindow.cs:617
        }
    }

    fn show(&self, ui: &mut Ui, now: Instant, language: Language) {
        if self.ticks < TICKS {
            ui.label(secondary(format!(
                "{}  {} s",
                language.text("Measuring…"),
                (TICKS - self.ticks).div_ceil(10)
            )));
            ui.ctx()
                .request_repaint_after(self.next.saturating_duration_since(now));
        } else {
            let (verdict, color) = self.verdict();
            ui.label(format!(
                "{} {:.1}%   {} {:.1}%   {} {}",
                language.text("Average"),
                self.sum * 100.0 / TICKS as f32,
                language.text("Peak"),
                self.peak * 100.0,
                language.text("Dropouts"),
                self.dropouts
            ));
            ui.colored_label(color, language.text(verdict));
        }
    }
}

// 44 complete cycles, so the repeating preview is continuous at its boundary.
fn tone_samples() -> Vec<[f32; 2]> {
    let gain = 10_f32.powf(-14.0 / 20.0);
    (0..TONE_RATE / 10)
        .map(|n| {
            let phase = std::f64::consts::TAU * 440.0 * f64::from(n) / f64::from(TONE_RATE);
            [phase.sin() as f32 * gain; 2]
        })
        .collect()
}

impl Playback {
    pub(crate) fn stop_audio_tests(&mut self) {
        self.diagnostics = Diagnostics::default();
    }

    pub(crate) fn audio_tests(
        &mut self,
        ui: &mut Ui,
        page: ConnectionPage,
        busy: bool,
        language: Language,
    ) {
        let ready = !busy
            && self.browser_preview_output_available()
            && self.output.as_ref().is_some_and(|output| {
                output.status().callback_count > 0 && !output.status().needs_reconnect
            });
        if !ready {
            self.stop_audio_tests();
        }
        ui.separator();
        match page {
            ConnectionPage::Audio => {
                self.diagnostics.tone = None;
                let now = Instant::now();
                let running = self
                    .diagnostics
                    .cpu
                    .as_ref()
                    .is_some_and(|check| check.ticks < TICKS);
                if ui
                    .add_enabled(ready && !running, quiet_button(language.text("CPU check")))
                    .clicked()
                    && let Some(output) = &self.output
                {
                    self.diagnostics.cpu = Some(Check::start(now, output.xrun_count()));
                }
                if let (Some(check), Some(output)) = (&mut self.diagnostics.cpu, &self.output) {
                    check.sample(now, output.cpu_load(), output.xrun_count());
                    check.show(ui, now, language);
                } else {
                    ui.label(secondary(
                        language.text("Measure audio thread load and dropouts for 5 seconds."),
                    ));
                }
            }
            ConnectionPage::Outputs => {
                self.diagnostics.cpu = None;
                let playing = self
                    .diagnostics
                    .tone
                    .as_ref()
                    .is_some_and(|tone| tone.position_seconds().is_some());
                let label = if playing {
                    "Stop tone"
                } else {
                    "Play test tone"
                };
                if ui
                    .add_enabled(ready, quiet_button(language.text(label)))
                    .clicked()
                {
                    self.diagnostics.tone = if playing {
                        None
                    } else {
                        self.start_sample_preview(Arc::new(tone_samples()), TONE_RATE, 0, true, 1.0)
                            .ok()
                    };
                    self.diagnostics.tone_failed = !playing && self.diagnostics.tone.is_none();
                }
                ui.label(secondary(loc("Main · 440 Hz · −14 dBFS")));
                if self.diagnostics.tone_failed {
                    ui.colored_label(
                        role("Danger"),
                        language.text("Could not start the test tone."),
                    );
                }
            }
            _ => self.stop_audio_tests(),
        }
    }
}

#[test]
fn f2056_cpu_check_measures_fifty_intervals_and_only_new_dropouts() {
    let start = Instant::now();
    for (peak, dropouts, expected) in [
        // PreferencesWindow.cs:613-617
        (0.7, 0, role("TextSecondary")),
        (0.9, 0, role("Warning")),
        (0.91, 0, role("Danger")),
        (0.25, 1, role("Danger")),
    ] {
        let mut check = Check::start(start, 7);
        for tick in 1..=TICKS {
            let now = start + INTERVAL * tick;
            check.sample(now - Duration::from_millis(1), 1.0, 100);
            assert_eq!(check.ticks, tick - 1);
            check.sample(
                now,
                if tick == 2 { peak } else { 0.25 },
                if tick == TICKS { 7 + dropouts } else { 7 },
            );
        }
        check.sample(start + Duration::from_secs(6), 1.0, 100);
        assert_eq!(check.ticks, TICKS);
        assert_eq!(check.dropouts, dropouts);
        assert_eq!(check.peak, peak);
        assert!((check.sum - (49.0 * 0.25 + peak)).abs() < 1e-5);
        assert_eq!(check.verdict().1, expected);
    }
}

#[test]
fn f2062_tone_is_440_hz_at_minus_fourteen_dbfs_on_both_sides() {
    let frames = tone_samples();
    assert_eq!(frames.len(), 4800);
    assert!(frames.iter().all(|frame| frame[0] == frame[1]));
    assert_eq!(
        frames
            .windows(2)
            .filter(|w| w[0][0] <= 0.0 && w[1][0] > 0.0)
            .count(),
        44
    );
    let peak = frames.iter().map(|s| s[0].abs()).fold(0.0, f32::max);
    assert!((20.0 * peak.log10() + 14.0).abs() < 0.001);
}

#[cfg(all(test, target_os = "linux"))]
pub(super) fn check_virtual_output(playback: &mut Playback, silent: bool) {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let frame = |playback: &mut Playback, page, busy, events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    playback.audio_tests(ui, page, busy, Language::English)
                });
            },
        )
    };
    let click = |playback: &mut Playback, page, label| {
        let view = frame(playback, page, false, vec![]);
        frame(
            playback,
            page,
            false,
            device_settings::click_label(&view, label),
        );
    };
    click(playback, ConnectionPage::Audio, "CPU check");
    assert_eq!(playback.diagnostics.cpu.is_none(), silent);
    click(playback, ConnectionPage::Outputs, "Play test tone");
    assert!(playback.diagnostics.cpu.is_none());
    assert_eq!(playback.diagnostics.tone.is_none(), silent);
    if !silent {
        click(playback, ConnectionPage::Outputs, "Stop tone");
        assert!(playback.diagnostics.tone.is_none());
        click(playback, ConnectionPage::Outputs, "Play test tone");
        assert!(playback.diagnostics.tone.is_some());
        frame(playback, ConnectionPage::Outputs, true, vec![]);
        assert!(playback.diagnostics.tone.is_none());
    }
}
