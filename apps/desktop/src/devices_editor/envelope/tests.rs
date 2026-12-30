// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{CentralPanel, Context, Event, FullOutput, Modifiers, PointerButton, RawInput};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;

use super::super::parameters::parameters;
use super::*;

fn session(kind: u32) -> ProjectSession {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(session.stamp(), &[Command::CreateInstrumentTrack { kind }])
        .unwrap();
    session
}

fn instrument(session: &ProjectSession) -> &serde_json::Value {
    &session.document().manifest()["tracks"][0]["instrument"]
}

fn parameter_index(kind: i32, id: &str) -> usize {
    ndms_instruments::REGISTRATIONS
        .iter()
        .find(|reg| reg.kind == kind)
        .unwrap()
        .parameters
        .iter()
        .position(|param| param.id == id)
        .unwrap()
}

fn frame(
    ctx: &Context,
    session: &ProjectSession,
    events: Vec<Event>,
    scope: &[f32],
) -> (FullOutput, Vec<Command>) {
    let mut commands = Vec::new();
    let track = session.track_id(0).unwrap();
    let value = instrument(session);
    let card = Card {
        id: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
        stage: DeviceKind::Instrument,
        slot: 0,
        value,
    };
    let values = ndms_instruments::read_parameter_values(session.document(), value)
        .map_err(|reason| reason.to_string());
    let params = parameters(card.stage, value, Some(&values)).unwrap();
    let time = ctx.input(|input| input.time) + 0.1;
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(480.0, 600.0))),
        time: Some(time),
        events,
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| {
        commands.clear();
        CentralPanel::default().show(ctx, |ui| {
            let tracks = super::super::array(&session.document().manifest()["tracks"]);
            let chain = Chain {
                session,
                track,
                tracks,
                node: &tracks[0],
                len: 1,
                language: crate::settings::Language::English,
            };
            show(ui, card, chain, &params, &mut commands, scope)
        });
    });
    (output, commands)
}

fn primary(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn circles(output: &FullOutput, radius: f32) -> Vec<Pos2> {
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Circle(circle) if circle.radius == radius => Some(circle.center),
            _ => None,
        })
        .collect()
}

fn option(pos: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        primary(pos, true),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::ALT,
        },
    ]
}

fn key(key: egui::Key, modifiers: Modifiers) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        })
        .to_vec()
}

#[test]
fn f2014_envelope_accepts_sustain_db_and_skips_locked_release() {
    use egui::Key;
    for kind in [0, 13] {
        let ctx = crate::devices_editor::tests::test_context();
        let song = session(kind);
        let render = |events| frame(&ctx, &song, events, &[]);
        let first = render(vec![]).0;
        let hold = circles(&first, 3.5)[1] + egui::vec2(16., 0.);
        if kind == 13 {
            let release = circles(&first, 2.)[0];
            assert!(render(option(release)).1.is_empty());
            render(vec![]);
            assert!(!ctx.wants_keyboard_input());
        }
        assert!(render(option(hold)).1.is_empty());
        render(vec![]);
        assert!(ctx.wants_keyboard_input());
        let (id, text, expected) = if kind == 0 {
            ("sustain", "−6 dB", 10f64.powf(-6. / 20.))
        } else {
            // The next envelope follows sustain when release shares decay.
            assert!(render(key(Key::Tab, Modifiers::NONE)).1.is_empty());
            render(vec![]);
            ("aattack", "100 ms", 0.5)
        };
        render(vec![Event::Text(text.into())]);
        let edits = render(key(Key::Enter, Modifiers::NONE)).1;
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter {index, value, ..}]
            if *index == parameter_index(kind as i32,id) && (*value - expected).abs()<1e-6),
            "{kind} {edits:?}"
        );
    }
}

