// SPDX-License-Identifier: AGPL-3.0-only

use egui::{CentralPanel, Context, Event, FullOutput, Modifiers, PointerButton, RawInput};
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;

#[test]
fn nested_arrangement_lane_edits_each_side_of_a_jump_and_keeps_range_order() {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let doc = ProjectDocument::new();
    let points = json!([
        {"beat":1,"value":1.2}, {"beat":3,"value":0.3,"curve":0.8,"tag":"in"},
        {"beat":3,"value":1.7,"curve":-0.7,"tag":"out"}, {"beat":5,"value":1.25},
        {"beat":30,"value":1.45}
    ]);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"type":3,"name":"Group"},
        {"type":3,"groupId":0,"name":"Subgroup"},
        {"type":0,"groupId":1,"name":"Child","automation":[{"target":0,"points":points}]}
    ]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let mut arrangement = Arrangement {
        automation_mode: true,
        first_beat: 2.,
        pixels_per_beat: 48.,
        ..Default::default()
    };
    let assets = Assets::empty(false);
    let song = Song::read(&session, &assets);
    let frame = |arrangement: &mut Arrangement, session: &ProjectSession, events, modifiers| {
        let mut result = ArrangementInput::default();
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000., 650.))),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    result = arrangement.show(
                        ui,
                        session,
                        &song,
                        &assets,
                        (0., false),
                        TrackMenu {
                            language: Default::default(),
                            recent: &[],
                        },
                        &CueOutput::Disabled,
                    );
                });
            },
        );
        (output, result.commands)
    };

    let (output, initial_commands): (FullOutput, _) =
        frame(&mut arrangement, &session, vec![], Modifiers::NONE);
    assert!(initial_commands.is_empty());
    let curve = crate::theme::role("VizInk"); // ArrangementView.AutoEditor.cs:466
    let mut markers: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Circle(c) if c.fill == curve && c.radius == 3. => Some(c.center),
            _ => None,
        })
        .collect();
    markers.sort_by(|a, b| a.x.total_cmp(&b.x));
    assert_eq!(
        markers.len(),
        3,
        "two jump markers and one other visible point"
    );
    let [incoming, outgoing, unique] = markers[..] else {
        unreachable!()
    };
    assert_eq!(incoming.x, outgoing.x);
    assert!(incoming.y > outgoing.y);
    assert!((unique.x - outgoing.x - 96.).abs() < 0.01);
    assert!(
        output.shapes.iter().any(|shape| match &shape.shape {
            Shape::LineSegment { points, stroke } =>
                stroke.color == curve && *points == [incoming, outgoing],
            Shape::Path(path) =>
                path.stroke.color == egui::epaint::ColorMode::Solid(curve)
                    && path.points.first() == Some(&incoming)
                    && path.points.last() == Some(&outgoing)
                    && path.points.iter().all(|p| p.x == incoming.x),
            _ => false,
        }),
        "the curve must paint the stored vertical jump"
    );
    let pointer = |pos, pressed, modifiers| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    };
    let mut drag = |from: Pos2, to: Pos2, modifiers| {
        assert!(
            frame(
                &mut arrangement,
                &session,
                vec![Event::PointerMoved(from), pointer(from, true, modifiers)],
                modifiers,
            )
            .1
            .is_empty()
        );
        assert!(
            frame(
                &mut arrangement,
                &session,
                vec![Event::PointerMoved(to)],
                modifiers
            )
            .1
            .is_empty()
        );
        frame(
            &mut arrangement,
            &session,
            vec![Event::PointerMoved(to), pointer(to, false, modifiers)],
            modifiers,
        )
        .1
    };
    let first = drag(incoming, incoming + vec2(0., -8.), Modifiers::NONE);
    let second = drag(outgoing, outgoing + vec2(0., 8.), Modifiers::NONE);
    let jump = incoming.lerp(outgoing, 0.5);
    assert!(drag(jump, jump + vec2(0., 8.), Modifiers::NONE).is_empty());
    assert!(drag(jump - vec2(24., 0.), jump + vec2(24., 0.), Modifiers::SHIFT).is_empty());
    let range = drag(jump, jump + vec2(0., 8.), Modifiers::NONE);
    let commands = drag(unique, unique + vec2(0., 8.), Modifiers::NONE);
    let before = session.document().manifest().clone();
    for (commands, changed_index) in [(first, 1), (second, 2), (range, 0)] {
        assert!(!commands.is_empty(), "jump edit {changed_index}");
        let updated = session.apply(session.stamp(), &commands).unwrap();
        let edited = session.document().manifest().clone();
        let at_jump: Vec<_> = edited["tracks"][2]["automation"][0]["points"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["beat"].as_f64() == Some(3.))
            .collect();
        assert_eq!(at_jump.len(), 2);
        for (i, row) in at_jump.iter().enumerate() {
            assert_eq!(row["tag"], points[i + 1]["tag"]);
            if changed_index == 0 && i == 1 {
                // The end of the selection splits the outgoing curve at beat 3.5.
                assert!((row["curve"].as_f64().unwrap() + 0.175).abs() < 1e-8);
            } else {
                assert_eq!(row["curve"], points[i + 1]["curve"]);
            }
            assert_eq!(
                row["value"] != points[i + 1]["value"],
                changed_index == 0 || changed_index == i + 1
            );
        }
        let undone = session.undo(updated).unwrap();
        assert_eq!(session.document().manifest(), &before);
        let redone = session.redo(undone).unwrap();
        assert_eq!(session.document().manifest(), &edited);
        session.undo(redone).unwrap();
    }
    let right = |pressed| Event::PointerButton {
        pos: outgoing,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(
        &mut arrangement,
        &session,
        vec![Event::PointerMoved(outgoing), right(true)],
        Modifiers::NONE,
    );
    let (_, delete) = frame(
        &mut arrangement,
        &session,
        vec![right(false)],
        Modifiers::NONE,
    );
    assert_eq!(delete.len(), 1);
    let changed = session.apply(session.stamp(), &delete).unwrap();
    let after = &session.document().manifest()["tracks"][2]["automation"][0]["points"];
    assert_eq!(after[1], points[1]);
    assert_eq!(after[2], points[3]);
    session.undo(changed).unwrap();
    assert_eq!(session.document().manifest(), &before);

    assert!(!commands.is_empty());
    let changed = session.apply(session.stamp(), &commands).unwrap();
    let after = &session.document().manifest()["tracks"][2]["automation"][0]["points"];
    assert_eq!(after[1], points[1]);
    assert_eq!(after[2], points[2]);
    assert!(after[3]["value"].as_f64().unwrap() < 1.25);
    session.undo(changed).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][2]["automation"][0]["points"],
        points
    );
}

