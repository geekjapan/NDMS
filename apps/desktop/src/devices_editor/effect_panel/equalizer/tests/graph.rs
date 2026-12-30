// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::effect_panel::tests::{self as card, eq_pcm::*};

#[test]
fn f1330_f1433_selection_wheel_and_delete_are_undoable_and_scoped_to_the_plot() {
    for (kind, first, second, stride) in [(0, 100., 300., 5), (13, 120., 800., 10)] {
        let ctx = editor::test_context();
        let mut song = session(kind);
        let (initial, edits) = frame(&ctx, &song, card::key(egui::Key::Delete, Modifiers::NONE));
        assert!(edits.is_empty());
        let a = node(&initial, first);
        let b = node(&initial, second);
        drag(
            &ctx,
            &song,
            a - egui::vec2(5., 30.),
            b + egui::vec2(5., 10.),
        );
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., 10.),
            modifiers: Modifiers::NONE,
        };
        let edits = frame(&ctx, &song, vec![Event::PointerMoved(b), wheel]).1;
        assert_eq!(edits.len(), 2);
        for i in [stride + 4, 2 * stride + 4] {
            let q = ndms_effects::builtin_parameters(kind).unwrap()[i].default;
            assert!((changed(&edits, i) - f64::from(q) * 1.15).abs() < 1e-6);
        }
        song.apply(song.stamp(), &edits).unwrap();
        let after_q = song.document().manifest().clone();
        let edits = frame(&ctx, &song, card::key(egui::Key::Delete, Modifiers::NONE)).1;
        assert_eq!(edits.len(), 2);
        for i in [stride, 2 * stride] {
            assert_eq!(changed(&edits, i), 0.);
        }
        song.apply(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), after_q);
        song.redo(song.stamp()).unwrap();
        assert_eq!(params(&card::reopen(&song))[stride], 0.);
    }
}

/// `edit.delete` as it is bound, in Nota Eq8Views.cs 374 and DynamicEqCurve.cs 415.
#[test]
fn f2154_a_rebound_delete_key_removes_the_selected_bands() {
    for (kind, hz, stride) in [(0, 100., 5), (13, 120., 10)] {
        let ctx = editor::test_context();
        let prefs = serde_json::from_value(serde_json::json!({"shortcuts":{
            "edit.delete": egui::KeyboardShortcut::new(Modifiers::NONE, egui::Key::F9)
        }}));
        crate::settings::editor_keys::install(&ctx, &prefs.unwrap());
        let song = session(kind);
        let a = node(&frame(&ctx, &song, vec![]).0, hz);
        drag(
            &ctx,
            &song,
            a - egui::vec2(5., 30.),
            a + egui::vec2(5., 10.),
        );
        // The second key, Delete, stays as it was.
        let old = card::key(egui::Key::Backspace, Modifiers::NONE);
        assert!(frame(&ctx, &song, old).1.is_empty());
        let edits = frame(&ctx, &song, card::key(egui::Key::F9, Modifiers::NONE)).1;
        assert_eq!(edits.len(), 1);
        assert_eq!(changed(&edits, stride), 0.);
    }
}