#[test]
fn f2014_envelope_types_point_and_segment_values_and_walks_stages() {
    use egui::Key;
    let ctx = crate::devices_editor::tests::test_context();
    let mut song = session(6);
    let before = song.document().clone();
    let render = |song: &ProjectSession, events| frame(&ctx, song, events, &[]);
    let handles = circles(&render(&song, vec![]).0, 3.5);
    assert!(render(&song, option(handles[0])).1.is_empty());
    let type_field = |song: &mut ProjectSession, text: &str, id: &str, expected: f64, end, mods| {
        render(song, vec![]);
        assert!(ctx.wants_keyboard_input(), "{id}");
        assert!(
            render(song, vec![Event::Text(text.to_owned())])
                .1
                .is_empty()
        );
        let commands = render(song, key(end, mods)).1;
        assert!(
            matches!(&commands[..], [Command::SetDeviceParameter { index, value, .. }]
            if *index == parameter_index(6, id) && (*value - expected).abs() < 1e-6),
            "{id}: {commands:?}"
        );
        song.apply(song.stamp(), &commands).unwrap();
    };
    for (text, id, expected, key) in [
        ("250 ms", "attack", 250f64.ln() / 2000f64.ln(), Key::Tab),
        ("1 s", "decay", 500f64.ln() / 2000f64.ln(), Key::Tab),
        ("37%", "sustain", 0.37, Key::Tab),
        ("500 ms", "release", 250f64.ln() / 2500f64.ln(), Key::Enter),
    ] {
        type_field(&mut song, text, id, expected, key, Modifiers::NONE);
    }
    let handles = circles(&render(&song, vec![]).0, 3.5);
    let segment = handles[1] + egui::vec2(15.0, 0.0);
    assert!(render(&song, option(segment)).1.is_empty());
    type_field(
        &mut song,
        "63 %",
        "sustain",
        0.63,
        Key::Tab,
        Modifiers::SHIFT,
    );
    type_field(
        &mut song,
        "0.2 s",
        "decay",
        100f64.ln() / 2000f64.ln(),
        Key::Enter,
        Modifiers::NONE,
    );
    let after = song.document().clone();
    for _ in 0..6 {
        song.undo(song.stamp()).unwrap();
    }
    assert_eq!(song.document().manifest(), before.manifest());
    for _ in 0..6 {
        song.redo(song.stamp()).unwrap();
    }
    assert_eq!(song.document().manifest(), after.manifest());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("envelope.nota");
    ndms_storage::save_as(song.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let values = |session: &ProjectSession| {
        ndms_instruments::read_parameter_values(session.document(), instrument(session)).unwrap()
    };
    assert_eq!(values(&reopened), values(&song));
}

#[test]
fn all_pinned_instruments_draw_envelope_handles() {
    for (kind, handles) in [
        (0, 3),
        (1, 3),
        (2, 3),
        (5, 6),
        (6, 6),
        (7, 6),
        (9, 3),
        (13, 4),
        (14, 6),
        (15, 6),
        (17, 3),
        (18, 9),
    ] {
        let session = session(kind);
        let (output, commands) = frame(&Context::default(), &session, Vec::new(), &[]);
        assert_eq!(circles(&output, 3.5).len(), handles, "kind {kind}");
        assert!(commands.is_empty());
    }
    // The alternate banks must resolve the pinned IDs independently of the default selector.
    for (kind, selection, attacks) in [
        (9, 1, &["batk"][..]),
        (9, 2, &["catk"][..]),
        (9, 3, &["datk"][..]),
        (18, 1, &["lo.b.fenva", "lo.b.aenva", "lo.b.menva"][..]),
        (18, 2, &["up.a.fenva", "up.a.aenva", "up.a.menva"][..]),
        (18, 3, &["up.b.fenva", "up.b.aenva", "up.b.menva"][..]),
    ] {
        let session = session(kind as u32);
        let value = instrument(&session);
        let values = ndms_instruments::read_parameter_values(session.document(), value)
            .map_err(|reason| reason.to_string());
        let params = parameters(DeviceKind::Instrument, value, Some(&values)).unwrap();
        let reg = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|reg| reg.kind == kind)
            .unwrap();
        let actual = specs(kind, selection)
            .into_iter()
            .map(|spec| {
                Envelope::bind(spec, kind, selection, reg.parameters, &params)
                    .unwrap()
                    .indices[0]
            })
            .collect::<Vec<_>>();
        let expected = attacks
            .iter()
            .map(|id| parameter_index(kind, id))
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }
}

