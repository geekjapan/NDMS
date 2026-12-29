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
        assert_eq!(name, id);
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
    let pos = editor_tests::text_position(&draw(0.4, vec![]), "0.250");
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
