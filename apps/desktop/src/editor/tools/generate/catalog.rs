// SPDX-License-Identifier: AGPL-3.0-only
// Tool descriptors adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use super::{Note, Settings, ToolContext, generators, transforms};
use crate::editor::note_name;
use crate::settings::loc;
use eframe::egui::{CollapsingHeader, ComboBox, DragValue, Ui, containers::menu};

pub(super) const RATES: [f64; 11] = [
    4.0,
    2.0,
    1.0,
    0.5,
    0.25,
    0.125,
    2.0 / 3.0,
    1.0 / 3.0,
    1.0 / 6.0,
    0.75,
    0.375,
];
const RATE_LABELS: &[&str] = &[
    "1/1", "1/2", "1/4", "1/8", "1/16", "1/32", "1/4T", "1/8T", "1/16T", "1/8.", "1/16.",
];

pub(super) struct Tool {
    pub name: &'static str,
    pub generator: bool,
    pub tooltip: &'static str,
    pub parameters: &'static [Parameter],
    pub run: fn(Vec<Note>, Settings<'_>, ToolContext) -> Vec<Note>,
}

pub(super) struct Parameter {
    pub key: &'static str,
    label: &'static str,
    pub initial: f64,
    kind: Kind,
}

enum Kind {
    Choice(&'static [&'static str]),
    Toggle,
    Float(f64, f64, &'static str),
    Int(i32, i32, &'static str),
    Note,
}

/// `loc`, except for a word that names something else on another screen. A label has one wording.
pub(super) fn word(label: &'static str) -> &'static str {
    match label {
        "Accent" | "Close" | "Flatten" | "Gate" | "Open" | "Shape" => label,
        _ => loc(label),
    }
}

impl Parameter {
    pub(super) fn show(&self, ui: &mut Ui, value: &mut f64) -> bool {
        let caption = word(self.label);
        match self.kind {
            Kind::Toggle => {
                let mut on = *value >= 0.5;
                let changed = ui.checkbox(&mut on, caption).changed();
                *value = f64::from(on);
                changed
            }
            Kind::Choice(choices) => {
                let previous = *value;
                let current = word(choices[*value as usize]);
                let overflow = menu::is_in_menu(ui);
                let select = |ui: &mut Ui| {
                    for (index, choice) in choices.iter().enumerate() {
                        if ui
                            .selectable_value(value, index as f64, word(choice))
                            .clicked()
                            && !overflow
                        {
                            ui.close();
                        }
                    }
                };
                let response = if overflow {
                    CollapsingHeader::new(current)
                        .id_salt(self.key)
                        .show(ui, select)
                        .header_response
                } else {
                    ComboBox::from_id_salt(self.key)
                        .selected_text(current)
                        .show_ui(ui, select)
                        .response
                };
                response
                    .labelled_by(ui.label(caption).id)
                    .on_hover_text(caption);
                previous != *value
            }
            Kind::Float(min, max, unit) => {
                let scale = if unit == "%" { 100.0 } else { 1.0 };
                let mut displayed = *value * scale;
                let response = ui.add(
                    DragValue::new(&mut displayed)
                        .range(min * scale..=max * scale)
                        .speed((max - min) * scale / 200.0)
                        .suffix(unit),
                );
                if response.changed() {
                    *value = displayed / scale;
                }
                response.labelled_by(ui.label(caption).id).changed()
            }
            Kind::Int(min, max, unit) => {
                let mut displayed = *value as i32;
                let response = ui.add(DragValue::new(&mut displayed).range(min..=max).suffix(unit));
                *value = f64::from(displayed);
                response.labelled_by(ui.label(caption).id).changed()
            }
            Kind::Note => {
                let mut pitch = *value as u8;
                let response = ui.add(DragValue::new(&mut pitch).range(0..=127).custom_formatter(
                    |pitch, _| format!("{} ({})", note_name(pitch as u8), pitch as u8),
                ));
                *value = f64::from(pitch);
                response.labelled_by(ui.label(caption).id).changed()
            }
        }
    }
}

const fn choice(
    key: &'static str,
    label: &'static str,
    choices: &'static [&'static str],
    initial: u8,
) -> Parameter {
    Parameter {
        key,
        label,
        initial: initial as f64,
        kind: Kind::Choice(choices),
    }
}

const fn rate(key: &'static str, label: &'static str, initial: u8) -> Parameter {
    choice(key, label, RATE_LABELS, initial)
}

const fn toggle(key: &'static str, label: &'static str, initial: bool) -> Parameter {
    Parameter {
        key,
        label,
        initial: initial as u8 as f64,
        kind: Kind::Toggle,
    }
}

const fn float(
    key: &'static str,
    label: &'static str,
    min: f64,
    max: f64,
    initial: f64,
    unit: &'static str,
) -> Parameter {
    Parameter {
        key,
        label,
        initial,
        kind: Kind::Float(min, max, unit),
    }
}

const fn percent(key: &'static str, label: &'static str, initial: f64) -> Parameter {
    float(key, label, 0.0, 1.0, initial, "%")
}

const fn int(
    key: &'static str,
    label: &'static str,
    min: i32,
    max: i32,
    initial: i32,
    unit: &'static str,
) -> Parameter {
    Parameter {
        key,
        label,
        initial: initial as f64,
        kind: Kind::Int(min, max, unit),
    }
}

const fn note(key: &'static str, label: &'static str, initial: u8) -> Parameter {
    Parameter {
        key,
        label,
        initial: initial as f64,
        kind: Kind::Note,
    }
}

pub(super) const TOOLS: [Tool; 16] = [
    Tool {
        name: "Rhythm",
        generator: true,
        tooltip: "Lays down a pattern that leans on the strong beats, as densely as you ask.",
        parameters: &[
            rate("rate", "Rate", 4),
            int("steps", "Pattern", 1, 32, 16, " st"),
            percent("density", "Density", 0.5),
            percent("variation", "Variation", 0.15),
            note("pitch", "Pitch (MIDI)", 36),
            float("gate", "Gate", 0.05, 2.0, 0.5, "×"),
            percent("accent", "Accent", 0.45),
            percent("velocity", "Velocity", 0.85),
        ],
        run: generators::rhythm,
    },
    Tool {
        name: "Seed",
        generator: true,
        tooltip: "Learns the clip's intervals and rhythm, then writes a new take in the same voice.",
        parameters: &[
            percent("pitchvar", "Pitch Var", 0.5),
            percent("rhythmvar", "Rhythm Var", 0.4),
            float("density", "Density", 0.25, 2.5, 1.0, "×"),
            int("range", "Range", 0, 24, 12, " st"),
            toggle("scale", "In Scale", true),
            percent("velocity", "Vel Var", 0.2),
        ],
        run: generators::seed,
    },
    Tool {
        name: "Stacks",
        generator: true,
        tooltip: "Grows every note into a chord, voiced the way you would play it.",
        parameters: &[
            int("voices", "Voices", 1, 5, 2, ""),
            choice(
                "interval",
                "Interval",
                &["3rds", "4ths", "5ths", "Octaves", "Cluster"],
                0,
            ),
            choice(
                "voicing",
                "Voicing",
                &["Close", "Open", "Drop 2", "Spread", "Power"],
                0,
            ),
            int("spread", "Spread", 0, 3, 0, " oct"),
            float("falloff", "Vel Falloff", 0.0, 1.0, 0.15, "×"),
            toggle("scale", "In Scale", true),
        ],
        run: generators::stacks,
    },
    Tool {
        name: "Euclidean",
        generator: true,
        tooltip: "Spreads a number of hits as evenly as a number of steps allows.",
        parameters: &[
            int("steps", "Steps", 1, 32, 16, ""),
            int("pulses", "Pulses", 0, 32, 5, ""),
            int("rotation", "Rotate", -31, 31, 0, ""),
            rate("rate", "Rate", 4),
            note("pitch", "Pitch (MIDI)", 36),
            float("gate", "Gate", 0.05, 2.0, 0.5, "×"),
            percent("velocity", "Velocity", 0.85),
            int("accents", "Accents", 0, 32, 0, ""),
            percent("accentvel", "Accent Vel", 1.0),
        ],
        run: generators::euclidean,
    },
    Tool {
        name: "Melodic Steps",
        generator: true,
        tooltip: "A step sequencer in scale degrees — pick a contour and a span, get a line.",
        parameters: &[
            int("steps", "Steps", 1, 32, 8, ""),
            rate("rate", "Rate", 3),
            choice(
                "contour",
                "Contour",
                &[
                    "Up",
                    "Down",
                    "Arch",
                    "Valley",
                    "Zigzag",
                    "Random Walk",
                    "Random",
                ],
                2,
            ),
            int("range", "Range", 1, 21, 7, " deg"),
            note("root", "Root (MIDI)", 60),
            percent("density", "Density", 0.85),
            float("gate", "Gate", 0.05, 2.0, 0.9, "×"),
            percent("velocity", "Velocity", 0.8),
            percent("velvar", "Vel Var", 0.15),
        ],
        run: generators::melodic_steps,
    },
    Tool {
        name: "Shape",
        generator: true,
        tooltip: "Traces a curve across the clip and drops a note wherever it passes a step.",
        parameters: &[
            choice(
                "shape",
                "Shape",
                &[
                    "Ramp Up",
                    "Ramp Down",
                    "Sine",
                    "Triangle",
                    "Exponential",
                    "Logarithmic",
                    "S-Curve",
                    "Square",
                    "Random Walk",
                ],
                2,
            ),
            rate("rate", "Rate", 4),
            int("range", "Range", 1, 36, 12, " st"),
            note("root", "Root (MIDI)", 60),
            float("cycles", "Cycles", 0.25, 8.0, 1.0, "×"),
            float("phase", "Phase", 0.0, 1.0, 0.0, ""),
            float("gate", "Gate", 0.05, 2.0, 0.9, "×"),
            percent("velocity", "Velocity", 0.8),
            toggle("velfollow", "Vel Follows", false),
            toggle("scale", "In Scale", true),
        ],
        run: generators::shape,
    },
    Tool {
        name: "Arpeggiate",
        generator: false,
        tooltip: "Breaks chords into a running sequence.",
        parameters: &[
            rate("rate", "Rate", 4),
            choice(
                "style",
                "Style",
                &[
                    "Up", "Down", "Up-Down", "Down-Up", "Converge", "Diverge", "Random", "Chord",
                ],
                0,
            ),
            int("octaves", "Octaves", 1, 4, 1, ""),
            float("gate", "Gate", 0.05, 2.0, 0.9, "×"),
            int("distance", "Distance", -12, 12, 12, " st"),
            float("decay", "Vel Decay", -1.0, 1.0, 0.0, "×"),
        ],
        run: transforms::arpeggiate,
    },
    Tool {
        name: "Connect",
        generator: false,
        tooltip: "Fills the gaps between notes with runs that walk to the next pitch.",
        parameters: &[
            rate("rate", "Rate", 5),
            choice("mode", "Steps", &["Chromatic", "In scale"], 1),
            percent("fill", "Fill", 0.5),
            float("gate", "Gate", 0.1, 1.5, 0.9, "×"),
            float("velocity", "Velocity", 0.1, 1.5, 0.7, "×"),
            int("maxsteps", "Max Steps", 1, 16, 4, ""),
        ],
        run: transforms::connect,
    },
    Tool {
        name: "Ornament",
        generator: false,
        tooltip: "Decorates notes with grace notes, trills and rolls.",
        parameters: &[
            choice(
                "type",
                "Type",
                &["Grace", "Trill", "Mordent", "Turn", "Flam", "Roll"],
                0,
            ),
            rate("rate", "Rate", 5),
            percent("chance", "Chance", 1.0),
            int("interval", "Interval", -4, 4, 1, " deg"),
            float("velocity", "Velocity", 0.1, 1.5, 0.75, "×"),
            toggle("scale", "In Scale", true),
        ],
        run: transforms::ornament,
    },
    Tool {
        name: "Quantize",
        generator: false,
        tooltip: "Pulls notes onto the grid, with swing and a strength short of rigid.",
        parameters: &[
            rate("rate", "Grid", 4),
            percent("amount", "Amount", 1.0),
            float("swing", "Swing", -0.75, 0.75, 0.0, "×"),
            toggle("ends", "Quantize Ends", false),
            float("humanize", "Humanize", 0.0, 0.25, 0.0, " b"),
        ],
        run: transforms::quantize,
    },
    Tool {
        name: "Randomize",
        generator: false,
        tooltip: "Vary existing notes with Nota Random. Timing can move earlier or later. Match the locked bar and seed to repeat a roll.",
        parameters: &[
            percent("chance", "Chance", 0.5),
            int("note", "Note ±", 0, 12, 7, " st"),
            int("velocity", "Velocity ±", 0, 64, 0, ""),
            int("timing", "Timing ±", 0, 100, 0, " ms"),
            percent("drop", "Drop", 0.0),
            int("octave", "Octave ±", 0, 2, 0, ""),
            choice("distribution", "Shape", &["Gauss", "Even", "Walk"], 0),
            choice("rate", "Rate", &["Per note", "Per bar"], 0),
            toggle("scale", "Stay in scale", false),
            int("bar", "Lock bar", 1, 10000, 1, ""),
        ],
        run: transforms::randomize,
    },
    Tool {
        name: "Recombine",
        generator: false,
        tooltip: "Pulls pitch and rhythm apart and puts them back together differently.",
        parameters: &[
            choice(
                "mode",
                "Mode",
                &[
                    "Shuffle Pitch",
                    "Shuffle Rhythm",
                    "Shuffle Both",
                    "Rotate Pitch",
                    "Reverse Pitch",
                    "Mirror Pitch",
                    "Reverse Time",
                ],
                0,
            ),
            percent("amount", "Amount", 0.6),
            int("rotate", "Rotate", -16, 16, 1, ""),
            int("chunk", "Chunk", 1, 8, 1, ""),
        ],
        run: transforms::recombine,
    },
    Tool {
        name: "Span",
        generator: false,
        tooltip: "Rewrites note lengths — from staccato through legato to overlapping.",
        parameters: &[
            choice(
                "mode",
                "Mode",
                &["To Next Note", "Scale Length", "Fixed"],
                0,
            ),
            float("amount", "Amount", 0.05, 2.0, 1.0, "×"),
            float("fixed", "Length", 0.03125, 8.0, 0.25, " b"),
            float("min", "Min", 0.015625, 2.0, 0.0625, " b"),
            toggle("perpitch", "Per Pitch", false),
        ],
        run: transforms::span,
    },
    Tool {
        name: "Strum",
        generator: false,
        tooltip: "Rolls the notes of a chord out in time instead of hitting them together.",
        parameters: &[
            float("amount", "Amount", 0.0, 1.0, 0.125, " b"),
            choice(
                "direction",
                "Direction",
                &["Up", "Down", "Alternate", "Centre Out", "Random"],
                0,
            ),
            float("tension", "Tension", -1.0, 1.0, 0.0, ""),
            float("velslope", "Vel Slope", -1.0, 1.0, 0.0, ""),
            toggle("keepend", "Keep Ends", true),
        ],
        run: transforms::strum,
    },
    Tool {
        name: "Time Warp",
        generator: false,
        tooltip: "Bends the time axis so a phrase accelerates, drags or breathes.",
        parameters: &[
            choice(
                "shape",
                "Shape",
                &["Curve", "S-Curve", "Sine", "Swing", "Snap to Grid"],
                0,
            ),
            float("curve", "Curve", -1.0, 1.0, 0.4, ""),
            percent("amount", "Amount", 1.0),
            int("cycles", "Cycles", 1, 8, 1, ""),
            toggle("lengths", "Warp Lengths", true),
        ],
        run: transforms::time_warp,
    },
    Tool {
        name: "Velocity Shaper",
        generator: false,
        tooltip: "Draws a curve through the velocities instead of editing them one by one.",
        parameters: &[
            choice(
                "shape",
                "Shape",
                &[
                    "Ramp Up",
                    "Ramp Down",
                    "Sine",
                    "Triangle",
                    "Random",
                    "Accent",
                    "Flatten",
                ],
                2,
            ),
            rate("period", "Period", 0),
            percent("depth", "Depth", 0.35),
            percent("centre", "Centre", 0.7),
            float("phase", "Phase", 0.0, 1.0, 0.0, ""),
            percent("random", "Random", 0.0),
            percent("blend", "Blend", 1.0),
        ],
        run: transforms::velocity_shaper,
    },
];