#[test]
fn linked_breakpoint_gesture_commits_once_and_undo_restores_both_parameters() {
    let ctx = Context::default();
    let mut session = session(6);
    let index_d = parameter_index(6, "decay");
    let index_s = parameter_index(6, "sustain");
    let read = |session: &ProjectSession| {
        ndms_instruments::read_parameter_values(session.document(), instrument(session)).unwrap()
    };
    let original = read(&session);
    let (output, _) = frame(&ctx, &session, Vec::new(), &[]);
    let start = circles(&output, 3.5)[1];
    let end = start + egui::vec2(20.0, 18.0);
    frame(&ctx, &session, vec![Event::PointerMoved(start)], &[]);
    let (_, pressed) = frame(&ctx, &session, vec![primary(start, true)], &[]);
    let (preview, pending) = frame(&ctx, &session, vec![Event::PointerMoved(end)], &[]);
    assert!(pressed.is_empty());
    assert!(pending.is_empty());
    let moved = circles(&preview, 3.5)[1];
    assert!((moved.x - end.x).abs() < 0.1);
    assert!((moved.y - end.y).abs() < 0.1);

    let (_, commands) = frame(&ctx, &session, vec![primary(end, false)], &[]);
    assert_eq!(commands.len(), 2);
    session.apply(session.stamp(), &commands).unwrap();
    let changed = read(&session);
    assert!(changed[index_d] > original[index_d]);
    assert!((changed[index_s] - (original[index_s] - 18.0 / 68.0)).abs() < 1e-6);
    for (i, (&old, &new)) in original.iter().zip(&changed).enumerate() {
        if i != index_d && i != index_s {
            assert_eq!(old, new);
        }
    }
    let (_, following) = frame(&ctx, &session, Vec::new(), &[]);
    assert!(following.is_empty());
    session.undo(session.stamp()).unwrap();
    assert_eq!(read(&session), original);
}

#[test]
fn curve_drag_targets_the_decay_bend_and_scope_draws_a_sustain_dot() {
    let ctx = Context::default();
    let mut session = session(6);
    let (output, _) = frame(&ctx, &session, Vec::new(), &[2.0, 0.0, 4.0, 0.0]);
    let active = circles(&output, 3.2);
    assert_eq!(active.len(), 1);
    let decay = circles(&output, 3.5)[1];
    assert!(active[0].x > decay.x);
    assert_eq!(active[0].y, decay.y);
    let (output, _) = frame(&ctx, &session, Vec::new(), &[2.0]);
    assert!(circles(&output, 3.2).is_empty());

    let start = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Path(path) if path.closed && path.points.len() == 4 => {
                Some(path.points[0] + egui::vec2(0.0, 3.5))
            }
            _ => None,
        })
        .expect("decay diamond");
    let end = start - egui::vec2(0.0, 24.0);
    frame(&ctx, &session, vec![Event::PointerMoved(start)], &[]);
    frame(&ctx, &session, vec![primary(start, true)], &[]);
    frame(&ctx, &session, vec![Event::PointerMoved(end)], &[]);
    let (_, commands) = frame(&ctx, &session, vec![primary(end, false)], &[]);
    let index = parameter_index(6, "dcurve");
    assert!(
        matches!(&commands[..], [Command::SetDeviceParameter { index: actual, .. }] if *actual == index)
    );
    session.apply(session.stamp(), &commands).unwrap();
    let values =
        ndms_instruments::read_parameter_values(session.document(), instrument(&session)).unwrap();
    assert!((values[index] - 0.65).abs() < 1e-6);
}

