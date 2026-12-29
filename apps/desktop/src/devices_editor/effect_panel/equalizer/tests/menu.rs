// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::effect_panel::tests::{self as card, eq_pcm::*};

fn open(ctx: &Context, song: &ProjectSession, hz: f64, db: f32) -> FullOutput {
    let initial = frame(ctx, song, vec![]).0;
    let at = node(&initial, hz) - egui::vec2(0., axis(&initial).height() * db / 36.);
    let edits = frame(
        ctx,
        song,
        card::click(at, PointerButton::Secondary, Modifiers::NONE),
    )
    .1;
    assert!(edits.is_empty());
    frame(ctx, song, vec![]).0
}

fn choose(ctx: &Context, song: &ProjectSession, output: &FullOutput, label: &str) -> Vec<Command> {
    frame(
        ctx,
        song,
        click(editor::text_position(&output.shapes, label)),
    )
    .1
}

#[test]
fn f1330_f1433_split_routes_a_copy_and_keeps_the_original_sound() {
    for (kind, base, hz, dst, channel, slope) in
        [(0, 10, 300., 0, 48, 40), (13, 20, 800., 40, 101, 93)]
    {
        for (title, first) in [("Split mid / side", 1.), ("Split L / R", 3.)] {
            let ctx = editor::test_context();
            let mut song = session(kind);
            let stride = if kind == 0 { 5 } else { 10 };
            let dest = dst / stride;
            set(
                &mut song,
                &[(base + 3, 6.), (base + 4, 2.5), (slope + 2, 1.)],
            );
            if kind == 13 {
                set(
                    &mut song,
                    &[
                        (base + 5, 1.),
                        (base + 6, -42.),
                        (base + 7, -11.),
                        (base + 8, 12.),
                        (base + 9, 245.),
                        (86, 1.),
                        (111, 1.),
                        (119, 9.),
                    ],
                );
            }
            let old = song.document().manifest().clone();
            let pcm = render(&song, hz);
            let menu = open(&ctx, &song, hz, 6.);
            for label in [
                "Type",
                "Slope",
                "Channel",
                "Solo band",
                "Bypass band",
                "Reset band",
                "Delete band",
                "Type value…",
            ] {
                editor::text_position(&menu.shapes, label);
            }
            let edits = choose(&ctx, &song, &menu, title);
            song.apply(song.stamp(), &edits).unwrap();
            let p = params(&song);
            for i in 0..stride {
                assert_eq!(p[base + i], p[dst + i], "{kind} {i}");
            }
            assert_eq!(p[channel + 2], first);
            assert_eq!(p[channel + dest], first + 1.);
            assert_eq!(p[slope + dest], 1.);
            if kind == 13 {
                for bank in [84, 109, 117] {
                    assert_eq!(p[bank + 2], p[bank + dest]);
                }
            }
            let after = render(&song, hz);
            let max = pcm
                .iter()
                .flatten()
                .zip(after.iter().flatten())
                .map(|(x, y)| (x - y).abs())
                .fold(0f32, f32::max);
            eprintln!(
                "kind {kind} {title} {hz} Hz {:.4} dB, peak PCM difference {max}",
                gain(&after, 0)
            );
            assert!(max < 1e-5);
            assert_eq!(render(&card::reopen(&song), hz), after);
            song.undo(song.stamp()).unwrap();
            assert_eq!(*song.document().manifest(), old);
            song.redo(song.stamp()).unwrap();
            assert_eq!(render(&song, hz), after);
            // A mono input reaches Mid and both L/R paths. Bypass only the source band.
            set(&mut song, &[(base, 0.)]);
            let single = render(&song, hz);
            assert!((gain(&single, 0) - gain(&after, 0)).abs() > 3.);
            if first == 3. {
                assert_eq!(gain(&single, 1), gain(&after, 1));
            } else {
                assert_eq!(gain(&single, 0), gain(&single, 1));
            }
        }
    }
}

#[test]
fn f1330_f1433_no_free_slot_and_stale_menu_cannot_replace_a_band() {
    for (kind, stride, hz) in [(0, 5, 300.), (13, 10, 800.)] {
        let ctx = editor::test_context();
        let mut song = session(kind);
        let menu = open(&ctx, &song, hz, 0.);
        set(
            &mut song,
            &(0..8).map(|i| (i * stride, 1.)).collect::<Vec<_>>(),
        );
        assert!(choose(&ctx, &song, &menu, "Split L / R").is_empty());
        let menu = open(&ctx, &song, hz, 0.);
        assert!(choose(&ctx, &song, &menu, "Split mid / side").is_empty());
    }
}

