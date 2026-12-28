// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ShutterViews and ShutterDeviceBody at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Pos2, Rect, Shape, Stroke, Ui};
use ndms_session::Stamp;

use super::{Panel, tabs};
use crate::theme::{GRID, INK, LINE, MUTED, SOLO};

const TARGET: usize = 16;
const DEPTH: usize = 18;
const SMOOTH: usize = 20;
const SWING: usize = 21;
const STEPS: usize = 22;
const LEVELS: usize = 23;
const FIRST_STEP: usize = 28;
const MAX_STEPS: usize = 32;
const PATTERN_SCOPE: usize = 408;
const SCOPE_LEN: usize = PATTERN_SCOPE + 8;

#[derive(Clone, Copy)]
enum Tool {
    Draw,
    Line,
    Erase,
    Flip,
}

#[derive(Clone)]
struct PatternStroke {
    stamp: Stamp,
    origin: Pos2,
    tool: Tool,
    steps: [f32; MAX_STEPS],
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let tool = [Tool::Draw, Tool::Line, Tool::Erase, Tool::Flip]
        [tabs(ui, &["Draw", "Line", "Erase", "Flip"])];
    let Some(plot) = panel.plot(ui, 106.0, "Shutter pattern · drag to edit steps") else {
        return;
    };
    let choice = |index| (panel.value(index).clamp(0.0, 1.0) * 2.0).round() as usize;
    let count = [8, 16, MAX_STEPS][choice(STEPS)];
    let levels = [4.0, 8.0, 16.0][choice(LEVELS)];
    let target = choice(TARGET);
    let depth = panel.value(DEPTH) as f32;
    let smooth = panel.value(SMOOTH) as f32 * 0.5;
    let swing = panel.value(SWING) as f32 * 0.375;
    let rect = plot.rect;
    let base = std::array::from_fn(|i| panel.value(FIRST_STEP + i) as f32);
    let id = ui.id().with("pattern-stroke");
    let mut steps = base;
    if let Some(g) = plot.gesture {
        let at = |pos: Pos2| {
            let col = ((pos.x - rect.left()) / rect.width() * count as f32) as usize;
            let value = 1.0 - (pos.y - rect.top()) / rect.height();
            (col.min(count - 1), quantize(value, levels))
        };
        let origin = at(g.start);
        let current = at(g.at);
        let mut stroke = ui
            .data(|d| d.get_temp::<PatternStroke>(id))
            .filter(|stroke| stroke.stamp == panel.stamp && stroke.origin == g.start)
            .unwrap_or_else(|| {
                let mut steps = base;
                paint(&mut steps, levels, tool, origin, origin, base[origin.0]);
                PatternStroke {
                    stamp: panel.stamp,
                    origin: g.start,
                    tool,
                    steps,
                }
            });
        if matches!(stroke.tool, Tool::Line) {
            stroke.steps = base;
        }
        paint(
            &mut stroke.steps,
            levels,
            stroke.tool,
            origin,
            current,
            base[origin.0],
        );
        steps = stroke.steps;
        if g.commit {
            for (i, &step) in steps[..count].iter().enumerate() {
                panel.set(FIRST_STEP + i, f64::from(step));
            }
            ui.data_mut(|d| d.remove::<PatternStroke>(id));
        } else {
            ui.data_mut(|d| d.insert_temp(id, stroke));
        }
    } else if !ui.input(|input| input.pointer.primary_down()) {
        ui.data_mut(|d| d.remove::<PatternStroke>(id));
    }

    let values = &mut steps[..count];
    for value in &mut *values {
        *value = quantize(*value, levels);
    }
    let play = playback(panel.scope, target, count);
    let ink = [MUTED.gamma_multiply(0.65), INK, MUTED][target];
    let p = ui.painter().with_clip_rect(rect);
    let column = rect.width() / count as f32;
    let x = |i: usize| rect.left() + i as f32 * column;
    if let Some((_, step)) = play {
        p.rect_filled(
            Rect::from_x_y_ranges(x(step)..=x(step + 1), rect.y_range()),
            0,
            SOLO.gamma_multiply(0.18),
        );
    }
    for i in 1..levels as usize {
        let y = rect.bottom() - i as f32 * rect.height() / levels;
        p.hline(rect.x_range(), y, Stroke::new(1.0, GRID));
    }
    for (i, &value) in values.iter().enumerate() {
        if i > 0 {
            let color = if i % 4 == 0 { LINE } else { GRID };
            p.vline(x(i), rect.y_range(), Stroke::new(1.0, color));
        }
        if value > 0.0 {
            let inset = (column * 0.2).min(1.0);
            let y = rect.bottom() - value * rect.height();
            p.rect_filled(
                Rect::from_min_max(
                    egui::pos2(x(i) + inset, y),
                    egui::pos2(x(i + 1) - inset, rect.bottom()),
                ),
                0,
                ink.gamma_multiply(0.22),
            );
            p.hline(x(i) + inset..=x(i + 1) - inset, y, Stroke::new(1.0, ink));
        }
    }
    let y = |value: f32| rect.top() + 4.0 + depth * (1.0 - value) * (rect.height() - 8.0);
    let mut curve = Vec::with_capacity(2 * count + 1);
    for (i, &value) in values.iter().enumerate() {
        let start = x(i) + if i % 2 == 1 { swing * column } else { 0.0 };
        curve.push(egui::pos2(start, y(values[(i + count - 1) % count])));
        curve.push(egui::pos2(start + smooth * column, y(value)));
    }
    curve.push(egui::pos2(rect.right(), y(values[count - 1])));
    p.add(Shape::line(curve, Stroke::new(1.6, ink)));

