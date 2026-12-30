// SPDX-License-Identifier: AGPL-3.0-only
// MIDI device cards follow Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

mod arp;
mod graphs;
#[cfg(test)]
mod tests;

use crate::settings::loc;
use eframe::egui::{self, Color32, ComboBox, Ui};
use ndms_engine::{MIDI_SCOPE_CAPACITY, MidiEffectObserver};
use ndms_midi_effects::{MidiEffectKind, SCALE_MASKS, parameter_values};
use ndms_session::Command;

use super::{Card, Chain, kind, midi_kind, window::controls};

const NOTES: &[&str] = &crate::mixer::NOTES;
const SCALES: &[&str] = &[
    "Major",
    "Minor",
    "Harmonic minor",
    "Dorian",
    "Phrygian",
    "Lydian",
    "Mixolydian",
    "Pentatonic",
    "Minor pentatonic",
    "Chromatic",
    "Custom",
];

fn note(pitch: i32) -> &'static str {
    NOTES[pitch.rem_euclid(12) as usize]
}

fn pitch(pitch: i32) -> String {
    if !(0..128).contains(&pitch) {
        return "—".into();
    }
    format!("{}{}", note(pitch), pitch / 12 - 1)
}

fn parse_pitch(text: &str) -> Option<f64> {
    let text = text.trim();
    if let Ok(midi) = text.parse::<i32>() {
        return (0..128).contains(&midi).then_some(f64::from(midi));
    }
    let mut chars = text.chars();
    let base = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest = chars.as_str();
    let (accidental, octave_str) =
        if let Some(rest) = rest.strip_prefix('#').or_else(|| rest.strip_prefix('♯')) {
            (1, rest)
        } else if let Some(rest) = rest
            .strip_prefix('b')
            .or_else(|| rest.strip_prefix('B'))
            .or_else(|| rest.strip_prefix('♭'))
        {
            (-1, rest)
        } else {
            (0, rest)
        };
    let octave_str = octave_str.replace('−', "-");
    let octave: i32 = octave_str.parse().ok()?;
    let midi = (octave + 1) * 12 + base + accidental;
    (0..128).contains(&midi).then_some(f64::from(midi))
}

fn velocity_drive_norm(drive: f64) -> f64 {
    ((drive.max(0.25).ln() / 4.0_f64.ln()) + 1.0).clamp(0.0, 2.0) * 0.5
}

fn velocity_drive_from_norm(norm: f64) -> f64 {
    (4.0_f64.powf(norm.clamp(0.0, 1.0) * 2.0 - 1.0) * 100.0).round() / 100.0
}

fn blend_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

fn view_index(kind: MidiEffectKind) -> usize {
    match kind {
        MidiEffectKind::Arpeggiator => 126,
        MidiEffectKind::Scale => 20,
        MidiEffectKind::NoteLength => 12,
        MidiEffectKind::Velocity => 8,
        MidiEffectKind::Random => 11,
        MidiEffectKind::Chord => 24,
    }
}

