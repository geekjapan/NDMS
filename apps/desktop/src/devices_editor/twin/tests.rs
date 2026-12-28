// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    CentralPanel, Context, Event, Modifiers, Pos2, RawInput, Rect, Shape, epaint::ClippedShape,
};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, ProjectSession};
use serde_json::json;

use super::*;
use crate::devices_editor::{parameters::parameters, tests as editor_tests};

fn project() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 1, "name": "Twin", "instrument": {"kind": 18}}]
            }))
            .unwrap(),
    )
}

fn frame(
    ctx: &Context,
    session: &ProjectSession,
    width: f32,
    time: f64,
    events: Vec<Event>,
) -> (Vec<ClippedShape>, Vec<Command>) {
    let track = session.track_id(0).unwrap();
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    let node = &tracks[0];
    let value = &node["instrument"];
    let stage = DeviceKind::Instrument;
    let card = Card {
        id: session.device_id(track, stage, 0).unwrap(),
        stage,
        slot: 0,
        value,
    };
    let chain = Chain {
        session,
        track,
        tracks,
        node,
        len: 1,
        language: Default::default(),
    };
    let params = parameters(
        stage,
        value,
        Some(&session.twin_parameters(track).map_err(|e| e.to_string())),
    )
    .unwrap();
    let mut commands = Vec::new();
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 720.0))),
            time: Some(time),
            events,
            ..Default::default()
        },
        |ctx| {
            commands.clear();
            CentralPanel::default().show(ctx, |ui| {
                let right = ui.max_rect().right();
                show(ui, card, chain, &params, &mut commands, None);
                assert!(
                    ui.min_rect().right() <= right + 1.0,
                    "{} exceeds {right} at {width}",
                    ui.min_rect().right()
                );
            });
        },
    );
    (output.shapes, commands)
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn click(pos: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        pointer(pos, true),
        pointer(pos, false),
    ]
}

fn pad_rect(shapes: &[ClippedShape]) -> Rect {
    shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(shape) if (shape.rect.height() - 124.0).abs() < 0.25 => Some(shape.rect),
            _ => None,
        })
        .expect("Twin pad")
}

fn values(session: &ProjectSession) -> [f32; 3] {
    let values = session
        .twin_parameters(session.track_id(0).unwrap())
        .unwrap();
    let reg = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|reg| reg.kind == KIND)
        .unwrap();
    AXES.map(|id| {
        values[reg
            .parameters
            .iter()
            .position(|parameter| parameter.id == id)
            .unwrap()]
    })
}

#[test]
fn pad_drag_waits_for_pressure_to_settle_and_undoes_both_axes_together() {
    let mut session = project();
    let ctx = editor_tests::test_context();
    let width = 230.0;
    let (shapes, commands) = frame(&ctx, &session, width, 0.0, vec![]);
    assert!(commands.is_empty());
    let rect = pad_rect(&shapes);
    let start = rect.center();
    let end = rect.left_top() + egui::vec2(rect.width() * 0.25, rect.height() * 0.20);

    assert!(
        frame(
            &ctx,
            &session,
            width,
            0.1,
            vec![Event::PointerMoved(start), pointer(start, true)]
        )
        .1
        .is_empty()
    );
    let (holding, edits) = frame(&ctx, &session, width, 0.6, vec![Event::PointerMoved(end)]);
    assert!(edits.is_empty());
    editor_tests::text_position(&holding, "Z +100%");
    assert!(
        frame(&ctx, &session, width, 0.61, vec![pointer(end, false)])
            .1
            .is_empty()
    );
    let (_, edits) = frame(&ctx, &session, width, 0.87, vec![]);
    assert!(matches!(
        edits.as_slice(),
        [Command::SetBuiltinDeviceParameters { .. }]
    ));
    session.apply(session.stamp(), &edits).unwrap();
    let [x, y, z] = values(&session);
    assert!((x - 0.25).abs() < 0.001);
    assert!((y - 0.80).abs() < 0.001);
    assert_eq!(z, 0.0);
    session.undo(session.stamp()).unwrap();
    assert_eq!(values(&session), [0.5, 0.5, 0.0]);
}

