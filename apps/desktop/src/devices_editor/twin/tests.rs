// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    CentralPanel, Context, Event, Modifiers, Pos2, RawInput, Rect, Shape, epaint::ClippedShape,
};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, ProjectSession};
use serde_json::json;

use super::*;
use crate::devices_editor::{parameters::parameters, tests as editor_tests};

mod display;

fn project() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 1, "name": "Test track", "instrument": {"kind": 18}}]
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
    live_frame(ctx, session, width, time, events, Live::default())
}

fn live_frame(
    ctx: &Context,
    session: &ProjectSession,
    width: f32,
    time: f64,
    events: Vec<Event>,
    live: Live<'_>,
) -> (Vec<ClippedShape>, Vec<Command>) {
    let (output, commands) =
        full_frame(ctx, session, width, time, events, live, |_, _, _, _, _| {});
    (output.shapes, commands)
}

fn full_frame(
    ctx: &Context,
    session: &ProjectSession,
    width: f32,
    time: f64,
    events: Vec<Event>,
    live: Live<'_>,
    below: impl Fn(&mut Ui, Card<'_>, Chain<'_>, &[Parameter], &mut Vec<Command>),
) -> (egui::FullOutput, Vec<Command>) {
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
    let modifiers = events
        .iter()
        .rev()
        .find_map(|event| match event {
            Event::Key { modifiers, .. } | Event::PointerButton { modifiers, .. } => {
                Some(*modifiers)
            }
            _ => None,
        })
        .unwrap_or_default();
    let focused = !events.contains(&Event::WindowFocused(false));
    let mut commands = Vec::new();
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 720.0))),
            time: Some(time),
            modifiers,
            focused,
            events,
            ..Default::default()
        },
        |ctx| {
            commands.clear();
            CentralPanel::default().show(ctx, |ui| {
                let right = ui.max_rect().right();
                show(ui, card, chain, &params, &mut commands, track.into(), live);
                assert!(
                    ui.min_rect().right() <= right + 1.0,
                    "{} exceeds {right} at {width} time={time}",
                    ui.min_rect().right()
                );
                below(ui, card, chain, &params, &mut commands);
            });
        },
    );
    (output, commands)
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

/// The pinned pad sets its values on every move and tick (TwinInstrumentCard.cs:429-432).
#[test]
fn the_pad_is_heard_while_it_moves_and_while_pressure_falls() {
    let session = project();
    let ctx = editor_tests::test_context();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let axes = AXES.map(|id| ndms_instruments::twin_authoring::twin_parameter_index(id).unwrap());
    let rect = pad_rect(&frame(&ctx, &session, 230., 0., vec![]).0);
    let at = rect.left_top() + rect.size() * egui::vec2(0.25, 0.2);
    let touch = |time, events| {
        let commands = frame(&ctx, &session, 230., time, events).1;
        let touches = crate::record::parameters::take_touches_of(&ctx, device);
        assert_eq!(touches.iter().map(|t| t.0).collect::<Vec<_>>(), axes);
        let ended = touches[0].2;
        assert!(touches.iter().all(|t| t.2 == ended));
        assert_eq!(commands.is_empty(), !ended);
        ([touches[0].1, touches[1].1, touches[2].1], ended)
    };
    let near = |[x, y, z]: [f64; 3], pressure: f64| {
        assert!((x - 0.25).abs() < 1e-3 && (y - 0.8).abs() < 1e-3, "{x} {y}");
        assert!((z - pressure).abs() < 1e-6, "{z} {pressure}");
    };
    let press = vec![
        Event::PointerMoved(rect.center()),
        pointer(rect.center(), true),
    ];
    assert_eq!(touch(0.1, press), ([0.5, 0.5, 0.], false));
    let (held, _) = touch(0.35, vec![Event::PointerMoved(at)]);
    near(held, 0.5);
    let (released, ended) = touch(0.35, vec![pointer(at, false)]);
    near(released, 0.5);
    assert!(!ended);
    let (falling, ended) = touch(0.45, vec![]);
    near(falling, 0.1);
    assert!(!ended);
    let (settled, ended) = touch(0.6, vec![]);
    near(settled, 0.);
    assert!(ended);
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

struct Matrix {
    session: ProjectSession,
    ctx: Context,
    width: f32,
    tick: u32,
}

impl Matrix {
    fn new(width: f32) -> Self {
        let mut session = project();
        let track = session.track_id(0).unwrap();
        let commands = [(1, 2, 0.27, -0.38), (2, 6, 0.42, 0.61)].map(
            |(slot, destination, depth_a, depth_b)| Command::EditTwin {
                track,
                edit: TwinEdit::SetRoute {
                    part: TwinPart::Lower,
                    slot: Some(slot),
                    source: 10,
                    destination,
                    depth_a,
                    depth_b,
                },
            },
        );
        session.apply(session.stamp(), &commands).unwrap();
        let mut matrix = Self {
            session,
            ctx: editor_tests::test_context(),
            width,
            tick: 0,
        };
        let (first, _) = matrix.draw(vec![]);
        matrix.click(
            editor_tests::text_position(&first, "Matrix"),
            PointerButton::Primary,
            Modifiers::NONE,
        );
        matrix.draw(vec![]);
        matrix
    }

    fn draw(&mut self, events: Vec<Event>) -> (Vec<ClippedShape>, Vec<Command>) {
        self.tick += 1;
        frame(
            &self.ctx,
            &self.session,
            self.width,
            f64::from(self.tick) * 0.25,
            events,
        )
    }

    fn position(&mut self, text: &str) -> Pos2 {
        editor_tests::text_position(&self.draw(vec![]).0, text)
    }

    fn click(&mut self, pos: Pos2, button: PointerButton, modifiers: Modifiers) -> Vec<Command> {
        self.draw(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button,
                pressed: true,
                modifiers,
            },
            Event::PointerButton {
                pos,
                button,
                pressed: false,
                modifiers,
            },
        ])
        .1
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) -> Vec<Command> {
        self.draw(vec![Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }])
        .1
    }

    fn open(&mut self, pos: Pos2) {
        assert!(
            self.click(pos, PointerButton::Primary, Modifiers::ALT)
                .is_empty()
        );
        assert!(self.draw(vec![]).1.is_empty());
    }

    fn type_text(&mut self, value: &str) {
        assert!(self.draw(vec![Event::Text(value.into())]).1.is_empty());
    }

    fn routes(&self) -> Vec<TwinRoute> {
        self.session
            .twin_routes(self.session.track_id(0).unwrap(), TwinPart::Lower)
            .unwrap()
    }

    #[track_caller]
    fn apply_one(&mut self, commands: &[Command]) {
        assert!(
            matches!(commands, [Command::EditTwin { .. }]),
            "{commands:?}"
        );
        self.session.apply(self.session.stamp(), commands).unwrap();
    }
}