#[test]
fn f1330_f1433_labels_focus_the_matching_field_and_replace_unicode_text() {
    for (kind, hz) in [(0, 300.), (13, 800.)] {
        let ctx = editor::test_context();
        let mut song = session(kind);
        let device = song
            .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        song.apply(
            song.stamp(),
            &[Command::SetEqBandLabel {
                device,
                band: 2,
                expected: String::new(),
                label: "存在感".into(),
            }],
        )
        .unwrap();
        let out = frame(&ctx, &song, vec![]).0;
        let tag = editor::text_position(&out.shapes, "3 存在感");
        assert!(plot(&out).contains(tag));
        assert!((tag.x - node(&out, hz).x).abs() < 1.);
        assert!(frame(&ctx, &song, click(tag)).1.is_empty());
        frame(&ctx, &song, vec![]);
        assert!(ctx.wants_keyboard_input());
        assert!(
            frame(&ctx, &song, card::key(egui::Key::Delete, Modifiers::NONE))
                .1
                .is_empty()
        );
        frame(&ctx, &song, vec![Event::Text("中域 α".into())]);
        let edits = frame(&ctx, &song, card::key(egui::Key::Enter, Modifiers::NONE)).1;
        assert!(
            matches!(&edits[..],[Command::SetEqBandLabel{band:2, label,..}] if label=="中域 α"),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        // Band text is loaded lazily from the saved bundle.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eq.nota");
        ndms_storage::save_as(song.document(), &path).unwrap();
        let after = ProjectSession::new(ndms_project::ProjectDocument::open(&path).unwrap());
        let id = after
            .device_id(after.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        assert_eq!(after.eq_band_labels(id).unwrap()[2], "中域 α");
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.eq_band_labels(device).unwrap()[2], "存在感");
    }
}

#[test]
fn f1330_scaled_gain_and_frequency_match_the_rendered_peak_and_reopen() {
    let ctx = editor::test_context();
    let mut song = session(0);
    set(
        &mut song,
        &[(5, 0.), (30, 0.), (13, 3.), (14, 2.), (56, 200.)],
    );
    let before = render(&song, 300.);
    assert!((gain(&before, 0) - 6.).abs() < 0.05);
    let out = frame(&ctx, &song, vec![]).0;
    let h = axis(&out).height();
    let start = node(&out, 300.) - egui::vec2(0., h / 6.);
    let end = node(&out, 1200.) - egui::vec2(0., h / 3.);
    let edits = drag(&ctx, &song, start, end);
    assert!((changed(&edits, 12) - 1200.).abs() < 0.01);
    assert!((changed(&edits, 13) - 6.).abs() < 0.001);
    song.apply(song.stamp(), &edits).unwrap();
    let after = render(&song, 1200.);
    eprintln!(
        "EQ8 200% peak 300 Hz {:.5} dB -> 1200 Hz {:.5} dB",
        gain(&before, 0),
        gain(&after, 0)
    );
    assert!((gain(&after, 0) - 12.).abs() < 0.05);
    assert!(gain(&render(&song, 300.), 0) < 3.);
    song.undo(song.stamp()).unwrap();
    assert_eq!(render(&song, 300.), before);
    song.redo(song.stamp()).unwrap();
    assert_eq!(render(&card::reopen(&song), 1200.), after);
    set(&mut song, &[(56, 0.)]);
    let start = node(&frame(&ctx, &song, vec![]).0, 1200.);
    assert!(drag(&ctx, &song, start, start - egui::vec2(0., 20.)).is_empty());
}

#[test]
fn f1433_live_spectrum_grab_replaces_an_inactive_dynamic_band_with_a_static_bell() {
    let ctx = editor::test_context();
    let mut song = session(13);
    set(
        &mut song,
        &[(41, 0.), (43, -3.), (45, 2.), (97, 5.), (105, 3.)],
    );
    let old = song.document().manifest().clone();
    let mut fx = Effect::prepare(&old["tracks"][0]["devices"][0], 48000, 128).unwrap();
    let observer = fx.enable_observation().unwrap();
    for block in 0..64 {
        let mut tone = std::array::from_fn::<_, 128, _>(|i| {
            [(std::f32::consts::TAU * i as f32 / 32.).sin() * 0.5; 2]
        });
        fx.process(
            &mut tone,
            ProcessContext {
                start_frame: block * 128,
                beat: 0.,
                bpm: 120.,
                playing: true,
                beats_per_bar: 4.,
                sidechain: None,
            },
        );
    }
    let mut scope = [0.; 1056];
    assert_eq!(observer.read_desktop_scope(&mut scope), scope.len());
    let draw = |events| {
        custom_frame(
            &ctx,
            &song,
            330.,
            events,
            Modifiers::NONE,
            Scope::Partial(&scope),
        )
    };
    let at = node(&draw(vec![]).0, 1650.) - egui::vec2(0., 32.);
    let edits = draw(click(at)).1;
    song.apply(song.stamp(), &edits).unwrap();
    let p = params(&song);
    for (i, v) in [
        (40, 1.),
        (41, 2.),
        (43, 0.),
        (44, 3.5),
        (45, 0.),
        (97, 0.),
        (105, 0.),
    ] {
        assert_eq!(p[i], v);
    }
    let hz = p[42].as_f64().unwrap();
    assert!((hz - 1500.).abs() < 45.);
    eprintln!("Dynamic EQ-8 captured {hz:.2} Hz from 1500 Hz");
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), old);
}