#[test]
fn the_graph_names_its_levels_and_shows_the_value_under_a_drag() {
    // VoltEnv.cs:373-380 and 436-460.
    let ctx = crate::devices_editor::tests::test_context();
    let session = session(6);
    let texts = |output: &FullOutput| -> Vec<(String, Pos2)> {
        (output.shapes.iter())
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) => {
                    let center = text.pos + text.galley.size() * 0.5;
                    Some((text.galley.text().to_owned(), center))
                }
                _ => None,
            })
            .collect()
    };
    let (idle, _) = frame(&ctx, &session, Vec::new(), &[]);
    let points = circles(&idle, 3.5);
    let (top, bottom) = (points[0].y, points[2].y);
    for level in [25.0, 50.0, 75.0] {
        let shown = texts(&idle);
        let label = shown.iter().find(|(text, _)| *text == format!("{level}%"));
        let (_, at) = label.unwrap_or_else(|| panic!("{level}: {shown:?}"));
        assert!(at.x < points[0].x);
        assert!((at.y - (bottom - (bottom - top) * level / 100.0)).abs() < 1.0);
    }
    assert!(circles(&idle, 8.0).is_empty());

    let diamonds = |output: &FullOutput| -> Vec<Pos2> {
        (output.shapes.iter())
            .filter_map(|shape| match &shape.shape {
                Shape::Path(path) if path.closed && path.points.len() == 4 => {
                    Some(path.points[0].lerp(path.points[2], 0.5))
                }
                _ => None,
            })
            .collect()
    };
    // Volt draws a second envelope after this one.
    let bends = diamonds(&idle);
    assert_eq!(bends.len(), 4);
    let sign = |text: &str, up: bool| text.contains(if up { '+' } else { '−' });
    for (from, letter, halo) in [
        (points[0], "A ", true),
        (points[1], "D ", true),
        (points[2], "R ", true),
        (bends[0], "D curve ", false),
        (bends[1], "R curve ", false),
    ] {
        for up in [true, false] {
            let to = from + egui::vec2(-4.0, if up { -9.0 } else { 9.0 });
            frame(&ctx, &session, vec![Event::PointerMoved(from)], &[]);
            frame(&ctx, &session, vec![primary(from, true)], &[]);
            let (held, _) = frame(&ctx, &session, vec![Event::PointerMoved(to)], &[]);
            let shown = texts(&held);
            let tip = shown.iter().filter(|(text, _)| {
                text.strip_prefix(letter)
                    .is_some_and(|rest| !rest.contains("curve") && !rest.contains('·'))
            });
            let tip: Vec<_> = tip.collect();
            assert_eq!(tip.len(), 1, "{letter}: {shown:?}");
            let value = &tip[0].0[letter.len()..];
            if halo {
                assert!(value.ends_with("ms") || value.ends_with('s'), "{value}");
            } else {
                assert!(sign(value, up), "{value}");
            }
            assert_eq!(circles(&held, 8.0).len(), usize::from(halo), "{letter}");
            frame(&ctx, &session, vec![Event::PointerMoved(from)], &[]);
            let (_, commands) = frame(&ctx, &session, vec![primary(from, false)], &[]);
            assert!(commands.is_empty(), "{letter}: {commands:?}");
        }
    }
    let (idle, _) = frame(&ctx, &session, Vec::new(), &[]);
    assert!(circles(&idle, 8.0).is_empty());
}

