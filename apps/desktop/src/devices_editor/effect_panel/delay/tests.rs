// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, CentralPanel, Context, Event, FullOutput, Pos2, RawInput, Rect, Shape};
use ndms_effects::{Effect, EffectObserver, ProcessContext};
use ndms_session::{Command, DeviceKind, ProjectSession};

use super::super::tests::{button, drag, frame, plot, session};
use super::super::{Card, Panel, show};
use super::{FLOOR_DB, Repeats, response};
use crate::devices_editor::parameters::parameters;
use crate::devices_editor::tests::{find_text_position, test_context, text_position};

fn select(ctx: &Context, song: &ProjectSession, output: &FullOutput, tab: &str) {
    let at = text_position(&output.shapes, tab);
    frame(
        ctx,
        song,
        vec![Event::PointerMoved(at), button(at, true), button(at, false)],
    );
}

#[test]
fn delay_time_and_feedback_share_an_undo_step_and_reject_a_stale_release() {
    let ctx = test_context();
    let mut song = session(3);
    let original = song.document().manifest().clone();
    let (first, _) = frame(&ctx, &song, vec![]);
    text_position(&first.shapes, "L 1/8 · 250 ms");
    let r = plot(&first).shrink2(egui::vec2(7.0, 16.0));
    let start = egui::pos2(r.left() + r.width() / 16.0, r.center().y - 11.0);
    let end = egui::pos2(r.left() + r.width() / 8.0, start.y - 40.0);
    let edits = drag(&ctx, &song, start, end);
    assert!(
        matches!(&edits[..], [
        Command::SetDeviceParameter { index: 3, value: division, .. },
        Command::SetDeviceParameter { index: 6, value: feedback, .. },
    ] if (*division - 5.0 / 7.0).abs() < 1e-6 && (*feedback - 0.63).abs() < 1e-6),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    let (changed, _) = frame(&ctx, &song, vec![]);
    text_position(&changed.shapes, "L 1/4 · 500 ms");
    text_position(&changed.shapes, "Feedback 63%");
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);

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
fn reverb_space_and_both_frequency_views_edit_the_named_handles() {
    let ctx = test_context();
    let mut song = session(2);
    let (first, _) = frame(&ctx, &song, vec![]);
    let p = plot(&first);
    let start = egui::pos2(p.left() + 31.0, p.top() + 16.0);
    let end = egui::pos2(p.left() + 29.0 + (p.width() - 36.0) * 0.04, start.y);
    let edits = drag(&ctx, &song, start, end);
    assert!(
        matches!(&edits[..], [
        Command::SetDeviceParameter { index: 2, value: predelay, .. },
    ] if (*predelay - 0.6).abs() < 1e-5),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    let (changed, _) = frame(&ctx, &song, vec![]);
    assert!(changed.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Text(text) if text.galley.text().starts_with("Pre 120 ms · RT60"))
    }));
    song.undo(song.stamp()).unwrap();
    let r = p.shrink2(egui::vec2(7.0, 16.0));
    let start = egui::pos2(
        p.left() + 29.0 + (p.width() - 36.0) * 0.64,
        r.bottom() - r.height() / 6.0,
    );
    let end = egui::pos2(p.left() + 29.0 + (p.width() - 36.0) * 0.34, start.y);
    let edits = drag(&ctx, &song, start, end);
    let expected = 5.0_f64.ln() / 60.0_f64.ln();
    assert!(
        matches!(&edits[..], [
        Command::SetDeviceParameter { index: 0, value: decay, .. },
    ] if (*decay - expected).abs() < 1e-5),
        "{edits:?}"
    );

    for (kind, tab, cutoff, fraction, high_mid) in [
        (
            2,
            "Tone · Mod",
            5,
            (50.0_f64.sqrt()).log10() / 3.0,
            (20_000_000.0_f64).sqrt(),
        ),
        (3, "Filter", 16, 1.0 / 3.0, 2_000.0),
    ] {
        let ctx = test_context();
        let mut song = session(kind);
        let (first, _) = frame(&ctx, &song, vec![]);
        select(&ctx, &song, &first, tab);
        let (graph, _) = frame(&ctx, &song, vec![]);
        let r = plot(&graph).shrink2(egui::vec2(7.0, 16.0));
        let start = r.left_center();
        let end = egui::pos2(r.left() + r.width() * fraction as f32, start.y);
        let edits = drag(&ctx, &song, start, end);
        assert!(
            matches!(&edits[..], [
            Command::SetDeviceParameter { index, value, .. },
        ] if *index == cutoff && (*value - 0.5).abs() < 1e-5),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();

        for _ in 0..4 {
            frame(&ctx, &song, vec![]);
        }
        frame(
            &ctx,
            &song,
            vec![Event::PointerMoved(end), button(end, true)],
        );
        let (_, first_click) = frame(&ctx, &song, vec![button(end, false)]);
        assert!(first_click.is_empty());
        frame(&ctx, &song, vec![button(end, true)]);
        let (_, reset) = frame(&ctx, &song, vec![button(end, false)]);
        assert!(
            matches!(&reset[..], [
            Command::SetDeviceParameter { index, value: 0.0, .. },
        ] if *index == cutoff),
            "{reset:?}"
        );
        song.apply(song.stamp(), &reset).unwrap();
        let start = r.right_center();
        let end = egui::pos2(super::graph::x_at(r, high_mid), start.y);
        let high = drag(&ctx, &song, start, end);
        assert!(
            matches!(&high[..], [
                Command::SetDeviceParameter { index, value, .. },
            ] if *index == cutoff + 1 && (*value - 0.5).abs() < 1e-5),
            "{high:?}"
        );
    }
}