#[test]
fn f1433_dynamic_node_sets_frequency_gain_and_thresholded_audio() {
    let ctx = editor::test_context();
    let mut song = session(13);
    set(&mut song, &[(0, 0.), (70, 0.)]);
    let first = frame(&ctx, &song, vec![]).0;
    let edits = drag(
        &ctx,
        &song,
        node(&first, 800.),
        node(&first, 1200.) - egui::vec2(0., axis(&first).height() / 6.),
    );
    song.apply(song.stamp(), &edits).unwrap();
    let p = params(&song);
    assert!((p[22].as_f64().unwrap() - 1200.).abs() < 0.01);
    assert!((p[23].as_f64().unwrap() - 6.).abs() < 0.001);
    let bell = render(&song, 1200.);
    assert!((gain(&bell, 0) - 6.).abs() < 0.05);
    set(
        &mut song,
        &[(25, 1.), (26, -45.), (27, -12.), (28, 1.), (119, 0.)],
    );
    let duck = render(&song, 1200.);
    assert!((gain(&duck, 0) + 6.).abs() < 0.1);
    eprintln!(
        "Dynamic EQ-8 1200 Hz static {:.5}, duck {:.5} dB",
        gain(&bell, 0),
        gain(&duck, 0)
    );
    song.undo(song.stamp()).unwrap();
    assert_eq!(render(&song, 1200.), bell);
    song.redo(song.stamp()).unwrap();
    assert_eq!(render(&card::reopen(&song), 1200.), duck);
}

#[test]
fn f1330_f1433_split_labels_remain_separately_clickable() {
    for (kind, stride, hz) in [(0, 5, 300.), (13, 10, 800.)] {
        let ctx = editor::test_context();
        let mut song = session(kind);
        let device = song
            .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        let channel = if kind == 0 {
            EQ.channel
        } else {
            DYNAMIC.channel
        };
        set(
            &mut song,
            &[
                (0, 1.),
                (1, 2.),
                (2, hz),
                (3, 0.),
                (channel, 3.),
                (channel + 2, 4.),
            ],
        );
        for (band, label) in [(0, "Left"), (2, "Right")] {
            song.apply(
                song.stamp(),
                &[Command::SetEqBandLabel {
                    device,
                    band,
                    expected: String::new(),
                    label: label.into(),
                }],
            )
            .unwrap();
        }
        let out = frame(&ctx, &song, vec![]).0;
        let left = editor::text_position(&out.shapes, "1 Left");
        let right = editor::text_position(&out.shapes, "3 Right");
        assert!((left.y - right.y).abs() > 10.);
        for (at, b) in [(left, 0), (right, 2)] {
            assert!(frame(&ctx, &song, click(at)).1.is_empty());
            frame(&ctx, &song, vec![]);
            frame(&ctx, &song, vec![Event::Text("new".into())]);
            let edits = frame(&ctx, &song, card::key(egui::Key::Enter, Modifiers::NONE)).1;
            assert!(
                matches!(&edits[..],[Command::SetEqBandLabel{band,..}] if *band==b),
                "{edits:?}"
            );
        }
        let at = node(&out, hz);
        // From the left label, the next node press must reach the coincident right band.
        frame(&ctx, &song, click(left));
        let edits = drag(&ctx, &song, at, at - egui::vec2(0., 20.));
        assert!(changed(&edits, stride * 2 + 3) > 0.);
        let edits = drag(&ctx, &song, at, at - egui::vec2(0., 20.));
        assert!(changed(&edits, 3) > 0.);
        song.apply(song.stamp(), &edits).unwrap();
        assert_eq!(params(&song)[stride * 2 + 3], 0.);
    }
}

#[test]
fn f1330_f1433_band_cards_show_frequency_route_and_listen_in_two_rows() {
    for (kind, layout, hz) in [(0, EQ, 300.), (13, DYNAMIC, 800.)] {
        let ctx = editor::test_context();
        let mut song = session(kind);
        set(&mut song, &[(layout.channel + 2, 4.)]);
        let draw = |events| {
            custom_frame(
                &ctx,
                &song,
                716.,
                events,
                Modifiers::NONE,
                Scope::Partial(&[]),
            )
        };
        let (out, _) = draw(vec![]);
        let slot = editor::text_position(&out.shapes, &format!("3  {hz}"));
        let g = plot(&out);
        let routes: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|shape| editor::find_text_position(std::slice::from_ref(shape), "Right"))
            .collect();
        let &[legend, route] = routes.as_slice() else {
            panic!("missing legend or card {routes:?}")
        };
        assert!(g.contains(legend));
        let listen = editor::text_position(&out.shapes, "Listen");
        let label = editor::text_position(&out.shapes, "Band label");
        assert!(slot.y > g.bottom() && slot.y < route.y && route.y < listen.y);
        assert!(
            (slot.x - route.x).abs() < 1. && (listen.y - label.y).abs() < 5.,
            "{slot:?} {route:?} {listen:?} {label:?}"
        );
        assert!(listen.x < g.right() && label.x < listen.x);
        assert!(draw(click(slot)).1.is_empty());
        let edits = draw(click(listen)).1;
        assert_eq!(changed(&edits, layout.solo), 3.);
        song.apply(song.stamp(), &edits).unwrap();
        assert_eq!(params(&song)[layout.solo], 3.);
        song.undo(song.stamp()).unwrap();
    }
}