#[test]
fn volt_bass_and_monolith_draw_live_voice_positions_from_synthesized_audio() {
    use ndms_engine::{LiveMidiEvent, Renderer};
    use ndms_midi::{MidiEvent, MidiEventKind};

    let near = |actual: f32, expected: f32| {
        assert!((actual - expected).abs() < 0.03, "{actual} != {expected}");
    };
    for (kind, max_attack, minimum_decay, [first, second]) in [
        (6, 2.0_f64, 0.002_f64, ["", "f"]),
        (7, 2.0_f64, 0.002_f64, ["", "f"]),
        (13, 10.0, 0.004, ["f", "a"]),
    ] {
        let mut session = session(kind as u32);
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let mut commands = Vec::new();
        for (prefix, attack, sustain) in [(first, 0.020_f64, 0.25), (second, 0.040_f64, 0.75)] {
            for (id, value) in [
                ("attack", (attack / 0.001).ln() / (max_attack / 0.001).ln()),
                ("decay", 0.0),
                ("sustain", sustain),
                ("envexp", 1.0),
            ] {
                commands.push(Command::SetDeviceParameter {
                    device,
                    index: parameter_index(kind, &format!("{prefix}{id}")),
                    value,
                });
            }
            if kind != 13 {
                commands.push(Command::SetDeviceParameter {
                    device,
                    index: parameter_index(kind, &format!("{prefix}release")),
                    value: 2.0_f64.ln() / 2500.0_f64.ln(),
                });
            }
        }
        if kind == 13 {
            commands.push(Command::SetDeviceParameter {
                device,
                index: parameter_index(kind, "decayon"),
                value: 0.0,
            });
        }
        session.apply(session.stamp(), &commands).unwrap();
        let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
        let reader = renderer.observe_instruments().unwrap().unwrap();
        let ctx = Context::default();
        let draw = || {
            let mut scope = [0.0; 8];
            let n = reader.scope(0, &mut scope);
            assert_eq!(n, if kind == 7 { 6 } else { 4 });
            let (output, commands) = frame(&ctx, &session, Vec::new(), &scope[..n]);
            assert!(commands.is_empty());
            output
        };
        let queue = |renderer: &mut Renderer, kind| {
            renderer
                .queue_live_midi(&[LiveMidiEvent::new(MidiEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind,
                })])
                .unwrap();
        };
        let idle = draw();
        assert!(circles(&idle, 3.2).is_empty());
        let handles = circles(&idle, 3.5);
        let attacks = [handles[0], handles[if kind != 13 { 3 } else { 2 }]];
        let decays = [handles[1], handles[if kind != 13 { 4 } else { 3 }]];
        let releases = if kind != 13 {
            [handles[2], handles[5]]
        } else {
            circles(&idle, 2.0).try_into().unwrap()
        };
        // The common time scale clamps these contours' span to 50 ms.
        assert!(0.040 + minimum_decay + 0.004 < 0.050);
        // BassInstrumentCard.cs:472-473 puts its pair side by side, as Volt does.
        // The curve starts 29 px in, right of the level names (VoltEnv.cs:58 and 196).
        let (plot_width, origins) = if kind == 13 {
            (427.0, [37.0; 2])
        } else {
            (191.0, [37.0, 273.0])
        };
        let pixels_per_second = plot_width * 0.82 / 0.050;
        for ((attack_node, time), x) in attacks.into_iter().zip([0.020, 0.040]).zip(origins) {
            near(attack_node.x, x + time * pixels_per_second);
        }

        queue(
            &mut renderer,
            MidiEventKind::NoteOn {
                note_id: 1,
                pitch: 57,
                velocity: 0.9,
            },
        );
        let mut output = [[0.0; 2]; 192];
        for block in [1, 2] {
            renderer.process_live_preview(&mut output, None);
            assert!(output.iter().flatten().any(|sample| sample.abs() > 1e-6));
            let dots = circles(&draw(), 3.2);
            assert_eq!(dots.len(), 2);
            for (((dot, peak), time), x) in dots
                .into_iter()
                .zip(attacks)
                .zip([0.020, 0.040])
                .zip(origins)
            {
                let progress = (0.004 * block as f32) / time;
                near(dot.x, x + time * pixels_per_second * progress);
                near(dot.y, peak.y + 68.0 * (1.0 - progress).powf(3.4));
            }
        }
        for _ in 0..16 {
            renderer.process_live_preview(&mut output, None);
        }
        let held = circles(&draw(), 3.2);
        assert_eq!(held.len(), 2);
        for (dot, node) in held.into_iter().zip(decays) {
            near(dot.x, node.x + plot_width * 0.09);
            near(dot.y, node.y);
        }

        queue(
            &mut renderer,
            MidiEventKind::NoteOff {
                note_id: 1,
                pitch: 57,
                velocity: 0,
            },
        );
        renderer.process_live_preview(&mut output[..24], None);
        let dots = circles(&draw(), 3.2);
        assert_eq!(dots.len(), 2);
        for ((dot, end), sustain) in dots.into_iter().zip(releases).zip([0.25, 0.75]) {
            let remaining = 1.0 - 0.0005 / (0.004 * sustain);
            near(dot.x, end.x - 0.004 * pixels_per_second * remaining);
            near(dot.y, end.y - 68.0 * sustain * remaining.powf(3.4));
        }
        renderer.process_live_preview(&mut output, None);
        assert!(circles(&draw(), 3.2).is_empty());
        assert!(output.last().unwrap().iter().all(|sample| *sample == 0.0));
    }
}

