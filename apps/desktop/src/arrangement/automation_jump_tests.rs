// SPDX-License-Identifier: AGPL-3.0-only

use egui::{CentralPanel, Context, Event, FullOutput, Modifiers, PointerButton, RawInput};
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;

#[test]
fn nested_arrangement_lane_paints_jumps_and_edits_only_unambiguous_points() {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let doc = ProjectDocument::new();
    let points = json!([
        {"beat":1,"value":1.2}, {"beat":3,"value":0.3,"curve":0.8},
        {"beat":3,"value":1.7,"curve":-0.7}, {"beat":5,"value":1.25},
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
    let amber = themed(AMBER);
    let mut markers: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Circle(c) if c.fill == amber && c.radius == 3. => Some(c.center),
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
                stroke.color == amber && *points == [incoming, outgoing],
            Shape::Path(path) =>
                path.stroke.color == egui::epaint::ColorMode::Solid(amber)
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
    assert!(drag(incoming, incoming + vec2(0., -8.), Modifiers::NONE).is_empty());
    let jump = incoming.lerp(outgoing, 0.5);
    assert!(drag(jump - vec2(24., 0.), jump + vec2(24., 0.), Modifiers::SHIFT).is_empty());
    assert!(drag(jump, jump + vec2(0., 8.), Modifiers::NONE).is_empty());
    let commands = drag(unique, unique + vec2(0., 8.), Modifiers::NONE);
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