#[test]
fn matrix_typed_depth_uses_selected_side_and_tab_visits_only_occupied_cells() {
    let mut matrix = Matrix::new(700.0);
    let before = matrix.routes();
    let side_b = matrix.position("B");
    matrix.click(side_b, PointerButton::Primary, Modifiers::NONE);
    let cell = matrix.position("-38%");
    matrix.open(cell);
    matrix.type_text("−12,6 %");
    let edits = matrix.key(Key::Tab, Modifiers::NONE);
    matrix.apply_one(&edits);
    let first_slot = before
        .iter()
        .position(|r| r.source == 10 && r.destination == 2)
        .unwrap();
    let second_slot = before
        .iter()
        .position(|r| r.source == 10 && r.destination == 6)
        .unwrap();
    let mut expected = before.clone();
    let quantized = (0.5_f32 + -0.13 * 0.5 - 0.5) * 2.0;
    expected[first_slot].depth_b = quantized;
    assert_eq!(matrix.routes(), expected);

    matrix.draw(vec![]);
    matrix.type_text("125");
    let edits = matrix.key(Key::Tab, Modifiers::SHIFT);
    matrix.apply_one(&edits);
    expected[second_slot].depth_b = 1.0;
    assert_eq!(matrix.routes(), expected);

    matrix.draw(vec![]);
    matrix.type_text("0");
    let edits = matrix.key(Key::Enter, Modifiers::NONE);
    matrix.apply_one(&edits);
    expected[first_slot].depth_b = 0.0;
    assert_eq!(matrix.routes(), expected);
    matrix.session.undo(matrix.session.stamp()).unwrap();
    expected[first_slot].depth_b = quantized;
    assert_eq!(matrix.routes(), expected);
    matrix.session.undo(matrix.session.stamp()).unwrap();
    expected[second_slot] = before[second_slot];
    assert_eq!(matrix.routes(), expected);
    matrix.session.undo(matrix.session.stamp()).unwrap();
    assert_eq!(matrix.routes(), before);
}

#[test]
fn matrix_context_menu_types_and_clears_one_route_with_one_undo_each() {
    let mut matrix = Matrix::new(230.0);
    let before = matrix.routes();
    let slot = before
        .iter()
        .find(|r| r.source == 10 && r.destination == 2)
        .unwrap()
        .slot;
    let cell = matrix.position("+27%");
    assert!(
        matrix
            .click(cell, PointerButton::Secondary, Modifiers::NONE)
            .is_empty()
    );
    let type_value = matrix.position("Type value…");
    assert!(
        matrix
            .click(type_value, PointerButton::Primary, Modifiers::NONE)
            .is_empty()
    );
    matrix.draw(vec![]);
    matrix.type_text("-25%");
    let edits = matrix.click(
        egui::pos2(215.0, 660.0),
        PointerButton::Primary,
        Modifiers::NONE,
    );
    matrix.apply_one(&edits);
    let mut typed = before.clone();
    typed.iter_mut().find(|r| r.slot == slot).unwrap().depth_a = -0.25;
    assert_eq!(matrix.routes(), typed);

    let cell = matrix.position("-25%");
    assert!(
        matrix
            .click(cell, PointerButton::Secondary, Modifiers::NONE)
            .is_empty()
    );
    let clear = matrix.position("Clear");
    let edits = matrix.click(clear, PointerButton::Primary, Modifiers::NONE);
    matrix.apply_one(&edits);
    assert_eq!(
        matrix.routes(),
        typed
            .iter()
            .copied()
            .filter(|r| r.slot != slot)
            .collect::<Vec<_>>()
    );
    matrix.session.undo(matrix.session.stamp()).unwrap();
    assert_eq!(matrix.routes(), typed);
    matrix.session.undo(matrix.session.stamp()).unwrap();
    assert_eq!(matrix.routes(), before);
}