#[test]
fn f2014_envelope_resets_a_whole_decay_segment_in_one_edit() {
    let ctx = crate::devices_editor::tests::test_context();
    let mut song = session(6);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let edits = [("decay", 0.8), ("sustain", 0.2)].map(|(id, value)| Command::SetDeviceParameter {
        device,
        index: parameter_index(6, id),
        value,
    });
    song.apply(song.stamp(), &edits).unwrap();
    let modified = song.document().manifest().clone();
    let nodes = circles(&frame(&ctx, &song, vec![], &[]).0, 3.5);
    let at = nodes[0].lerp(nodes[1], 0.3);
    let click = || {
        vec![
            Event::PointerMoved(at),
            primary(at, true),
            primary(at, false),
        ]
    };
    assert!(frame(&ctx, &song, click(), &[]).1.is_empty());
    let edits = frame(&ctx, &song, click(), &[]).1;
    assert_eq!(edits.len(), 2);
    song.apply(song.stamp(), &edits).unwrap();
    let read = |doc: &ProjectDocument| {
        ndms_instruments::read_parameter_values(doc, &doc.manifest()["tracks"][0]["instrument"])
            .unwrap()
    };
    assert_eq!(read(song.document()), read(session(6).document()));
    let reset = song.document().manifest().clone();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), modified);
    song.redo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), reset);
}