    let mode = ["Pattern off", "Volume", "Map · Pattern Out"][target];
    if let Some((phase, step)) = play {
        let position = egui::lerp(rect.x_range(), phase);
        p.vline(position, rect.y_range(), Stroke::new(1.0, SOLO));
        ui.label(format!("{mode} · Step {}/{count}", step + 1));
    } else {
        ui.label(format!("{mode} · {count} steps · {levels:.0} levels"));
    }
}

fn quantize(value: f32, levels: f32) -> f32 {
    (value.clamp(0.0, 1.0) * levels).round() / levels
}

fn paint(
    steps: &mut [f32; MAX_STEPS],
    levels: f32,
    tool: Tool,
    origin: (usize, f32),
    current: (usize, f32),
    origin_value: f32,
) {
    let (start, start_value) = origin;
    let (column, value) = current;
    match tool {
        Tool::Draw => steps[column] = value,
        Tool::Erase => steps[column] = 0.0,
        Tool::Flip => steps[column] = if origin_value > 0.0 { 0.0 } else { 1.0 },
        Tool::Line if start == column => steps[column] = start_value,
        Tool::Line => {
            let a = start.min(column);
            let b = start.max(column);
            for (i, step) in steps.iter_mut().enumerate().take(b + 1).skip(a) {
                let t = (i as f32 - start as f32) / (column as f32 - start as f32);
                *step = quantize(egui::lerp(start_value..=value, t), levels);
            }
        }
    }
}

fn playback(scope: &[f32], target: usize, count: usize) -> Option<(f32, usize)> {
    let data = scope.get(PATTERN_SCOPE..SCOPE_LEN)?;
    let (phase, step) = (data[0], data[1]);
    (target > 0
        && data[4] == target as f32
        && data[5] == count as f32
        && (0.0..=1.0).contains(&phase)
        && (0.0..count as f32).contains(&step))
    .then_some((phase, step as usize))
}

#[cfg(test)]
mod tests {
    use eframe::egui::{CentralPanel, Event, RawInput};
    use ndms_effects::{Effect, ProcessContext};
    use ndms_session::{Command, DeviceKind};

    use super::*;
    use crate::devices_editor::effect_panel::tests::{button, drag, frame, plot, session};
    use crate::devices_editor::parameters::parameters;
    use crate::devices_editor::tests::{test_context, text_position};

    #[test]
    fn every_pattern_tool_commits_once_and_restores_in_one_undo() {
        for (tool, start, end, expected) in [
            ("Draw", 0, 2, vec![(28, 0.25), (30, 0.75)]),
            ("Line", 0, 2, vec![(28, 0.25), (29, 0.5), (30, 0.75)]),
            ("Erase", 0, 2, vec![(28, 0.0), (30, 0.0)]),
            ("Flip", 1, 2, vec![(29, 1.0)]),
        ] {
            let ctx = test_context();
            let mut song = session(19);
            let original = song.document().manifest().clone();
            let first = frame(&ctx, &song, vec![]).0;
            let at = text_position(&first.shapes, tool);
            frame(
                &ctx,
                &song,
                vec![Event::PointerMoved(at), button(at, true), button(at, false)],
            );
            let rect = plot(&frame(&ctx, &song, vec![]).0);
            let point = |column: usize, value: f32| {
                egui::pos2(
                    egui::lerp(rect.x_range(), (column as f32 + 0.5) / 16.0),
                    egui::lerp(rect.y_range(), 1.0 - value),
                )
            };
            let start = point(start, 0.26);
            let end = point(end, 0.74);
            let edits = drag(&ctx, &song, start, end);
            let values: Vec<_> = edits
                .iter()
                .map(|edit| match edit {
                    Command::SetDeviceParameter { index, value, .. } => (*index, *value),
                    _ => panic!("unexpected command {edit:?}"),
                })
                .collect();
            assert_eq!(values, expected, "{tool}");
            song.apply_manual(song.stamp(), &edits).unwrap();
            song.undo(song.stamp()).unwrap();
            assert_eq!(*song.document().manifest(), original, "{tool}");

            frame(
                &ctx,
                &song,
                vec![Event::PointerMoved(start), button(start, true)],
            );
            frame(&ctx, &song, vec![Event::PointerMoved(end)]);
            song.apply_manual(song.stamp(), &edits).unwrap();
            assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
        }
    }

    #[test]
    fn narrow_grid_reads_real_dsp_playback_and_ignores_short_scope() {
        let ctx = test_context();
        let mut song = session(19);
        let track = song.track_id(0).unwrap();
        let stage = DeviceKind::Audio;
        let device = song.device_id(track, stage, 0).unwrap();
        song.apply_manual(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: TARGET,
                value: 1.0,
            }],
        )
        .unwrap();
        let value = &song.document().manifest()["tracks"][0]["devices"][0];
        let mut effect = Effect::prepare(value, 48_000.0, 8).unwrap();
        let observer = effect.enable_observation().unwrap();
        effect.process(
            &mut [[0.0; 2]; 8],
            ProcessContext {
                start_frame: 26_400,
                beat: 1.1,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
        let mut short = [0.0; SCOPE_LEN - 1];
        assert_eq!(observer.read_scope(&mut short), short.len());
        assert!(playback(&short, 2, 16).is_none());
        let card = super::super::Card {
            id: device,
            stage,
            slot: 0,
            value,
        };
        let params = parameters(stage, value, None).unwrap();

        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(115.0, 400.0))),
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let right = ui.max_rect().right();
                    super::super::show(
                        ui,
                        card,
                        &song,
                        &params,
                        &mut Vec::new(),
                        Some((48_000.0, &observer)),
                    );
                    assert!(ui.min_rect().right() <= right + 1.0);
                });
            },
        );
        text_position(&output.shapes, "Map · Pattern Out · Step 5/16");
    }
}
