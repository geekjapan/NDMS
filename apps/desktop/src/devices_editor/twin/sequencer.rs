// SPDX-License-Identifier: AGPL-3.0-only
// Step gestures follow Nota TwinViews.cs and TwinInstrumentCard.cs at ea4778c2.

use crate::settings::loc;
use eframe::egui::{self, ComboBox, PointerButton, Sense, Ui};
use ndms_session::{
    Stamp,
    twin::{TwinEdit, TwinSequenceEdit as Edit, TwinSource, TwinStep},
};

use super::{Controls, Gesture};
use crate::{editor::note_name, mixer, theme};

const RATES: &[&str] = &["1/4", "1/8", "1/8T", "1/16", "1/16T", "1/32"];
const LENGTHS: [u8; 8] = [4, 8, 12, 16, 24, 32, 48, 64];
const TURN_ON: &str = "Turn the sequencer on to play it";

#[derive(Clone, Copy)]
struct Selection {
    step: u8,
    pitch: u8,
}

pub(super) fn show(ui: &mut Ui, controls: &mut Controls<'_>, live: super::Live<'_>, side: &str) {
    let arp = ui
        .horizontal_wrapped(|ui| {
            controls.toggle(ui, "seq.on", "On");
            let arp = controls.choice(ui, "seq.kind", &["Sequence", "Arp"]) != 0;
            if controls.parameter("mode").1 >= 0.25 {
                ui.label("Plays");
                controls.choice(ui, "seq.target", &["Lower", "Upper", "Both"]);
            }
            ui.label(loc("Rate"));
            controls.choice(ui, "seq.rate", RATES);
            controls.number(ui, "seq.swing", "Swing");
            arp
        })
        .inner;
    let on = controls.parameter("seq.on").1 >= 0.5;
    if arp {
        ui.weak(if on {
            "Hold a chord to play the arpeggio"
        } else {
            TURN_ON
        });
        ui.horizontal_wrapped(|ui| {
            controls.choice(
                ui,
                "arp.mode",
                &["Up", "Down", "Up/down", "Random", "As played", "Chord"],
            );
            ui.label(loc("Octaves"));
            controls.choice(ui, "arp.oct", &["1", "2", "3", "4"]);
            controls.toggle(ui, "arp.hold", "Hold");
            controls.number(ui, "arp.gate", "Gate");
        });
        return;
    }

    let pattern = ui
        .horizontal_wrapped(|ui| {
            let pattern = controls.choice(
                ui,
                "seq.pattern",
                &[
                    "Pattern 1",
                    "Pattern 2",
                    "Pattern 3",
                    "Pattern 4",
                    "Pattern 5",
                    "Pattern 6",
                    "Pattern 7",
                    "Pattern 8",
                ],
            );
            controls.toggle(ui, "seq.transpose", "Transpose");
            controls.toggle(ui, "seq.latch", "Latch");
            pattern as u8
        })
        .inner;
    let chain = controls.chain;
    let data = match chain.session.twin_pattern(controls.source, pattern) {
        Ok(data) => data,
        Err(error) => {
            ui.colored_label(theme::color(theme::WARNING), error.to_string());
            return;
        }
    };
    let length = data.steps.len() as u8;
    ui.weak(if !on {
        TURN_ON
    } else if data.steps.iter().all(|step| step.notes.is_empty()) {
        "The pattern is empty. Add a note to a step, or record one"
    } else {
        "Hold a key or start playback to hear the pattern"
    });
    let cursor = ui
        .horizontal_wrapped(|ui| {
            let beat = ui
                .data(|d| d.get_temp::<f64>(egui::Id::new(super::EDIT_BEAT)))
                .unwrap_or_default();
            let start_beat = (beat.max(0.) / 4.).floor() * 4.;
            let on_track = matches!(controls.source, TwinSource::Track(_));
            if ui
                .add_enabled(on_track, egui::Button::new(loc("To clip")))
                .on_hover_text(format!(
                    "Write notes and motion at beat {start_beat} and turn off the sequencer"
                ))
                .on_disabled_hover_text(loc(
                    "A clip on this track would play every chain of the rack",
                ))
                .clicked()
            {
                controls.edit(TwinEdit::PatternToClip {
                    pattern,
                    start_beat,
                });
            }
            super::record::show(ui, controls, pattern, length, live.input)
        })
        .inner;
    let mut edit = |change| controls.edit(TwinEdit::Sequence { pattern, change });
    let key = ui.id().with(("step", pattern));
    let mut selection = ui
        .data(|d| d.get_temp(key))
        .unwrap_or(Selection { step: 0, pitch: 60 });
    selection.step = selection.step.min(length - 1);
    ui.horizontal_wrapped(|ui| {
        ComboBox::from_id_salt("length")
            .selected_text(format!("{length} steps"))
            .width(82.)
            .show_ui(ui, |ui| {
                for n in LENGTHS {
                    if ui
                        .selectable_label(n == length, format!("{n} steps"))
                        .clicked()
                        && n != length
                    {
                        edit(Edit::Length(n));
                    }
                }
            });
        if length > 16 {
            for start in (0..length).step_by(16) {
                if ui
                    .selectable_label(
                        selection.step / 16 == start / 16,
                        format!("{}–{}", start + 1, (start + 16).min(length)),
                    )
                    .clicked()
                {
                    selection.step = start;
                }
            }
        }
    });
    let scope = live.scope;
    let playing = scope
        .first()
        .filter(|&&s| {
            (0.0..f32::from(length)).contains(&s) && scope.get(1) == Some(&f32::from(pattern))
        })
        .map(|&s| s as u8);
    let motion = super::motion::show(ui, controls, live, pattern, selection.step, playing, side);
    let mut edit = |change| controls.edit(TwinEdit::Sequence { pattern, change });
    ui.push_id(pattern, |ui| {
        if let Some(change) = grid(
            ui,
            chain.session.stamp(),
            &data.steps,
            &mut selection.step,
            playing,
            cursor,
            motion.as_ref(),
        ) {
            edit(change);
        }
    });
    let step = selection.step;
    let row = &data.steps[usize::from(step)];
    ui.push_id((pattern, step), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Step {}", step + 1));
            for &pitch in &row.notes {
                if ui
                    .small_button(format!("{} ×", note_name(pitch)))
                    .on_hover_text(loc("Remove note"))
                    .clicked()
                {
                    edit(Edit::RemoveNote { step, pitch });
                }
            }
            ui.add(
                egui::DragValue::new(&mut selection.pitch)
                    .range(0..=127)
                    .prefix("MIDI "),
            );
            let pitch = selection.pitch;
            if ui
                .add_enabled(
                    row.notes.len() < 6 && !row.notes.contains(&pitch),
                    egui::Button::new(format!("Add {}", note_name(pitch))),
                )
                .clicked()
            {
                edit(Edit::AddNote { step, pitch });
            }
            if ui
                .add_enabled(!row.notes.is_empty(), egui::Button::new(loc("Rest")))
                .clicked()
            {
                edit(Edit::Rest(step));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(loc("Velocity"));
            if let Some(v) =
                mixer::number_response(ui, f64::from(row.velocity), 1.0..=127., 1., 0, "Velocity").0
            {
                edit(Edit::Velocity {
                    step,
                    velocity: v.round() as u8,
                });
            }
            if ui.available_size_before_wrap().x < 118. {
                ui.end_row();
            }
            ui.label(loc("Gate %"));
            if let Some(v) =
                mixer::number_response(ui, f64::from(row.gate.min(100)), 1.0..=100., 1., 0, "Gate")
                    .0
            {
                edit(Edit::Gate {
                    step,
                    gate: v.round() as u8,
                });
            }
            if ui.selectable_label(row.gate == 101, "Tie").clicked() {
                edit(Edit::Gate {
                    step,
                    gate: if row.gate == 101 { 100 } else { 101 },
                });
            }
        });
    });
    ui.data_mut(|d| d.insert_temp(key, selection));
}

