// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from ChamberDeviceBody.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::settings::loc;

const SYNC: [&str; 13] = [
    "1/64", "1/32T", "1/32", "1/16T", "1/16", "1/8T", "1/16.", "1/8", "1/4T", "1/8.", "1/4",
    "1/4.", "1/2",
];
const MODES: [&str; 4] = ["Dark Hall", "Plate", "Quartz", "Shimmer"];

fn predelay(ui: &mut Ui, panel: &mut Panel<'_>, c: &Controls, index: usize) {
    if panel.value(index + 1) >= 0.5 {
        ui.small("Predelay");
        c.segments(ui, panel, index, "Predelay", &SYNC);
    } else if index == 11 {
        c.dial(
            ui,
            panel,
            index,
            ("Predelay ms", "ms"),
            Scale::Square(500.),
            1,
        );
    } else {
        c.number(
            ui,
            panel,
            index,
            ("Predelay ms", "ms"),
            Scale::Square(500.),
            1,
        );
    }
}

fn ir_controls(ui: &mut Ui, panel: &mut Panel<'_>, c: &Controls, small: bool) {
    if panel.value(12) >= 0.5 {
        predelay(ui, panel, c, 11);
    }
    ui.horizontal_wrapped(|ui| {
        if panel.value(12) < 0.5 {
            predelay(ui, panel, c, 11);
        }
        c.dial(ui, panel, SIZE, ("Size %", "%"), Scale::Log(50., 200.), 0);
        c.dial(
            ui,
            panel,
            ATTACK,
            ("Attack ms", "ms"),
            Scale::Square(500.),
            1,
        );
        if small {
            c.dial(ui, panel, 1, ("Dry/wet %", "%"), PERCENT, 0);
        }
    });
}

pub(super) fn mini(ui: &mut Ui, panel: &mut Panel<'_>, slot: IrSlot<'_>, c: &Controls) {
    convolution(ui, panel, &slot, c);
    ir_controls(ui, panel, c, true);
}