#[test]
fn matrix_typing_cancels_on_escape_blur_and_stale_session_state() {
    let mut matrix = Matrix::new(700.0);
    let initial = matrix.routes();
    let cell = matrix.position("+27%");
    matrix.open(cell);
    matrix.type_text("bogus");
    assert!(matrix.key(Key::Enter, Modifiers::NONE).is_empty());

    matrix.open(cell);
    matrix.type_text("100");
    assert!(matrix.key(Key::Escape, Modifiers::NONE).is_empty());
    assert!(matrix.key(Key::Enter, Modifiers::NONE).is_empty());

    matrix.open(cell);
    matrix.type_text("100");
    assert!(matrix.draw(vec![Event::WindowFocused(false)]).1.is_empty());
    assert!(matrix.key(Key::Enter, Modifiers::NONE).is_empty());
    assert_eq!(matrix.routes(), initial);

    matrix.open(cell);
    matrix.type_text("100");
    let neighbor = initial
        .iter()
        .find(|r| r.source == 10 && r.destination == 6)
        .unwrap();
    matrix.apply_one(&[Command::EditTwin {
        track: matrix.session.track_id(0).unwrap(),
        edit: TwinEdit::SetRoute {
            part: TwinPart::Lower,
            slot: Some(neighbor.slot),
            source: neighbor.source,
            destination: neighbor.destination,
            depth_a: -0.75,
            depth_b: neighbor.depth_b,
        },
    }]);
    let updated = matrix.routes();
    assert!(matrix.key(Key::Enter, Modifiers::NONE).is_empty());
    assert_eq!(matrix.routes(), updated);
    assert!(matrix.key(Key::Enter, Modifiers::NONE).is_empty());

    let cell = matrix.position("+27%");
    assert!(
        matrix
            .click(cell, PointerButton::Secondary, Modifiers::NONE)
            .is_empty()
    );
    let clear = matrix.position("Clear");
    matrix.session.undo(matrix.session.stamp()).unwrap();
    matrix.session.redo(matrix.session.stamp()).unwrap();
    assert!(
        matrix
            .click(clear, PointerButton::Primary, Modifiers::NONE)
            .is_empty()
    );
    assert_eq!(matrix.routes(), updated);
}

#[test]
fn matrix_depth_parses_finite_percentages() {
    assert_eq!(parse_depth("−99,5 %"), Some(-1.0));
    assert_eq!(parse_depth("75 / 2"), Some(0.38));
    assert_eq!(parse_depth(" 0 "), Some(0.0));
    for invalid in ["", "NaN", "inf", "2 ms", "20/0", "20%oops"] {
        assert_eq!(parse_depth(invalid), None, "{invalid}");
    }
}

#[test]
fn matrix_keyboard_typing_and_double_click_clear_keep_existing_focus_controls() {
    let mut matrix = Matrix::new(700.0);
    let initial = matrix.routes();
    let cell = matrix.position("+27%");
    assert!(
        matrix
            .click(cell, PointerButton::Secondary, Modifiers::NONE)
            .is_empty()
    );
    let type_value = matrix.position("Type value…");
    assert!(
        matrix
            .click(type_value, PointerButton::Primary, Modifiers::NONE)
            .is_empty()
    );
    assert!(crate::focused_text(&matrix.ctx).is_some());
    matrix.type_text("2x5");
    assert!(matrix.key(Key::ArrowLeft, Modifiers::NONE).is_empty());
    assert!(matrix.key(Key::Backspace, Modifiers::NONE).is_empty());
    matrix.position("25");
    let edits = matrix.key(Key::Enter, Modifiers::NONE);
    matrix.apply_one(&edits);
    assert!(crate::focused_text(&matrix.ctx).is_none());
    let mut updated = initial.clone();
    updated
        .iter_mut()
        .find(|r| (r.source, r.destination) == (10, 2))
        .unwrap()
        .depth_a = 0.25;
    assert_eq!(matrix.routes(), updated);
    matrix.session.undo(matrix.session.stamp()).unwrap();
    assert_eq!(matrix.routes(), initial);
    let cell = matrix.position("+27%");

    assert!(
        matrix
            .click(cell, PointerButton::Primary, Modifiers::NONE)
            .is_empty()
    );
    let edits = matrix.click(cell, PointerButton::Primary, Modifiers::NONE);
    matrix.apply_one(&edits);
    assert!(
        matrix
            .routes()
            .iter()
            .all(|route| (route.source, route.destination) != (10, 2))
    );
    matrix.session.undo(matrix.session.stamp()).unwrap();
    assert_eq!(matrix.routes(), initial);
}

