// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota CrushViews at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use std::f64::consts::TAU;

use eframe::egui::{self, Color32, Painter, Rect, RichText, Shape, Stroke, StrokeKind, Ui};

use super::{Panel, compact::Controls, fraction, frequency, physical::Dial, tabs};
use crate::devices_editor::parameters::graph_entry::option_clicked;
use crate::theme::role;

const BITS: usize = 0;
const RATE: usize = 1;
const MODE: usize = 2;
const FILTER: usize = 6;
const DRIVE: usize = 10;
const HEADER: usize = 32;
const BANDS: usize = 40;

const MODES: [&str; 3] = ["Digital", "Analog", "Fold"];

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    quantiser(ui, panel, Settings::read(panel));
    controls.segments(ui, panel, MODE, "Mode", &MODES);
    panel.dials(
        ui,
        &[
            Dial::new(BITS, "Bits"),
            Dial::new(RATE, "Rate"),
            Dial::new(DRIVE, "Drive"),
            Dial::new(7, "Dry/Wet"),
        ],
    );
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let tab = tabs(ui, &["Quantiser", "Spectrum", "Transfer"]);
    let controls = Controls::new(panel);
    panel.sections(
        ui,
        |ui, panel| {
            let settings = Settings::read(panel);
            match tab {
                1 => spectrum(ui, panel, settings),
                2 => {
                    transfer(ui, panel, settings);
                    controls.segments(ui, panel, MODE, "Mode", &MODES);
                    panel.dials(ui, &[Dial::new(DRIVE, "Drive")]);
                }
                _ => {
                    quantiser(ui, panel, settings);
                    controls.toggle(ui, panel, 8, "Anti-alias");
                    panel.dials(ui, &[Dial::new(BITS, "Bits"), Dial::new(RATE, "Rate")]);
                }
            }
        },
        |ui, panel| {
            if tab == 0 {
                ui.strong(loc("Grit"));
                panel.dials(
                    ui,
                    &[
                        Dial::new(3, "Dither"),
                        Dial::new(4, "Jitter"),
                        Dial::new(5, "Noise"),
                    ],
                );
                let mode = (panel.value(MODE) * 2.).round() as usize;
                ui.label(format!("Mode · {}", MODES[mode]));
                let nyquist = reduced_rate(panel.rate, panel.value(RATE)) / 2.;
                ui.label(if post_filter(panel.value(FILTER)) < nyquist {
                    "Filter cuts the images".to_owned()
                } else {
                    format!("Nyquist {nyquist:.0} Hz · filter above")
                });
            } else {
                output(ui, panel, &controls);
            }
            panel.dials(
                ui,
                &[
                    Dial::new(FILTER, "Post filter").highlight(tab == 1),
                    Dial::new(7, "Dry/Wet"),
                    Dial::new(9, "Output"),
                ],
            );
        },
    );
}

fn output(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    ui.horizontal_wrapped(|ui| {
        controls.toggle(ui, panel, 11, "Auto gain");
        controls.toggle(ui, panel, 12, "DC filter");
    });
    let Some(header) = panel.scope.get(..HEADER) else {
        ui.label(loc("No live signal"));
        return;
    };
    let level = |db: f32| {
        if db <= -119. {
            "—".to_owned()
        } else {
            format!("{db:+.1} dB")
        }
    };
    ui.label(format!(
        "In {} · Out {}",
        level(header[0]),
        level(header[1])
    ));
    if header[3] > -119. {
        ui.label(format!("Crest {:.1} dB", header[4]));
    }
    if panel.value(11) >= 0.5 {
        ui.label(format!("Auto gain {:+.1} dB", header[13]));
    }
    if let Some((header, _)) = spectrum_scope(panel.scope) {
        ui.label(if header[12] <= -119. {
            format!("No images above {:.0} Hz", header[20])
        } else {
            format!("Images above {:.0} Hz {}", header[20], level(header[12]))
        });
        ui.label(format!("THD+N {:.1}%", header[11] * 100.));
    }
}

struct Settings {
    bits: f64,
    rate: f64,
    drive: f64,
    mode: usize,
}

