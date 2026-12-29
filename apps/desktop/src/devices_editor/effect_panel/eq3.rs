// SPDX-License-Identifier: AGPL-3.0-only
// EQ-3 graph and controls adapted from Nota Eq3Views at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::PI;

use eframe::egui::{self, Align2, Mesh, Pos2, Shape, Stroke, Ui};

use super::{Panel, fraction, frequency};
use crate::theme::{AMBER, GRID, INK, LINE, MUTED, SOLO, SUBTLE, numeric};

mod entry;

use entry::{GraphFields, Handle};

const CROSSOVERS: [(f64, f64); 2] = [(50.0, 40.0), (500.0, 36.0)];
const SCOPED_BINS: std::ops::Range<usize> = 16..272;

fn crossover(index: usize, value: f64) -> f64 {
    let (base, ratio) = CROSSOVERS[index];
    base * ratio.powf(value.clamp(0.0, 1.0))
}

fn crossover_norm(index: usize, hz: f64, authored: [f64; 2]) -> f64 {
    let (base, ratio) = CROSSOVERS[index];
    let (minimum, maximum) = if index == 0 {
        (base, (authored[1] * 0.5).min(base * ratio))
    } else {
        ((authored[0] * 2.0).max(base), base * ratio)
    };
    (hz.clamp(minimum, maximum) / base).ln() / ratio.ln()
}

fn effective_cutoffs([low, high]: [f64; 2], rate: f64) -> [f64; 2] {
    let high = high.min(rate * 0.45);
    [low.min(high * 0.98), high]
}