#[test]
fn twin_lane_picker_distinguishes_selectors_from_matrix_endpoints_and_omits_view() {
    let s = project();
    let doc = s.document();
    let node = &doc.manifest()["tracks"][0]["instrument"];
    let parameters =
        crate::devices_editor::parameters::automation_parameters(doc, DeviceKind::Instrument, node)
            .collect::<Vec<_>>();
    assert_eq!(parameters.len(), 1000);
    assert!(!parameters.iter().any(|(index, ..)| *index == 20));
    for (id, levels) in [
        ("mode", 3),
        ("splitkey", 128),
        ("arp.mode", 6),
        ("seq.pattern", 8),
        ("up.octave", 5),
        ("lo.a.o1coarse", 49),
        ("up.b.lfo3div", 14),
        ("up.b.menvexp", 2),
        ("lo.m64.src", 0),
        ("up.m64.dst", 0),
        ("up.b.m64amt", 0),
    ] {
        let index = ndms_session::builtin_instrument_parameter_index(KIND, id).unwrap();
        let (_, name, _, steps) = parameters.iter().find(|(i, ..)| *i == index).unwrap();
        // The picker shows the instrument's own names (ArrangementView.Automation.cs:956-963).
        assert_eq!(name, ndms_instruments::parameter_name(KIND, index).unwrap());
        assert_eq!(*steps, levels, "{id}");
    }
}

#[test]
fn show_automation_on_compact_release_selects_the_displayed_side() {
    use crate::control_automation::{Request, take};
    let ctx = editor_tests::test_context();
    let mut s = project();
    let track = s.track_id(0).unwrap();
    let device = s.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let (large, _) = frame(&ctx, &s, 600., 0., vec![]);
    let small = editor_tests::text_position(&large, "S");
    let (_, commands) = frame(&ctx, &s, 600., 0.1, click(small));
    s.apply(s.stamp(), &commands).unwrap();
    let draw = |time, events| frame(&ctx, &s, 600., time, events).0;
    let bank = editor_tests::text_position(&draw(0.2, vec![]), "B");
    draw(0.3, click(bank));
    // TwinInstrumentCard.cs:111,1165: 0.003 s · 5000^0.25.
    // The release reads 0.003 s · 5000^0.25 (TwinInstrumentCard.cs:111,1165).
    let pos = editor_tests::text_position(&draw(0.4, vec![]), "25 ms");
    let secondary = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    draw(
        0.5,
        vec![Event::PointerMoved(pos), secondary(true), secondary(false)],
    );
    let show = editor_tests::text_position(&draw(0.6, vec![]), "Show automation");
    draw(0.7, click(show));
    let release = ndms_session::builtin_instrument_parameter_index(KIND, "lo.b.aenvr").unwrap();
    assert!(
        matches!(take(&ctx),Some((stamp,Request::Show(Some(t),ndms_session::AutomationTarget::Device{device:id,param}))) if stamp == s.stamp() && t == track && id == device && param == release)
    );
}

struct Panel {
    session: ProjectSession,
    ctx: Context,
    width: f32,
    time: f64,
}

impl Panel {
    fn new(width: f32) -> Self {
        Self {
            session: project(),
            ctx: editor_tests::test_context(),
            width,
            time: 0.,
        }
    }
    fn draw(&mut self, events: Vec<Event>) -> (Vec<ClippedShape>, Vec<Command>) {
        self.time += 0.3;
        frame(&self.ctx, &self.session, self.width, self.time, events)
    }
    fn pos(&mut self, text: &str) -> Pos2 {
        editor_tests::text_position(&self.draw(vec![]).0, text)
    }
    #[track_caller]
    fn press(&mut self, text: &str) -> Vec<Command> {
        let pos = self.pos(text);
        self.draw(vec![Event::PointerMoved(pos)]);
        let press = self.draw(vec![pointer(pos, true)]).1;
        assert!(press.is_empty(), "{text}: {press:?}");
        self.draw(vec![pointer(pos, false)]).1
    }
    #[track_caller]
    fn edit(&mut self, text: &str) {
        let commands = self.press(text);
        assert_eq!(commands.len(), 1, "{text}: {commands:?}");
        self.session.apply(self.session.stamp(), &commands).unwrap();
    }
    fn pattern(&self, pattern: u8) -> ndms_session::twin::TwinPattern {
        self.session
            .twin_pattern(self.session.track_id(0).unwrap(), pattern)
            .unwrap()
    }
    fn undo(&mut self) {
        self.session.undo(self.session.stamp()).unwrap();
    }
    fn redo(&mut self) {
        self.session.redo(self.session.stamp()).unwrap();
    }
}

