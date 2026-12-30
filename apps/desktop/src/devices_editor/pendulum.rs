// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Pendulum card behavior follows Nota at ea4778c2.

use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Rect, Sense, Stroke, Ui};
use ndms_effects::ActionSender;
use ndms_instruments::units::{
    Exponential,
    pendulum::{
        ATTACK, DECAY, DETUNE_CENTS, DIVISIONS, FREE_SECONDS, MOTIONS, NOTE_SECONDS, QUANTIZATIONS,
        RELEASE, TONE_HZ, WAVES, ball_count, ball_count_norm,
    },
    selection,
};
use ndms_instruments::{PENDULUM_RESET_PHASE, PendulumSnapshot, PendulumWall};
use ndms_session::Command;
use ndms_transport::MeterMap;

use super::{
    Card, Chain,
    parameters::{Parameter, instrument_control},
};
use crate::{mixer, theme};

pub(super) const KIND: i32 = 8;
const ROOTS: &[&str] = &[
    "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Balls,
    Voice,
}

#[cfg(test)]
mod tests;

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Option<PendulumSnapshot>,
    actions: Option<&ActionSender>,
) {
    let stamp = chain.session.stamp();
    let recording = crate::record::parameters::graph_recording(ui.ctx(), stamp)
        && chain.session.device_id(chain.track, card.stage, card.slot) == Some(card.id);
    ui.push_id(("pendulum", card.id, stamp.generation), |ui| {
        let tab_id = ui.id().with("tab");
        let mut tab = ui
            .data(|data| data.get_temp::<Tab>(tab_id))
            .unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut tab, Tab::Balls, "Balls");
            ui.selectable_value(&mut tab, Tab::Voice, crate::settings::loc("Voice"));
        });
        ui.data_mut(|data| data.insert_temp(tab_id, tab));
        let mut controls = Controls {
            card,
            chain,
            params,
            commands,
        };
        if let Some(live) = &live {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
            let mut chord: Vec<_> = live.held[..live.held_count]
                .iter()
                .copied()
                .map(crate::editor::note_name)
                .collect();
            if controls.value(7) >= 0.5 {
                chord.reverse();
            }
            ui.add(
                egui::Label::new(if chord.is_empty() {
                    "Hold a chord to generate notes".to_owned()
                } else {
                    format!("Held chord · {}", chord.join("  "))
                })
                .wrap(),
            );
        } else {
            ui.label("Live ball and note readouts appear when the instrument is running");
        }
        match tab {
            Tab::Balls => {
                let synced = controls.choice(ui, 2, "Clock", &["Free", "Sync"]) != 0;
                if synced {
                    controls.choice(ui, 3, "Division", DIVISIONS);
                } else {
                    controls.exponential(ui, 4, "Swing time (s)", FREE_SECONDS);
                }
                controls.number(ui, 1, "Rate (%)", -100.0, 100.0);
                controls.choice(ui, 5, "Motion", MOTIONS);
                if let Some(live) = &live {
                    lanes(ui, live);
                    let key = ui.id().with("meter");
                    let meter = ui.data_mut(|data| {
                        if let Some((_, meter)) = data
                            .get_temp::<(ndms_session::Stamp, Arc<MeterMap>)>(key)
                            .filter(|(cached, _)| *cached == stamp)
                        {
                            return meter;
                        }
                        let meter = Arc::new(
                            MeterMap::from_manifest(chain.session.document().manifest())
                                .unwrap_or_default(),
                        );
                        data.insert_temp(key, (stamp, Arc::clone(&meter)));
                        meter
                    });
                    note_strip(ui, live, &meter);
                }
                ui.separator();
                let count = ball_count(controls.value(0) as f32);
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("Ball count · {count}"));
                    for (button, delta) in [("−", -1), ("+", 1)] {
                        let next = count as i32 + delta;
                        let response =
                            ui.add_enabled((2..=6).contains(&next), egui::Button::new(button));
                        instrument_control(ui, &response, card, chain, 0);
                        if response.clicked() {
                            controls.set(0, ball_count_norm(next));
                        }
                    }
                });
                controls.choice(ui, 7, "Chord order", &["Ascending", "Descending"]);
                controls.choice(ui, 6, "Quantize", QUANTIZATIONS);
                ui.horizontal_wrapped(|ui| {
                    controls.toggle(ui, 21, "Hold");
                    controls.toggle(ui, 22, "Restart on first note");
                    let reset = ui.add_enabled(
                        actions.is_some() || recording,
                        egui::Button::new("Reset phase"),
                    );
                    instrument_control(ui, &reset, card, chain, 25);
                    if reset.clicked() {
                        if recording {
                            crate::record::parameters::trigger(ui.ctx(), stamp, card.id, 25);
                        }
                        if let Some(actions) = actions
                            && !actions.enqueue(PENDULUM_RESET_PHASE, 0, 1.0)
                        {
                            ui.colored_label(theme::role("Warning"), "Reset queue is busy");
                        }
                    }
                });
            }
            Tab::Voice => {
                if let Some(live) = &live {
                    voices(ui, live);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(crate::settings::loc("Wave"));
                    let selected = selection(controls.value(15) as f32, WAVES.len());
                    for (index, wave) in WAVES.iter().enumerate() {
                        let response = ui.selectable_label(index == selected, *wave);
                        instrument_control(ui, &response, card, chain, 15);
                        if response.clicked() && (recording || index != selected) {
                            controls.set(15, index as f64 / 4.0);
                        }
                    }
                });
                controls.exponential(ui, 10, "Tone (Hz)", TONE_HZ);
                controls.number(ui, 16, "Brightness (%)", 0.0, 100.0);
                controls.number(ui, 17, "FM (%)", 0.0, 100.0);
                controls.exponential(ui, 9, "Note length (s)", NOTE_SECONDS);
                ui.separator();
                controls.exponential(ui, 11, "Attack (s)", ATTACK);
                controls.exponential(ui, 18, "Decay (s)", DECAY);
                controls.exponential(ui, 12, "Release (s)", RELEASE);
                controls.number(ui, 14, "Volume (%)", 0.0, 100.0);
                let volume = controls.value(14);
                ui.small(if volume <= 0.001 {
                    "−∞ dB".to_owned()
                } else {
                    format!("{:.1} dB", 20.0 * volume.log10())
                });
                ui.separator();
                controls.number(ui, 8, "Rate spread (%)", 0.0, 100.0);
                controls.number(ui, 13, "Detune (cents)", 0.0, DETUNE_CENTS);
                controls.number(ui, 19, "Pan spread (%)", 0.0, 100.0);
                controls.number(ui, 20, "Humanize (%)", 0.0, 100.0);
                controls.choice(ui, 23, "Root", ROOTS);
                controls.choice(
                    ui,
                    24,
                    "Scale",
                    &[
                        "Off",
                        "Major",
                        "Minor",
                        "Dorian",
                        "Mixolydian",
                        "Minor pentatonic",
                    ],
                );
                let key = ui.id().with("last-humanize");
                let human = controls.value(20);
                ui.horizontal_wrapped(|ui| {
                    let response =
                        ui.selectable_label(human > 0.005, crate::settings::loc("Humanize"));
                    instrument_control(ui, &response, card, chain, 20);
                    if response.clicked() {
                        let value = if human > 0.005 {
                            ui.data_mut(|data| data.insert_temp(key, human));
                            0.0
                        } else {
                            ui.data(|data| data.get_temp(key)).unwrap_or(0.3)
                        };
                        controls.set(20, value);
                    }
                    if ui.button("Reset spread and scale").clicked() {
                        controls.reset(&[8, 13, 19, 20, 23, 24], recording);
                    }
                });
            }
        }
    });
}

