// SPDX-License-Identifier: AGPL-3.0-only
// Shifter controls follow Nota ShifterDeviceBody and ShifterWave at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Align2, ComboBox, FontId, Shape, Stroke, Ui};
use ndms_effects::{ShifterReadback, shifter_lfo_preview};

use super::{Panel, auto_shift::note_name, physical::Dial, tabs};
use crate::devices_editor::parameters::{graph_entry::option_clicked, units::BEATS};
use crate::theme::role;

const MODE: usize = 0;
const WIDE: usize = 5;
const WAVE: usize = 13;
const SYNC: usize = 14;
const RATE: usize = 15;
const BEAT: usize = 16;
const DEPTH: usize = 17;
const DEPTH_HZ: usize = 18;
const DUTY: usize = 19;
const SPIN_MODE: usize = 20;
const PHASE: usize = 21;
const SPIN: usize = 22;
const WIDTH: usize = 23;
const OFFSET: usize = 24;
const ENVELOPE: usize = 25;
const ENV_AMOUNT: usize = 28;
const ENV_HZ: usize = 29;
const MIDI: usize = 33;
const GLIDE: usize = 34;
const BEND: usize = 35;
const VIEW: usize = 36;
const SHAPES: [&str; 10] = [
    "Sine",
    "Triangle",
    "Analog",
    "Tri 8",
    "Tri 16",
    "Up",
    "Down",
    "Rectangle",
    "Random",
    "Hold",
];

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let mode = (panel.value(MODE) * 2.0).round() as u8;
    let midi = panel.value(MIDI) >= 0.5;
    let readback = ShifterReadback::from_scope(panel.scope);
    let compact = panel.value(VIEW) >= 0.5;
    ui.horizontal_wrapped(|ui| {
        if ui.selectable_label(compact, loc("Compact")).clicked() {
            panel.set(VIEW, if compact { 0.0 } else { 1.0 });
        }
        for (i, label) in ["Pitch", "Freq", "Ring"].into_iter().enumerate() {
            let button = ui.selectable_label(i == usize::from(mode), label);
            panel.automation(ui, MODE, &button);
            if button.clicked() {
                panel.set(MODE, i as f64 / 2.0);
            }
        }
    });
    tuning(ui, panel, mode, midi, readback.as_ref());

    let pitch = mode == 0;
    let amount = if pitch { DEPTH } else { DEPTH_HZ };
    let env = if pitch { ENV_AMOUNT } else { ENV_HZ };
    let lfo_active = panel.value(amount) > 0.0;
    let follower = panel.value(ENVELOPE) >= 0.5;
    let env_active = follower && panel.value(env) != 0.5;
    if compact || tabs(ui, &["LFO", "MIDI"]) == 0 {
        let shape = (9.0 * panel.value(WAVE)).round() as usize;
        let (stereo, label) = match shape {
            9 => (WIDTH, "Width"),
            0..=7 if panel.value(SPIN_MODE) >= 0.5 => (SPIN, "Spin"),
            _ => (PHASE, "Phase"),
        };
        let sync = panel.value(SYNC) >= 0.5;
        let rate = if sync { BEAT } else { RATE };
        wave(ui, panel, readback.as_ref(), stereo, rate, amount);
        if !compact {
            wave_controls(ui, panel, shape);
            panel.dials(
                ui,
                &[
                    Dial::new(DUTY, "Duty").enabled(stereo != WIDTH),
                    Dial::new(stereo, label),
                    Dial::new(OFFSET, "Offset").enabled(sync),
                    Dial::new(rate, "Rate"),
                    Dial::new(amount, "Amount").highlight(lfo_active),
                ],
            );
        }
    } else {
        midi_controls(ui, panel, midi);
    }
    if compact {
        midi_controls(ui, panel, midi);
    }
    ui.horizontal_wrapped(|ui| {
        for (index, label) in [(WIDE, "Wide"), (ENVELOPE, "Follower")] {
            let mut enabled = panel.value(index) >= 0.5;
            if ui
                .add_enabled(
                    index != WIDE || !midi,
                    egui::Checkbox::new(&mut enabled, label),
                )
                .changed()
            {
                panel.set(index, f64::from(enabled));
            }
        }
    });
    let coarse = if pitch { 1 } else { 3 };
    let fine = if pitch { 2 } else { 4 };
    let fine_label = if panel.value(WIDE) >= 0.5 {
        "Spread"
    } else {
        "Fine"
    };
    panel.dials(
        ui,
        &[
            Dial::new(coarse, "Coarse")
                .highlight(lfo_active || env_active)
                .enabled(!midi),
            Dial::new(fine, fine_label).enabled(!midi),
            if compact {
                Dial::new(amount, "LFO").highlight(lfo_active)
            } else {
                Dial::new(env, "Env amount")
                    .highlight(env_active)
                    .enabled(follower)
            },
            Dial::new(32, "Dry/Wet"),
        ],
    );
}