pub(super) fn view(card: Card<'_>) -> Option<(usize, bool)> {
    let index = view_index(midi_kind(kind(card)?)?);
    let values = parameter_values(card.value).ok()?;
    Some((index, values[index] >= 0.5))
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    kind: MidiEffectKind,
    live: Option<&MidiEffectObserver>,
    (detached, modular_small): (bool, Option<bool>),
    commands: &mut Vec<Command>,
) {
    let Ok(values) = parameter_values(card.value) else {
        return;
    };
    let index = view_index(kind);
    let mini = modular_small.unwrap_or(values[index] >= 0.5);
    if chain.session.device_id(chain.track, card.stage, card.slot) == Some(card.id)
        && crate::midi_monitor::card_learn::header(
            ui,
            chain.session.document(),
            chain.track,
            (card.id, card.stage, card.value),
            mini,
        )
    {
        return;
    }
    let live = live.filter(|_| {
        matches!(
            kind,
            MidiEffectKind::Chord | MidiEffectKind::Velocity | MidiEffectKind::Random
        ) || card.value["bypassed"] != true
    });
    let mut scope = [0.0; MIDI_SCOPE_CAPACITY];
    let count = live.map_or(0, |observer| observer.scope(&mut scope));
    let mut panel = Panel {
        kind,
        card,
        chain,
        values,
        scope: &scope[..count],
        mini,
        edits: Vec::new(),
    };
    if !detached && modular_small.is_none() {
        if let Some(next) = controls::size(ui, chain.language, mini) {
            panel.set(index, f32::from(next));
        }
        commands.extend(controls::track_preset(ui, card, chain));
    }
    ui.scope(|ui| {
        ui.set_max_width(
            ui.available_width()
                .min(if panel.mini { 260.0 } else { 700.0 }),
        );
        let bpm = chain.session.document().manifest()["transport"]["bpm"]
            .as_f64()
            .filter(|bpm| *bpm > 0.0)
            .unwrap_or(120.0) as f32;
        let stamp = chain.session.stamp();
        ui.push_id(("midi-card", stamp.generation, card.id), |ui| match kind {
            MidiEffectKind::Arpeggiator => arp::show(ui, &mut panel, live, stamp),
            MidiEffectKind::Scale => panel.scale(ui),
            MidiEffectKind::NoteLength => panel.length(ui, bpm),
            MidiEffectKind::Velocity => panel.velocity(ui),
            MidiEffectKind::Random => panel.random(ui, bpm),
            MidiEffectKind::Chord => panel.chord(ui, bpm),
        });
    });
    if live.is_some() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }
    commands.extend(
        panel
            .edits
            .into_iter()
            .map(|(index, value)| Command::SetDeviceParameter {
                device: card.id,
                index,
                value: f64::from(value),
            }),
    );
}

struct Panel<'a> {
    kind: MidiEffectKind,
    card: Card<'a>,
    chain: Chain<'a>,
    values: Vec<f32>,
    scope: &'a [f32],
    mini: bool,
    edits: Vec<(usize, f32)>,
}