#[test]
fn pad_drag_does_not_write_after_revision_or_project_change() {
    let mut session = project();
    let ctx = editor_tests::test_context();
    let (shapes, _) = frame(&ctx, &session, 320.0, 0.0, vec![]);
    let start = pad_rect(&shapes).center();
    let end = start + egui::vec2(13.0, 14.0);
    let press = vec![Event::PointerMoved(start), pointer(start, true)];
    assert!(
        frame(&ctx, &session, 320.0, 0.2, press.clone())
            .1
            .is_empty()
    );
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device: session
                    .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
                    .unwrap(),
                index: ndms_instruments::REGISTRATIONS
                    .iter()
                    .find(|r| r.kind == KIND)
                    .unwrap()
                    .parameters
                    .iter()
                    .position(|p| p.id == "lo.morph")
                    .unwrap(),
                value: 0.25,
            }],
        )
        .unwrap();
    assert!(
        frame(
            &ctx,
            &session,
            320.0,
            0.3,
            vec![Event::PointerMoved(end), pointer(end, false)]
        )
        .1
        .is_empty()
    );
    assert_eq!(values(&session), [0.5, 0.5, 0.0]);

    assert!(frame(&ctx, &session, 320.0, 1.0, press).1.is_empty());
    let other = project();
    assert!(
        frame(
            &ctx,
            &other,
            320.0,
            1.2,
            vec![Event::PointerMoved(end), pointer(end, false)]
        )
        .1
        .is_empty()
    );
    assert_eq!(values(&other), [0.5, 0.5, 0.0]);
}

#[test]
fn matrix_drag_adds_both_depths_then_edits_only_the_selected_side() {
    let mut session = project();
    let ctx = editor_tests::test_context();
    let width = 700.0;
    let track = session.track_id(0).unwrap();
    let initial = session.twin_routes(track, TwinPart::Lower).unwrap();
    let (first, _) = frame(&ctx, &session, width, 0.0, vec![]);
    let matrix = editor_tests::text_position(&first, "Matrix");
    frame(&ctx, &session, width, 0.1, click(matrix));
    let (grid, _) = frame(&ctx, &session, width, 0.2, vec![]);
    let source = editor_tests::text_position(&grid, "Pressure");
    let destination = editor_tests::text_position(&grid, "Pitch");
    let cell = egui::pos2(destination.x, source.y);
    let end = cell - egui::vec2(0.0, 20.0);

    assert!(
        frame(
            &ctx,
            &session,
            width,
            1.0,
            vec![Event::PointerMoved(cell), pointer(cell, true)]
        )
        .1
        .is_empty()
    );
    assert!(
        frame(&ctx, &session, width, 1.1, vec![Event::PointerMoved(end)])
            .1
            .is_empty()
    );
    let (_, edits) = frame(&ctx, &session, width, 1.2, vec![pointer(end, false)]);
    assert!(matches!(edits.as_slice(), [Command::EditTwin { .. }]));
    session.apply(session.stamp(), &edits).unwrap();
    let route = |session: &ProjectSession| {
        session
            .twin_routes(track, TwinPart::Lower)
            .unwrap()
            .into_iter()
            .find(|route| route.source == 10 && route.destination == 2)
            .unwrap()
    };
    let created = route(&session);
    assert!((created.depth_a - 0.70).abs() < 0.001);
    assert_eq!(created.depth_a, created.depth_b);

    let (grid, _) = frame(&ctx, &session, width, 1.3, vec![]);
    frame(
        &ctx,
        &session,
        width,
        1.5,
        click(editor_tests::text_position(&grid, "B")),
    );
    let end = cell + egui::vec2(0.0, 30.0);
    frame(
        &ctx,
        &session,
        width,
        2.0,
        vec![Event::PointerMoved(cell), pointer(cell, true)],
    );
    assert!(
        frame(&ctx, &session, width, 2.1, vec![Event::PointerMoved(end)])
            .1
            .is_empty()
    );
    let (_, edits) = frame(&ctx, &session, width, 2.2, vec![pointer(end, false)]);
    assert!(matches!(edits.as_slice(), [Command::EditTwin { .. }]));
    session.apply(session.stamp(), &edits).unwrap();
    let updated = route(&session);
    assert_eq!(updated.depth_a, created.depth_a);
    assert!((updated.depth_b - 0.4).abs() < 0.001);

    session.undo(session.stamp()).unwrap();
    assert_eq!(route(&session), created);
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.twin_routes(track, TwinPart::Lower).unwrap(),
        initial
    );
}
