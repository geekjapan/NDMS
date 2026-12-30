// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, CentralPanel, Context, Event, Modifiers, PointerButton, RawInput};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, ProjectSession};
use serde_json::{Value, json};

use super::*;
use crate::devices_editor::{DeviceEditor, tests};

type Shapes = Vec<egui::epaint::ClippedShape>;

fn project() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 1, "name": "Percussion", "instrument": {"kind": 2}}]
            }))
            .unwrap(),
    )
}

fn frame(
    ctx: &Context,
    editor: &mut DeviceEditor,
    session: &ProjectSession,
    events: Vec<Event>,
) -> (Shapes, Vec<Command>) {
    let track = session.track_id(0).unwrap();
    editor.refresh(session, Some(track));
    let mut commands = Vec::new();
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(310.0, 1100.0))),
            events,
            ..Default::default()
        },
        |ctx| {
            commands.clear();
            CentralPanel::default().show(ctx, |ui| {
                let right = ui.max_rect().right();
                editor.show(ui, session, Some(track), &mut commands);
                assert!(
                    ui.min_rect().right() <= right + 1.0,
                    "card right {} exceeds viewport right {right}",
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

fn click(shapes: &Shapes, label: &str) -> Vec<Event> {
    let pos = tests::text_position(shapes, label);
    vec![
        Event::PointerMoved(pos),
        pointer(pos, true),
        pointer(pos, false),
    ]
}

fn graph(shapes: &Shapes, title: &str) -> Rect {
    let title = tests::text_position(shapes, title);
    shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(stroke)
                if stroke.fill == theme::WELL
                    && (stroke.rect.height() - 100.0).abs() < 0.1
                    && stroke.rect.top() > title.y =>
            {
                Some(stroke.rect)
            }
            _ => None,
        })
        .expect("partials graph")
}

fn bars(shapes: &Shapes, graph: Rect) -> Vec<Rect> {
    shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(bar)
                if (bar.rect.width() - 3.0).abs() < 1e-4 && graph.contains_rect(bar.rect) =>
            {
                Some(bar.rect)
            }
            _ => None,
        })
        .collect()
}

fn instrument(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["instrument"]
}

fn values(session: &ProjectSession) -> Vec<f32> {
    ndms_instruments::read_parameter_values(session.document(), instrument(session)).unwrap()
}

fn index(id: &str) -> usize {
    ndms_instruments::REGISTRATIONS
        .iter()
        .find(|reg| reg.kind == 2)
        .unwrap()
        .parameters
        .iter()
        .position(|param| param.id == id)
        .unwrap()
}

fn open(ctx: &Context, editor: &mut DeviceEditor, session: &ProjectSession) -> Shapes {
    let (closed, _) = frame(ctx, editor, session, vec![]);
    let (_, edits) = frame(ctx, editor, session, click(&closed, "Physical"));
    assert!(edits.is_empty());
    let (opened, _) = frame(ctx, editor, session, vec![]);
    // PhysicalInstrumentCard.cs:50 opens on the Exciter tab.
    let (_, edits) = frame(ctx, editor, session, click(&opened, "Resonator"));
    assert!(edits.is_empty());
    frame(ctx, editor, session, vec![]).0
}

