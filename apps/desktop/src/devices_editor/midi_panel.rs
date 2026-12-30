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

const NOTES: &[&str] = &[
    "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
];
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
    let live = live.filter(|_| kind == MidiEffectKind::Chord || card.value["bypassed"] != true);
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
    ) {
        let parameter = self.kind.param(index).expect("MIDI card parameter");
        let (low, original) = if self.kind == MidiEffectKind::Velocity && matches!(index, 2 | 5) {
            (1.0, (self.p(index) * scale).max(1.0))
        } else {
            (parameter.min * scale, self.p(index) * scale)
        };
        let high = parameter.max * scale;
        ui.push_id(index, |ui| {
            ui.horizontal(|ui| {
                let (changed, response, touch) = crate::mixer::number_response_with_touch(
                    ui,
                    f64::from(original),
                    f64::from(low)..=f64::from(high),
                    if decimals == 0 {
                        1.0
                    } else {
                        f64::from(high - low) / 200.0
                    },
                    decimals,
                    label,
                );
                self.automation(ui, &response, index);
                let normalize = |value: f64| {
                    let value = if decimals == 0 { value.round() } else { value };
                    value as f32 / scale
                };
                super::parameters::record_touch(
                    ui,
                    self.card,
                    self.chain,
                    index,
                    touch.map(|(value, released)| (f64::from(normalize(value)), released)),
                );
                let caption = if suffix.is_empty() {
                    label.to_owned()
                } else {
                    format!("{label} · {}", suffix.trim())
                };
                let label = ui.add(egui::Label::new(caption).truncate());
                super::parameters::cv_control(ui, &label, index);
                if let Some(value) = changed {
                    self.set(index, normalize(value));
                }
            })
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
        let (input_flash, output_flash) = graphs::scale_flash(ui, self.scope);
        ui.label("Note map");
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
                let mut button = egui::Button::new(caption).selected(active);
                if input_flash & (1 << pc) != 0 {
                    button = button.fill(ui.visuals().selection.bg_fill);
                }
                if output_flash & (1 << pc) != 0 || degree == 0 {
                    button = button.stroke(ui.visuals().selection.stroke);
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
            self.number(ui, 17, "Range low", 1.0, "", 0);
            self.number(ui, 18, "Range high", 1.0, "", 0);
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
            1 => self.number(ui, 3, "Length", 1.0, " ms", 0),
            2 => self.number(ui, 4, "Length", 1.0, "%", 0),
            _ => {
                self.choice(
                    ui,
                    11,
                    "Division",
                    &["1/32", "1/16", "1/8", "1/4", "1/2", "1/1", "1/8.", "1/4T"],
                );
                self.number(ui, 1, "Gate", 100.0, "%", 0);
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
            self.number(ui, 0, "Drive", 1.0, "×", 2);
        }
        graphs::velocity(ui, self);
        self.number(ui, 2, "Out low", 127.0, "", 0);
        self.number(ui, 5, "Out high", 127.0, "", 0);
        self.toggle(ui, 7, "Random velocity");
        if self.on(7) {
            self.number(ui, 3, "Random amount", 64.0, "", 0);
            self.choice(ui, 6, "Direction", &["Both", "Up", "Down"]);
        }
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
        graphs::random(ui, self, bpm);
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
                self.set(
                    12,
                    self.scope
                        .first()
                        .copied()
                        .unwrap_or_default()
                        .clamp(0.0, 9999.0),
                );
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
        let mut enabled: Vec<_> = (0..6)
            .filter(|slot| self.on(16 + slot))
            .map(|slot| self.i(slot))
            .collect();
        enabled.sort_unstable();
        let active = TYPES.iter().position(|(_, shifts)| *shifts == enabled);
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Type {}", active.map_or("Custom", |i| TYPES[i].0)));
            for (i, (label, shifts)) in TYPES.iter().enumerate() {
                if ui.selectable_label(active == Some(i), *label).clicked() {
                    for slot in 0..6 {
                        self.set(16 + slot, f32::from(slot < shifts.len()));
                        self.set(slot, shifts.get(slot).copied().unwrap_or(0) as f32);
                        self.set(10 + slot, 0.0);
                    }
                }
            }
        });
        graphs::chord(ui, self, bpm);
        for slot in 0..6 {
            ui.push_id(slot, |ui| {
                self.toggle(ui, 16 + slot, &format!("Voice {}", slot + 1));
                let shift = self.i(slot);
                let interval = INTERVALS
                    .get(shift.unsigned_abs() as usize)
                    .copied()
                    .unwrap_or("");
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
                }
                self.number(
                    ui,
                    10 + slot,
                    &format!("Velocity offset {}", slot + 1),
                    1.0,
                    "",
                    0,
                );
            });
        }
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