fn render_graph(
    ctx: &Context,
    session: &ProjectSession,
    live: Option<&EffectObserver>,
    partial: Option<&[f32]>,
    width: f32,
    events: Vec<Event>,
) -> FullOutput {
    let value = &session.document().manifest()["tracks"][0]["devices"][0];
    let kind = value["builtinKind"].as_u64().unwrap() as u32;
    let stage = DeviceKind::Audio;
    let track = session.track_id(0).unwrap();
    let card = Card {
        id: session.device_id(track, stage, 0).unwrap(),
        stage,
        slot: 0,
        value,
    };
    let params = parameters(stage, value, None).unwrap();
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 480.0))),
            time: Some(ctx.input(|i| i.time) + 0.1),
            events,
            ..Default::default()
        },
        |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let right = ui.max_rect().right();
                let mut commands = Vec::new();
                if let Some(scope) = partial {
                    let mut panel = Panel {
                        audition: crate::devices_editor::effect_panel::preview::Audition::insert(
                            session, card.id,
                        ),
                        ctx: ui.ctx().clone(),
                        card,
                        stamp: session.stamp(),
                        params: &params,
                        info: ndms_effects::builtin_parameters(kind).unwrap(),
                        commands: &mut commands,
                        rate: 16_000.0,
                        scope,
                        lfo: None,
                        session,
                        observer: None,
                        request: None,
                    };
                    match kind {
                        2 => super::super::reverb::show(ui, &mut panel),
                        _ => super::show(ui, &mut panel),
                    }
                } else {
                    show(
                        ui,
                        card,
                        session,
                        &params,
                        &mut commands,
                        live.map(|o| (16_000.0, o)),
                        None,
                    );
                }
                assert!(
                    ui.min_rect().right() <= right + 1.0,
                    "kind {kind} overflow at {width}"
                );
                assert!(commands.is_empty());
            });
        },
    )
}