struct Controls<'a, 'b> {
    card: Card<'a>,
    chain: Chain<'a>,
    params: &'a [Parameter],
    commands: &'b mut Vec<Command>,
}

impl Controls<'_, '_> {
    fn value(&self, index: usize) -> f64 {
        self.params[index].value().clamp(0.0, 1.0)
    }

    fn set(&mut self, index: usize, value: f64) {
        self.commands.push(Command::SetDeviceParameter {
            device: self.card.id,
            index,
            value: value.clamp(0.0, 1.0),
        });
    }

    fn reset(&mut self, indices: &[usize], recording: bool) {
        let registration = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == KIND)
            .expect("registered Pendulum");
        for &index in indices {
            let value = f64::from(registration.parameters[index].default);
            // The lane may be moving even if the saved control is already at its default.
            if recording || self.value(index) != value {
                self.set(index, value);
            }
        }
    }

    fn toggle(&mut self, ui: &mut Ui, index: usize, label: &str) {
        let mut value = self.value(index) >= 0.5;
        let response = ui.checkbox(&mut value, label);
        instrument_control(ui, &response, self.card, self.chain, index);
        if response.changed() {
            self.set(index, f64::from(u8::from(value)));
        }
    }

    fn choice(&mut self, ui: &mut Ui, index: usize, label: &str, options: &[&str]) -> usize {
        let last = (options.len() - 1) as f64;
        let current = if options.len() == 2 {
            usize::from(self.value(index) >= 0.5)
        } else {
            selection(self.value(index) as f32, options.len())
        };
        let mut value = current;
        ui.horizontal_wrapped(|ui| {
            let label = ui.label(label);
            let response = egui::ComboBox::from_id_salt(index)
                .width(ui.available_width().min(100.0))
                .truncate()
                .show_index(ui, &mut value, options.len(), |index| options[index])
                .labelled_by(label.id);
            instrument_control(ui, &response, self.card, self.chain, index);
            if index == 24 && response.hovered() {
                let delta = ui.input(|input| input.raw_scroll_delta.y);
                if delta != 0.0 {
                    ui.input_mut(|input| input.smooth_scroll_delta.y = 0.0);
                    value = value
                        .saturating_add_signed(-delta.signum() as isize)
                        .min(options.len() - 1);
                }
            }
        });
        if value != current {
            self.set(index, value as f64 / last);
        }
        value
    }

    fn number(&mut self, ui: &mut Ui, index: usize, label: &str, min: f64, max: f64) {
        let width = max - min;
        let value = min + width * self.value(index);
        ui.horizontal_wrapped(|ui| {
            let (edit, response, touch) =
                mixer::number_response_with_touch(ui, value, min..=max, width / 250.0, 1, label);
            let normalize = |value: f64| ((value - min) / width).clamp(0., 1.);
            instrument_control(ui, &response, self.card, self.chain, index);
            super::parameters::record_touch(
                ui,
                self.card,
                self.chain,
                index,
                touch.map(|(value, up)| (normalize(value), up)),
            );
            if let Some(value) = edit {
                self.set(index, normalize(value));
            }
            ui.label(label);
        });
    }

    fn exponential(&mut self, ui: &mut Ui, index: usize, label: &str, range: Exponential) {
        let value = range.display(self.value(index));
        ui.horizontal_wrapped(|ui| {
            let (edit, response, touch) = mixer::number_response_with_touch(
                ui,
                value,
                range.0..=range.1,
                0.01 * value,
                3,
                label,
            );
            let normalize = |value| range.normalize(value);
            instrument_control(ui, &response, self.card, self.chain, index);
            super::parameters::record_touch(
                ui,
                self.card,
                self.chain,
                index,
                touch.map(|(value, up)| (normalize(value), up)),
            );
            if let Some(value) = edit {
                self.set(index, normalize(value));
            }
            ui.label(label);
        });
    }
}