pub(super) fn large(ui: &mut Ui, panel: &mut Panel<'_>, slot: IrSlot<'_>) {
    let c = Controls::new(panel);
    let tab = tabs(ui, &["Convolution", "Algorithm", "EQ · Mod", "Mix"]);
    super::super::space::layout(
        ui,
        panel,
        |ui, panel| match tab {
            0 => {
                convolution(ui, panel, &slot, &c);
                ir_controls(ui, panel, &c, false);
                ui.horizontal_wrapped(|ui| {
                    if let Some(length) = scope(panel, 9)
                        .or_else(|| slot.selected(panel).map(|ir| ir.seconds))
                        .filter(|length| *length > 0.)
                    {
                        c.number(
                            ui,
                            panel,
                            START,
                            ("Start s", "s"),
                            Scale::Linear(length, 0.),
                            3,
                        );
                        c.number(ui, panel, END, ("End s", "s"), Scale::Linear(length, 0.), 3);
                    } else {
                        c.number(ui, panel, START, ("Start %", "%"), PERCENT, 1);
                        c.number(ui, panel, END, ("End %", "%"), PERCENT, 1);
                    }
                });
            }
            1 => {
                decay(ui, panel);
                c.segments(ui, panel, 15, "Algorithm", &MODES);
                ui.horizontal_wrapped(|ui| {
                    c.dial(ui, panel, 16, ("Decay s", "s"), Scale::Log(0.2, 20.), 2);
                    c.dial(ui, panel, 17, ("Size %", "%"), Scale::Log(40., 250.), 0);
                    c.dial(
                        ui,
                        panel,
                        DAMPING,
                        ("Damping Hz", "hz"),
                        Scale::Log(500., 18000.),
                        0,
                    );
                });
                let mid = exp(panel.value(16), 0.2, 20.);
                let band = Scale::Log(mid * 0.25, mid * 4.);
                ui.horizontal_wrapped(|ui| {
                    c.number(ui, panel, 22, ("Low decay s", "s"), band, 3);
                    c.number(ui, panel, 23, ("High decay s", "s"), band, 3);
                });
            }
            2 => {
                tail_eq(ui, panel);
                c.segments(ui, panel, EQ_POSITION, "EQ position", &EQ_POSITIONS);
                ui.horizontal_wrapped(|ui| {
                    c.dial(
                        ui,
                        panel,
                        32,
                        ("Low cut Hz", "hz"),
                        Scale::LowOff(20., 2000.),
                        0,
                    );
                    c.dial(
                        ui,
                        panel,
                        35,
                        ("High cut Hz", "hz"),
                        Scale::HighOff(1000., 20000.),
                        0,
                    );
                });
                ui.horizontal_wrapped(|ui| {
                    c.number(
                        ui,
                        panel,
                        33,
                        ("Low gain dB", "db"),
                        Scale::Linear(36., -18.),
                        1,
                    );
                    c.number(
                        ui,
                        panel,
                        34,
                        ("High shelf dB", "db"),
                        Scale::Linear(36., -18.),
                        1,
                    );
                });
            }
            _ => {
                c.segments(ui, panel, 5, "Routing", &["Parallel", "Serial"]);
                mix(ui, panel);
                ui.horizontal_wrapped(|ui| {
                    c.dial(ui, panel, 0, ("Blend %", "%"), PERCENT, 0);
                    c.dial(ui, panel, 40, ("Width %", "%"), Scale::Linear(200., 0.), 0);
                    c.dial(
                        ui,
                        panel,
                        41,
                        ("Mono f Hz", "hz"),
                        Scale::LowOff(30., 500.),
                        0,
                    );
                });
            }
        },
        |ui, panel| {
            match tab {
                0 => {
                    c.switches(
                        ui,
                        panel,
                        &[
                            (2, "Conv on"),
                            (TRUE_STEREO, "True stereo"),
                            (REVERSE, "Reverse IR"),
                            (12, "Sync predelay"),
                        ],
                    );
                    c.segments(ui, panel, 42, "Quality", &["Eco", "Mid", "High"]);
                }
                1 => {
                    c.switches(ui, panel, &[(3, "Algo on"), (FREEZE, "Freeze")]);
                    c.number(ui, panel, 18, ("Diffuse %", "%"), PERCENT, 0);
                    predelay(ui, panel, &c, 20);
                    c.switches(
                        ui,
                        panel,
                        &[(25, "Hold in"), (26, "Vintage"), (21, "Sync predelay")],
                    );
                    if panel.value(5) >= 0.5 && panel.value(2) >= 0.5 {
                        ui.small("Fed by convolution");
                    }
                }
                2 => {
                    ui.horizontal_wrapped(|ui| {
                        c.number(ui, panel, 27, ("Rate Hz", "hz"), Scale::Log(0.05, 8.), 2);
                        c.number(ui, panel, 28, ("Depth %", "%"), PERCENT, 0);
                    });
                    ui.scope(|ui| {
                        if choice(panel.value(15), 3) != 3 {
                            ui.set_opacity(0.6);
                        }
                        c.number(ui, panel, 29, ("Shimmer %", "%"), PERCENT, 0);
                        ui.small(loc("Interval · st"));
                        c.segments(ui, panel, 30, "Shimmer pitch", &["−12", "+7", "+12"]);
                        c.switches(ui, panel, &[(31, "Feed shimmer back")]);
                    });
                }
                _ => {
                    ui.horizontal_wrapped(|ui| {
                        c.number(
                            ui,
                            panel,
                            37,
                            ("Ducking dB", "db"),
                            Scale::Linear(24., 0.),
                            1,
                        );
                        c.number(
                            ui,
                            panel,
                            38,
                            ("Release ms", "ms"),
                            Scale::Log(20., 2000.),
                            0,
                        );
                    });
                    c.switches(ui, panel, &[(43, "Wet only"), (44, "Zero latency")]);
                    if let Some(samples) = scope(panel, 6) {
                        ui.small(format!("Latency {samples:.0} smp"));
                    }
                }
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                c.dial(ui, panel, 4, ("Dry dB", "db"), Scale::ChamberDry, 1);
                c.dial(ui, panel, 1, ("Dry/wet %", "%"), PERCENT, 0);
                c.dial(
                    ui,
                    panel,
                    39,
                    ("Output dB", "db"),
                    Scale::Linear(36., -24.),
                    1,
                );
            });
        },
    );
}