impl Settings {
    fn read(panel: &Panel<'_>) -> Self {
        Self {
            bits: 1.0 + 23.0 * panel.value(BITS),
            rate: reduced_rate(panel.rate, panel.value(RATE)),
            drive: panel.value(DRIVE),
            mode: (panel.value(MODE) * 2.0).round() as usize,
        }
    }

    fn drive_db(&self) -> f32 {
        (self.drive as f32).mul_add(36.0, -12.0)
    }

    fn gain(&self) -> f32 {
        10.0_f32.powf(self.drive_db() / 20.0)
    }

    fn quantise(&self, x: f32, levels: f32) -> f32 {
        let shaped = match self.mode {
            1 => {
                let x = x * 1.5;
                let x2 = x * x;
                let soft = if x.abs() >= 4.2 {
                    x.signum()
                } else {
                    x * (x2 * (x2 * (378.0 + x2) + 17_325.0) + 135_135.0)
                        / (x2 * (x2 * (28.0 * x2 + 3150.0) + 62_370.0) + 135_135.0)
                };
                soft / 0.905
            }
            2 => {
                let folded = (x * 2.5 + 0.7).rem_euclid(2.8);
                1.0 - (folded - 1.4).abs() / 0.7
            }
            _ => x,
        };
        let span = (levels - 1.0).max(1.0);
        (shaped * span).round() * span.recip()
    }
}

fn normalized(panel: &Panel<'_>, index: usize) -> f64 {
    panel.value(index).clamp(0.0, 1.0)
}

fn reduced_rate(sample_rate: f64, control: f64) -> f64 {
    500.0 * (sample_rate * 0.48 / 500.0).powf(control)
}

fn post_filter(control: f64) -> f64 {
    200.0 * 100.0_f64.powf(control)
}

fn quantiser(ui: &mut Ui, panel: &mut Panel<'_>, mut settings: Settings) {
    let Some(plot) = panel.plot(
        ui,
        116.0,
        "Drag ↔ rate · ↕ bits · Option-click to type · Double-click to reset",
    ) else {
        return;
    };
    if let Some(g) = plot.gesture.filter(|_| !option_clicked(ui, &plot.response)) {
        let delta = g.at - g.start;
        let bits = normalized(panel, BITS) - f64::from(delta.y / (plot.rect.height() * 1.6));
        let rate =
            normalized(panel, RATE) + f64::from(delta.x / (plot.rect.width() * 1.2).max(120.0));
        settings.bits = 1.0 + 23.0 * panel.edit(g, BITS, bits);
        settings.rate = reduced_rate(panel.rate, panel.edit(g, RATE, rate));
    }
    let enlarged = settings.bits > 4.0;
    let levels = if enlarged {
        16.0 + (settings.bits - 4.0) * 1.2
    } else {
        settings.bits.exp2()
    } as f32;
    // CrushViews.cs:139,177
    let held = role(if plot.gesture.is_some() {
        "Accent"
    } else {
        "VizInk"
    });
    let inks = [role("BorderDefault"), held];
    wave(
        ui,
        plot.rect.shrink(4.0),
        &settings,
        100.0,
        0.8,
        levels,
        inks,
    );
    let center = plot.rect.center();
    panel.handle_fields(ui, &plot, [(BITS, center), (RATE, center)], Some(0), 2);
    ui.label(format!(
        "{:.1} bit · {:.0} Hz · {:.1} samples/hold",
        settings.bits,
        settings.rate,
        (panel.rate / settings.rate).max(1.0)
    ));
    ui.label(if enlarged {
        "100 Hz test sine · quantisation steps enlarged"
    } else {
        "100 Hz test sine"
    });
}