fn bands(warped: f64, cutoffs: [f64; 2], order: i32) -> [f64; 3] {
    // The aligned LR branches share phase, so the complementary magnitudes also sum linearly.
    let [low, upper_low] = cutoffs.map(|cutoff| 1.0 / (1.0 + (warped / cutoff).powi(order)));
    [
        low,
        (1.0 - low) * upper_low,
        (1.0 - low) * (1.0 - upper_low),
    ]
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(
        ui,
        124.0,
        "EQ-3 · Drag crossover handles sideways or drag a band vertically · Option-click to type · Double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect.shrink(2.0);
    let mut graph = rect;
    graph.max.y -= 17.0;
    let x = |hz| egui::lerp(graph.x_range(), fraction(hz) as f32);
    let isolated = panel.value(10) >= 0.5;
    let offset = if isolated { 24.0 } else { 15.0 };
    let mut band_db = [0, 1, 2].map(|i| panel.value(i).clamp(0.0, 1.0) * 30.0 - offset);
    let mut killed = [3, 4, 5].map(|i| panel.value(i) >= 0.5);
    let rate = panel.rate;
    let mut authored = [0, 1].map(|i| crossover(i, panel.value(6 + i)));
    let mut cutoffs = effective_cutoffs(authored, rate);
    let fields = GraphFields {
        rect,
        plot: graph,
        authored,
        cutoffs,
        offset,
    };
    let typing = entry::option_clicked(ui, &plot.response);
    // Committing a typed crossover on press can move the line before the drag starts.
    let target = plot.response.id.with("pressed-handle");
    if ui.input(|i| i.pointer.primary_pressed()) {
        let origin = ui.input(|i| i.pointer.press_origin());
        ui.data_mut(|data| {
            data.remove::<Option<Handle>>(target);
            if let Some(at) = origin
                && plot.response.is_pointer_button_down_on()
            {
                data.insert_temp(target, fields.hit(at));
            }
        });
    }
    if let Some(g) = plot.gesture.filter(|_| !typing) {
        let delta = g.at - g.start;
        match ui
            .data(|data| data.get_temp::<Option<Handle>>(target))
            .unwrap_or_else(|| fields.hit(g.start))
        {
            Some(Handle::Crossover(index)) if g.reset || delta.x != 0.0 => {
                let hz = if g.reset {
                    [250.0, 2500.0][index]
                } else {
                    frequency(fraction(cutoffs[index]) + f64::from(delta.x / graph.width()))
                };
                let norm = crossover_norm(index, hz, authored);
                authored[index] = crossover(
                    index,
                    panel.edit(super::Gesture { reset: false, ..g }, 6 + index, norm),
                );
                cutoffs = effective_cutoffs(authored, rate);
            }
            Some(Handle::Band(band)) if g.reset || delta.y != 0.0 => {
                let fine =
                    ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command);
                let step = if fine { 0.1 } else { 0.5 };
                let drag =
                    band_db[band] - f64::from(delta.y) / 140.0 * if fine { 6.0 } else { 30.0 };
                let db = (drag / step).round() * step;
                let db = if g.reset || (!fine && db.abs() < 0.75) {
                    0.0
                } else {
                    db
                };
                band_db[band] = panel.edit(
                    super::Gesture { reset: false, ..g },
                    band,
                    (db + offset) / 30.0,
                ) * 30.0
                    - offset;
                if g.reset {
                    panel.set(3 + band, 0.0);
                    killed[band] = false;
                }
            }
            _ => {}
        }
    }

    let top_db = 30.0 - offset;
    let y = |db| {
        let t: f64 = 0.1 + 0.8 * (top_db - db) / (top_db + 36.0);
        egui::lerp(graph.y_range(), t.clamp(0.0, 1.0) as f32)
    };
    let p = ui.painter().with_clip_rect(rect);
    for hz in [100.0, 1000.0, 10_000.0] {
        p.vline(x(hz), graph.y_range(), Stroke::new(1.0, GRID));
    }
    for db in [0.0, -12.0, -24.0] {
        let ink = if db == 0.0 { LINE } else { GRID };
        p.hline(graph.x_range(), y(db), Stroke::new(1.0, ink));
    }

    if let Some(spectrum) = panel.scope.get(SCOPED_BINS)
        && panel.scope[7] > 0.5
        && spectrum.iter().all(|sample| sample.is_finite())
    {
        let points: Vec<_> = spectrum
            .iter()
            .enumerate()
            .map(|(i, &db)| {
                let t = i as f32 / (spectrum.len() - 1) as f32;
                egui::pos2(
                    egui::lerp(graph.x_range(), t),
                    egui::lerp(graph.y_range(), (-db / 90.0).clamp(0.0, 1.0)),
                )
            })
            .collect();
        let mut fill = Mesh::default();
        shade(
            &mut fill,
            &points,
            graph.bottom(),
            SOLO.gamma_multiply(0.16),
        );
        p.add(Shape::mesh(fill));
        p.add(Shape::line(
            points,
            Stroke::new(1.0, SOLO.gamma_multiply(0.65)),
        ));
    }

    let order = if panel.value(8) >= 0.5 { 8 } else { 4 };
    let linear = [0, 1, 2].map(|i| {
        if killed[i] {
            0.0
        } else {
            10.0_f64.powf(band_db[i] / 20.0)
        }
    });
    let output_db = (panel.value(9).clamp(0.0, 1.0) - 0.5) * 48.0;
    let warp = |hz: f64| (PI * hz.min(rate * 0.499) / rate).tan();
    let cutoffs_warped = cutoffs.map(warp);
    let n = (graph.width() / 2.0).clamp(60.0, 320.0) as usize;
    let mut curves: [Vec<Pos2>; 4] = std::array::from_fn(|_| Vec::with_capacity(n));
    let db = |linear: f64| 20.0 * linear.max(1e-6).log10();
    for i in 0..n {
        let t = i as f64 / (n - 1) as f64;
        let x = egui::lerp(graph.x_range(), t as f32);
        let response = bands(warp(frequency(t)), cutoffs_warped, order);
        let gains = [0, 1, 2].map(|i| response[i] * linear[i]);
        for (line, gain) in curves.iter_mut().zip(gains) {
            line.push(egui::pos2(x, y(db(gain))));
        }
        curves[3].push(egui::pos2(x, y(output_db + db(gains.iter().sum()))));
    }
    let [low, mid, high, sum] = curves;
    let mut fill = Mesh::default();
    shade(&mut fill, &sum, y(0.0), AMBER.gamma_multiply(0.12));
    p.add(Shape::mesh(fill));
    if !killed[0] {
        p.add(Shape::line(low, Stroke::new(1.1, MUTED)));
    }
    if !killed[1] {
        p.add(Shape::line(mid, Stroke::new(1.1, SUBTLE)));
    }
    if !killed[2] {
        p.extend(Shape::dashed_line(&high, Stroke::new(1.1, MUTED), 3.0, 2.0));
    }
    p.add(Shape::line(sum, Stroke::new(1.7, AMBER)));

    for hz in cutoffs {
        let edge = x(hz);
        let foot = egui::pos2(edge, graph.bottom());
        p.extend(Shape::dashed_line(
            &[egui::pos2(edge, graph.top()), foot],
            Stroke::new(1.0, MUTED),
            3.0,
            3.0,
        ));
        p.circle_filled(foot, 3.5, AMBER);
    }
    if graph.width() >= 210.0 {
        for (label, align, point) in [
            ("20 Hz", Align2::LEFT_BOTTOM, rect.left_bottom()),
            ("20 kHz", Align2::RIGHT_BOTTOM, rect.right_bottom()),
        ] {
            p.text(point, align, label, numeric(9.0), SUBTLE);
        }
    }
    ui.horizontal_wrapped(|ui| {
        for (label, hz) in ["Low/Mid", "Mid/High"].into_iter().zip(cutoffs) {
            ui.label(format!("{label} {hz:.0} Hz"));
        }
        ui.label(format!("{} dB/oct", order * 6));
    });
    ui.horizontal_wrapped(|ui| {
        for (i, name) in ["Low", "Mid", "High"].into_iter().enumerate() {
            let value = if killed[i] {
                "KILL".into()
            } else {
                format!("{:+.1} dB", band_db[i])
            };
            ui.label(format!("{name} {value}"));
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(if isolated { "Isolator" } else { "Classic" });
        ui.colored_label(INK, format!("Output {output_db:+.1} dB"));
    });
    fields.show(ui, panel, &plot, typing);
}

fn shade(mesh: &mut Mesh, points: &[Pos2], base: f32, color: egui::Color32) {
    let start = mesh.vertices.len() as u32;
    for (i, &point) in points.iter().enumerate() {
        mesh.colored_vertex(point, color);
        mesh.colored_vertex(egui::pos2(point.x, base), color);
        if i > 0 {
            let here = start + 2 * i as u32;
            mesh.add_triangle(here - 2, here - 1, here);
            mesh.add_triangle(here - 1, here, here + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{button, drag, frame, plot, session};
    use super::*;
    use crate::devices_editor::tests as editor;
    use egui::Event;
    use ndms_session::Command;

    #[test]
    fn crossover_handles_keep_spacing_and_edit_in_one_undo_step() {
        let ctx = editor::test_context();
        let mut song = session(16);
        let original = song.document().manifest().clone();
        let (first, _) = frame(&ctx, &song, vec![]);
        editor::text_position(&first.shapes, "Classic");
        editor::text_position(&first.shapes, "Low +9.0 dB");
        let bounds = plot(&first).shrink(2.0);
        let x = |hz| egui::lerp(bounds.x_range(), fraction(hz) as f32);
        let start = egui::pos2(x(250.0), bounds.center().y);
        let far = egui::pos2(x(10_000.0), start.y);
        let edits = drag(&ctx, &song, start, far);
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: 6, value, .. }]
                if (crossover(0, *value) - 1250.0).abs() < 1.0),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        let (moved, _) = frame(&ctx, &song, vec![]);
        editor::text_position(&moved.shapes, "Low/Mid 1250 Hz");
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);

        let start = egui::pos2(x(2500.0), bounds.bottom() - 3.0);
        let end = egui::pos2(x(5000.0), start.y);
        let edits = drag(&ctx, &song, start, end);
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: 7, value, .. }]
                if (crossover(1, *value) - 5000.0).abs() < 4.0),
            "{edits:?}"
        );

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
    fn band_zone_gain_honors_classic_and_isolator_modes() {
        let ctx = editor::test_context();
        let mut song = session(16);
        let track = song.track_id(0).unwrap();
        let device = song
            .device_id(track, ndms_session::DeviceKind::Audio, 0)
            .unwrap();
        let (initial, _) = frame(&ctx, &song, vec![]);
        let bounds = plot(&initial);
        let start = egui::pos2(bounds.left() + bounds.width() * 0.1, bounds.center().y);
        let end = start + egui::vec2(0.0, 28.0);
        let edits = drag(&ctx, &song, start, end);
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: 0, value, .. }]
                if (*value - 0.6).abs() < 1e-5),
            "{edits:?}"
        );
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 10,
                value: 1.0,
            }],
        )
        .unwrap();
        let (isolator, _) = frame(&ctx, &song, vec![]);
        editor::text_position(&isolator.shapes, "Isolator");
        editor::text_position(&isolator.shapes, "Low +0.0 dB");
        let edits = drag(&ctx, &song, start, end);
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: 0, value, .. }]
                if (*value - 0.6).abs() < 1e-5),
            "{edits:?}"
        );
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> Vec<Event> {
        [true, false]
            .into_iter()
            .map(|pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            })
            .collect()
    }

    fn click(
        pos: egui::Pos2,
        button: egui::PointerButton,
        modifiers: egui::Modifiers,
    ) -> Vec<Event> {
        let mut events = vec![Event::PointerMoved(pos)];
        events.extend([true, false].map(|pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        }));
        events
    }

    #[test]
    fn eq3_entry_stays_visible_in_a_clipped_graph_and_cancels_if_it_no_longer_fits() {
        use egui::{Key, Modifiers, PointerButton};

        let ctx = editor::test_context();
        let song = session(16);
        let (before, _) = frame(&ctx, &song, vec![]);
        let bounds = plot(&before).shrink(2.0);
        let at = egui::pos2(
            egui::lerp(bounds.x_range(), fraction(250.0) as f32),
            bounds.top() + 12.0,
        );
        let render = |height, events| {
            super::super::tests::frame_in_viewport(
                &ctx,
                &song,
                events,
                egui::vec2(330.0, bounds.top() + height),
                None,
            )
        };
        render(50.0, vec![]);
        render(50.0, click(at, PointerButton::Primary, Modifiers::ALT));
        let (opened, _, _) = render(50.0, vec![]);
        let low = editor::text_position(&opened.shapes, "250 Hz");
        assert!(low.y < bounds.top() + 50.0);
        assert!(ctx.wants_keyboard_input());
        render(50.0, key(Key::Tab, Modifiers::NONE));
        let (tabbed, _, _) = render(50.0, vec![]);
        let high = editor::text_position(&tabbed.shapes, "2500 Hz");
        assert!(high.y < bounds.top() + 50.0);
        render(50.0, vec![Event::Text("6 kHz".into())]);
        let (_, edits, _) = render(15.0, key(Key::Enter, Modifiers::NONE));
        assert!(edits.is_empty());
        assert!(!ctx.wants_keyboard_input());
    }

    #[test]
    fn eq3_drag_after_typing_commits_both_edits_separately() {
        for expected in [0, 6] {
            let ctx = editor::test_context();
            let mut song = session(16);
            let original = song.document().manifest().clone();
            let (before, _) = frame(&ctx, &song, vec![]);
            let bounds = plot(&before).shrink(2.0);
            let at = egui::pos2(
                egui::lerp(bounds.x_range(), fraction(250.0) as f32),
                bounds.center().y,
            );
            frame(
                &ctx,
                &song,
                click(at, egui::PointerButton::Primary, egui::Modifiers::ALT),
            );
            frame(&ctx, &song, vec![]);
            frame(&ctx, &song, vec![Event::Text("400 Hz".into())]);
            let start = if expected == 6 {
                at
            } else {
                egui::pos2(bounds.left() + bounds.width() * 0.1, bounds.center().y)
            };
            let end = start + egui::vec2(16.0, 28.0);
            let (_, typed) = frame(
                &ctx,
                &song,
                vec![Event::PointerMoved(start), button(start, true)],
            );
            assert!(matches!(
                &typed[..],
                [Command::SetDeviceParameter { index: 6, .. }]
            ));
            song.apply(song.stamp(), &typed).unwrap();
            let first = song.document().manifest().clone();
            frame(&ctx, &song, vec![Event::PointerMoved(end)]);
            let (_, dragged) = frame(&ctx, &song, vec![button(end, false)]);
            assert!(
                matches!(
                    &dragged[..],
                    [Command::SetDeviceParameter { index, .. }] if *index == expected
                ),
                "{dragged:?}"
            );
            song.apply(song.stamp(), &dragged).unwrap();
            song.undo(song.stamp()).unwrap();
            assert_eq!(*song.document().manifest(), first);
            song.undo(song.stamp()).unwrap();
            assert_eq!(*song.document().manifest(), original);
        }
    }

    #[test]
    fn eq3_graph_types_crossovers_and_walks_the_handle_order_with_undo() {
        use egui::{Key, Modifiers, PointerButton};

        let ctx = editor::test_context();
        let mut song = session(16);
        let render = |song: &ndms_session::ProjectSession, events| {
            super::super::tests::frame_with_live(&ctx, song, events, 144.0, None)
        };
        let start = song.document().manifest().clone();
        let (before, _) = render(&song, vec![]);
        let bounds = plot(&before).shrink(2.0);
        let at = egui::pos2(
            egui::lerp(bounds.x_range(), fraction(250.0) as f32),
            bounds.center().y,
        );
        assert!(
            render(&song, click(at, PointerButton::Primary, Modifiers::ALT))
                .1
                .is_empty()
        );
        let (opened, _) = render(&song, vec![]);
        let low = editor::text_position(&opened.shapes, "250 Hz");
        assert!(bounds.contains(low) && low.y > bounds.bottom() - 17.0);
        assert!(render(&song, key(Key::Tab, Modifiers::SHIFT)).1.is_empty());
        let (wrapped, _) = render(&song, vec![]);
        let gain = editor::text_position(&wrapped.shapes, "+9.0 dB");
        assert!(bounds.contains(gain) && gain.y < bounds.center().y);
        assert!(render(&song, key(Key::Tab, Modifiers::NONE)).1.is_empty());
        editor::text_position(&render(&song, vec![]).0.shapes, "250 Hz");
        assert!(render(&song, key(Key::Tab, Modifiers::NONE)).1.is_empty());
        editor::text_position(&render(&song, vec![]).0.shapes, "2500 Hz");

        assert!(
            render(&song, vec![Event::Text("1.5 kHz".into())])
                .1
                .is_empty()
        );
        let (_, edits) = render(&song, key(Key::Tab, Modifiers::SHIFT));
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: 7, value, .. }]
                if (crossover(1, *value) - 1500.0).abs() < 1e-9),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        let (back, _) = render(&song, vec![]);
        editor::text_position(&back.shapes, "250 Hz");
        editor::text_position(&back.shapes, "Mid/High 1500 Hz");
        let high_edited = song.document().manifest().clone();

        assert!(render(&song, vec![Event::Text("1.4k".into())]).1.is_empty());
        let (_, edits) = render(&song, key(Key::Tab, Modifiers::NONE));
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: 6, value, .. }]
                if (crossover(0, *value) - 750.0).abs() < 1e-9),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        let both_edited = song.document().manifest().clone();
        let (next, _) = render(&song, vec![]);
        editor::text_position(&next.shapes, "1500 Hz");
        editor::text_position(&next.shapes, "Low/Mid 750 Hz");
        assert!(render(&song, vec![Event::Text("2 ms".into())]).1.is_empty());
        assert!(render(&song, key(Key::Tab, Modifiers::NONE)).1.is_empty());
        editor::text_position(&render(&song, vec![]).0.shapes, "+9.0 dB");
        assert!(
            render(&song, vec![Event::Text("−6 dB".into())])
                .1
                .is_empty()
        );
        let (_, edits) = render(&song, key(Key::Enter, Modifiers::NONE));
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: 0, value, .. }]
                if (*value - 0.3).abs() < 1e-9),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        editor::text_position(&render(&song, vec![]).0.shapes, "Low -6.0 dB");
        for expected in [both_edited, high_edited, start] {
            song.undo(song.stamp()).unwrap();
            assert_eq!(*song.document().manifest(), expected);
        }
        assert!(!song.can_undo());
    }

    #[test]
    fn eq3_graph_strip_can_type_cancel_and_reset_the_upper_crossover() {
        use egui::{Key, Modifiers, PointerButton};

        let ctx = editor::test_context();
        let mut song = session(16);
        let (before, _) = frame(&ctx, &song, vec![]);
        let bounds = plot(&before).shrink(2.0);
        let at = |hz| {
            egui::pos2(
                egui::lerp(bounds.x_range(), fraction(hz) as f32),
                bounds.bottom() - 4.0,
            )
        };
        let option = |song: &ndms_session::ProjectSession, hz| {
            assert!(
                frame(
                    &ctx,
                    song,
                    click(at(hz), PointerButton::Primary, Modifiers::ALT)
                )
                .1
                .is_empty()
            );
            frame(&ctx, song, vec![]).0
        };
        editor::text_position(&option(&song, 2500.0).shapes, "2500 Hz");
        frame(&ctx, &song, vec![Event::Text("5k".into())]);
        assert!(
            frame(&ctx, &song, key(Key::Escape, Modifiers::NONE))
                .1
                .is_empty()
        );
        assert!(!song.can_undo());
        editor::text_position(&option(&song, 2500.0).shapes, "2500 Hz");
        frame(&ctx, &song, vec![Event::Text("5k".into())]);
        let (_, edits) = frame(&ctx, &song, key(Key::Enter, Modifiers::NONE));
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: 7, value, .. }]
                if (crossover(1, *value) - 5000.0).abs() < 1e-9),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        let after_type = song.document().manifest().clone();
        editor::text_position(&frame(&ctx, &song, vec![]).0.shapes, "Mid/High 5000 Hz");

        editor::text_position(&option(&song, 5000.0).shapes, "5000 Hz");
        frame(&ctx, &song, vec![Event::Text("6k".into())]);
        let track = song.track_id(0).unwrap();
        let device = song
            .device_id(track, ndms_session::DeviceKind::Audio, 0)
            .unwrap();
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 9,
                value: 0.25,
            }],
        )
        .unwrap();
        assert!(
            frame(&ctx, &song, key(Key::Enter, Modifiers::NONE))
                .1
                .is_empty()
        );
        editor::text_position(&frame(&ctx, &song, vec![]).0.shapes, "Mid/High 5000 Hz");
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), after_type);

        let open_menu = |song: &ndms_session::ProjectSession| {
            let (_, edits) = frame(
                &ctx,
                song,
                click(at(5000.0), PointerButton::Secondary, Modifiers::NONE),
            );
            assert!(edits.is_empty());
            assert!(egui::Popup::is_any_open(&ctx));
            frame(&ctx, song, vec![]).0
        };
        let menu = open_menu(&song);
        let type_value = editor::text_position(&menu.shapes, "Type value…");
        assert!(
            frame(
                &ctx,
                &song,
                click(type_value, PointerButton::Primary, Modifiers::NONE),
            )
            .1
            .is_empty()
        );
        editor::text_position(&frame(&ctx, &song, vec![]).0.shapes, "5000 Hz");
        assert!(
            frame(&ctx, &song, key(Key::Escape, Modifiers::NONE))
                .1
                .is_empty()
        );

        let menu = open_menu(&song);
        let reset = editor::text_position(&menu.shapes, "Reset to default");
        let (_, edits) = frame(
            &ctx,
            &song,
            click(reset, PointerButton::Primary, Modifiers::NONE),
        );
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: 7, value, .. }]
                if (crossover(1, *value) - 2500.0).abs() < 1e-9),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), after_type);
    }

    #[test]
    fn aligned_lr_responses_sum_flat_and_cross_at_half_amplitude() {
        for order in [4, 8] {
            let cutoff = 0.03;
            let [low, mid, high] = bands(cutoff, [cutoff, 10.0 * cutoff], order);
            assert_eq!(low, 0.5);
            assert!((mid + high - 0.5).abs() < 1e-12);
            assert!(high < 0.001);
            for tone in [0.01, 0.03, 0.1, 0.3, 1.0] {
                let total = bands(tone, [0.03, 0.3], order).into_iter().sum::<f64>();
                assert!((total - 1.0).abs() < 1e-12);
            }
        }
        assert_eq!(
            effective_cutoffs([2000.0, 2500.0], 3000.0),
            [1323.0, 1350.0]
        );
    }
}