fn grid(
    ui: &mut Ui,
    stamp: Stamp,
    rows: &[TwinStep],
    selected: &mut u8,
    playing: Option<u8>,
    cursor: Option<u8>,
    motion: Option<&ndms_instruments::twin_authoring::MotionLane>,
) -> Option<Edit> {
    let start = *selected / 16 * 16;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().clamp(1., 640.), 92.),
        Sense::click_and_drag(),
    );
    response.clone().on_hover_text(loc("Select a step. Drag vertically for velocity or drag the bottom bar for gate. Drag past the right edge to tie."));
    let w = rect.width() / 16.;
    let cell = |step: u8| {
        egui::Rect::from_min_size(
            rect.min + egui::vec2(w * f32::from(step - start), 0.),
            egui::vec2(w, rect.height()),
        )
    };
    let key = ui.id().with(("grid", start));
    let mut drag = Gesture::<(u8, bool)>::take(ui, key, stamp);
    let (pressed, released, pos) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_released(),
            i.pointer.interact_pos(),
        )
    });
    if pressed
        && (response.is_pointer_button_down_on() || response.clicked_by(PointerButton::Primary))
        && let Some(p) = pos
    {
        let step = start + ((p.x - rect.left()) / w).clamp(0., 15.) as u8;
        if let Some(row) = rows.get(step as usize) {
            *selected = step;
            if !row.notes.is_empty() && p.y >= rect.top() + 18. {
                drag = Some((step, p.y > rect.bottom() - 14.));
            }
        }
    }
    let mut change = None;
    let painter = ui.painter_at(rect);
    // TwinViews.cs:459-478
    let accent = theme::role("Accent");
    for (index, row) in rows.iter().enumerate().skip(start as usize).take(16) {
        let step = index as u8;
        let r = cell(step);
        let (mut velocity, mut gate) = (row.velocity, row.gate);
        if let Some((_, is_gate)) = drag.filter(|(s, _)| *s == step)
            && let Some(p) = pos
        {
            if is_gate {
                let f = (p.x - r.left()) / w;
                gate = if f > 1.05 {
                    101
                } else {
                    (f * 100.).round().clamp(1., 100.) as u8
                };
                if gate != row.gate {
                    change = Some(Edit::Gate { step, gate });
                }
            } else {
                velocity = ((r.bottom() - 16. - p.y) / 58. * 127.)
                    .round()
                    .clamp(1., 127.) as u8;
                if velocity != row.velocity {
                    change = Some(Edit::Velocity { step, velocity });
                }
            }
        }
        painter.rect_filled(r.shrink(0.5), 1., theme::color(theme::WELL));
        if Some(step) == playing {
            painter.hline(r.x_range(), r.top() + 3., (3., accent));
        }
        if Some(step) == cursor {
            painter.rect_stroke(r.shrink(2.), 1., (2., accent), egui::StrokeKind::Inside);
        }
        if *selected == step {
            painter.rect_stroke(
                r,
                1.,
                (1., theme::role("TextSecondary")),
                egui::StrokeKind::Inside,
            );
        }
        let label = match row.notes.first() {
            Some(&pitch) if w >= 30. => format!(
                "{}{}",
                note_name(pitch),
                if row.notes.len() > 1 { "+" } else { "" }
            ),
            _ => (step + 1).to_string(),
        };
        if w >= 11. {
            painter.text(
                r.center_top() + egui::vec2(0., 11.),
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::monospace(9.),
                theme::role("TextSecondary"),
            );
        }
        if !row.notes.is_empty() {
            let y = r.bottom() - 16.;
            let bar = if drag.is_some_and(|(s, _)| s == step) {
                accent
            } else {
                theme::role("VizInk")
            };
            painter.vline(
                r.center().x,
                y - 58. * f32::from(velocity) / 127. ..=y,
                (w * 0.4, bar),
            );
            let color = if gate == 101 { "Teal" } else { "TextTertiary" };
            painter.hline(
                r.left()..=r.left() + w * f32::from(gate.min(100)) / 100.,
                r.bottom() - 8.,
                (4., theme::role(color)),
            );
        }
        if let Some(value) = motion
            .filter(|m| m.target.is_some())
            .and_then(|m| m.values[index])
        {
            painter.hline(
                r.shrink(2.).x_range(),
                r.bottom() - 16. - 58. * value,
                (2., theme::role("Teal")),
            );
        }
    }
    if let Some(drag) = drag
        && !released
        && response.is_pointer_button_down_on()
    {
        Gesture::store(ui, key, stamp, drag);
    }
    change.filter(|_| released)
}