fn wave(
    ui: &Ui,
    rect: Rect,
    settings: &Settings,
    hz: f64,
    amplitude: f32,
    levels: f32,
    [zero, held]: [Color32; 2],
) {
    let p = ui.painter().with_clip_rect(rect);
    let y = |v| amplitude_y(rect, v, 1.2);
    let gain = settings.gain() * amplitude;
    let input = |t: f64| (t * (TAU * hz / 100.0)).sin() as f32 * gain;
    for level in [-1.0, -0.5, 0.0, 0.5, 1.0] {
        let ink = if level == 0.0 { zero } else { role("VizGrid") };
        p.hline(rect.x_range(), y(level), Stroke::new(1.0, ink));
    }
    p.add(Shape::line(
        (0..=128)
            .map(|i| {
                let t = i as f64 / 128.0;
                egui::pos2(egui::lerp(rect.x_range(), t as f32), y(input(t)))
            })
            .collect(),
        Stroke::new(1.0, role("TextTertiary")), // CrushViews.cs:176,390
    ));
    // Collapse sub-pixel periods into one display sample at high project rates.
    let period = (100.0 / settings.rate).max(1.0 / f64::from((2.0 * rect.width()).min(512.0)));
    let mut steps = Vec::new();
    let mut t = 0.0;
    while t < 1.0 {
        let sample = (t * settings.rate / 100.0 + 1e-9).floor() * 100.0 / settings.rate;
        let level = y(settings.quantise(input(sample), levels));
        let next = (t + period).min(1.0);
        steps.push(egui::pos2(egui::lerp(rect.x_range(), t as f32), level));
        steps.push(egui::pos2(egui::lerp(rect.x_range(), next as f32), level));
        t = next;
    }
    p.add(Shape::line(steps, Stroke::new(1.7, held)));
}

fn spectrum(ui: &mut Ui, panel: &mut Panel<'_>, settings: Settings) {
    let Some(plot) = panel.plot(
        ui,
        116.0,
        "Drag the Nyquist or post filter line · Option-click to type · Double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect.shrink(5.0);
    let x = |hz| egui::lerp(rect.x_range(), fraction(hz) as f32);
    let mut nyquist = settings.rate * 0.5;
    let mut filter = post_filter(normalized(panel, FILTER));
    let edges = [x(nyquist), x(filter)];
    let hit = |at: egui::Pos2| {
        let [near, other] = edges.map(|edge| (at.x - edge).abs());
        let filter_hit = if (near - other).abs() < 0.5 {
            at.y > rect.center().y
        } else {
            other < near
        };
        (near.min(other) <= 6.0).then_some(usize::from(filter_hit))
    };
    if let Some(g) = plot.gesture.filter(|_| !option_clicked(ui, &plot.response))
        && (g.reset || g.start != g.at)
        && let Some(slot) = hit(g.start)
    {
        let hz = frequency(f64::from((g.at.x - rect.left()) / rect.width()));
        if slot == 1 {
            filter = post_filter(panel.edit(g, FILTER, (hz / 200.0).log10() / 2.0));
        } else {
            let scale = (panel.rate * 0.48 / 500.0).ln();
            if scale != 0.0 {
                nyquist =
                    0.5 * reduced_rate(panel.rate, panel.edit(g, RATE, (hz / 250.0).ln() / scale));
            }
        }
    }
    let p = ui.painter().with_clip_rect(plot.rect);
    for hz in [100.0, 1000.0, 10_000.0] {
        p.vline(x(hz), rect.y_range(), Stroke::new(1.0, role("VizGrid")));
    }
    for t in [1.0 / 3.0, 2.0 / 3.0] {
        p.hline(
            rect.x_range(),
            egui::lerp(rect.y_range(), t),
            Stroke::new(1.0, role("VizGrid")),
        );
    }
    // Bands belong to the published Nyquist, even during a pending parameter gesture.
    if let Some((header, bands)) = spectrum_scope(panel.scope) {
        draw_bands(&p, rect, bands, f64::from(header[20]));
        ui.horizontal_wrapped(|ui| {
            // CrushViews.cs:272-273
            ui.colored_label(role("VizInk"), "Signal");
            ui.colored_label(role("TextTertiary").gamma_multiply_u8(0x66), loc("Added"))
                .on_hover_text("Dim grey shows added content below Nyquist.");
            ui.colored_label(role("TextTertiary"), "Images")
                .on_hover_text("Added content above the reduced Nyquist. Outlines show energy removed by the effect.");
        });
    } else {
        ui.add(egui::Label::new("No live spectrum").truncate());
    }
    // CrushViews.cs:264-269
    let dragged = plot.gesture.and_then(|g| hit(g.start));
    let ink = |slot, lit| {
        role(if dragged == Some(slot) {
            lit
        } else {
            "TextSecondary"
        })
    };
    for (hz, y, color) in [
        (nyquist, rect.top() + 5.0, ink(0, "Accent")),
        (filter, rect.bottom() - 5.0, ink(1, "Accent")),
    ] {
        p.vline(x(hz), rect.y_range(), Stroke::new(1.0, color));
        p.circle_filled(egui::pos2(x(hz), y), 3.0, color);
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("Nyquist {nyquist:.0} Hz")).color(ink(0, "AccentBright")));
        ui.label(
            RichText::new(format!("Post filter {filter:.0} Hz")).color(ink(1, "AccentBright")),
        );
    });
    panel.graph_fields(
        ui,
        &plot,
        [
            (RATE, egui::pos2(edges[0], rect.top() + 5.0)),
            (FILTER, egui::pos2(edges[1], rect.bottom() - 5.0)),
        ],
        plot.response.interact_pointer_pos().and_then(hit),
    );
}