fn sounding_effect(kind: u32) -> (Effect, EffectObserver) {
    let mut effect =
        Effect::prepare(&serde_json::json!({"builtinKind":kind}), 16_000, 128).unwrap();
    let observer = effect.enable_observation().unwrap();
    let mut frames = vec![[0.0; 2]; 2496];
    for (i, frame) in frames[..480].iter_mut().enumerate() {
        let sample = 0.8 * (i as f32 * std::f32::consts::TAU / 20.0).cos();
        *frame = [sample; 2];
    }
    for (i, block) in frames.chunks_mut(128).enumerate() {
        // Rings scroll on the wall clock while they wait. Rendered offline, they have no age,
        // so a busy machine cannot age the tail out before the graph is drawn.
        effect.prepare_offline_span(&mut block.len());
        effect.process(
            block,
            ProcessContext {
                start_frame: (128 * i) as u64,
                bpm: 240.0,
                beat: 0.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
    }
    (effect, observer)
}

#[test]
fn bypass_scrolls_the_last_echo_history_until_the_resumed_card_has_a_new_hit() {
    let _clock = ndms_effects::HeldMeterClock::hold();
    for (kind, label) in [(2, "8 kHz · Your tail"), (3, "Your echoes")] {
        let ctx = test_context();
        let mut song = session(kind);
        let original = song.document().manifest().clone();
        let device = song
            .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        let draw = |song: &ProjectSession, live: Option<&EffectObserver>| {
            render_graph(&ctx, song, live, None, 280.0, vec![])
        };
        let (effect, observer) = sounding_effect(kind);
        text_position(&draw(&song, Some(&observer)).shapes, label);
        song.apply(
            song.stamp(),
            &[Command::SetDeviceBypass {
                device,
                bypassed: true,
            }],
        )
        .unwrap();
        drop((effect, observer));
        let bypass = draw(&song, None);
        text_position(&bypass.shapes, label);
        text_position(&bypass.shapes, "Wet −∞ dB");

        song.undo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &original);
        let mut next = Effect::prepare(&original["tracks"][0]["devices"][0], 16_000, 128).unwrap();
        let fresh = next.enable_observation().unwrap();
        text_position(&draw(&song, Some(&fresh)).shapes, label);
        // The fresh hit precedes its echoes. It must replace the previous trace.
        let mut pulse = [[0.0; 2]; 64];
        pulse[0] = [1.0; 2];
        next.process(
            &mut pulse,
            ProcessContext {
                start_frame: 0,
                bpm: 240.0,
                beat: 0.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
        assert!(find_text_position(&draw(&song, Some(&fresh)).shapes, label).is_none());

        song.redo(song.stamp()).unwrap();
        let reopened = super::super::tests::reopen(&song);
        assert_eq!(
            reopened.document().manifest()["tracks"][0]["devices"][0]["bypassed"],
            true
        );
        assert!(find_text_position(&draw(&reopened, None).shapes, label).is_none());
    }
}

const TAIL: &str = "8 kHz · Your tail";

fn hidden(output: &FullOutput, label: &str) -> bool {
    find_text_position(&output.shapes, label).is_none()
}

fn fresh(song: &ProjectSession) -> (Effect, EffectObserver) {
    let row = &song.document().manifest()["tracks"][0]["devices"][0];
    let mut effect = Effect::prepare(row, 16_000, 128).unwrap();
    let observer = effect.enable_observation().unwrap();
    (effect, observer)
}

fn process(effect: &mut Effect, frames: &mut [[f32; 2]]) {
    effect.process(
        frames,
        ProcessContext {
            start_frame: 0,
            bpm: 240.0,
            beat: 0.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        },
    );
}

// Nota keeps one Reverb, and its rings, across parameter edits and bypass.
#[test]
fn measured_tail_survives_an_edit_while_its_graph_is_rebuilt() {
    let _clock = ndms_effects::HeldMeterClock::hold();
    let ctx = test_context();
    let mut song = session(2);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let draw = |song: &ProjectSession, live: Option<&EffectObserver>| {
        render_graph(&ctx, song, live, None, 280.0, vec![])
    };
    let (effect, observer) = sounding_effect(2);
    text_position(&draw(&song, Some(&observer)).shapes, TAIL);
    let damp = Command::SetDeviceParameter {
        device,
        index: 1,
        value: 0.75,
    };
    song.apply(song.stamp(), &[damp]).unwrap();
    text_position(&draw(&song, None).shapes, TAIL);
    drop((effect, observer));
    let (_next, live) = fresh(&song);
    text_position(&draw(&song, Some(&live)).shapes, TAIL);

    let mut other = session(2);
    other
        .apply(
            other.stamp(),
            &[Command::SetDeviceParameter {
                device: other
                    .device_id(other.track_id(0).unwrap(), DeviceKind::Audio, 0)
                    .unwrap(),
                index: 1,
                value: 0.75,
            }],
        )
        .unwrap();
    assert!(hidden(&draw(&other, None), TAIL), "another project");
}

#[test]
fn an_edit_during_held_input_is_not_a_new_onset() {
    let song = session(2);
    let tone = |frames: usize| -> Vec<[f32; 2]> {
        (0..frames)
            .map(|i| [0.8 * (i as f32 * std::f32::consts::TAU / 20.0).cos(); 2])
            .collect()
    };
    let ctx = test_context();
    let (mut before, observer) = fresh(&song);
    let (mut after, live) = fresh(&song);
    let draw = |live| render_graph(&ctx, &song, Some(live), None, 280.0, vec![]);
    // Rings scroll on the wall clock while they wait. Rendered offline, they have no age, so a
    // busy machine cannot put a gap between them.
    let sound = |effect: &mut Effect, frames| {
        for block in tone(frames).chunks_mut(128) {
            effect.prepare_offline_span(&mut block.len());
            process(effect, block);
        }
    };
    sound(&mut before, 8_000);
    draw(&observer);
    sound(&mut after, 1_024);
    let output = draw(&live);
    let wash = |shape: &Shape| match shape {
        Shape::Mesh(mesh) => mesh.vertices.len() / 2,
        _ => 0,
    };
    let points = output.shapes.iter().map(|s| wash(&s.shape)).max().unwrap();
    // Two 4 ms columns make one point: 0.5 s before the edit and 64 ms after it.
    assert!((55..=80).contains(&points), "{points}");
}

#[test]
fn measured_tail_keeps_updating_behind_the_tone_tab_and_freeze() {
    let _clock = ndms_effects::HeldMeterClock::hold();
    for frozen in [false, true] {
        let ctx = test_context();
        let mut song = session(2);
        let device = song
            .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        let (mut effect, observer) = fresh(&song);
        let draw = |song: &ProjectSession, events| {
            render_graph(&ctx, song, Some(&observer), None, 280.0, events)
        };
        let tab = |song: &ProjectSession, label: &str| {
            let at = text_position(&draw(song, vec![]).shapes, label);
            let click = vec![Event::PointerMoved(at), button(at, true), button(at, false)];
            draw(song, click);
        };
        assert!(hidden(&draw(&song, vec![]), TAIL));
        let freeze = |value| Command::SetDeviceParameter {
            device,
            index: 11,
            value,
        };
        if frozen {
            song.apply(song.stamp(), &[freeze(1.0)]).unwrap();
        } else {
            tab(&song, "Tone · Mod");
        }
        let mut pulse = vec![[0.0; 2]; 2048];
        pulse[..64].fill([0.9; 2]);
        for block in pulse.chunks_mut(128) {
            process(&mut effect, block);
        }
        assert!(hidden(&draw(&song, vec![]), TAIL));
        // The rings lose the onset before the graph is visible again.
        effect.reset();
        assert!(hidden(&draw(&song, vec![]), TAIL));
        if frozen {
            song.apply(song.stamp(), &[freeze(0.0)]).unwrap();
        } else {
            tab(&song, "Space");
        }
        text_position(&draw(&song, vec![]).shapes, TAIL);
    }
}

#[test]
fn bypassed_tail_history_outlives_a_pass_that_does_not_draw_the_card() {
    // Every window ends its own pass, so another window can finish one between two cards.
    let _clock = ndms_effects::HeldMeterClock::hold();
    let ctx = test_context();
    let mut song = session(2);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let draw = |song: &ProjectSession, live: Option<&EffectObserver>| {
        let output = render_graph(&ctx, song, live, None, 280.0, vec![]);
        let _ = ctx.run(RawInput::default(), |_| {});
        output
    };
    let (_effect, observer) = sounding_effect(2);
    text_position(&draw(&song, Some(&observer)).shapes, TAIL);
    let bypass = Command::SetDeviceBypass {
        device,
        bypassed: true,
    };
    song.apply(song.stamp(), &[bypass]).unwrap();
    text_position(&draw(&song, None).shapes, TAIL);
}

#[test]
fn synthetic_audio_reaches_both_graphs_and_partial_scopes_leave_them_editable() {
    let _clock = ndms_effects::HeldMeterClock::hold();
    for (kind, tab, history, spectrum) in [
        (2, "Tone · Mod", "8 kHz · Your tail", "Tail spectrum"),
        (3, "Filter", "Your echoes", "Echo spectrum"),
    ] {
        let ctx = test_context();
        let (_effect, observer) = sounding_effect(kind);
        let song = session(kind);
        let time_view = render_graph(&ctx, &song, Some(&observer), None, 280.0, vec![]);
        text_position(&time_view.shapes, history);
        assert!(
            time_view
                .shapes
                .iter()
                .any(|shape| matches!(&shape.shape, Shape::Mesh(_)))
        );
        if kind == 3 {
            text_position(&time_view.shapes, "L 1/8 · 125 ms");
        }
        let at = text_position(&time_view.shapes, tab);
        let frequency = render_graph(
            &ctx,
            &song,
            Some(&observer),
            None,
            280.0,
            vec![Event::PointerMoved(at), button(at, true), button(at, false)],
        );
        text_position(&frequency.shapes, spectrum);
        assert!(frequency.shapes.iter().any(|shape| matches!(&shape.shape,
            Shape::Path(path) if path.points.len() == 128)));

        let narrow = render_graph(&test_context(), &song, None, Some(&[0.0]), 96.0, vec![]);
        text_position(&narrow.shapes, "Wet −∞ dB");
        plot(&narrow);
        assert!(find_text_position(&narrow.shapes, history).is_none());
        assert!(find_text_position(&narrow.shapes, spectrum).is_none());
    }
}

#[test]
fn repeat_train_alternates_and_the_cut_band_matches_first_order_corner_gain() {
    let train = Repeats {
        time: [0.25, 0.5],
        spread: 0.025,
        window: 2.0,
        ping: true,
        frozen: false,
        feedback: 0.5,
    };
    let left: Vec<_> = train.echoes(0).collect();
    let right: Vec<_> = train.echoes(1).collect();
    assert_eq!(
        left.iter().map(|&(t, _)| t).collect::<Vec<_>>(),
        [0.25, 1.0, 1.75]
    );
    assert_eq!(
        right.iter().map(|&(t, _)| t).collect::<Vec<_>>(),
        [0.75, 1.5]
    );
    assert!((left[1].1 + 12.0412).abs() < 0.001);
    assert!((right[0].1 + 6.0206).abs() < 0.001);
    let held = Repeats {
        frozen: true,
        ..train
    };
    assert!(held.echoes(1).all(|(_, db)| db == 0.0));
    assert!(response(200.0, (1.0, 2_000.0), (1.0, 20_000.0)) > FLOOR_DB);
    assert!((response(200.0, (0.5, 200.0), (1.0, 20_000.0)) + 3.0103).abs() < 1e-4);
    assert!((response(2_000.0, (0.0, 20.0), (0.5, 2_000.0)) + 3.0103).abs() < 1e-4);
    assert_eq!(response(400.0, (0.0, 20.0), (1.0, 20_000.0)), 0.0);
}

#[test]
fn taps_average_free_times_in_one_edit_and_preserve_a_linked_right_time() {
    use super::super::tests::reopen;
    let ctx = test_context();
    let mut song = session(3);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let set = |index, value| Command::SetDeviceParameter {
        device,
        index,
        value,
    };
    song.apply_manual(song.stamp(), &[set(10, 0.), set(12, 1.)])
        .unwrap();
    let original = song.document().manifest().clone();
    let tap = |song: &ProjectSession, ticks: usize| {
        for _ in 1..ticks {
            frame(&ctx, song, vec![]);
        }
        let output = frame(&ctx, song, vec![]).0;
        let pos = text_position(&output.shapes, "Tap tempo");
        let (_, edits) = frame(
            &ctx,
            song,
            vec![Event::PointerMoved(pos), button(pos, true)],
        );
        assert!(frame(&ctx, song, vec![button(pos, false)]).1.is_empty());
        edits
    };
    frame(&ctx, &song, vec![]);
    assert!(tap(&song, 21).is_empty());
    let first = tap(&song, 2);
    song.apply_manual(song.stamp(), &first).unwrap();
    let after = song.document().manifest().clone();
    let raw = &after["tracks"][0]["devices"][0]["params"];
    assert_eq!(raw[0], 0.);
    for index in [1, 2] {
        assert!((raw[index].as_f64().unwrap() - 0.2).abs() < 1e-6);
    }
    let next = tap(&song, 4);
    song.apply_manual(song.stamp(), &next).unwrap();
    let saved = reopen(&song);
    let row = &saved.document().manifest()["tracks"][0]["devices"][0];
    for index in [1, 2] {
        assert!((row["params"][index].as_f64().unwrap() - 0.25).abs() < 1e-6);
    }
    let mut delay = Effect::prepare(row, 16_000, 128).unwrap();
    let mut signal = vec![[0.; 2]; 8192];
    signal[0] = [0.8; 2];
    for (i, block) in signal.chunks_mut(128).enumerate() {
        delay.process(
            block,
            ProcessContext {
                start_frame: (128 * i) as u64,
                beat: 0.,
                bpm: 90.,
                playing: true,
                beats_per_bar: 4.,
                sidechain: None,
            },
        );
    }
    for channel in 0..2 {
        let peak = signal
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a[channel].abs().total_cmp(&b[channel].abs()))
            .unwrap();
        assert!(peak.1[channel] > 0.7);
        // The right diffuser is 36 + 61 samples, the shared compensation 32 + 54.
        assert_eq!(peak.0, [8000, 8011][channel]);
    }
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &after);
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &original);
    song.redo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &after);
    song.apply_manual(song.stamp(), &[set(5, 1.), set(2, 0.73)])
        .unwrap();
    assert!(tap(&song, 20).is_empty());
    let linked = tap(&song, 3);
    assert!(
        matches!(&linked[..], [Command::SetDeviceParameter{index:1,value,..}] if (*value-0.25).abs()<1e-6),
        "{linked:?}"
    );
}