fn note_name(pitch: i16) -> String {
    format!(
        "{}{}",
        ROOTS[pitch.rem_euclid(12) as usize],
        pitch.div_euclid(12) - 1
    )
}

fn lanes(ui: &mut Ui, live: &PendulumSnapshot) {
    for (index, ball) in live.balls[..live.ball_count].iter().enumerate() {
        let note = ball.pitch.map_or_else(|| "—".to_owned(), note_name);
        let striking = ball.next_wall.is_some()
            && (ball.position < 0.04 || ball.position > 0.96)
            && ball
                .phase
                .min((ball.phase - 0.5).abs())
                .min(1.0 - ball.phase)
                < 0.08;
        let destination = match ball.next_wall {
            Some((_, _)) if striking && ball.position < 0.5 => "Hit low wall".to_owned(),
            Some((_, _)) if striking => "Hit high wall".to_owned(),
            Some((PendulumWall::Low, seconds)) => format!("← Low wall in {seconds:.2} s"),
            Some((PendulumWall::High, seconds)) => format!("High wall in {seconds:.2} s →"),
            None => "Stationary".to_owned(),
        };
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!(
                    "Ball {} · {} · {:+.0}% rate · {:.0}% phase · {}",
                    index + 1,
                    note,
                    ball.signed_rate * 100.0,
                    ball.phase * 100.0,
                    destination,
                ))
                .small(),
            )
            .wrap(),
        );
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 12.0), Sense::hover());
        let painter = ui.painter_at(rect);
        let left = rect.left() + 5.0;
        let right = (rect.right() - 5.0).max(left);
        let center = rect.center().y;
        let x = |position| egui::lerp(left..=right, position);
        painter.hline(
            left..=right,
            center,
            Stroke::new(1.0, theme::role("GraphBorder")),
        );
        let tick = Stroke::new(1.0, theme::role("GridBeat"));
        for degree in 1..live.held_count {
            painter.vline(
                x(degree as f32 / live.held_count as f32),
                center - 2.0..=center + 2.0,
                tick,
            );
        }
        // PendulumViews.cs:96-101
        let wall_ink = |wall| {
            if striking && ((wall == PendulumWall::High) == (ball.position >= 0.5)) {
                theme::role("Accent")
            } else if ball
                .next_wall
                .is_some_and(|(destination, _)| destination != wall)
            {
                theme::role("TextSecondary")
            } else {
                theme::role("BorderStrong")
            }
        };
        painter.vline(
            left,
            center - 4.0..=center + 4.0,
            Stroke::new(2.0, wall_ink(PendulumWall::Low)),
        );
        painter.vline(
            right,
            center - 4.0..=center + 4.0,
            Stroke::new(2.0, wall_ink(PendulumWall::High)),
        );
        painter.circle_filled(
            egui::pos2(x(ball.position), center),
            3.5,
            if striking {
                theme::role("AccentBright")
            } else {
                theme::role("VizInk")
            },
        );
    }
}