#[test]
fn seq_panel_pages_and_edits_the_last_step_with_one_undo_per_gesture() {
    let mut panel = Panel::new(230.);
    assert!(panel.press("Seq").is_empty());
    panel.edit("On");
    assert!(panel.pattern(0).sequencer_on);
    panel.press("Pattern 1");
    panel.edit("Pattern 8");
    panel.press("16 steps");
    panel.edit("64 steps");
    panel.press("49–64");
    panel.width = 680.;
    let target = panel.pos("64");
    assert!(panel.draw(click(target)).1.is_empty());
    panel.edit("Add C4");
    assert_eq!(panel.pattern(7).steps[63].notes, [60]);
    assert!(panel.pattern(0).steps.iter().all(|s| s.notes.is_empty()));
    let cell = panel.pos("C4");
    let start = cell + egui::vec2(0., 10.);
    let end = cell + egui::vec2(0., 45.);
    assert!(
        panel
            .draw(vec![Event::PointerMoved(start), pointer(start, true)])
            .1
            .is_empty()
    );
    assert!(panel.draw(vec![Event::PointerMoved(end)]).1.is_empty());
    let changes = panel.draw(vec![pointer(end, false)]).1;
    assert_eq!(changes.len(), 1);
    panel
        .session
        .apply(panel.session.stamp(), &changes)
        .unwrap();
    let edited = panel.pattern(7).steps[63].velocity;
    assert!((38..=50).contains(&edited), "{edited}");
    panel.undo();
    assert_eq!(panel.pattern(7).steps[63].velocity, 100);
    panel.redo();
    assert_eq!(panel.pattern(7).steps[63].velocity, edited);
    panel.edit("Tie");
    assert_eq!(panel.pattern(7).steps[63].gate, 101);
    panel.edit("Rest");
    assert!(panel.pattern(7).steps[63].notes.is_empty());
    panel.undo();
    panel.edit("C4 ×");
    assert!(panel.pattern(7).steps[63].notes.is_empty());
    panel.press("Sequence");
    panel.edit("Arp");
    assert!(panel.pattern(7).arpeggiator);
    panel.pos("Octaves");
}

#[test]
fn step_record_uses_live_chords_until_last_release_and_disarms_off_tab() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent, Renderer};
    let mut session = project();
    let ctx = editor_tests::test_context();
    let mut renderer = Renderer::prepare(session.document(), 48000).unwrap();
    let observation = renderer.observe_instruments().unwrap().unwrap();
    let mut time = 0.;
    let mut draw = |session: &ProjectSession, events| {
        time += 0.3;
        live_frame(
            &ctx,
            session,
            540.,
            time,
            events,
            Live {
                scope: &[],
                input: observation.twin_input(0),
                actions: observation.instrument_actions(0),
                ..Live::default()
            },
        )
    };
    let seq = editor_tests::text_position(&draw(&session, vec![]).0, "Seq");
    draw(&session, click(seq));
    let record = editor_tests::text_position(&draw(&session, vec![]).0, "Record");
    draw(&session, click(record));
    let mut send = |keys: &[(u8, u8)]| {
        let events = keys
            .iter()
            .map(|&(pitch, v)| {
                LiveMidiEvent::new(MidiWireEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind: if v > 0 {
                        LiveMidiKind::NoteOn {
                            pitch,
                            velocity: f32::from(v) / 127.,
                            note_id: u64::from(pitch),
                        }
                    } else {
                        LiveMidiKind::NoteOff {
                            pitch,
                            velocity: 0,
                            note_id: u64::from(pitch),
                        }
                    },
                })
            })
            .collect::<Vec<_>>();
        renderer.queue_live_midi(&events).unwrap();
        renderer.process_live_preview(&mut [[0.; 2]; 128], None);
        renderer.process_live_preview(&mut [[0.; 2]; 128], None);
    };
    send(&[(22, 50), (23, 112), (22, 0)]);
    assert!(draw(&session, vec![]).1.is_empty());
    send(&[(23, 0), (0, 71), (0, 0)]);
    let changes = draw(&session, vec![]).1;
    assert_eq!(changes.len(), 1);
    session.apply(session.stamp(), &changes).unwrap();
    let track = session.track_id(0).unwrap();
    let recorded = session.twin_pattern(track, 0).unwrap();
    assert_eq!(recorded.steps[0].notes, [22, 23]);
    assert_eq!(recorded.steps[0].velocity, 112);
    assert_eq!(recorded.steps[1].notes, [0]);
    assert_eq!(recorded.steps[1].velocity, 71);
    let active = draw(&session, vec![]).0;
    editor_tests::text_position(&active, "Rec 3");
    draw(&session, click(editor_tests::text_position(&active, "Pad")));
    send(&[(1, 43), (1, 0)]);
    assert!(draw(&session, vec![]).1.is_empty());
    assert!(draw(&session, click(seq)).1.is_empty());
    let off = draw(&session, vec![]);
    assert!(off.1.is_empty());
    assert!(editor_tests::find_text_position(&off.0, "Rec 3").is_none());
    session.undo(session.stamp()).unwrap();
    assert!(
        session.twin_pattern(track, 0).unwrap().steps[0]
            .notes
            .is_empty()
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.twin_pattern(track, 0).unwrap(), recorded);
}

