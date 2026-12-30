// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ForgeViews at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use std::sync::Arc;

use eframe::egui::{self, Align2, FontId, Rect, RichText, Shape, Stroke, StrokeKind, Ui};
use ndms_effects::{Effect, ProcessContext};

use super::Panel;
use super::compact::{
    Controls, LFO_DIVISIONS, PERCENT, Scale, WIDE, card_columns, cell, number_row, selector_row,
};
use crate::devices_editor::parameters::units::FORGE_FEEDBACK;
use crate::theme;

const AMOUNT: usize = 0;
const ROUTING: usize = 6;
const LFO_DRIVE: usize = 7;
const STAGE_TYPE: usize = 11;
const STAGE_ON: usize = 15;
const STAGE_STRIDE: usize = 5;
const MODELS: [&str; 6] = ["Tube", "Diode", "Tape", "Fuzz", "Digital", "Fold"];
const RATES: [&str; 4] = ["Off", "2×", "4×", "8×"];
const ROUTES: [&str; 4] = ["Serial", "Parallel", "M/S", "Multi"];
/// The type chips run from soft to hard, not in DSP order (ForgeViews.cs:33-34).
const CHIPS: [(usize, &str); 6] = [
    (0, "Tube"),
    (2, "Tape"),
    (1, "Diode"),
    (3, "Fuzz"),
    (5, "Fold"),
    (4, "Dig"),
];
const TRIM: Scale = Scale::Linear(24., -12.);
const BIPOLAR: Scale = Scale::Linear(200., -100.);
const WIDTH: Scale = Scale::Linear(200., 0.);
const OVERSAMPLE: usize = 26;
const PARAMETERS: usize = 37;
const HEADER: usize = 32;
const HARMONICS: usize = 8;
const POINTS: usize = 129;
const CURVES: usize = HEADER + 4 * HARMONICS;
const SCOPE: usize = CURVES + 8 * POINTS;

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    let view = usize::from(choice(panel.value(ROUTING), 3) >= 2);
    graph(ui, panel, [view, 0], 108.0);
    output(ui, panel, controls);
}

struct Output(usize, &'static str, &'static str, Scale, usize);

const OUTPUT: [Output; 3] = [
    Output(AMOUNT, "Amount dB", "db", Scale::Linear(30., 0.), 1),
    Output(2, "Dry/wet %", "%", PERCENT, 0),
    Output(3, "Out dB", "db", Scale::Linear(48., -24.), 1),
];

impl Output {
    fn show(&self, ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
        let &Self(index, label, unit, scale, decimals) = self;
        let value = (index, panel.value(index));
        controls.field(ui, panel, value, (label, unit), scale, decimals);
    }
}

fn output(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    number_row(ui, |ui| {
        for field in OUTPUT {
            cell(ui, |ui| field.show(ui, panel, controls));
        }
    });
}

fn active_stages(panel: &Panel<'_>) -> [bool; 3] {
    [0, 1, 2].map(|stage| panel.value(STAGE_ON + stage * STAGE_STRIDE) >= 0.5)
}

fn role(route: usize, stage: usize) -> &'static str {
    [
        ["Serial"; 3],
        ["Parallel"; 3],
        ["Mid", "Side", "Mid + Side"],
        ["Low < 180 Hz", "Mid", "High > 2.4 kHz"],
    ][route][stage]
}