fn tuning(
    ui: &mut Ui,
    panel: &Panel<'_>,
    mode: u8,
    midi: bool,
    readback: Option<&ShifterReadback>,
) {
    let pitch = mode == 0;
    if midi {
        if let Some(live) = readback.filter(|live| live.mode == mode && live.midi) {
            if let Some(note) = live.note {
                let unit = if pitch { "st" } else { "Hz" };
                ui.label(format!(
                    "MIDI {} · {:+.2} {unit}",
                    note_name(i32::from(note)),
                    live.coarse,
                ));
            } else {
                ui.label(loc("MIDI · No held note"));
            }
        } else {
            ui.label(loc("MIDI · No live tuning"));
        }
        return;
    }

    let signed = |i| 2.0 * panel.value(i) - 1.0;
    let frequency = signed(3);
    let (mut coarse, mut detune) = if pitch {
        ((24.0 * signed(1)).round(), signed(2))
    } else {
        (10_000.0 * frequency * frequency.abs(), 10.0 * signed(4))
    };
    if let Some(live) = readback.filter(|live| live.mode == mode && !live.midi) {
        coarse = f64::from(live.coarse);
        detune = f64::from(live.detune[0]);
    }

    let coarse_unit = if pitch { "st" } else { "Hz" };
    let fine_unit = if pitch { "¢" } else { "Hz" };
    let detune = if pitch { detune * 100.0 } else { detune };
    let spread = if panel.value(WIDE) >= 0.5 {
        "spread"
    } else {
        "fine"
    };
    ui.label(format!(
        "Internal {coarse:+.2} {coarse_unit} · {spread} {detune:+.2} {fine_unit}"
    ));
}

fn midi_controls(ui: &mut Ui, panel: &mut Panel<'_>, midi: bool) {
    ui.horizontal_wrapped(|ui| {
        for (title, enabled) in [("Internal", false), ("MIDI control", true)] {
            let button = ui.selectable_label(enabled == midi, title);
            panel.automation(ui, MIDI, &button);
            if button.clicked() {
                panel.set(MIDI, f64::from(u8::from(enabled)));
            }
        }
    });
    let route = if let Some(track) = panel.owner() {
        Some((
            track,
            crate::devices_editor::sidechain::Route::track(panel.card.value),
        ))
    } else if let Some((owner, nested)) = panel.nested_sidechain() {
        nested
            .route(panel.session, owner)
            .map(|route| (owner, route))
    } else {
        None
    };
    if let Some((owner, route)) = route {
        ui.add_enabled_ui(midi, |ui| {
            ui.horizontal_wrapped(|ui| {
                let label = ui.label(loc("Source"));
                if let Some(change) = crate::devices_editor::sidechain::picker(
                    ui,
                    panel.session,
                    owner,
                    route,
                    (label.id, "None"),
                    false,
                    false,
                ) {
                    panel
                        .commands
                        .push(ndms_session::Command::SetDeviceSidechain {
                            device: panel.card.id,
                            source: change.source,
                        });
                }
            });
        });
    }
    panel.dials(
        ui,
        &[
            Dial::new(GLIDE, "Glide").enabled(midi),
            Dial::new(BEND, "Bend").enabled(midi),
        ],
    );
}

