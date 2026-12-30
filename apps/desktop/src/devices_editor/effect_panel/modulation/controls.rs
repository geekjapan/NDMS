// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Flanger, Phaser and Chorus cards at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::super::{
    compact::{Controls, PERCENT, Scale},
    physical::Dial,
};
use super::{Panel, Ui, scope, selector};
use crate::settings::loc;

pub(in crate::devices_editor::effect_panel) struct Lfo<const N: usize> {
    pub sync: usize,
    pub bpm_slot: usize,
    pub free: (f64, f64),
    pub notes: [(&'static str, f64); N],
}

const FLANGER: Lfo<9> = Lfo {
    sync: 6,
    bpm_slot: 7,
    free: (0.02, 8.),
    notes: [
        ("2/1", 8.),
        ("1/1", 4.),
        ("1/2", 2.),
        ("1/4D", 1.5),
        ("1/4", 1.),
        ("1/4T", 2. / 3.),
        ("1/8", 0.5),
        ("1/8T", 1. / 3.),
        ("1/16", 0.25),
    ],
};
const PHASER: Lfo<9> = Lfo {
    notes: [
        ("4/1", 16.),
        ("2/1", 8.),
        ("1/1", 4.),
        ("1/2", 2.),
        ("1/4D", 1.5),
        ("1/4", 1.),
        ("1/4T", 2. / 3.),
        ("1/8", 0.5),
        ("1/16", 0.25),
    ],
    ..FLANGER
};

pub(super) const CHORUS: Lfo<9> = Lfo {
    sync: 2,
    bpm_slot: 11,
    free: (0.02, 8.),
    notes: [
        ("4/1", 16.),
        ("2/1", 8.),
        ("1/1", 4.),
        ("1/2", 2.),
        ("1/4", 1.),
        ("1/4T", 2. / 3.),
        ("1/8", 0.5),
        ("1/8T", 1. / 3.),
        ("1/16", 0.25),
    ],
};

impl<const N: usize> Lfo<N> {
    fn bpm(&self, panel: &Panel<'_>) -> f64 {
        scope(panel, self.bpm_slot)
            .filter(|v| *v > 0.)
            .unwrap_or_else(|| panel.preview_bpm())
    }

    pub fn hz(&self, panel: &Panel<'_>) -> f64 {
        if panel.value(self.sync) >= 0.5 {
            let division = selector(panel.value(self.sync + 1), N - 1);
            self.bpm(panel) / (60. * self.notes[division].1)
        } else {
            self.free.0 * (self.free.1 / self.free.0).powf(panel.value(0))
        }
    }

    pub fn large(
        &self,
        ui: &mut Ui,
        panel: &mut Panel<'_>,
        controls: &Controls,
        mut dials: Vec<Dial>,
    ) {
        ui.strong(loc("LFO"));
        controls.segments(ui, panel, self.sync, "Rate mode", &["Hz", "Sync"]);
        if panel.value(self.sync) >= 0.5 {
            ui.label(format!("Rate · {:.2} BPM", self.bpm(panel)));
            controls.segments(
                ui,
                panel,
                self.sync + 1,
                "Rate",
                &self.notes.map(|(name, _)| name),
            );
        } else {
            dials.insert(0, Dial::new(0, "Rate"));
        }
        panel.dials(ui, &dials);
    }

    pub fn small(&self, ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
        if panel.value(self.sync) >= 0.5 {
            controls.choice(
                ui,
                panel,
                self.sync + 1,
                "Rate",
                &self.notes.map(|(name, _)| name),
            );
        } else {
            controls.number(
                ui,
                panel,
                0,
                ("Rate Hz", "hz"),
                Scale::Log(self.free.0, self.free.1),
                2,
            );
        }
    }
}

pub(in crate::devices_editor::effect_panel) fn sections<T>(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    graph: impl FnOnce(&mut Ui, &mut Panel<'_>) -> T,
    side: impl FnOnce(&mut Ui, &mut Panel<'_>, T),
) {
    if ui.available_width() >= 550. {
        ui.columns(2, |columns| {
            let readings = graph(&mut columns[0], panel);
            side(&mut columns[1], panel, readings);
        });
    } else {
        let readings = graph(ui, panel);
        side(ui, panel, readings);
    }
}

const WAVES: [&str; 3] = ["Sine", "Tri", "Saw"];
const STAGES: [&str; 5] = ["2", "4", "6", "8", "12"];

pub(super) fn sweep(ui: &mut Ui, panel: &mut Panel<'_>, phaser: bool, compact: Option<&Controls>) {
    let lfo = if phaser { &PHASER } else { &FLANGER };
    let graph = |ui: &mut Ui, panel: &mut Panel<'_>| super::sweep(ui, panel, phaser, lfo.hz(panel));
    if let Some(controls) = compact {
        graph(ui, panel);
        if phaser {
            controls.segments(ui, panel, 9, "Stages", &STAGES);
        } else {
            controls.segments(ui, panel, 5, "Waveform", &WAVES);
        }
        ui.horizontal_wrapped(|ui| {
            lfo.small(ui, panel, controls);
            if phaser {
                controls.number(ui, panel, 1, ("Center Hz", "hz"), Scale::Log(50., 5000.), 0);
            } else {
                controls.number(ui, panel, 1, ("Delay ms", "ms"), Scale::Log(0.1, 8.), 2);
            }
            controls.number(
                ui,
                panel,
                3,
                ("Feedback %", "%"),
                Scale::Linear(190., -95.),
                0,
            );
            controls.number(ui, panel, 4, ("Dry/wet %", "%"), PERCENT, 0);
        });
        return;
    }
    let controls = Controls::new(panel);
    sections(
        ui,
        panel,
        |ui, panel| {
            let readings = graph(ui, panel);
            controls.segments(ui, panel, 5, "Waveform", &WAVES);
            if phaser {
                ui.label("Stages");
                controls.segments(ui, panel, 9, "Stages", &STAGES);
            } else {
                let feedback = (panel.value(3) - 0.5) * 1.9;
                ui.horizontal_wrapped(|ui| {
                    ui.label(loc("Snap"));
                    for (label, fb) in [("−", -0.7), ("0", 0.), ("+", 0.7)] {
                        let response = ui
                            .selectable_label((feedback - fb).abs() < 0.005, label)
                            .on_hover_text(format!("Feedback {:+.0}%", fb * 100.));
                        controls.automation(ui, panel, 3, &response, None);
                        if response.clicked() {
                            panel.set(3, 0.5 + fb / 1.9);
                        }
                    }
                });
            }
            panel.dials(
                ui,
                &[
                    Dial::new(1, if phaser { "Center" } else { "Delay" }),
                    Dial::new(3, "Feedback"),
                    Dial::new(2, "Depth"),
                ],
            );
            readings
        },
        |ui, panel, readings| {
            lfo.large(
                ui,
                panel,
                &controls,
                vec![Dial::new(8, "Stereo"), Dial::new(4, "Dry/wet")],
            );
            readings.show(ui);
        },
    );
}

pub(super) fn chorus(ui: &mut Ui, panel: &mut Panel<'_>, compact: Option<&Controls>) {
    let on = panel.card.value["bypassed"] != true;
    let mode = selector(panel.value(1), 2);
    let graph = |ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls| {
        let readings = super::chorus(ui, panel, on);
        controls.segments(ui, panel, 1, "Mode", &["Classic", "Ensemble", "Vibrato"]);
        readings
    };
    if let Some(controls) = compact {
        graph(ui, panel, controls);
        ui.horizontal_wrapped(|ui| {
            CHORUS.small(ui, panel, controls);
            controls.number(ui, panel, 6, ("Amount %", "%"), PERCENT, 0);
            controls.number(ui, panel, 8, ("Width %", "%"), Scale::Linear(200., 0.), 0);
            if mode == 2 {
                ui.label(loc("Dry/wet · wet only"));
            } else {
                controls.number(ui, panel, 10, ("Dry/wet %", "%"), PERCENT, 0);
            }
        });
        return;
    }
    let controls = Controls::new(panel);
    sections(
        ui,
        panel,
        |ui, panel| {
            let readings = graph(ui, panel, &controls);
            let mut dials = vec![Dial::new(6, "Amount")];
            if mode != 1 {
                dials.push(Dial::new(4, "Offset"));
            }
            CHORUS.large(ui, panel, &controls, dials);
            if mode == 1 {
                ui.label(loc("Offset · 3 × 120°"));
            }
            readings
        },
        |ui, panel, readings| {
            let state = if !on {
                "bypass"
            } else if mode == 2 {
                "wet only"
            } else if ((panel.value(7) - 0.5) * 1.8).abs() >= 0.6 {
                "resonant"
            } else if mode == 1 {
                "3 voices"
            } else {
                "2 voices"
            };
            ui.strong(format!("Voice · {state}"));
            let mut dials = vec![
                Dial::new(7, "Feedback"),
                Dial::new(8, "Width"),
                Dial::new(9, "Warmth"),
                Dial::new(5, "HPF"),
            ];
            if mode != 2 {
                dials.push(Dial::new(10, "Dry/wet"));
            }
            panel.dials(ui, &dials);
            if mode == 2 {
                ui.label(loc("Dry/wet · wet only"));
            }
            readings.show(ui);
        },
    );
}