#[test]
fn tap_series_restarts_outside_the_inclusive_80_to_2000_ms_window() {
    let mut taps = super::TapSeries::default();
    assert_eq!(taps.tap(79.), None);
    assert_eq!(taps.tap(159.), Some(80.));
    assert_eq!(taps.tap(2159.), Some(1040.));
    assert_eq!(taps.tap(4160.), None);
    assert_eq!(taps.tap(4480.), Some(320.));
}

#[test]
fn delay_tabs_edit_stereo_and_loop_and_show_the_feedback_tail() {
    let ctx = test_context();
    let mut song = session(3);
    let original = song.document().manifest().clone();
    let press = |song: &mut ProjectSession, text: &str, expected: Option<(usize, f64)>| {
        let output = frame(&ctx, song, vec![]).0;
        let pos = text_position(&output.shapes, text);
        let (_, commands) = frame(
            &ctx,
            song,
            vec![
                Event::PointerMoved(pos),
                button(pos, true),
                button(pos, false),
            ],
        );
        if let Some((index, value)) = expected {
            assert!(
                matches!(&commands[..], [Command::SetDeviceParameter {index:i, value:v,..}] if *i==index && *v==value),
                "{text}: {commands:?}"
            );
            song.apply_manual(song.stamp(), &commands).unwrap();
        } else {
            assert!(commands.is_empty());
        }
    };
    for (label, index, value) in [
        ("Link", 5, 1.),
        ("Ping", 8, 1.),
        ("Fade", 19, 0.),
        ("Wet only", 22, 1.),
        ("Latency comp", 23, 0.),
    ] {
        press(&mut song, label, Some((index, value)));
    }
    press(&mut song, "Filter", None);
    let filter = frame(&ctx, &song, vec![]).0;
    text_position(&filter.shapes, "Repeats to −48 dB · 7");
    text_position(&filter.shapes, "Ring time · 1.8 s");
    press(&mut song, "Loop · Wow", None);
    let wow = frame(&ctx, &song, vec![]).0;
    for label in ["Diffuse", "Wow rate", "Wow depth"] {
        text_position(&wow.shapes, label);
    }
    press(&mut song, "Tape mode", Some((18, 1.)));
    press(&mut song, "Freeze", Some((11, 1.)));
    text_position(&frame(&ctx, &song, vec![]).0.shapes, "Loop held · no decay");
    press(&mut song, "Filter", None);
    text_position(&frame(&ctx, &song, vec![]).0.shapes, "Ring time · ∞");
    let saved = super::super::tests::reopen(&song);
    let raw = &saved.document().manifest()["tracks"][0]["devices"][0]["params"];
    assert_eq!(raw[11], 1.);
    assert_eq!(raw[18], 1.);
    for _ in 0..7 {
        song.undo(song.stamp()).unwrap();
    }
    assert_eq!(song.document().manifest(), &original);
}