fn wave_controls(ui: &mut Ui, panel: &mut Panel<'_>, shape: usize) {
    ui.horizontal_wrapped(|ui| {
        let waves = ComboBox::from_id_salt("shifter-waveform")
            .selected_text(SHAPES[shape])
            .width(ui.available_width().min(88.0))
            .show_ui(ui, |ui| {
                for (i, label) in SHAPES.into_iter().enumerate() {
                    if ui.selectable_label(i == shape, label).clicked() {
                        panel.set(WAVE, i as f64 / 9.0);
                    }
                }
            });
        panel.automation(ui, WAVE, &waves.response);
        let mut sync = panel.value(SYNC) >= 0.5;
        let button = ui.checkbox(&mut sync, loc("Sync"));
        panel.automation(ui, SYNC, &button);
        if button.changed() {
            panel.set(SYNC, f64::from(u8::from(sync)));
        }
        if shape < 8 {
            let mut spin = panel.value(SPIN_MODE) >= 0.5;
            let button = ui.checkbox(&mut spin, loc("Spin"));
            panel.automation(ui, SPIN_MODE, &button);
            if button.changed() {
                panel.set(SPIN_MODE, f64::from(u8::from(spin)));
            }
        }
    });
}

fn wave(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    readback: Option<&ShifterReadback>,
    stereo: usize,
    rate_index: usize,
    amount: usize,
) {
    let Some(plot) = panel.plot(
        ui,
        100.0,
        if stereo == WIDTH {
            "Drag vertically to set stereo width · Option-click to type · Double-click to reset"
        } else {
            "Drag horizontally for duty and vertically for stereo · Option-click to type · Double-click to reset"
        },
    ) else {
        return;
    };
    let rect = plot.rect.shrink(4.0);
    let mut params = std::array::from_fn(|i| panel.value(i) as f32);
    if let Some(g) = plot.gesture.filter(|_| !option_clicked(ui, &plot.response)) {
        let delta = g.at - g.start;
        let fine = if ui.input(|i| i.modifiers.shift || i.modifiers.command || i.modifiers.ctrl) {
            0.1
        } else {
            1.0
        };
        if stereo != WIDTH {
            params[DUTY] = panel.edit(
                g,
                DUTY,
                panel.value(DUTY) + fine * f64::from(delta.x / plot.rect.width()),
            ) as f32;
        }
        params[stereo] = panel.edit(
            g,
            stereo,
            panel.value(stereo) - fine * f64::from(delta.y / plot.rect.height()),
        ) as f32;
    }

    let mut samples = [[0.0; 2]; 129];
    let phase = shifter_lfo_preview(params, readback, &mut samples);
    let painter = ui.painter().with_clip_rect(rect);
    let graph = rect.shrink2(egui::vec2(0.0, 11.0));
    painter.hline(
        graph.x_range(),
        graph.center().y,
        Stroke::new(1.0, role("VizGrid")),
    );
    for i in 1..4 {
        painter.vline(
            egui::lerp(graph.x_range(), i as f32 / 4.0),
            graph.y_range(),
            Stroke::new(1.0, role("VizGrid")),
        );
    }
    // ShifterWave.cs:35-44
    for (channel, color) in [(1, role("VizInk")), (0, role("Accent"))] {
        painter.add(Shape::line(
            samples
                .iter()
                .enumerate()
                .map(|(i, sample)| {
                    egui::pos2(
                        egui::lerp(graph.x_range(), i as f32 / (samples.len() - 1) as f32),
                        graph.center().y - sample[channel] * graph.height() / 2.0,
                    )
                })
                .collect(),
            Stroke::new(1.6, color),
        ));
    }
    if let Some(phase) = phase {
        painter.vline(
            egui::lerp(graph.x_range(), phase / 2.0),
            graph.y_range(),
            Stroke::new(1.0, role("TextSecondary")),
        );
    }
    if rect.width() < 60.0 {
        return;
    }
    let rate = if params[SYNC] >= 0.5 {
        BEATS[(12.0 * params[BEAT]).round() as usize].to_owned()
    } else {
        format!("{:.2} Hz", 0.01 * 4000.0_f32.powf(params[RATE]))
    };
    for (pos, align, label, color) in [
        (rect.left_top(), Align2::LEFT_TOP, "L", role("Accent")),
        (rect.right_top(), Align2::RIGHT_TOP, "R", role("VizInk")),
        (
            rect.right_bottom(),
            Align2::RIGHT_BOTTOM,
            rate.as_str(),
            role("TextAxis"),
        ),
    ] {
        painter.text(pos, align, label, FontId::monospace(9.0), color);
    }
    let stereo_text = match stereo {
        WIDTH => format!("Width {:.0}%", params[WIDTH] * 100.0),
        SPIN => format!("Spin {:.0}%", params[SPIN] * 50.0),
        _ => format!("Phase {:.0}°", params[PHASE] * 360.0),
    };
    if rect.width() >= 140.0 {
        painter.text(
            rect.left_bottom(),
            Align2::LEFT_BOTTOM,
            stereo_text,
            FontId::monospace(9.0),
            role("TextAxis"),
        );
    }
    let center = rect.center();
    let rate = (rate_index, rect.right_bottom());
    let depth = (amount, center);
    let pan = (stereo, rect.left_bottom());
    let hit = plot.response.interact_pointer_pos().map(|pos| {
        if pos.y >= rect.bottom() - 14.0 {
            if pos.x > center.x { 0 } else { 2 }
        } else if stereo == WIDTH {
            2
        } else {
            3
        }
    });
    if stereo == WIDTH {
        panel.graph_fields(ui, &plot, [rate, depth, pan], hit);
    } else {
        panel.graph_fields(ui, &plot, [rate, depth, pan, (DUTY, center)], hit);
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::Event;
    use ndms_session::Command;

    use super::super::auto_shift::tests::narrow_frame;
    use super::super::tests::{button, drag, frame, plot, session};
    use super::*;
    use crate::devices_editor::tests as editor;

    #[test]
    fn shifter_wave_drag_commits_duty_and_phase_in_one_undo_and_rejects_stale_finish() {
        let ctx = editor::test_context();
        let mut song = session(30);
        let before = song.document().manifest().clone();
        let (initial, _) = frame(&ctx, &song, vec![]);
        let graph = plot(&initial);
        let start = graph.center();
        let end = start + egui::vec2(graph.width() * 0.25, -20.0);
        let edits = drag(&ctx, &song, start, end);
        assert!(matches!(&edits[..], [
            Command::SetDeviceParameter { index: DUTY, value: duty, .. },
            Command::SetDeviceParameter { index: PHASE, value: phase, .. }
        ] if (duty - 0.75).abs() < 1e-6 && (phase - 0.70).abs() < 1e-6));
        song.apply(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &before);

        frame(
            &ctx,
            &song,
            vec![Event::PointerMoved(start), button(start, true)],
        );
        frame(&ctx, &song, vec![Event::PointerMoved(end)]);
        song.apply(song.stamp(), &edits).unwrap();
        assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
    }

    #[test]
    fn shifter_narrow_readout_tracks_internal_and_midi_tuning() {
        let ctx = editor::test_context();
        let mut song = session(30);
        let mut scope = [0.0; 10];
        scope[2] = -1.0;
        scope[3] = -12.0;
        scope[4] = 0.25;
        let out = narrow_frame(&ctx, &song, &scope);
        editor::text_position(&out.shapes, "Internal -12.00 st · fine +25.00 ¢");
        let track = song.track_id(0).unwrap();
        let device = song
            .device_id(track, ndms_session::DeviceKind::Audio, 0)
            .unwrap();
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: MIDI,
                value: 1.0,
            }],
        )
        .unwrap();
        let out = narrow_frame(&ctx, &song, &scope[..4]);
        editor::text_position(&out.shapes, "MIDI · No live tuning");

        scope[1] = 1.0;
        scope[2] = 69.0;
        scope[3] = 9.5;
        let out = narrow_frame(&ctx, &song, &scope);
        editor::text_position(&out.shapes, "MIDI A4 · +9.50 st");
    }
}