impl Panel<'_> {
    fn p(&self, index: usize) -> f32 {
        self.values[index]
    }
    fn i(&self, index: usize) -> i32 {
        self.p(index).round() as i32
    }
    fn on(&self, index: usize) -> bool {
        self.p(index) >= 0.5
    }

    fn set(&mut self, index: usize, value: f32) {
        let param = self.kind.param(index).expect("MIDI card parameter");
        let value = value.clamp(param.min, param.max);
        if self.p(index) == value {
            return;
        }
        self.values[index] = value;
        if let Some(entry) = self.edits.iter_mut().find(|entry| entry.0 == index) {
            entry.1 = value;
        } else {
            self.edits.push((index, value));
        }
    }

    fn automation(&self, ui: &Ui, response: &egui::Response, index: usize) {
        super::parameters::cv_control(ui, response, index);
        if self.kind.automation_parameter_supported(index)
            && let Some(parameter) = self.kind.param(index)
        {
            super::parameters::show_control_automation(
                ui,
                response,
                self.card,
                self.chain,
                index,
                f64::from(parameter.default),
            );
        } else {
            // ControllerFocusOverlay.cs:117 / ArpMidiBody.cs:117: draw controller knob numbers and
            // MIDI Learn outline even on non-automatable MIDI effect controls.
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            crate::midi_monitor::marks::control(
                ui,
                response,
                ndms_session::AutomationTarget::Device {
                    device: self.card.id,
                    param: index,
                },
            );
        }
    }

    fn choice(&mut self, ui: &mut Ui, index: usize, label: &str, items: &[&str]) {
        let current = (self.i(index) as usize).min(items.len() - 1);
        let mut selected = current;
        ui.horizontal(|ui| {
            let response = ComboBox::from_id_salt(index)
                .width((ui.available_width() * 0.46).min(102.0))
                .truncate()
                .show_index(ui, &mut selected, items.len(), |i| items[i]);
            let label = ui.add(egui::Label::new(label).truncate());
            self.automation(ui, &response.labelled_by(label.id), index);
        });
        if selected != current {
            self.set(index, selected as f32);
        }
    }

    fn toggle(&mut self, ui: &mut Ui, index: usize, label: &str) {
        let mut value = self.on(index);
        let response = ui.checkbox(&mut value, label);
        self.automation(ui, &response, index);
        if response.changed() {
            self.set(index, f32::from(value));
        }
    }

    fn number(
        &mut self,
        ui: &mut Ui,
        index: usize,
        label: &str,
        scale: f32,
        suffix: &str,
        decimals: usize,
    ) -> bool {
        let parameter = self.kind.param(index).expect("MIDI card parameter");
        let low = if self.kind == MidiEffectKind::Velocity && matches!(index, 1 | 2 | 5) {
            1.0
        } else {
            parameter.min * scale
        };
        let high = parameter.max * scale;
        self.number_in_range(ui, index, label, scale, suffix, decimals, low, high)
            .0
    }

    #[allow(clippy::too_many_arguments)]
    fn number_in_range(
        &mut self,
        ui: &mut Ui,
        index: usize,
        label: &str,
        scale: f32,
        suffix: &str,
        decimals: usize,
        low: f32,
        high: f32,
    ) -> (bool, Option<(f64, bool)>) {
        let original = (self.p(index) * scale).clamp(low, high);
        ui.push_id(index, |ui| {
            ui.horizontal(|ui| {
                let original = f64::from(original);
                let range = f64::from(low)..=f64::from(high);
                let note = self.kind == MidiEffectKind::Scale && matches!(index, 17 | 18);
                let (changed, response, touch) = if note {
                    let scale = crate::mixer::Scale::Note;
                    crate::mixer::scaled_response_with_touch(ui, original, range, scale, label)
                } else {
                    let speed = if decimals == 0 {
                        1.0
                    } else {
                        f64::from(high - low) / 200.0
                    };
                    let unit = Some(suffix.trim());
                    crate::mixer::number_response_with_unit(
                        ui, original, range, speed, decimals, label, unit,
                    )
                };
                self.automation(ui, &response, index);
                let normalize = |value: f64| {
                    let value = if decimals == 0 { value.round() } else { value };
                    (value as f32).clamp(low, high) / scale
                };
                let normalized_touch =
                    touch.map(|(value, released)| (f64::from(normalize(value)), released));
                super::parameters::record_touch(ui, self.card, self.chain, index, normalized_touch);
                let caption = if suffix.is_empty() {
                    label.to_owned()
                } else {
                    format!("{label} · {}", suffix.trim())
                };
                let label = ui.add(egui::Label::new(caption).truncate());
                super::parameters::cv_control(ui, &label, index);
                let edited = if let Some(value) = changed {
                    self.set(index, normalize(value));
                    true
                } else {
                    false
                };
                (edited, normalized_touch)
            })
            .inner
        })
        .inner
    }

    fn scale_range(&mut self, ui: &mut Ui, index: usize, label: &str, min: i32, max: i32) {
        let current = self.i(index).clamp(0, 127);
        let stamp = self.chain.session.stamp();
        ui.push_id(index, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                let down = ui
                    .add(egui::Button::new("−").small())
                    .on_hover_text(loc("Down one octave"));
                if down.clicked() {
                    self.set(index, (current - 12).clamp(min, max) as f32);
                }
                let (changed, response, touch) = super::parameters::held_slider(
                    ui,
                    stamp,
                    f64::from(current.clamp(min, max)),
                    |ui, value| {
                        let drag = egui::DragValue::new(value)
                            .range(f64::from(min)..=f64::from(max))
                            .speed(0.5)
                            .custom_formatter(|v, _| pitch(v.round() as i32))
                            .custom_parser(parse_pitch);
                        ui.add(drag)
                    },
                );
                self.automation(ui, &response, index);
                let quantize = |value: f64| value.round().clamp(f64::from(min), f64::from(max));
                super::parameters::record_touch(
                    ui,
                    self.card,
                    self.chain,
                    index,
                    touch.map(|(value, released)| (quantize(value), released)),
                );
                if let Some(value) = changed {
                    self.set(index, quantize(value) as f32);
                }
                let up = ui
                    .add(egui::Button::new("+").small())
                    .on_hover_text(loc("Up one octave"));
                if up.clicked() {
                    self.set(index, (current + 12).clamp(min, max) as f32);
                }
                let caption = ui.add(egui::Label::new(label).truncate());
                super::parameters::cv_control(ui, &caption, index);
            });
        });
    }

    fn scale_mask(&self) -> u16 {
        SCALE_MASKS
            .get(self.i(1) as usize)
            .copied()
            .unwrap_or_else(|| {
                (0..12).fold(0, |mask, degree| {
                    mask | (u16::from(self.on(3 + degree)) << degree)
                })
            })
    }

    fn write_mask(&mut self, mask: u16) {
        self.set(1, 10.0);
        for degree in 0..12 {
            self.set(3 + degree, f32::from((mask >> degree) & 1));
        }
    }

    fn scale(&mut self, ui: &mut Ui) {
        self.choice(ui, 0, "Root", NOTES);
        let before = self.i(1);
        let authored_mask = self.scale_mask();
        self.choice(ui, 1, "Scale", SCALES);
        if self.i(1) == 10 && before != 10 {
            self.write_mask(authored_mask);
        }
        self.choice(ui, 15, "Fold", &["Nearest", "Down", "Up"]);
        self.number(ui, 2, "Transpose", 1.0, " st", 0);

        let (root, mask) = if self.scope.len() >= 8 && (self.on(16) || self.on(19)) {
            (self.scope[2] as i32, self.scope[3] as u16)
        } else {
            (self.i(0), self.scale_mask())
        };
        let (input, output) = if self.scope.len() >= 2 {
            (self.scope[0] as i32, self.scope[1] as i32)
        } else {
            (-1, -1)
        };
        let bypassed = self.card.value["bypassed"] == true;
        let (input_glow, output_glow) = graphs::scale_flash(ui, self.scope, bypassed);
        ui.label("Note map");
        let selection = ui.visuals().selection;
        let inactive_fill = ui.visuals().widgets.inactive.bg_fill;
        ui.horizontal_wrapped(|ui| {
            for pc in 0..12 {
                let degree = (pc - root).rem_euclid(12);
                let active = mask & (1 << degree) != 0;
                let dst = graphs::fold_pitch(pc, root, mask, self.i(15));
                let caption = if active {
                    note(pc).to_owned()
                } else {
                    format!("{}→{}", note(pc), note(dst))
                };
                let a = input_glow[pc as usize];
                let o = output_glow[pc as usize];
                let fill_amount = a.max(o * 0.55);
                let ring = a.max(o * 0.5);
                let mut button = egui::Button::new(caption).selected(active);
                if fill_amount > 0.01 {
                    let base = if active {
                        selection.bg_fill.gamma_multiply(0.7)
                    } else {
                        inactive_fill
                    };
                    let target = if active {
                        blend_color(selection.bg_fill, selection.stroke.color, 0.31)
                    } else {
                        selection.bg_fill
                    };
                    button = button.fill(blend_color(base, target, fill_amount));
                }
                if degree == 0 {
                    button = button.stroke(selection.stroke);
                } else if ring > 0.01 {
                    button = button.stroke(egui::Stroke::new(
                        selection.stroke.width,
                        selection.stroke.color.gamma_multiply(ring),
                    ));
                }
                let response = ui.add(button);
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Button,
                        true,
                        active,
                        format!(
                            "{}{} · {}",
                            note(pc),
                            if degree == 0 { " (root)" } else { "" },
                            if active {
                                "Remove from scale".into()
                            } else {
                                format!("Add to scale, folds to {}", note(dst))
                            }
                        ),
                    )
                });
                if response.clicked() {
                    self.write_mask(mask ^ (1 << degree));
                }
            }
        });
        ui.label(format!("In {}  →  Out {}", pitch(input), pitch(output)));
        if !self.mini {
            let lo = self.i(17).clamp(0, 127);
            let hi = self.i(18).clamp(0, 127);
            self.scale_range(ui, 17, "Range low", 0, hi);
            self.scale_range(ui, 18, "Range high", lo.min(hi), 127);
            self.toggle(ui, 16, "Follow key");
            let was_learning = self.on(19);
            self.toggle(ui, 19, "Learn notes");
            if was_learning
                && !self.on(19)
                && self.scope.len() >= 8
                && self.scope[6] > 0.5
                && mask != self.scale_mask()
            {
                self.write_mask(mask);
            }
            if ui.button("Clear scale").clicked() {
                self.write_mask(1);
            }
        }
    }

    fn length(&mut self, ui: &mut Ui, bpm: f32) {
        self.choice(ui, 2, "Mode", &["Sync", "Milliseconds", "Gate %"]);
        match self.i(2) {
            1 => {
                self.number(ui, 3, "Length", 1.0, " ms", 0);
            }
            2 => {
                self.number(ui, 4, "Length", 1.0, "%", 0);
            }
            _ => {
                const DIVISIONS: &[&str] =
                    &["1/32", "1/16", "1/8", "1/4", "1/2", "1/1", "1/8.", "1/4T"];
                const DIV_BEATS: [f32; 8] = [0.125, 0.25, 0.5, 1.0, 2.0, 4.0, 0.75, 2.0 / 3.0];
                self.choice(ui, 11, "Division", DIVISIONS);
                self.number(ui, 1, "Gate", 100.0, "%", 0);
                let div = self.i(11).clamp(0, 7) as usize;
                let sync_ms = DIV_BEATS[div] * self.p(1).clamp(0.05, 2.0) * 60_000.0 / bpm;
                ui.small(format!(
                    "{} · {}",
                    DIVISIONS[div],
                    graphs::format_ms(sync_ms)
                ));
            }
        }
        graphs::length(ui, self, bpm);
        self.choice(ui, 5, "Trigger", &["Note-on", "Note-off"]);
        self.number(ui, 6, "Velocity → length", 100.0, "%", 0);
        self.number(ui, 7, "Key → length", 100.0, "%", 0);
        self.number(ui, 8, "Random", 100.0, "%", 0);
        self.toggle(ui, 9, "Legato");
        self.toggle(ui, 10, "Clip length limit");
    }

    fn velocity(&mut self, ui: &mut Ui) {
        self.choice(ui, 4, "Mode", &["Curve", "Compand", "Fixed"]);
        if self.i(4) == 2 {
            self.number(ui, 1, "Fixed", 127.0, "", 0);
        } else {
            let stamp = self.chain.session.stamp();
            let drive = f64::from(self.p(0).clamp(0.25, 4.0));
            let (changed, slider, touch) = super::parameters::held_slider(
                ui,
                stamp,
                velocity_drive_norm(drive),
                |ui, norm| {
                    let slider = egui::Slider::new(norm, 0.0..=1.0)
                        .text(loc("Drive"))
                        .custom_formatter(|n, _| format!("{:.2}×", velocity_drive_from_norm(n)))
                        .custom_parser(|text| {
                            text.trim()
                                .trim_end_matches('×')
                                .trim()
                                .parse::<f64>()
                                .ok()
                                .map(velocity_drive_norm)
                        });
                    let response = ui.add(slider);
                    response.widget_info(|| {
                        egui::WidgetInfo::slider(response.enabled(), *norm, loc("Drive"))
                    });
                    response
                },
            );
            super::parameters::cv_control(ui, &slider, 0);
            self.automation(ui, &slider, 0);
            super::parameters::record_touch(
                ui,
                self.card,
                self.chain,
                0,
                touch.map(|(n, released)| (velocity_drive_from_norm(n), released)),
            );
            if let Some(norm) = changed {
                self.set(0, velocity_drive_from_norm(norm) as f32);
            }
        }
        graphs::velocity(ui, self);
        let lo = (self.p(2) * 127.0).round().clamp(1.0, 127.0);
        let hi = (self.p(5) * 127.0).round().clamp(1.0, 127.0);
        let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
        self.number_in_range(ui, 2, "Out low", 127.0, "", 0, 1.0, (hi - 1.0).max(1.0));
        self.number_in_range(
            ui,
            5,
            "Out high",
            127.0,
            "",
            0,
            (lo + 1.0).min(127.0),
            127.0,
        );
        self.toggle(ui, 7, "Random velocity");
        let random_on = self.on(7);
        ui.scope(|ui| {
            if !random_on {
                ui.visuals_mut().override_text_color = Some(ui.visuals().weak_text_color());
            }
            let (edited, touch) =
                self.number_in_range(ui, 3, "Random amount", 64.0, "", 0, 0.0, 64.0);
            if self.mini && !random_on {
                if let Some((_, released)) = touch {
                    super::parameters::record_touch(
                        ui,
                        self.card,
                        self.chain,
                        7,
                        Some((1.0, released)),
                    );
                }
                if edited {
                    self.set(7, 1.0);
                }
            }
            if !self.mini {
                self.choice(ui, 6, "Direction", &["Both", "Up", "Down"]);
            }
        });
    }

    fn random(&mut self, ui: &mut Ui, bpm: f32) {
        const DISTRIBUTIONS: &[&str] = &["Gauss", "Even", "Walk"];
        if self.mini {
            // One chip: a click takes the next one, Shift the one before.
            let current = self.i(6).clamp(0, 2) as usize;
            let label = format!("{} ⏷", DISTRIBUTIONS[current]);
            let chip = ui.add(egui::Button::new(label).small()).on_hover_text(
                "Distribution: Gauss, Even or Walk. Click for the next, Shift-click for the previous",
            );
            chip.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    true,
                    format!("Distribution {}", DISTRIBUTIONS[current]),
                )
            });
            self.automation(ui, &chip, 6);
            if chip.clicked() {
                let step = if ui.input(|input| input.modifiers.shift) {
                    2
                } else {
                    1
                };
                self.set(6, ((current + step) % 3) as f32);
            }
        }
        let lock_bar = graphs::random(ui, self, bpm);
        self.number(ui, 0, "Roll", 100.0, "%", 0);
        self.number(ui, 1, "Dice note range ±", 1.0, " st", 0);
        self.number(ui, 2, "Velocity ±", 64.0, "", 0);
        self.number(ui, 3, "Timing", 100.0, " ms", 0);
        if !self.mini {
            self.number(ui, 4, "Drop", 100.0, "%", 0);
            self.number(ui, 5, "Octave ±", 2.0, "", 0);
            self.choice(ui, 6, "Distribution", DISTRIBUTIONS);
            graphs::dice(ui, self);
            self.choice(ui, 7, "Rate", &["Per note", "Per bar"]);
            self.toggle(ui, 8, "Stay in C major");
            self.number(ui, 10, "Seed", 1.0, "", 0);
            if ui.button(loc("Reroll")).clicked() {
                self.set(10, (self.i(10) % 999 + 1) as f32);
            }
            let locked = self.on(9);
            self.toggle(ui, 9, "Lock roll");
            if !locked && self.on(9) {
                self.set(12, (lock_bar as f32).clamp(0.0, 9999.0));
            }
        }
    }

    fn chord(&mut self, ui: &mut Ui, bpm: f32) {
        const TYPES: &[(&str, &[i32])] = &[
            ("Maj7", &[4, 7, 11]),
            ("Min7", &[3, 7, 10]),
            ("Sus4", &[5, 7]),
            ("5th", &[7]),
        ];
        const INTERVALS: &[&str] = &[
            "P1", "m2", "M2", "m3", "M3", "P4", "TT", "P5", "m6", "M6", "m7", "M7", "P8",
        ];
        let pin_id = ui.id().with("chord-custom-pinned");
        let mut custom_pinned = ui
            .data(|data| data.get_temp::<bool>(pin_id))
            .unwrap_or(false);
        let mut enabled: Vec<_> = (0..6)
            .filter(|slot| self.on(16 + slot))
            .map(|slot| self.i(slot))
            .collect();
        enabled.sort_unstable();
        let matched = TYPES.iter().position(|(_, shifts)| *shifts == enabled);
        let active = (!custom_pinned).then_some(matched).flatten();
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "Type {}",
                active.map_or(loc("Custom"), |i| TYPES[i].0)
            ));
            for (i, (label, shifts)) in TYPES.iter().enumerate() {
                if ui.selectable_label(active == Some(i), *label).clicked() {
                    for slot in 0..6 {
                        self.set(16 + slot, f32::from(slot < shifts.len()));
                        self.set(slot, shifts.get(slot).copied().unwrap_or(0) as f32);
                        self.set(10 + slot, 0.0);
                    }
                    custom_pinned = false;
                }
            }
            if ui
                .selectable_label(active.is_none(), loc("Custom"))
                .clicked()
            {
                custom_pinned = true;
            }
        });
        graphs::chord(ui, self, bpm);
        for slot in 0..6 {
            ui.push_id(slot, |ui| {
                let was_on = self.on(16 + slot);
                self.toggle(ui, 16 + slot, &format!("Voice {}", slot + 1));
                if self.on(16 + slot) != was_on {
                    custom_pinned = false;
                }
                let shift = self.i(slot);
                let interval = if shift.abs() <= 12 {
                    let name = INTERVALS[shift.unsigned_abs() as usize];
                    if shift < 0 {
                        format!("−{name}")
                    } else {
                        name.to_owned()
                    }
                } else if shift > 0 {
                    format!("+{shift}")
                } else {
                    format!("−{}", shift.unsigned_abs())
                };
                let label = ui.label(if self.on(16 + slot) {
                    format!("Shift {} ({interval})", slot + 1)
                } else {
                    format!("Shift {} (off)", slot + 1)
                });
                let stamp = self.chain.session.stamp();
                let (changed, slider, touch) =
                    super::parameters::held_slider(ui, stamp, shift.into(), |ui, shift| {
                        let slider = egui::Slider::new(shift, -12.0..=12.0);
                        ui.add(slider.integer().suffix(" st")).labelled_by(label.id)
                    });
                self.automation(ui, &slider, slot);
                // Moving a voice that is off turns it on, while the slider is still held too.
                let switch = touch.map(|(_, released)| (1.0, released));
                super::parameters::record_touch(ui, self.card, self.chain, slot, touch);
                super::parameters::record_touch(ui, self.card, self.chain, 16 + slot, switch);
                if let Some(shift) = changed {
                    self.set(slot, shift as f32);
                    self.set(16 + slot, 1.0);
                    custom_pinned = false;
                }
                if self.number(
                    ui,
                    10 + slot,
                    &format!("Velocity offset {}", slot + 1),
                    1.0,
                    "",
                    0,
                ) {
                    custom_pinned = true;
                }
            });
        }
        ui.data_mut(|data| data.insert_temp(pin_id, custom_pinned));
        self.number(ui, 6, "Strum", 1.0, " ms", 0);
        self.number(ui, 8, "Spread", 1.0, "%", 0);
        self.toggle(ui, 7, "Keep root");
        self.toggle(ui, 9, "Fold in scale");
        if self.on(9) {
            self.choice(ui, 22, "Fold key", NOTES);
            self.choice(ui, 23, "Fold scale", &["Major", "Minor"]);
        }
    }

    fn accent(&self, ui: &Ui) -> Color32 {
        ui.visuals().selection.stroke.color
    }
}