#[test]
fn automation_bend_hits_the_rendered_curve_including_utility_steps() {
    for stepped in [false, true] {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        let mut lane = if stepped {
            json!({"target":2,"deviceIndex":0,"paramIndex":6})
        } else {
            json!({"target":0})
        };
        lane["points"] =
            json!([{"beat":1.,"value":0.}, {"beat":5.,"value":if stepped {1.} else {2.}}]);
        manifest["tracks"] = json!([{"type":0, "devices":[{"builtinKind":4,
            "params":DeviceKind::Audio.builtin_parameter_defaults(4).unwrap()}], "automation":[lane]}]);
        let mut session = ProjectSession::new(document.with_manifest(manifest.clone()).unwrap());
        let mut arrangement = Arrangement {
            automation_mode: true,
            pixels_per_beat: 64.,
            ..Default::default()
        };
        let assets = Assets::empty(false);
        let song = Song::read(&session, &assets);
        let mut frame = |session: &ProjectSession, events, modifiers| {
            let mut result = ArrangementInput::default();
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000., 650.))),
                    events,
                    modifiers,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        result = arrangement.show(
                            ui,
                            session,
                            &song,
                            &assets,
                            (0., false),
                            TrackMenu {
                                language: Default::default(),
                                recent: &[],
                            },
                            &CueOutput::Disabled,
                        );
                    });
                },
            );
            let preview = arrangement
                .automation_preview(session.stamp())
                .map(|preview| preview.commands.clone());
            (output, result.commands, preview)
        };
        let output = frame(&session, vec![], Modifiers::NONE).0;
        let points: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|entry| match &entry.shape {
                // ArrangementView.AutoEditor.cs:571
                Shape::Circle(c) if c.fill == crate::theme::role("VizInk") && c.radius == 3. => {
                    Some(c.center)
                }
                _ => None,
            })
            .collect();
        let [left, right] = points[..] else {
            panic!("expected two breakpoints, got {points:?}")
        };
        let mid = left.lerp(right, 0.5);
        let riser = pos2(mid.x, left.y);
        if stepped {
            assert!(
                output
                    .shapes
                    .iter()
                    .any(|entry| matches!(&entry.shape, Shape::Path(path)
                if path.points == [left, riser, pos2(mid.x, right.y), right]))
            );
        }
        let mut bend = |start: Pos2, end: Pos2, cancel: bool| {
            let button = |pos, pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::ALT,
            };
            frame(
                &session,
                vec![Event::PointerMoved(start), button(start, true)],
                Modifiers::ALT,
            );
            let (_, changes, preview) =
                frame(&session, vec![Event::PointerMoved(end)], Modifiers::ALT);
            assert!(changes.is_empty());
            if cancel {
                frame(
                    &session,
                    vec![Event::Key {
                        key: egui::Key::Escape,
                        physical_key: None,
                        modifiers: Modifiers::NONE,
                        pressed: true,
                        repeat: false,
                    }],
                    Modifiers::NONE,
                );
            }
            let (_, changes, after) = frame(&session, vec![button(end, false)], Modifiers::NONE);
            assert!(after.is_none());
            if cancel {
                assert!(preview.is_some());
            } else {
                assert_eq!(preview.unwrap_or_default(), changes);
            }
            changes
        };
        let off = pos2(mid.x - 36., right.y + 4.);
        assert!(bend(off, mid, false).is_empty());
        let end = mid - vec2(0., 10.);
        assert!(bend(mid, end, true).is_empty());
        if stepped {
            assert!(!bend(pos2(mid.x - 36., left.y), end, false).is_empty());
        }
        let commands = bend(mid, end, false);
        assert!(!commands.is_empty());
        session.apply_manual(session.stamp(), &commands).unwrap();
        let curve =
            &session.document().manifest()["tracks"][0]["automation"][0]["points"][0]["curve"];
        assert!(curve.as_f64().unwrap() > 0.);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &manifest);
        session.redo(session.stamp()).unwrap();
        assert_ne!(session.document().manifest(), &manifest);

        let reset = if stepped { left + vec2(8., 0.) } else { end };
        let right_click = |pressed| Event::PointerButton {
            pos: reset,
            pressed,
            button: PointerButton::Secondary,
            modifiers: Modifiers::NONE,
        };
        frame(
            &session,
            vec![Event::PointerMoved(reset), right_click(true)],
            Modifiers::NONE,
        );
        let reset_commands = frame(&session, vec![right_click(false)], Modifiers::NONE).1;
        assert!(matches!(&reset_commands[..], [Command::SetAutomationPoint{
            point: Some(point), ..
        }] if point.curve == 0.));
        session
            .apply_manual(session.stamp(), &reset_commands)
            .unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["automation"][0]["points"][0]["curve"]
                .as_f64()
                .unwrap_or_default(),
            0.
        );
    }
}