#[test]
fn physical_second_bank_drag_previews_then_persists_both_axes_as_one_edit() {
    let ctx = tests::test_context();
    let mut editor = DeviceEditor::default();
    let mut session = project();
    let initial = values(&session);
    let opened = open(&ctx, &mut editor, &session);
    graph(&opened, "Partials · marimba");
    let (opened, edits) = frame(&ctx, &mut editor, &session, click(&opened, "Resonator 2"));
    assert!(edits.is_empty());
    let (_, edits) = frame(
        &ctx,
        &mut editor,
        &session,
        click(&opened, "Resonator 2 on"),
    );
    assert_eq!(edits.len(), 1);
    session.apply_manual(session.stamp(), &edits).unwrap();
    assert_eq!(values(&session)[index("r2on")], 1.0);
    let enabled = values(&session);
    let (shapes, _) = frame(&ctx, &mut editor, &session, vec![]);
    let plot = graph(&shapes, "Partials · beam");
    let before = bars(&shapes, plot);
    assert!(before.len() > 2);

    let origin = plot.center();
    let moved = origin + egui::vec2(plot.width() * 0.25, -25.0);
    let (_, edits) = frame(
        &ctx,
        &mut editor,
        &session,
        vec![Event::PointerMoved(origin), pointer(origin, true)],
    );
    assert!(edits.is_empty());
    let (preview, edits) = frame(
        &ctx,
        &mut editor,
        &session,
        vec![Event::PointerMoved(moved)],
    );
    assert!(edits.is_empty());
    assert_ne!(before, bars(&preview, plot));
    assert_eq!(enabled, values(&session));
    let (_, edits) = frame(
        &ctx,
        &mut editor,
        &session,
        vec![pointer(moved, false), Event::PointerGone],
    );
    assert_eq!(edits.len(), 2);
    session.apply_manual(session.stamp(), &edits).unwrap();
    let changed = values(&session);
    assert!((changed[index("r2ratio")] - 0.65).abs() < 1e-6);
    assert!((changed[index("r2bright")] - 0.65).abs() < 1e-6);
    assert_eq!(changed[index("r1ratio")], initial[index("r1ratio")]);
    assert_eq!(changed[index("r1bright")], initial[index("r1bright")]);

    session.undo(session.stamp()).unwrap();
    assert_eq!(values(&session), enabled);
    session.redo(session.stamp()).unwrap();
    assert_eq!(values(&session), changed);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("physical.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(values(&reopened), changed);
}

#[test]
fn physical_drag_rejects_revision_changes_before_threshold_and_after_preview() {
    for move_first in [false, true] {
        let ctx = tests::test_context();
        let mut editor = DeviceEditor::default();
        let mut session = project();
        let opened = open(&ctx, &mut editor, &session);
        let plot = graph(&opened, "Partials · marimba");
        let origin = plot.center();
        let moved = origin + egui::vec2(40.0, -30.0);
        let (_, edits) = frame(
            &ctx,
            &mut editor,
            &session,
            vec![Event::PointerMoved(origin), pointer(origin, true)],
        );
        assert!(edits.is_empty());
        if move_first {
            let (_, edits) = frame(
                &ctx,
                &mut editor,
                &session,
                vec![Event::PointerMoved(moved)],
            );
            assert!(edits.is_empty());
        }
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        session
            .apply_manual(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: index("r1ratio"),
                    value: 0.1,
                }],
            )
            .unwrap();
        let changed = values(&session);
        let (_, edits) = frame(
            &ctx,
            &mut editor,
            &session,
            vec![Event::PointerMoved(moved)],
        );
        assert!(edits.is_empty());
        let (_, edits) = frame(&ctx, &mut editor, &session, vec![pointer(moved, false)]);
        assert!(edits.is_empty());
        assert_eq!(values(&session), changed);
    }
}

#[test]
fn physical_scope_uses_log_ratio_strike_amplitude_decay_and_audible_cutoff() {
    let ctx = tests::test_context();
    let mut session = project();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .apply_manual(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: index("r2on"),
                value: 1.0,
            }],
        )
        .unwrap();
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    let card = Card {
        id: device,
        stage: DeviceKind::Instrument,
        slot: 0,
        value: instrument(&session),
    };
    let chain = Chain {
        session: &session,
        track,
        tracks,
        node: &tracks[0],
        len: 1,
        language: Default::default(),
    };
    let native = Ok(values(&session));
    let params = super::super::parameters(card.stage, card.value, Some(&native)).unwrap();
    let mut scope = [0.0; 102];
    scope[2] = 5_000.0;
    for bank in 0..2 {
        let at = 4 + bank * 48;
        for mode in 0..16 {
            scope[at + mode] = (mode + 1) as f32;
            scope[at + 32 + mode] = 1.0;
        }
        scope[at + 16] = 1.0;
    }
    scope[21] = 0.5;
    scope[37] = 0.5;
    scope[24] = 1.0;
    let draw = |events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(310.0, 700.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let mut commands = Vec::new();
                    let live = (&scope[..], 48_000.0);
                    show(ui, card, chain, &params, &mut commands, live);
                    assert!(commands.is_empty());
                });
            },
        )
    };
    let exciter = draw(vec![]);
    draw(click(&exciter.shapes, "Resonator"));
    let output = draw(vec![]);
    let plot = graph(&output.shapes, "Partials · marimba");
    let bars = bars(&output.shapes, plot);
    assert_eq!(bars.len(), 2); // ratio 5 exceeds the 0.49 × rate limit for this note.
    assert!((bars[1].height() / bars[0].height() - 0.5).abs() < 1e-6);
    assert!((bars[1].center().x - bars[0].center().x - (plot.width() - 16.0) / 3.0).abs() < 1e-4);
    // PhysicalViews.cs:84
    assert!(output.shapes.iter().any(|shape| matches!(
        &shape.shape,
        egui::Shape::Rect(bar)
            if bar.rect == bars[1]
                && bar.fill == theme::role("VizInk").gamma_multiply(172.5 / 255.0)
    )));
    assert!(output.shapes.iter().any(|shape| matches!(
        &shape.shape,
        egui::Shape::LineSegment { stroke, .. }
            if *stroke == Stroke::new(1.0, theme::SUBTLE.gamma_multiply(0.4))
    )));
}