#[test]
fn f1121_curve_chips_edit_only_the_matching_envelope_and_survive_reload() {
    for (kind, ids) in [
        (1, &["envexp"][..]),
        (2, &["noiseenvexp"]),
        (5, &["envexp", "env2exp"]),
        (6, &["envexp", "fenvexp"]),
        (7, &["envexp", "fenvexp"]),
        (9, &["denvexp"]),
        (13, &["fenvexp", "aenvexp"]),
        (14, &["fenvexp", "aenvexp"]),
        (15, &["fenvexp", "aenvexp"]),
        (17, &["envexp"]),
        (18, &["lo.a.fenvexp", "lo.a.aenvexp", "lo.a.menvexp"]),
    ] {
        let mut song = session(kind as u32);
        let ctx = crate::devices_editor::tests::test_context();
        let values = |s: &ProjectSession| {
            ndms_instruments::read_parameter_values(s.document(), instrument(s)).unwrap()
        };
        let before = values(&song);
        let mut expected = before.clone();
        for (bank, id) in ids.iter().enumerate() {
            let index = parameter_index(kind, id);
            let (label, target) = if expected[index] >= 0.5 {
                ("Lin", 0.)
            } else {
                ("Exp", 1.)
            };
            let (output, _) = frame(&ctx, &song, vec![], &[]);
            let position = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == label => {
                        Some(t.pos + t.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .nth(bank)
                .unwrap_or_else(|| panic!("missing {label} on {kind} {id}"));
            let click = |pressed| vec![Event::PointerMoved(position), primary(position, pressed)];
            assert!(frame(&ctx, &song, click(true), &[]).1.is_empty());
            let commands = frame(&ctx, &song, click(false), &[]).1;
            assert!(
                matches!(commands.as_slice(),[Command::SetDeviceParameter{ index:i,value,.. }] if *i==index && *value==target),
                "{kind} {id} {commands:?}"
            );
            song.apply(song.stamp(), &commands).unwrap();
            expected[index] = target as f32;
            assert_eq!(values(&song), expected);
        }
        for _ in ids {
            song.undo(song.stamp()).unwrap();
        }
        assert_eq!(values(&song), before);
        for _ in ids {
            song.redo(song.stamp()).unwrap();
        }
        assert_eq!(values(&song), expected);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("curves.nota");
        ndms_storage::save_as(song.document(), &path).unwrap();
        let restored = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert_eq!(values(&restored), expected);
    }
}

#[test]
fn f1121_segment_bar_spans_the_stages_and_lights_the_held_zone() {
    let ctx = Context::default();
    let song = session(2);
    let segments = |out: &FullOutput| {
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Rect(r) if r.rect.height() == 9. => Some((r.rect, r.fill)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let (idle, _) = frame(&ctx, &song, vec![], &[]);
    let bars = segments(&idle);
    assert_eq!(bars.len(), 4);
    let handles = circles(&idle, 3.5);
    for (i, x) in [(0, handles[0].x), (1, handles[1].x), (3, handles[2].x)] {
        assert!((bars[i].0.right() + 0.5 - x).abs() < 0.01);
    }
    // The stages share the width right of the level names (VoltEnv.cs:58,196).
    assert!((bars[2].0.width() + 1. - 427. * 0.18).abs() < 0.01);
    let (hover, _) = frame(
        &ctx,
        &song,
        vec![Event::PointerMoved(bars[2].0.center())],
        &[],
    );
    let lit = segments(&hover);
    assert_ne!(lit[2].1, bars[2].1);
    for i in [0, 1, 3] {
        assert_eq!(lit[i], bars[i]);
    }
    assert!(hover.shapes.iter().any(|s|matches!(&s.shape,Shape::Text(t) if t.galley.text().ends_with('%') && !t.galley.text().contains('·'))));
}

fn initial_envelopes(kind: i32) -> Vec<Spec> {
    let selection = if kind == 9 { 3 } else { 0 };
    specs(kind, selection)
}

fn playable_session(kind: i32) -> ProjectSession {
    use ndms_project::PreparedAudio;
    use ndms_session::{PreparedSampleTarget, SampleInstrumentKind};
    let mut song = session(kind as u32);
    let track = song.track_id(0).unwrap();
    if matches!(kind, 1 | 17) {
        let audio = ndms_media::Audio {
            sample_rate: 48000,
            frames: (0..4800)
                .map(|i| [((i % 64) as f32 - 32.) * 0.01; 2])
                .collect(),
        };
        let sample = PreparedAudio::stage(std::sync::Arc::new(audio), 1).unwrap();
        if kind == 1 {
            song.assign_prepared_sample(
                song.stamp(),
                PreparedSampleTarget::Instrument {
                    track,
                    kind: SampleInstrumentKind::Sampler,
                },
                sample,
                60,
                "Sample 1",
            )
            .unwrap();
        } else {
            let (preview, _) = song
                .preview_mosaic_program(
                    song.stamp(),
                    Some(track),
                    "Pulse",
                    "mosaic 1\nfile bundleSample:0\ngroup\nzone f=0 root=60 klo=0 khi=127\n",
                    vec![sample],
                    &[],
                )
                .unwrap();
            song.commit_preview(preview).unwrap();
        }
    }
    let device = song.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let mut commands = Vec::new();
    for spec in initial_envelopes(kind) {
        let bank = if kind == 18 { "lo.a." } else { "" };
        let index = parameter_index(kind, &format!("{bank}{}{}", spec.prefix, spec.ids[0]));
        commands.push(Command::SetDeviceParameter {
            device,
            index,
            value: 0.5,
        });
    }
    if kind == 2 {
        commands.push(Command::SetDeviceParameter {
            device,
            index: parameter_index(2, "noisevol"),
            value: 0.75,
        });
    }
    song.apply(song.stamp(), &commands).unwrap();
    song
}

#[test]
fn f1121_live_cards_follow_rendered_notes_then_stop_and_reopen_idle() {
    use crate::devices_editor::{
        DeviceEditor,
        tests::{find_text_position, frame_with_events_at_height, test_context, text_position},
    };
    use ndms_engine::{LiveMidiEvent, Renderer};
    use ndms_midi::{MidiEvent, MidiEventKind};
    for kind in [2, 9, 14, 5, 6, 7, 13, 15, 18, 1, 17] {
        let song = playable_session(kind);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.nota");
        ndms_storage::save_as(song.document(), &path).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let ctx = test_context();
        for session in [&song, &reopened] {
            let track = session.track_id(0).unwrap();
            let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
            let stamp = session.stamp();
            let mut renderer = Renderer::prepare(session.document(), 48000).unwrap();
            let mut editor = DeviceEditor {
                selected: Some(device),
                device_meters: crate::playback::DeviceMeters::observe(
                    &mut renderer,
                    ndms_realtime::GraphStamp {
                        generation: stamp.generation,
                        revision: stamp.revision,
                    },
                )
                .unwrap(),
                ..Default::default()
            };
            let mut draw = |events| {
                let (out, commands) =
                    frame_with_events_at_height(&ctx, &mut editor, session, track, events, 3000.);
                assert!(commands.is_empty(), "{kind} {commands:?}");
                out
            };
            let mut initial = draw(vec![]);
            // A sample's waveform arrives from a worker and moves the rows below it.
            while find_text_position(&initial.shapes, "Loading waveform…").is_some() {
                std::thread::yield_now();
                initial = draw(vec![]);
            }
            if matches!(kind, 1 | 5 | 6 | 7 | 9 | 14 | 15) {
                // BassInstrumentCard.cs:44 has the pages Signal and Mod, and no Env.
                let page = if kind == 7 { "Mod" } else { "Env" };
                let pos = text_position(&initial.shapes, page);
                draw(vec![
                    Event::PointerMoved(pos),
                    primary(pos, true),
                    primary(pos, false),
                ]);
            }
            let idle = draw(vec![]);
            text_position(&idle.shapes, "Exp");
            assert!(circles(&idle, 3.2).is_empty(), "idle {kind}");
            renderer
                .queue_live_midi(&[LiveMidiEvent::new(MidiEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind: MidiEventKind::NoteOn {
                        note_id: 1,
                        pitch: 60,
                        velocity: 0.85,
                    },
                })])
                .unwrap();
            let mut output = [[0.; 2]; 128];
            let mut last = Vec::<Pos2>::new();
            for block in 0..=1 {
                renderer.process_live_preview(&mut output, None);
                let live = draw(vec![]);
                let dots = circles(&live, 3.2);
                assert_eq!(
                    dots.len(),
                    initial_envelopes(kind).len(),
                    "kind {kind} block {block}"
                );
                assert!(
                    live.viewport_output[&egui::ViewportId::ROOT].repaint_delay
                        <= std::time::Duration::from_millis(32)
                );
                if block == 1 {
                    assert!(
                        output.iter().flatten().any(|v| v.abs() > 1e-7),
                        "silent {kind}"
                    );
                    assert!(
                        dots.iter()
                            .zip(&last)
                            .all(|(now, old)| now.x > old.x && now.y < old.y),
                        "{kind} {last:?} → {dots:?}"
                    );
                }
                last = dots;
            }
            renderer.stop_with_session_changes(0, |_| {});
            assert!(circles(&draw(vec![]), 3.2).is_empty(), "stopped {kind}");
            assert_eq!(session.stamp(), stamp);
        }
    }
}

#[test]
fn f1121_selectors_follow_the_requested_scope_and_edit_its_release_diamond() {
    use crate::devices_editor::tests::{test_context, text_position};
    for (kind, initial, selected, position, id) in [
        (9, "D", "A", 32, "arcurve"),
        (9, "D", "B", 34, "brcurve"),
        (9, "D", "C", 36, "crcurve"),
        (9, "D", "D", 38, "drcurve"),
        (18, "Lower A", "Lower B", 26, "lo.b.fenvrcurve"),
        (18, "Lower A", "Upper A", 32, "up.a.fenvrcurve"),
        (18, "Lower A", "Upper B", 32, "up.b.fenvrcurve"),
    ] {
        let song = session(kind as u32);
        let ctx = test_context();
        let mut scope = [4.; 40];
        scope[position..position + 2].copy_from_slice(&[3., 0.5]);
        let draw = |events| frame(&ctx, &song, events, &scope);
        let click = |pos| {
            vec![
                Event::PointerMoved(pos),
                primary(pos, true),
                primary(pos, false),
            ]
        };
        let (out, _) = draw(vec![]);
        let combo = text_position(&out.shapes, initial);
        if kind != 9 {
            draw(click(combo));
        }
        let option = text_position(&draw(vec![]).0.shapes, selected);
        draw(click(option));
        let (out, _) = draw(vec![]);
        text_position(&out.shapes, selected);
        let dots = circles(&out, 3.2);
        assert_eq!(dots.len(), 1, "{selected}");
        let release = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Path(path) if path.closed && path.points.len() == 4 => {
                    Some(path.points[0] + egui::vec2(0., 3.5))
                }
                _ => None,
            })
            .nth(1)
            .unwrap();
        assert!(
            release.distance(dots[0]) < 0.01,
            "{selected} {release:?} {dots:?}"
        );
        let to = release - egui::vec2(0., 18.);
        draw(vec![Event::PointerMoved(release), primary(release, true)]);
        draw(vec![Event::PointerMoved(to)]);
        let commands = draw(vec![primary(to, false)]).1;
        assert!(
            matches!(commands.as_slice(),[Command::SetDeviceParameter{index,..}] if *index==parameter_index(kind,id)),
            "{selected} {commands:?}"
        );
    }
}