fn spectrum_scope(scope: &[f32]) -> Option<(&[f32], &[f32])> {
    let header = scope.get(..HEADER)?;
    let bands = scope.get(HEADER..HEADER + 2 * BANDS)?;
    (header[22] > 0.5 && header[19] == BANDS as f32).then_some((header, bands))
}

fn draw_bands(p: &Painter, rect: Rect, bands: &[f32], nyquist: f64) {
    let y = |db: f32| egui::lerp(rect.y_range(), (-db / 84.0).clamp(0.0, 1.0));
    let width = rect.width() / BANDS as f32;
    let (input, output) = bands.split_at(BANDS);
    // CrushViews.cs:240-251
    let signal = role("VizInk");
    let images = role("TextTertiary");
    for (i, (&input, &output)) in input.iter().zip(output).enumerate() {
        let shared = y(input.min(output));
        let left = rect.left() + i as f32 * width;
        let right = left + width * 0.86;
        let band =
            |top, bottom| Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom));
        if shared < rect.bottom() {
            p.rect_filled(band(shared, rect.bottom()), 0, signal);
        }
        if output > input + 1.0 && y(output) < shared {
            let hz = frequency((i as f64 + 0.5) / BANDS as f64);
            let color = if hz > nyquist {
                images
            } else {
                images.gamma_multiply_u8(0x66)
            };
            p.rect_filled(band(y(output), shared), 0, color);
        }
        if input > output + 3.0 && y(input) < shared {
            p.rect_stroke(
                band(y(input), shared),
                0,
                Stroke::new(1.0, role("TextDisabled")),
                StrokeKind::Inside,
            );
        }
    }
}

fn transfer(ui: &mut Ui, panel: &mut Panel<'_>, mut settings: Settings) {
    let Some(plot) = panel.plot(
        ui,
        116.0,
        "Drag ↕ drive · Option-click to type · Double-click to reset",
    ) else {
        return;
    };
    if let Some(g) = plot.gesture.filter(|_| !option_clicked(ui, &plot.response)) {
        let drive = settings.drive + f64::from((g.start.y - g.at.y) / (plot.rect.height() * 1.4));
        settings.drive = panel.edit(g, DRIVE, drive);
    }
    let rect = plot.rect.shrink(5.0);
    let p = ui.painter().with_clip_rect(plot.rect);
    let point = |input: f32, output: f32| {
        egui::pos2(
            egui::lerp(rect.x_range(), (input + 1.0) * 0.5),
            amplitude_y(rect, output, 1.1),
        )
    };
    p.vline(
        rect.center().x,
        rect.y_range(),
        Stroke::new(1.0, role("VizGrid")),
    );
    p.hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, role("VizGrid")),
    );
    p.line_segment(
        [point(-1.0, -1.0), point(1.0, 1.0)],
        Stroke::new(1.0, role("TextTertiary")), // CrushViews.cs:317
    );
    let levels = (settings.bits as f32).exp2();
    let gain = settings.gain();
    let response = |input| point(input, settings.quantise(input * gain, levels));
    // CrushViews.cs:332
    let ink = role(if plot.gesture.is_some() {
        "Accent"
    } else {
        "VizInk"
    });
    p.add(Shape::line(
        (0..=240)
            .map(|i| response(i as f32 / 120.0 - 1.0))
            .collect(),
        Stroke::new(1.8, ink),
    ));
    if let Some(&peak) = panel
        .scope
        .get(16)
        .filter(|&&peak| peak.is_finite() && peak > 1e-4)
    {
        // CrushViews.cs:338
        p.circle_filled(
            response((peak / gain).clamp(0.0, 1.0)),
            3.0,
            role("TextSecondary"),
        );
    }
    // CrushDeviceBody.cs:337-342 counts the folds while there is a signal.
    let folds = match panel.scope.get(..HEADER) {
        Some(header) if settings.mode == 2 && header[23] > 0.5 => {
            format!(" → {:.0} folds", header[17])
        }
        _ if settings.mode == 2 => " · no signal".into(),
        _ => String::new(),
    };
    ui.label(format!(
        "Drive {:+.1} dB{folds} · {:.0} levels",
        settings.drive_db(),
        levels
    ));
    panel.graph_fields(ui, &plot, [(DRIVE, rect.center())], Some(0));
    let (_, wave_rect) = ui.allocate_space(egui::vec2(ui.available_width(), 58.0));
    if ui.is_rect_visible(wave_rect) && wave_rect.width() >= 16.0 {
        // CrushViews.cs:366,391
        let inks = [role("VizGrid"), role("VizInk")];
        wave(
            ui,
            wave_rect.shrink(4.0),
            &settings,
            200.0,
            1.0,
            levels,
            inks,
        );
        ui.label(loc("200 Hz test sine"));
    }
}