#[test]
fn f1330_f1433_wide_inspector_reads_meter_levels_and_auto_gain_or_lookahead() {
    for (kind, layout, control, count) in [(0, EQ, 58, 1040), (13, DYNAMIC, 135, 1056)] {
        let ctx = editor::test_context();
        let mut song = session(kind);
        set(
            &mut song,
            &[
                (layout.view, 2.),
                (control, 1.),
                (layout.stride * 2 + 3, 6.),
            ],
        );
        let mut effect = Effect::prepare(
            &song.document().manifest()["tracks"][0]["devices"][0],
            48000,
            128,
        )
        .unwrap();
        let observer = effect.enable_observation().unwrap();
        for block in 0..80 {
            let mut tone = std::array::from_fn::<_, 128, _>(|i| {
                [(std::f32::consts::TAU * i as f32 / 32.).sin() * 0.25; 2]
            });
            effect.process(
                &mut tone,
                ProcessContext {
                    start_frame: block * 128,
                    beat: 0.,
                    bpm: 120.,
                    playing: true,
                    beats_per_bar: 4.,
                    sidechain: None,
                },
            );
        }
        let mut scope = [0.; 1056];
        assert_eq!(observer.read_desktop_scope(&mut scope), count);
        let input = scope[layout.scope.input_db];
        let output = scope[layout.scope.output_db];
        assert!((input + 12.0412).abs() < 0.01 && output.is_finite());
        let detail = if kind == 0 {
            assert!(scope[2] < 0.);
            format!("Auto {:+.1} dB", scope[2])
        } else {
            assert_eq!(scope[23], 144.);
            "144 samples".to_owned()
        };
        let text = format!("In {input:.1} / Out {output:.1} dBFS · {detail}");
        let (out, edits) = custom_frame(
            &ctx,
            &song,
            900.,
            vec![],
            Modifiers::NONE,
            Scope::Observer(&observer),
        );
        assert!(edits.is_empty());
        eprintln!("EQ {kind} meter {text}");
        assert!(editor::text_position(&out.shapes, &text).x > plot(&out).right());
    }
}

/// EqGraph.cs: Shift slows a node drag, and Shift+click joins bands that then move together.
#[test]
fn f2154_shift_click_selects_eq_bands_and_shift_drag_moves_them_finely() {
    let ctx = editor::test_context();
    let song = session(0);
    let run = |events, modifiers| {
        custom_frame(&ctx, &song, 620.0, events, modifiers, Scope::Partial(&[]))
    };
    let (initial, _) = run(vec![], Modifiers::NONE);
    let (first, second) = (node(&initial, 100.0), node(&initial, 300.0));
    let drag = |from: Pos2, by: egui::Vec2, modifiers| {
        for events in [
            vec![
                Event::PointerMoved(from),
                modified_button(from, true, modifiers),
            ],
            vec![Event::PointerMoved(from + by)],
        ] {
            assert!(run(events, modifiers).1.is_empty());
        }
        let edits = run(
            vec![modified_button(from + by, false, modifiers)],
            modifiers,
        )
        .1;
        run(vec![], Modifiers::NONE);
        edits
    };
    let up = egui::vec2(0.0, -20.0);
    let whole = changed(&drag(second, up, Modifiers::NONE), 13);
    let fine = changed(&drag(second, up, Modifiers::SHIFT), 13);
    assert!((fine - whole * 0.15).abs() < 0.02, "{fine} {whole}");

    assert!(drag(first, egui::Vec2::ZERO, Modifiers::NONE).is_empty());
    assert!(drag(second, egui::Vec2::ZERO, Modifiers::SHIFT).is_empty());
    let both = drag(second, up, Modifiers::NONE);
    assert!((changed(&both, 13) - whole).abs() < 1e-6);
    assert!((changed(&both, 8) - whole).abs() < 1e-6);
}