#[test]
fn f1330_f1433_menu_type_slope_channel_reset_and_enable() {
    for (kind, base, hz, channel, slope) in [(0, 10, 300., 50, 42), (13, 20, 800., 103, 95)] {
        let ctx = editor::test_context();
        let mut song = session(kind);
        if kind == 13 {
            set(
                &mut song,
                &[
                    (25, 1.),
                    (26, -44.),
                    (27, -9.),
                    (28, 11.),
                    (29, 166.),
                    (86, 1.),
                    (111, 1.),
                    (119, 10.),
                ],
            );
        }
        for (title, item, index, expected) in [
            ("Type", "Low cut", base + 1, 0.),
            ("Slope", "Brickwall", slope, 8.),
            ("Channel", "Right", channel, 4.),
        ] {
            let menu = open(&ctx, &song, hz, 0.);
            assert!(choose(&ctx, &song, &menu, title).is_empty());
            let choices = frame(&ctx, &song, vec![]).0;
            let edits = choose(&ctx, &song, &choices, item);
            song.apply(song.stamp(), &edits).unwrap();
            assert_eq!(params(&song)[index], expected);
            if kind == 13 {
                assert_eq!(params(&song)[25], 0.);
            }
        }
        set(&mut song, &[(base + 3, 6.), (base + 4, 3.)]);
        let before = song.document().manifest().clone();
        let menu = open(&ctx, &song, hz, 0.);
        let edits = choose(&ctx, &song, &menu, "Reset band");
        song.apply(song.stamp(), &edits).unwrap();
        assert_eq!(params(&song)[base + 1], 0.);
        assert_eq!(params(&song)[base + 2], hz);
        for index in [base + 3, base + 4, slope, channel] {
            assert_eq!(
                params(&song)[index].as_f64().unwrap() as f32,
                ndms_effects::builtin_parameters(kind).unwrap()[index].default
            );
        }
        if kind == 13 {
            for (index, value) in [
                (25, 0.),
                (26, -24.),
                (27, -6.),
                (28, 10.),
                (29, 120.),
                (86, 0.),
                (111, 0.),
                (119, 6.),
            ] {
                assert_eq!(params(&song)[index], value);
            }
        }
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), before);
        for (title, value) in [
            ("Bypass band", 0.),
            ("Enable band", 1.),
            ("Delete band", 0.),
        ] {
            let menu = open(&ctx, &song, hz, 0.);
            let edits = choose(&ctx, &song, &menu, title);
            song.apply(song.stamp(), &edits).unwrap();
            assert_eq!(params(&song)[base], value);
        }
    }
}
#[test]
fn f1433_mode_restores_range_direction_and_solo_is_independent() {
    let ctx = editor::test_context();
    let mut song = session(13);
    for (name, expected, range) in [("Lift", 2., 6.), ("Duck", 1., -6.)] {
        let menu = open(&ctx, &song, 800., 0.);
        assert!(choose(&ctx, &song, &menu, "Dynamics").is_empty());
        let choices = frame(&ctx, &song, vec![]).0;
        let edits = choose(&ctx, &song, &choices, name);
        song.apply(song.stamp(), &edits).unwrap();
        assert_eq!(params(&song)[25], expected);
        assert_eq!(params(&song)[27], range);
    }
    let menu = open(&ctx, &song, 800., 0.);
    let edits = choose(&ctx, &song, &menu, "Solo band");
    assert_eq!(changed(&edits, 82), 3.);
    song.apply(song.stamp(), &edits).unwrap();
    let menu = open(&ctx, &song, 800., 0.);
    assert_eq!(changed(&choose(&ctx, &song, &menu, "Solo band"), 82), 0.);
}

#[test]
fn f1433_range_whisker_opens_the_band_menu_and_alt_wheel_uses_signed_range() {
    let ctx = editor::test_context();
    let mut song = session(13);
    let initial = frame(&ctx, &song, vec![]).0;
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0., 20.),
        modifiers: ALT,
    };
    let edits = custom_frame(
        &ctx,
        &song,
        330.,
        vec![Event::PointerMoved(node(&initial, 800.)), wheel],
        ALT,
        Scope::Partial(&[]),
    )
    .1;
    assert_eq!(changed(&edits, 25), 2.);
    assert_eq!(changed(&edits, 27), 7.);
    song.apply(song.stamp(), &edits).unwrap();
    let menu = open(&ctx, &song, 800., 7.);
    assert_eq!(changed(&choose(&ctx, &song, &menu, "Solo band"), 82), 3.);
    song.undo(song.stamp()).unwrap();
    assert_eq!(render(&song, 800.), render(&session(13), 800.));
}

#[test]
fn f1330_f1433_mid_side_split_processes_anti_phase_audio_only_through_side() {
    for (kind, hz, base, other) in [(0, 300., 10, 0), (13, 800., 20, 40)] {
        let ctx = editor::test_context();
        let mut song = session(kind);
        set(&mut song, &[(base + 3, 6.)]);
        if kind == 13 {
            set(
                &mut song,
                &[(25, 1.), (26, -45.), (27, -12.), (28, 1.), (119, 0.)],
            );
        }
        let menu = open(&ctx, &song, hz, 6.);
        let edits = choose(&ctx, &song, &menu, "Split mid / side");
        song.apply(song.stamp(), &edits).unwrap();
        let both = render_side(&song, hz);
        let expected = if kind == 13 { -6. } else { 6. };
        assert!((gain(&both, 0) - expected).abs() < 0.1);
        set(&mut song, &[(base, 0.)]);
        assert_eq!(render_side(&song, hz), both);
        song.undo(song.stamp()).unwrap();
        set(&mut song, &[(other, 0.)]);
        let mid = render_side(&song, hz);
        eprintln!(
            "EQ {kind} opposite polarity {hz} Hz, side {:.4} dB / mid {:.4} dB",
            gain(&both, 0),
            gain(&mid, 0)
        );
        assert!(gain(&mid, 0).abs() < 0.1);
        for frame in both {
            assert!((frame[0] + frame[1]).abs() < 0.00001);
        }
    }
}