fn note_strip(ui: &mut Ui, live: &PendulumSnapshot, meter: &MeterMap) {
    let bar = meter.bar_at_beat(live.beat);
    let start = meter.beat_at_bar(bar);
    let end = meter.beat_at_bar(bar.saturating_add(1));
    let duration = end - start;
    if duration <= 0.0 {
        return;
    }
    let count = (duration * 4.0).round().clamp(1.0, 32.0) as usize;
    let cursor = ((live.beat - start) / duration).clamp(0.0, 1.0) as f32;
    let previous = meter.beat_at_bar(bar.saturating_sub(1));
    let cells: Vec<_> = (0..count)
        .map(|index| {
            let fraction = index as f64 / count as f64;
            if fraction as f32 <= cursor {
                (live.generated_at(start + duration * fraction), true)
            } else if bar > 0 {
                (
                    live.generated_at(previous + (start - previous) * fraction),
                    false,
                )
            } else {
                (None, false)
            }
        })
        .collect();
    let pitches = || cells.iter().filter_map(|&(pitch, _)| pitch);
    let (low, high) = (
        pitches().min().unwrap_or_default(),
        pitches().max().unwrap_or_default(),
    );
    let latest = cells
        .iter()
        .rposition(|(pitch, current)| *current && pitch.is_some());
    ui.small(format!("Generated notes · Bar {}", u64::from(bar) + 1));
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), Sense::hover());
    response.on_hover_text(if latest.is_some() {
        pitches().map(note_name).collect::<Vec<_>>().join(" ")
    } else {
        "No generated notes in this bar".to_owned()
    });
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, theme::role("BgSunken"));
    // PendulumViews.cs:208-212
    let [empty, ink, accent] = [
        theme::role("GridBeat"),
        theme::role("VizInk"),
        theme::role("Accent"),
    ];
    let width = rect.width() / count as f32;
    for (index, (pitch, current)) in cells.into_iter().enumerate() {
        let x = rect.left() + index as f32 * width + 1.0;
        let fraction = pitch.map_or(0.12, |pitch| {
            0.4 + 0.6 * f32::from(pitch - low) / f32::from((high - low).max(1))
        });
        let color = if pitch.is_none() {
            empty
        } else if Some(index) == latest {
            accent
        } else if current {
            ink
        } else {
            ink.gamma_multiply_u8(0x60)
        };
        let cell = Rect::from_min_size(
            egui::pos2(x, rect.bottom() - 1.0 - (rect.height() - 2.0) * fraction),
            egui::vec2((width - 2.0).max(0.0), (rect.height() - 2.0) * fraction),
        );
        painter.rect_filled(cell, 1.0, color);
    }
    painter.vline(
        rect.left() + rect.width() * cursor,
        rect.y_range(),
        Stroke::new(1.0, accent),
    );
}

fn voices(ui: &mut Ui, live: &PendulumSnapshot) {
    let last = live.last_pitch.map_or_else(|| "—".to_owned(), note_name);
    let active = live.levels.iter().filter(|&&level| level > 0.0).count();
    ui.small(format!("Last note · {last}     Active voices · {active}"));
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 11.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, theme::role("BgSunken"));
    let levels = live
        .levels
        .iter()
        .copied()
        .filter(|&level| level > 0.0)
        .take(8)
        .filter(|&level| level > 0.002);
    let max = levels.clone().fold(0.0, f32::max);
    let start = rect.right() - levels.clone().count() as f32 * 3.0;
    for (index, level) in levels.enumerate() {
        let height = (rect.height() * level.sqrt()).max(1.0);
        let ink = if level >= max - 1e-6 {
            theme::role("Accent")
        } else if level > 0.3 {
            theme::role("VizInk")
        } else {
            theme::role("TextTertiary")
        };
        painter.rect_filled(
            Rect::from_min_size(
                egui::pos2(start + index as f32 * 3.0, rect.bottom() - height),
                egui::vec2(2.0, height),
            ),
            0.0,
            ink,
        );
    }
}