#[test]
fn delay_displays_bypass_limits_and_preserves_linked_divisions_and_gain_edits() {
    use super::super::tests::{click, key, reopen};
    use eframe::egui::{Modifiers, PointerButton};
    let ctx = test_context();
    let mut song = session(3);
    let first = frame(&ctx, &song, vec![]).0;
    text_position(&first.shapes, "off");
    let pick = |song: &ProjectSession, text: &str| {
        let at = text_position(&frame(&ctx, song, vec![]).0.shapes, text);
        frame(
            &ctx,
            song,
            click(at, PointerButton::Primary, Modifiers::NONE),
        )
        .1
    };
    let edits = pick(&song, "Link");
    song.apply_manual(song.stamp(), &edits).unwrap();
    let before = song.document().manifest().clone();
    text_position(&frame(&ctx, &song, vec![]).0.shapes, "R time · linked");
    assert!(pick(&song, "1/8").is_empty());
    let edits = pick(&song, "1/4T");
    assert!(
        matches!(&edits[..],[Command::SetDeviceParameter{index:3,value,..}] if (*value-4./7.).abs()<1e-6),
        "{edits:?}"
    );
    song.apply_manual(song.stamp(), &edits).unwrap();
    let next = frame(&ctx, &song, vec![]).0;
    let dry = text_position(&next.shapes, "Dry") + egui::vec2(0., 25.);
    frame(
        &ctx,
        &song,
        click(dry, PointerButton::Primary, Modifiers::ALT),
    );
    frame(&ctx, &song, vec![]);
    frame(&ctx, &song, vec![Event::Text("-6 dB".into())]);
    let edits = frame(&ctx, &song, key(egui::Key::Enter, Modifiers::NONE)).1;
    assert!(
        matches!(&edits[..],[Command::SetDeviceParameter{index:14,value,..}] if (20.*(2.*value*value).log10()+6.).abs()<1e-4),
        "{edits:?}"
    );
    song.apply_manual(song.stamp(), &edits).unwrap();
    let saved = reopen(&song);
    let raw = &saved.document().manifest()["tracks"][0]["devices"][0]["params"];
    assert!((raw[3].as_f64().unwrap() - 4. / 7.).abs() < 1e-5);
    assert!((raw[4].as_f64().unwrap() - 2. / 7.).abs() < 1e-5);
    text_position(&frame(&ctx, &saved, vec![]).0.shapes, "-6.0 dB");
    song.undo(song.stamp()).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &before);
}

#[test]
fn delay_uses_120_until_the_engine_reports_a_tempo() {
    use super::super::tests::scope_frame;
    let ctx = test_context();
    let song = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39,"transport":{"bpm":90},
                "tracks":[{"type":0,"devices":[{"builtinKind":3}]}]
            }))
            .unwrap(),
    );
    assert_eq!(song.playback_tempo().unwrap().bpm_at(0.), 90.);
    for (tempo, expected) in [(0., "L 1/8 · 250 ms"), (90., "L 1/8 · 333 ms")] {
        let mut data = [0.; 11];
        data[5] = tempo;
        let (out, changes, _) = scope_frame(&ctx, &song, &data, 700., 1., vec![], super::show);
        text_position(&out.shapes, expected);
        assert!(changes.is_empty());
    }
}