fn stage_levels(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, stage: usize) {
    let base = STAGE_TYPE + stage * STAGE_STRIDE;
    let prefix = format!("S{}", stage + 1);
    number_row(ui, |ui| {
        controls.number(
            ui,
            panel,
            base + 1,
            (&format!("{prefix} drive %"), "%"),
            PERCENT,
            0,
        );
        controls.number(
            ui,
            panel,
            base + 3,
            (&format!("{prefix} feedback %"), "%"),
            Scale::Percent(FORGE_FEEDBACK),
            0,
        );
        controls.number(
            ui,
            panel,
            base + 2,
            (&format!("{prefix} trim dB"), "db"),
            TRIM,
            1,
        );
    });
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let controls = Controls::new(panel);
    let id = ui.id().with("forge-stage");
    let mut view = ui.data(|d| d.get_temp::<View>(id)).unwrap_or(View {
        stage: 0,
        chain: true,
    });
    if ui.available_width() >= WIDE {
        let side = (ui.available_width() * 0.29).clamp(190.0, 250.0);
        card_columns(
            ui,
            [Some(side), None, Some(side)],
            |[left, centre, right]| {
                selector_row(left, |ui| {
                    controls.segments(ui, panel, ROUTING, "Routing", &ROUTES);
                });
                for stage in 0..3 {
                    tile(left, panel, &controls, stage, &mut view);
                }
                centre.columns(3, |cells| {
                    for (cell, field) in cells.iter_mut().zip(OUTPUT) {
                        field.show(cell, panel, &controls);
                    }
                });
                view.chain_button(centre, panel);
                curves(centre, panel, &controls, &view, 200.0);
                stage_controls(right, panel, &controls, view.stage);
                right.separator();
                oversample(right, panel, &controls);
            },
        );
    } else {
        oversample(ui, panel, &controls);
        controls.segments(ui, panel, ROUTING, "Routing", &ROUTES);
        view.chain_button(ui, panel);
        ui.horizontal_wrapped(|ui| {
            for (i, name) in ["Stage 1", "Stage 2", "Stage 3"].into_iter().enumerate() {
                if ui
                    .selectable_label(view.curve(panel) == i + 1, name)
                    .on_hover_text(model(panel, i))
                    .clicked()
                {
                    view.pick(i);
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (i, label) in ["S1 on", "S2 on", "S3 on"].into_iter().enumerate() {
                controls.toggle(ui, panel, STAGE_ON + i * STAGE_STRIDE, label);
            }
        });
        curves(ui, panel, &controls, &view, 108.0);
        output(ui, panel, &controls);
        stage_levels(ui, panel, &controls, view.stage);
        stage_controls(ui, panel, &controls, view.stage);
    }
    ui.data_mut(|d| d.insert_temp(id, view));
}

/// The stage whose shape is open, and whether the graph shows the whole chain instead.
#[derive(Clone, Copy)]
struct View {
    stage: usize,
    chain: bool,
}

impl View {
    fn pick(&mut self, stage: usize) {
        *self = Self {
            stage,
            chain: false,
        };
    }

    /// Mid/Side and Multi have no single chain curve.
    fn curve(&self, panel: &Panel<'_>) -> usize {
        if self.chain && choice(panel.value(ROUTING), 3) < 2 {
            0
        } else {
            self.stage + 1
        }
    }

    fn chain_button(&mut self, ui: &mut Ui, panel: &Panel<'_>) {
        if choice(panel.value(ROUTING), 3) < 2
            && ui
                .horizontal(|ui| ui.selectable_label(self.chain, loc("Chain")).clicked())
                .inner
        {
            self.chain = true;
        }
    }
}

fn model(panel: &Panel<'_>, stage: usize) -> &'static str {
    MODELS[choice(panel.value(STAGE_TYPE + stage * STAGE_STRIDE), 5)]
}

fn oversample(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    ui.label("OVERSAMPLE")
        .on_hover_text(loc("Oversampling reduces aliasing during saturation"));
    controls.segments(ui, panel, OVERSAMPLE, "Oversample", &RATES);
    if choice(panel.value(OVERSAMPLE), 3) == 0
        && active_stages(panel)
            .into_iter()
            .enumerate()
            .any(|(stage, on)| on && choice(panel.value(STAGE_TYPE + stage * STAGE_STRIDE), 5) >= 4)
    {
        ui.label(RichText::new("Aliasing risk · Digital / Fold").color(theme::role("Warning")));
    }
}

fn tile(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, stage: usize, view: &mut View) {
    let tile = ui.group(|ui| {
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(view.stage == stage, format!("Stage {}", stage + 1))
                .clicked()
            {
                view.pick(stage);
            }
            let index = STAGE_ON + stage * STAGE_STRIDE;
            controls.toggle(ui, panel, index, &format!("S{} on", stage + 1));
        });
        let role = role(choice(panel.value(ROUTING), 3), stage);
        ui.label(format!("{} · {role}", model(panel, stage)));
        stage_levels(ui, panel, controls, stage);
    });
    if tile.response.contains_pointer() && ui.input(|input| input.pointer.primary_pressed()) {
        view.pick(stage);
    }
}

fn curves(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, view: &View, height: f32) {
    let curve = view.curve(panel);
    if let Some(stage) = curve.checked_sub(1) {
        let role = role(choice(panel.value(ROUTING), 3), stage);
        ui.label(format!(
            "{role} · {}{}",
            model(panel, stage),
            if active_stages(panel)[stage] {
                ""
            } else {
                " · off"
            }
        ));
    }
    graph(ui, panel, [curve, view.stage], height);
    // Older projects carry these three (Forge.h:15-17). Nota's card has no control for them.
    ui.collapsing(loc("Master offsets"), |ui| {
        number_row(ui, |ui| {
            controls.number(ui, panel, 1, ("Master tone %", "%"), BIPOLAR, 0);
            controls.number(ui, panel, 4, ("Master bias %", "%"), BIPOLAR, 0);
            controls.number(ui, panel, 5, ("Master width %", "%"), WIDTH, 0);
        });
    });
}

fn stage_controls(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, stage: usize) {
    let base = STAGE_TYPE + stage * STAGE_STRIDE;
    let shape = 27 + stage * 3;
    ui.label(format!("Shape · Stage {}", stage + 1));
    ui.push_id(base, |ui| {
        ui.horizontal_wrapped(|ui| {
            let current = choice(panel.value(base), 5);
            for (model, name) in CHIPS {
                let response = ui
                    .selectable_label(current == model, name)
                    .on_hover_text(MODELS[model]);
                controls.automation(ui, panel, base, &response, None);
                if response.clicked() {
                    panel.set(base, model as f64 / 5.);
                }
            }
        });
        number_row(ui, |ui| {
            controls.number(ui, panel, shape, ("Bias %", "%"), BIPOLAR, 0);
            controls.number(ui, panel, shape + 1, ("Tone dB", "db"), TRIM, 1);
            controls.number(ui, panel, shape + 2, ("Width %", "%"), WIDTH, 0);
        });
    });
    ui.separator();
    controls.segments(ui, panel, 10, "LFO rate", &["Free", "Sync"]);
    let synced = panel.value(10) >= 0.5;
    number_row(ui, |ui| {
        controls.number(ui, panel, LFO_DRIVE, ("LFO → Drive %", "%"), PERCENT, 0);
        controls.number(ui, panel, 8, ("Env → Tone %", "%"), PERCENT, 0);
        if !synced {
            controls.number(ui, panel, 9, ("Rate Hz", "hz"), Scale::Log(0.05, 20.), 2);
        }
    });
    if synced {
        controls.segments(ui, panel, 9, "Rate", &LFO_DIVISIONS);
    }
}

fn graph(ui: &mut Ui, panel: &mut Panel<'_>, [view, picked]: [usize; 2], height: f32) {
    let Some(plot) = panel.plot(ui, height, "Drag ↕ amount · double-click to reset") else {
        return;
    };
    let original = panel.value(AMOUNT).clamp(0.0, 1.0);
    let mut amount = original;
    if let Some(g) = plot.drag(ui) {
        amount = panel.edit(
            g,
            AMOUNT,
            amount + f64::from((g.start.y - g.at.y) / (plot.rect.height() * 1.4)),
        );
    }
    let live = panel.scope.get(..SCOPE);
    let preview = if live.is_none() || amount as f32 != original as f32 {
        preview(ui, panel, amount)
    } else {
        None
    };
    if let Some(scope) = preview.as_deref().or(live) {
        let bypassed = panel.card.value["bypassed"].as_bool() == Some(true);
        // ForgeViews.cs:129
        let main = if bypassed {
            Some("TextDisabled")
        } else {
            plot.gesture.map(|_| "Accent")
        };
        transfer(
            ui,
            plot.rect.shrink(5.0),
            scope,
            [view, picked],
            active_stages(panel),
            !bypassed && preview.is_none() && panel.value(LFO_DRIVE) > 0.005,
            main,
        );
        ui.label(format!("Amount +{:.1} dB", amount * 30.0));
        if bypassed {
            ui.label(loc("Bypassed"));
        }
        harmonics(ui, scope, view);
    } else {
        ui.label("Transfer unavailable");
    }
    panel.pad_fields(ui, &plot, [AMOUNT]);
}

fn choice(value: f64, last: usize) -> usize {
    // Quantise with the same f32 arithmetic as DSP, including preset boundaries.
    ((value as f32 * last as f32).round() as usize).min(last)
}

#[derive(Clone)]
struct Preview {
    params: [f32; PARAMETERS],
    rate: f64,
    scope: Arc<[f32]>,
}

fn preview(ui: &Ui, panel: &Panel<'_>, amount: f64) -> Option<Arc<[f32]>> {
    let id = ui.id().with("forge-static-response");
    let mut params = std::array::from_fn(|i| panel.value(i).clamp(0.0, 1.0) as f32);
    params[AMOUNT] = amount as f32;
    if let Some(cached) = ui.data(|data| data.get_temp::<Preview>(id))
        && cached.params == params
        && cached.rate == panel.rate
    {
        return Some(cached.scope);
    }
    // A silent internal frame initializes the engine's static tone without sending audio to an output.
    let mut effect = Effect::prepare(&serde_json::json!({"builtinKind":17}), panel.rate, 1).ok()?;
    for (index, value) in params.iter().copied().enumerate() {
        effect.set_parameter(index as u32, value);
    }
    let observer = effect.enable_observation()?;
    effect.process(
        &mut [[0.0; 2]],
        ProcessContext {
            start_frame: 0,
            beat: 0.0,
            bpm: 120.0,
            playing: false,
            beats_per_bar: 4.0,
            sidechain: None,
        },
    );
    let mut samples = [0.0; SCOPE];
    if observer.read_scope(&mut samples) != SCOPE {
        return None;
    }
    let scope = Arc::<[f32]>::from(samples);
    ui.data_mut(|data| {
        data.insert_temp(
            id,
            Preview {
                params,
                rate: panel.rate,
                scope: scope.clone(),
            },
        )
    });
    Some(scope)
}

fn transfer(
    ui: &Ui,
    rect: Rect,
    scope: &[f32],
    [view, picked]: [usize; 2],
    active: [bool; 3],
    modulation: bool,
    main: Option<&'static str>,
) {
    let p = ui.painter().with_clip_rect(rect);
    let point = |input, output: f32| {
        egui::pos2(
            egui::lerp(rect.x_range(), (input + 1.0) * 0.5),
            rect.center().y - (output / 2.8).clamp(-0.5, 0.5) * rect.height(),
        )
    };
    // ForgeViews.cs:97-138
    let axis = Stroke::new(1.0, theme::role("BorderDefault"));
    p.vline(rect.center().x, rect.y_range(), axis);
    p.hline(rect.x_range(), rect.center().y, axis);
    p.line_segment([point(-1.0, -1.0), point(1.0, 1.0)], axis);
    let curve = |view: usize, modulated: bool| {
        let start = CURVES + (view * 2 + usize::from(modulated)) * POINTS;
        &scope[start..start + POINTS]
    };
    let path = |samples: &[f32]| {
        samples
            .iter()
            .enumerate()
            .map(|(i, &out)| point(i as f32 / 64.0 - 1.0, out))
            .collect::<Vec<_>>()
    };
    for (stage, on) in active.into_iter().enumerate() {
        if stage + 1 != view {
            let ink = if !on {
                "TextDisabled"
            } else if stage == picked {
                "TextSecondary"
            } else {
                "TextTertiary"
            };
            p.add(Shape::line(
                path(curve(stage + 1, false)),
                Stroke::new(1.0, theme::role(ink)),
            ));
        }
    }
    if modulation {
        p.extend(Shape::dashed_line(
            &path(curve(view, true)),
            Stroke::new(1.1, theme::role("TextSecondary")),
            4.0,
            3.0,
        ));
    }
    let selected = curve(view, false);
    let ink = theme::role(main.unwrap_or(if view == 0 || active[view - 1] {
        "VizInk"
    } else {
        "TextDisabled"
    }));
    p.add(Shape::line(path(selected), Stroke::new(1.8, ink)));
    if scope[21] > 0.5 && scope[12].is_finite() {
        let input = scope[12].clamp(0.0, 1.0);
        let at = (input + 1.0) * 64.0;
        let before = (at as usize).min(POINTS - 2);
        let output = egui::lerp(selected[before]..=selected[before + 1], at - before as f32);
        p.circle_filled(point(input, output), 3.0, theme::role("VizInk"));
    }
}

fn harmonics(ui: &mut Ui, scope: &[f32], view: usize) {
    let thd = scope[13 + view];
    let character =
        ["clean", "odd-heavy", "even-heavy", "mixed"][(scope[17 + view] as usize).min(3)];
    ui.label(format!("Harmonics · THD {thd:.1}% · {character}"))
        .on_hover_text(loc(
            "Engine test sine at −6 dB. Bars are relative to the fundamental.",
        ));
    let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), 59.0));
    if !ui.is_rect_visible(rect) || rect.width() < 16.0 {
        return;
    }
    let p = ui.painter().with_clip_rect(rect);
    // ForgeViews.cs:176-194
    p.rect(
        rect,
        3,
        theme::role("BgSunken"),
        Stroke::new(1.0, theme::role("GraphBorder")),
        StrokeKind::Inside,
    );
    let bars = rect.shrink(4.0);
    let floor = bars.bottom() - 13.0;
    let width = bars.width() / HARMONICS as f32;
    p.hline(
        bars.x_range(),
        bars.top() + (floor - bars.top()) * 0.5,
        Stroke::new(1.0, theme::role("VizGrid")),
    );
    for (i, &db) in scope[HEADER + view * HARMONICS..HEADER + (view + 1) * HARMONICS]
        .iter()
        .enumerate()
    {
        let level = ((db + 72.0) / 72.0).clamp(0.0, 1.0);
        let height = (floor - bars.top()) * level;
        let center = bars.left() + width * (i as f32 + 0.5);
        let thickness = 0.65 * width;
        p.rect_filled(
            Rect::from_min_max(
                egui::pos2(center - thickness * 0.5, floor - height),
                egui::pos2(center + thickness * 0.5, floor),
            ),
            1,
            if level <= 0.02 {
                theme::role("SurfaceRaised")
            } else if i.is_multiple_of(2) {
                theme::role("TextTertiary")
            } else {
                theme::role("VizInk")
            },
        );
        if width >= 11.0 {
            p.text(
                egui::pos2(center, bars.bottom()),
                Align2::CENTER_BOTTOM,
                (i + 2).to_string(),
                FontId::monospace(9.0),
                theme::role("TextDisabled"),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use eframe::egui::{CentralPanel, Context, Event, Pos2, RawInput};
    use ndms_effects::Frame;
    use ndms_session::{Command, DeviceKind, ProjectSession};

    use super::*;
    use crate::devices_editor::effect_panel::tests::{button, drag, frame, plot, session};
    use crate::devices_editor::tests as editor;

    fn click(ctx: &Context, song: &ProjectSession, at: Pos2) -> Vec<Command> {
        frame(
            ctx,
            song,
            vec![Event::PointerMoved(at), button(at, true), button(at, false)],
        )
        .1
    }

    #[test]
    fn amount_and_stage_graphs_update_in_real_headless_frames() {
        let ctx = editor::test_context();
        let mut song = session(17);
        let initial = song.document().manifest().clone();
        let (output, _) = frame(&ctx, &song, vec![]);
        let graph = plot(&output);
        let start = graph.center();
        let end = start - egui::vec2(0.0, graph.height() * 0.14);
        editor::text_position(&output.shapes, "Amount +10.5 dB");

        frame(
            &ctx,
            &song,
            vec![Event::PointerMoved(start), button(start, true)],
        );
        let (preview, pending) = frame(&ctx, &song, vec![Event::PointerMoved(end)]);
        editor::text_position(&preview.shapes, "Amount +13.5 dB");
        assert!(pending.is_empty());
        let changes = frame(&ctx, &song, vec![button(end, false)]).1;
        assert!(
            matches!(&changes[..], [Command::SetDeviceParameter { index: AMOUNT, value, .. }]
            if (*value - 0.45).abs() < 1e-5),
            "{changes:?}"
        );
        song.apply(song.stamp(), &changes).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), initial);

        let (output, _) = frame(&ctx, &song, vec![]);
        click(
            &ctx,
            &song,
            editor::text_position(&output.shapes, "Stage 2"),
        );
        let (stage, _) = frame(&ctx, &song, vec![]);
        editor::text_position(&stage.shapes, "Serial · Diode · off");
        let mut effect = Effect::prepare(&initial["tracks"][0]["devices"][0], 48_000, 1).unwrap();
        let observer = effect.enable_observation().unwrap();
        let mut scope = [0.0; SCOPE];
        assert_eq!(observer.read_scope(&mut scope), SCOPE);
        let harmonics: Vec<_> = scope[HEADER + 2 * HARMONICS..HEADER + 3 * HARMONICS]
            .iter()
            .filter(|&&db| db > -72.0)
            .collect();
        assert!(!harmonics.is_empty());
        let flavor = ["clean", "odd-heavy", "even-heavy", "mixed"][scope[19] as usize];
        editor::text_position(
            &stage.shapes,
            &format!("Harmonics · THD {:.1}% · {flavor}", scope[15]),
        );
        assert!(
            editor::find_text_position(
                &output.shapes,
                &format!("Harmonics · THD {:.1}% · {flavor}", scope[15])
            )
            .is_none()
        );

        let graph = plot(&stage);
        let start = graph.center();
        let end = start - egui::vec2(0.0, 18.0);
        let changes = drag(&ctx, &song, start, end);
        frame(
            &ctx,
            &song,
            vec![Event::PointerMoved(start), button(start, true)],
        );
        frame(&ctx, &song, vec![Event::PointerMoved(end)]);
        song.apply(song.stamp(), &changes).unwrap();
        assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
    }

    #[test]
    fn four_oversampling_choices_drive_dsp_and_suppress_folded_components() {
        let mut song = session(17);
        let track = song.track_id(0).unwrap();
        let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
        song.apply(
            song.stamp(),
            &[
                Command::SetDeviceParameter {
                    device,
                    index: AMOUNT,
                    value: 0.6,
                },
                Command::SetDeviceParameter {
                    device,
                    index: STAGE_TYPE,
                    value: 0.8,
                },
                Command::SetDeviceParameter {
                    device,
                    index: STAGE_TYPE + 1,
                    value: 0.9,
                },
            ],
        )
        .unwrap();
        let mut aliases = [0.0; 4];
        let mut responses = Vec::new();
        for (i, label) in ["Off", "2×", "4×", "8×"].into_iter().enumerate() {
            let ctx = editor::test_context();
            let (output, _) = frame(&ctx, &song, vec![]);
            let edits = click(&ctx, &song, editor::text_position(&output.shapes, label));
            if i == 0 {
                assert!(edits.is_empty());
                editor::text_position(&output.shapes, "Aliasing risk · Digital / Fold");
            } else {
                assert!(
                    matches!(&edits[..], [Command::SetDeviceParameter { index: OVERSAMPLE, value, .. }]
                    if (*value - i as f64 / 3.0).abs() < 1e-6),
                    "{edits:?}"
                );
                song.apply(song.stamp(), &edits).unwrap();
                let (next, _) = frame(&ctx, &song, vec![]);
                assert!(
                    editor::find_text_position(&next.shapes, "Aliasing risk · Digital / Fold")
                        .is_none()
                );
            }
            let source = &song.document().manifest()["tracks"][0]["devices"][0];
            let mut effect = Effect::prepare(source, 48_000, 256).unwrap();
            let observer = effect.enable_observation().unwrap();
            let mut audio = [0.0_f32; 4096];
            for (block, out) in audio.chunks_exact_mut(256).enumerate() {
                let mut frames: [Frame; 256] = std::array::from_fn(|offset| {
                    let t = (block * 256 + offset) as f64 / 48_000.0;
                    [(TAU * 15_000.0 * t).sin() as f32 * 0.65; 2]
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
                for (sample, frame) in out.iter_mut().zip(frames) {
                    *sample = frame[0];
                }
            }
            let mut scope = [0.0; SCOPE];
            assert_eq!(observer.read_scope(&mut scope), SCOPE);
            assert_eq!(scope[7], (1 << i) as f32);
            assert_eq!(scope[22] > 0.5, i == 0);
            if i == 0 {
                let params =
                    crate::devices_editor::parameters::parameters(DeviceKind::Audio, source, None)
                        .unwrap();
                for selected in [&scope[..SCOPE - 1], &scope[..]] {
                    let result = ctx.run(
                        RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                egui::vec2(140.0, 430.0),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            CentralPanel::default().show(ctx, |ui| {
                                let mut commands = vec![];
                                show(
                                    ui,
                                    &mut Panel {
                                        audition: crate::devices_editor::effect_panel::preview::Audition::insert(&song, device),
                                        ctx: ui.ctx().clone(),
                                        card: super::super::super::Card {
                                            id: device,
                                            stage: DeviceKind::Audio,
                                            slot: 0,
                                            value: source,
                                        },
                                        stamp: song.stamp(),
                                        params: &params,
                                        info: ndms_effects::builtin_parameters(17).unwrap(),
                                        commands: &mut commands,
                                        rate: 48_000.0,
                                        scope: selected,
                                        session: &song,
                                        lfo: None,
                                        observer: None,
                                        request: None,
                                    },
                                );
                                assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
                                assert!(commands.is_empty());
                            });
                        },
                    );
                    assert!(result.shapes.iter().any(|shape| {
                        matches!(&shape.shape, Shape::Path(path) if path.points.len() == POINTS && path.stroke.width == 1.8)
                    }));
                }
            }
            let band_power = |hz: f64| {
                let [sin, cos] =
                    audio[2048..]
                        .iter()
                        .enumerate()
                        .fold([0.0, 0.0], |[s, c], (n, &v)| {
                            let (phase_s, phase_c) = (TAU * hz * n as f64 / 48_000.0).sin_cos();
                            [s + f64::from(v) * phase_s, c + f64::from(v) * phase_c]
                        });
                sin * sin + cos * cos
            };
            aliases[i] = [3000.0, 9000.0, 21000.0]
                .into_iter()
                .map(band_power)
                .sum::<f64>()
                / band_power(15_000.0);
            responses.push(audio[2048..2064].to_vec());
        }
        eprintln!(
            "Forge folded bands / fundamental (dB): {:?}",
            aliases.map(|p| 10.0 * p.log10())
        );
        assert!(aliases.iter().all(|p| p.is_finite() && *p > 0.0));
        assert!(
            aliases.windows(2).all(|pair| pair[1] < pair[0]),
            "{aliases:?}"
        );
        for i in 1..responses.len() {
            assert!(
                responses[..i]
                    .iter()
                    .all(|previous| previous != &responses[i])
            );
        }
    }
}