#[test]
fn motion_lane_four_edits_bake_at_the_current_bar_and_undo_together() {
    let mut p = Panel::new(236.);
    p.press("Seq");
    p.edit("On");
    p.edit("Add C4");
    p.press("M4");
    p.press("No target");
    // The menu names the target (TwinInstrumentCard.cs:779).
    p.edit("Pad X");
    p.edit("Smooth");
    p.edit("Write step");
    let track = p.session.track_id(0).unwrap();
    let lanes = p.session.twin_motion_lanes(track, 0).unwrap();
    assert!(lanes[..3].iter().all(|lane| lane.target.is_none()));
    assert_eq!(lanes[3].values[0], Some(0.5));
    assert!(lanes[3].smooth);
    p.edit("Erase step");
    assert_eq!(
        p.session.twin_motion_lanes(track, 0).unwrap()[3].values[0],
        None
    );
    p.undo();
    p.edit("Clear lane");
    assert_eq!(
        p.session.twin_motion_lanes(track, 0).unwrap()[3].target,
        None
    );
    p.undo();
    crate::devices_editor::DeviceEditor::default().prepare_twin(&p.ctx, 11.75, Vec::new);
    p.edit("To clip");
    let node = &p.session.document().manifest()["tracks"][0];
    assert_eq!(node["midiClips"][0]["startBeat"], 8.);
    assert_eq!(node["midiClips"][0]["notes"][0]["pitch"], 60);
    assert_eq!(node["automation"][0]["pluginParamId"], "padx");
    assert!(!p.pattern(0).sequencer_on);
    p.undo();
    assert!(p.pattern(0).sequencer_on);
    assert!(
        p.session.document().manifest()["tracks"][0]["midiClips"]
            .get(0)
            .is_none()
    );
    p.redo();
    assert_eq!(
        p.session.document().manifest()["tracks"][0]["midiClips"][0]["startBeat"],
        8.
    );
}

#[test]
fn motion_record_samples_playback_steps_once_and_moves_with_the_selected_lane() {
    use ndms_session::twin::TwinSequenceEdit::*;
    let mut s = project();
    let track = s.track_id(0).unwrap();
    let device = s.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let param = ndms_instruments::twin_authoring::twin_parameter_index;
    let lane = |lane, id| Command::EditTwin {
        track,
        edit: TwinEdit::Sequence {
            pattern: 0,
            change: MotionTarget {
                lane,
                target: param(id),
            },
        },
    };
    s.apply(
        s.stamp(),
        &[
            lane(0, "padx"),
            lane(1, "pady"),
            Command::SetDeviceParameter {
                device,
                index: param("seq.on").unwrap(),
                value: 1.,
            },
        ],
    )
    .unwrap();
    let mut renderer = ndms_engine::Renderer::prepare(s.document(), 48000).unwrap();
    let reader = renderer.observe_instruments().unwrap().unwrap();
    let ctx = editor_tests::test_context();
    let mut time = 0.;
    let mut draw = |events| {
        time += 0.1;
        motion::begin_frame(&ctx);
        let mut values = [0.; 38];
        let n = reader.scope(0, &mut values);
        live_frame(
            &ctx,
            &s,
            620.,
            time,
            events,
            Live {
                scope: &values[..n],
                input: reader.twin_input(0),
                actions: reader.instrument_actions(0),
                ..Live::default()
            },
        )
    };
    let tab = editor_tests::text_position(&draw(vec![]).0, "Seq");
    draw(click(tab));
    let rec = editor_tests::text_position(&draw(vec![]).0, "Rec motion");
    assert!(draw(click(rec)).1.is_empty());
    renderer.process(&mut [[0.; 2]; 512]);
    let first = draw(vec![]).1;
    assert!(
        matches!(
            first.as_slice(),
            [Command::EditTwin {
                edit: TwinEdit::Sequence {
                    change: MotionValue {
                        lane: 0,
                        step: 0,
                        value: Some(0.5)
                    },
                    ..
                },
                ..
            }]
        ),
        "{first:?}"
    );
    assert!(draw(vec![]).1.is_empty());
    let next = editor_tests::text_position(&draw(vec![]).0, "M2");
    assert!(draw(click(next)).1.is_empty());
    for _ in 0..12 {
        renderer.process(&mut [[0.; 2]; 512]);
    }
    let second = draw(vec![]).1;
    assert!(
        matches!(
            second.as_slice(),
            [Command::EditTwin {
                edit: TwinEdit::Sequence {
                    change: MotionValue {
                        lane: 1,
                        step: 1,
                        value: Some(0.5)
                    },
                    ..
                },
                ..
            }]
        ),
        "{second:?}"
    );
    let pad = editor_tests::text_position(&draw(vec![]).0, "Pad");
    draw(click(pad));
    draw(vec![]);
    draw(click(tab));
    for _ in 0..12 {
        renderer.process(&mut [[0.; 2]; 512]);
    }
    assert!(draw(vec![]).1.is_empty());
    s.apply(s.stamp(), &[first, second].concat()).unwrap();
    let lanes = s.twin_motion_lanes(track, 0).unwrap();
    assert_eq!(&lanes[0].values[..2], &[Some(0.5), None]);
    assert_eq!(&lanes[1].values[..2], &[None, Some(0.5)]);
}