fn amplitude_y(rect: Rect, sample: f32, limit: f32) -> f32 {
    rect.center().y - sample.clamp(-limit, limit) * rect.height() / (2.0 * limit)
}

#[cfg(test)]
mod tests {
    use eframe::egui::{CentralPanel, Context, Event, FullOutput, Pos2, RawInput};
    use ndms_effects::{Effect, Frame, ProcessContext};
    use ndms_session::{Command, DeviceKind, ProjectSession};

    use super::*;
    use crate::devices_editor::effect_panel::tests::{button, drag, frame, plot, session};
    use crate::devices_editor::{parameters::parameters, tests as editor};

    fn click(ctx: &Context, song: &ProjectSession, at: Pos2) -> Vec<Command> {
        frame(
            ctx,
            song,
            vec![Event::PointerMoved(at), button(at, true), button(at, false)],
        )
        .1
    }

    #[test]
    fn small_card_edits_mode_and_large_tabs_select_grit_or_output() {
        use crate::devices_editor::effect_panel::tests::{
            check_sound_edit, expect_parameter, type_value,
        };
        let ctx = editor::test_context();
        let mut song = session(12);
        let press = |song: &ProjectSession, label| {
            let out = frame(&ctx, song, vec![]).0;
            click(&ctx, song, editor::text_position(&out.shapes, label))
        };
        let aa = press(&song, "Anti-alias");
        assert!(matches!(
            &aa[..],
            [Command::SetDeviceParameter {
                index: 8,
                value: 1.,
                ..
            }]
        ));
        let quant = frame(&ctx, &song, vec![]).0;
        for label in ["Grit", "Dither", "Jitter", "Noise", "Mode · Digital"] {
            editor::text_position(&quant.shapes, label);
        }
        assert!(press(&song, "Spectrum").is_empty());
        for (label, wanted) in [("Auto gain", 11), ("DC filter", 12)] {
            let edits = press(&song, label);
            assert!(
                matches!(&edits[..], [Command::SetDeviceParameter{index,value:1., ..}] if *index == wanted)
            );
        }
        let device = song
            .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 13,
                value: 1.,
            }],
        )
        .unwrap();
        let small = frame(&ctx, &song, vec![]).0;
        assert!(plot(&small).width() <= 260.);
        for label in [
            "Bits", "Rate", "Drive", "Dry/Wet", "Digital", "Analog", "Fold",
        ] {
            editor::text_position(&small.shapes, label);
        }
        for label in ["Spectrum", "Grit", "Auto gain", "Post filter"] {
            assert!(editor::find_text_position(&small.shapes, label).is_none());
        }
        let mode = press(&song, "Fold");
        assert!(matches!(
            mode[..],
            [Command::SetDeviceParameter {
                index: 2,
                value: 1.,
                ..
            }]
        ));
        check_sound_edit(&mut song, &mode);
        for (label, text, index, raw) in [
            ("Bits", "4 bit", BITS, 3. / 23.),
            ("Rate", "4 kHz", RATE, 8_f64.log(42.336)),
            ("Drive", "15 dB", DRIVE, 0.75),
        ] {
            let edits = type_value(&ctx, &song, label, text);
            expect_parameter(&edits, index, raw);
            check_sound_edit(&mut song, &edits);
        }
    }

    #[test]
    fn transfer_counts_the_folds_of_the_signal_it_hears() {
        let ctx = editor::test_context();
        let mut song = session(12);
        let device = song.device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0);
        let set = |index, value| Command::SetDeviceParameter {
            device: device.unwrap(),
            index,
            value,
        };
        let edits = [(MODE, 1.0), (DRIVE, 1.0), (BITS, 7.0 / 23.0)];
        song.apply(song.stamp(), &edits.map(|(index, value)| set(index, value)))
            .unwrap();
        let row = &song.document().manifest()["tracks"][0]["devices"][0];
        let mut effect = Effect::prepare(row, 48_000.0, 256).unwrap();
        let observer = effect.enable_observation().unwrap();
        let draw = |song: &ProjectSession, events| {
            crate::devices_editor::effect_panel::tests::frame_with_live(
                &ctx,
                song,
                events,
                265.0,
                Some((48_000.0, &observer)),
            )
            .0
        };
        let tab = editor::text_position(&draw(&song, vec![]).shapes, "Transfer");
        draw(
            &song,
            vec![
                Event::PointerMoved(tab),
                button(tab, true),
                button(tab, false),
            ],
        );
        // CrushDeviceBody.cs:338. The fold turns at 0.7 and then every 1.4 of 2.5 times the peak.
        let quiet = draw(&song, vec![]);
        editor::text_position(&quiet.shapes, "Drive +24.0 dB · no signal · 256 levels");
        effect.process(
            &mut [[0.1; 2]; 256],
            ProcessContext {
                start_frame: 0,
                beat: 0.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
        let loud = draw(&song, vec![]);
        editor::text_position(&loud.shapes, "Drive +24.0 dB → 3 folds · 256 levels");
    }

    #[test]
    fn quantiser_spectrum_and_transfer_edit_expected_controls() {
        let ctx = editor::test_context();
        let mut song = session(12);
        let initial = song.document().manifest().clone();
        let (first, _) = frame(&ctx, &song, vec![]);
        let graph = plot(&first);
        let start = graph.center();
        let end = start + egui::vec2(graph.width() * 0.12, -graph.height() * 0.16);
        let edits = drag(&ctx, &song, start, end);
        assert!(
            matches!(&edits[..], [
            Command::SetDeviceParameter { index: BITS, value: bits, .. },
            Command::SetDeviceParameter { index: RATE, value: rate, .. }
        ] if (*bits - 0.65).abs() < 1e-5 && (*rate - 0.45).abs() < 1e-5),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), initial);

        assert!(
            click(
                &ctx,
                &song,
                editor::text_position(&first.shapes, "Spectrum")
            )
            .is_empty()
        );
        let graph = plot(&frame(&ctx, &song, vec![]).0).shrink(5.0);
        let at = |hz| {
            egui::pos2(
                egui::lerp(graph.x_range(), fraction(hz) as f32),
                graph.center().y,
            )
        };
        let nyquist = 0.5 * 500.0 * 42.336_f64.powf(0.35);
        let edits = drag(&ctx, &song, at(nyquist), at(2_000.0));
        assert!(
            matches!(&edits[..], [
            Command::SetDeviceParameter { index: RATE, value, .. }
        ] if (*value - 8.0_f64.ln() / 42.336_f64.ln()).abs() < 1e-5),
            "{edits:?}"
        );
        let filter = 200.0 * 100.0_f64.powf(0.85);
        let edits = drag(&ctx, &song, at(filter), at(2_000.0));
        assert!(
            matches!(&edits[..], [
            Command::SetDeviceParameter { index: FILTER, value, .. }
        ] if (*value - 0.5).abs() < 1e-5),
            "{edits:?}"
        );

        let start = at(filter);
        let end = at(4_000.0);
        frame(
            &ctx,
            &song,
            vec![Event::PointerMoved(start), button(start, true)],
        );
        frame(&ctx, &song, vec![Event::PointerMoved(end)]);
        song.apply(song.stamp(), &edits).unwrap();
        assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());

        let (output, _) = frame(&ctx, &song, vec![]);
        click(
            &ctx,
            &song,
            editor::text_position(&output.shapes, "Transfer"),
        );
        let graph = plot(&frame(&ctx, &song, vec![]).0);
        let edits = drag(
            &ctx,
            &song,
            graph.center(),
            graph.center() - egui::vec2(0.0, 16.24),
        );
        assert!(
            matches!(&edits[..], [
            Command::SetDeviceParameter { index: DRIVE, value, .. }
        ] if (*value - 0.433).abs() < 1e-4),
            "{edits:?}"
        );

        let (output, _) = frame(&ctx, &song, vec![]);
        let edits = click(&ctx, &song, editor::text_position(&output.shapes, "Fold"));
        assert!(matches!(
            &edits[..],
            [Command::SetDeviceParameter {
                index: MODE,
                value: 1.0,
                ..
            }]
        ));
    }

    #[test]
    fn spectrum_draws_published_images_and_handles_short_scope() {
        let mut effect =
            Effect::prepare(&serde_json::json!({"builtinKind":12}), 48_000, 256).unwrap();
        let observer = effect.enable_observation().unwrap();
        for block in 0..16 {
            let mut frames: [Frame; 256] = std::array::from_fn(|i| {
                let sample = (TAU * 750.0 * (block * 256 + i) as f64 / 48_000.0).sin() * 0.6;
                [sample as f32; 2]
            });
            effect.process(
                &mut frames,
                ProcessContext {
                    start_frame: block as u64 * 256,
                    beat: 0.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: None,
                },
            );
        }
        let mut scope = [0.0; HEADER + 2 * BANDS];
        assert_eq!(observer.read_scope(&mut scope), scope.len());
        assert!(scope[12] > -30.0, "images {} dB", scope[12]);

        let ctx = editor::test_context();
        let song = session(12);
        let draw = |scope: &[f32]| -> FullOutput {
            let value = &song.document().manifest()["tracks"][0]["devices"][0];
            let stage = DeviceKind::Audio;
            let track = song.track_id(0).unwrap();
            let params = parameters(stage, value, None).unwrap();
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(145.0, 440.0))),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        ui.data_mut(|data| data.insert_temp(ui.id().with("graph-tabs"), 1_usize));
                        let mut edits = vec![];
                        let mut panel = Panel {
                            audition:
                                crate::devices_editor::effect_panel::preview::Audition::insert(
                                    &song,
                                    song.device_id(track, stage, 0).unwrap(),
                                ),
                            ctx: ui.ctx().clone(),
                            card: super::super::super::Card {
                                id: song.device_id(track, stage, 0).unwrap(),
                                stage,
                                slot: 0,
                                value,
                            },
                            stamp: song.stamp(),
                            params: &params,
                            info: ndms_effects::builtin_parameters(12).unwrap(),
                            commands: &mut edits,
                            rate: 48_000.0,
                            scope,
                            session: &song,
                            lfo: None,
                            observer: None,
                            request: None,
                        };
                        show(ui, &mut panel);
                        assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
                        assert!(edits.is_empty());
                    });
                },
            )
        };
        let empty = draw(&scope[..HEADER + 2 * BANDS - 1]);
        editor::text_position(&empty.shapes, "No live spectrum");
        let observed = draw(&scope);
        for label in ["Signal", "Added", "Images"] {
            editor::text_position(&observed.shapes, label);
        }
        editor::text_position(&observed.shapes, &format!("THD+N {:.1}%", scope[11] * 100.));
        // CrushViews.cs:242
        assert!(observed.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, Shape::Rect(rect) if rect.fill == role("TextTertiary") && rect.rect.height() > 2.0)
        }));
        assert!(!empty.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, Shape::Rect(rect) if rect.fill == role("TextTertiary"))
        }));
    }
}
