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
            show(ui, card, session.stamp(), &params, &mut commands, scope)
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