impl Panel {
    fn control(&self, id: &str) -> f32 {
        let values = self
            .session
            .twin_parameters(self.session.track_id(0).unwrap())
            .unwrap();
        values[ndms_instruments::twin_authoring::twin_parameter_index(id).unwrap()]
    }
}

#[test]
fn voice_menu_loads_only_the_donor_lower_and_copies_both_sides() {
    let mut p = Panel::new(535.);
    p.press("Seq");
    p.edit("Add C4");
    let before = p.pattern(0);
    let cutoff = p.control("lo.a.ldcut");
    p.press("Voice");
    p.press("Load Upper");
    p.edit("Warm Two-Filter Pad");
    assert_eq!(p.control("mode"), 0.5);
    assert_eq!(p.control("lo.a.ldcut"), cutoff);
    assert_eq!(p.control("up.a.ldcut"), 0.593);
    assert_eq!(p.pattern(0), before);
    p.undo();
    assert_eq!(p.control("mode"), 0.);
    p.redo();
    p.press("Upper");
    p.edit("Upper → Lower");
    assert_eq!(p.control("lo.a.ldcut"), 0.593);
    p.undo();
    assert_eq!(p.control("lo.a.ldcut"), cutoff);
    let b = p.control("up.b.ldcut");
    assert_ne!(b, 0.593);
    p.edit("Swap sides");
    assert_eq!(p.control("up.b.ldcut"), 0.593);
    p.edit("B → A");
    assert_eq!(p.control("up.a.ldcut"), 0.593);
    p.undo();
    assert_eq!(p.control("up.a.ldcut"), b);
    p.edit("Swap parts");
    assert_eq!(p.control("lo.b.ldcut"), 0.593);
    assert_eq!(p.control("up.a.ldcut"), cutoff);
    p.edit("Lower → Upper");
    assert_eq!(p.control("up.a.ldcut"), b);
    assert_eq!(p.control("up.b.ldcut"), 0.593);
    p.undo();
    p.redo();
    assert_eq!(p.pattern(0), before);
}

#[test]
fn split_learn_ignores_stale_key_and_stops_after_one_new_key() {
    let mut p = Panel::new(232.);
    p.press("Voice");
    p.press("Single");
    p.edit("Split");
    assert!(p.press("Learn").is_empty());
    let read = |p: &mut Panel, pitch: f32| {
        let mut scope = [0.; 26];
        scope[25] = pitch;
        p.time += 0.1;
        live_frame(
            &p.ctx,
            &p.session,
            p.width,
            p.time,
            vec![],
            Live {
                scope: &scope,
                ..Default::default()
            },
        )
        .1
    };
    assert!(read(&mut p, 40.).is_empty());
    assert!(read(&mut p, 40.).is_empty());
    assert!(read(&mut p, -1.).is_empty());
    let cmds = read(&mut p, 0.);
    assert_eq!(cmds.len(), 1);
    p.session.apply(p.session.stamp(), &cmds).unwrap();
    assert_eq!(p.control("splitkey"), 0.);
    assert!(read(&mut p, 1.).is_empty());
    p.undo();
    assert_eq!(p.control("splitkey"), 60. / 127.);
    p.redo();
    assert_eq!(p.control("splitkey"), 0.);
}

#[test]
fn upper_part_from_a_saved_sound_keeps_the_destination_pattern_and_pad() {
    use ndms_instruments::twin_authoring::TwinProgram;
    use ndms_session::preset::PresetPatch;
    let mut p = Panel::new(290.);
    p.press("Seq");
    p.edit("Add C4");
    let before = p.pattern(0);
    p.press("Voice");
    p.press("Load Upper");
    let source = PresetPatch::factory(
        DeviceKind::Instrument,
        18,
        &[("lo.b.ldcut".into(), 0.123), ("padz".into(), 0.81)].into(),
        true,
    )
    .unwrap()
    .with_twin_patterns(TwinProgram::read(None).unwrap().preset_patterns().unwrap())
    .unwrap();
    parts::prepare(&p.ctx, || vec![("User test".into(), source)]);
    p.edit("User test");
    assert_eq!(p.control("up.b.ldcut"), 0.123);
    assert_eq!(p.control("padz"), 0.);
    assert_eq!(p.pattern(0), before);
    p.undo();
    assert_ne!(p.control("up.b.ldcut"), 0.123);
    assert_eq!(p.pattern(0), before);
    p.redo();
    assert_eq!(p.control("up.b.ldcut"), 0.123);
}

#[test]
fn sound_tabs_address_the_selected_side_of_the_selected_part() {
    let mut p = Panel::new(230.);
    p.press("Single");
    p.edit("Layer");
    p.press("Upper");
    p.press("B");
    for (tab, label, suffix) in [
        ("Osc", "Sync", "sync"),
        ("Env", "Loop", "menvloop"),
        ("LFO", "Retrigger", "lfo3retrig"),
        ("FX", "Reverb", "revon"),
    ] {
        p.press(tab);
        if tab == "Env" {
            p.press("Mod env");
        }
        if tab == "LFO" {
            p.press("LFO 3");
        }
        let name = format!("up.b.{suffix}");
        let before = p.control(&name);
        p.edit(label);
        assert_eq!(p.control(&name), 1. - before);
        for other in ["lo.a", "lo.b", "up.a"] {
            assert_eq!(p.control(&format!("{other}.{suffix}")), before);
        }
        p.undo();
        assert_eq!(p.control(&name), before);
        p.redo();
    }
    p.press("Filter");
    p.press("24 dB");
    p.edit("12 dB");
    assert_eq!(p.control("up.b.ldslope"), 0.);
    assert_eq!(p.control("up.a.ldslope"), 1.);
    p.press("Matrix");
    p.pos("Macro 8");
    p.edit("B → A");
    assert_eq!(p.control("up.a.ldslope"), 0.);
    assert_eq!(p.control("up.a.revon"), 1.);
}

#[test]
fn docked_twin_learns_a_rendered_key_and_exports_an_edit_at_the_workspace_beat() {
    use crate::{devices_editor::DeviceEditor, playback::DeviceMeters};
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent, Renderer};
    use ndms_realtime::GraphStamp;
    let mut s = project();
    let track = s.track_id(0).unwrap();
    let param = ndms_instruments::twin_authoring::twin_parameter_index;
    s.apply(
        s.stamp(),
        &[Command::SetDeviceParameter {
            device: s.device_id(track, DeviceKind::Instrument, 0).unwrap(),
            index: param("mode").unwrap(),
            value: 1.,
        }],
    )
    .unwrap();
    let stamp = s.stamp();
    let mut renderer = Renderer::prepare(s.document(), 48000).unwrap();
    let mut editor = DeviceEditor {
        device_meters: DeviceMeters::observe(
            &mut renderer,
            GraphStamp {
                generation: stamp.generation,
                revision: stamp.revision,
            },
        )
        .unwrap(),
        ..Default::default()
    };
    let ctx = editor_tests::test_context();
    let mut frame = |s: &ProjectSession, click| {
        editor.prepare_twin(&ctx, 17.25, Vec::new);
        editor_tests::frame_at_height(&ctx, &mut editor, s, track, click, 1080.)
    };
    renderer.process_live_preview(&mut [[0.; 2]; 128], None);
    let title = editor_tests::text_position(
        &frame(&s, None).0,
        &crate::devices_editor::device_name("twin"),
    );
    frame(&s, Some(title));
    frame(&s, None);
    for label in ["Voice", "Learn"] {
        let pos = editor_tests::text_position(&frame(&s, None).0, label);
        assert!(frame(&s, Some(pos)).1.is_empty());
    }
    editor_tests::text_position(&frame(&s, None).0, "Play a key");
    renderer
        .queue_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind: LiveMidiKind::NoteOn {
                pitch: 72,
                velocity: 0.5,
                note_id: 1,
            },
        })])
        .unwrap();
    renderer.process_live_preview(&mut [[0.; 2]; 128], None);
    let learned = frame(&s, None).1;
    assert_eq!(learned.len(), 1);
    s.apply(s.stamp(), &learned).unwrap();
    assert_eq!(
        s.twin_parameters(track).unwrap()[param("splitkey").unwrap()],
        72. / 127.
    );
    for label in ["Seq", "Add C4", "To clip"] {
        let pos = editor_tests::text_position(&frame(&s, None).0, label);
        let commands = frame(&s, Some(pos)).1;
        if label != "Seq" {
            assert_eq!(commands.len(), 1, "{label}");
            s.apply(s.stamp(), &commands).unwrap();
        }
    }
    let start = |s: &ProjectSession| {
        s.document().manifest()["tracks"][0]["midiClips"][0]["startBeat"].as_f64()
    };
    assert_eq!(start(&s), Some(16.));
    s.undo(s.stamp()).unwrap();
    assert_eq!(start(&s), None);
    s.redo(s.stamp()).unwrap();
    assert_eq!(start(&s), Some(16.));
}

#[test]
fn arpeggiator_mode_hold_and_octaves_keep_sequence_notes() {
    let mut p = Panel::new(232.);
    p.press("Seq");
    p.edit("Add C4");
    let notes = p.pattern(0).steps;
    p.press("Sequence");
    p.edit("Arp");
    assert_eq!(p.control("seq.kind"), 1.);
    p.press("Up");
    p.edit("As played");
    assert_eq!(p.control("arp.mode"), 0.8);
    p.press("1");
    p.edit("4");
    assert_eq!(p.control("arp.oct"), 1.);
    p.edit("Hold");
    assert_eq!(p.control("arp.hold"), 1.);
    p.undo();
    assert_eq!(p.control("arp.hold"), 0.);
    p.redo();
    assert_eq!(p.control("arp.hold"), 1.);
    p.press("Arp");
    p.edit("Sequence");
    assert_eq!(p.pattern(0).steps, notes);
}
