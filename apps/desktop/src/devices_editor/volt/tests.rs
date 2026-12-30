// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, ProjectSession, TrackId};
use serde_json::json;

use super::*;
use crate::devices_editor::{DeviceEditor, device_name, tests as editor};
use crate::theme::WELL;

type Shapes = Vec<egui::epaint::ClippedShape>;

fn project() -> (ProjectSession, TrackId) {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"name":"Volt track","instrument":{"kind":6}}]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    (session, track)
}

fn values(session: &ProjectSession) -> Vec<f32> {
    let doc = session.document();
    ndms_instruments::read_parameter_values(doc, &doc.manifest()["tracks"][0]["instrument"])
        .unwrap()
}

fn button(pos: Pos2, pressed: bool) -> Event {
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
        button(pos, true),
        button(pos, false),
    ]
}

fn wide_frame(
    ctx: &Context,
    panel: &mut DeviceEditor,
    session: &ProjectSession,
    track: TrackId,
    events: Vec<Event>,
) -> (Shapes, Vec<Command>) {
    let mut commands = Vec::new();
    panel.refresh(session, Some(track));
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(780.0, 800.0))),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let right = ui.max_rect().right();
                panel.show(ui, session, Some(track), &mut commands);
                assert!(
                    ui.min_rect().right() <= right + 1.0,
                    "{} exceeded {right}",
                    ui.min_rect().right()
                );
            });
        },
    );
    (output.shapes, commands)
}

fn text(shapes: &Shapes, label: &str) -> Pos2 {
    editor::text_position(shapes, label)
}

fn has(shapes: &Shapes, label: &str) -> bool {
    editor::find_text_position(shapes, label).is_some()
}

#[test]
fn compact_view_keeps_filter_one_and_edits_the_same_patch_as_large() {
    let (mut session, track) = project();
    let ctx = editor::test_context();
    let mut panel = DeviceEditor::default();
    let (closed, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    let title = text(&closed, &device_name("volt"));
    wide_frame(&ctx, &mut panel, &session, track, click(title));
    let (large, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    for page in [
        "Osc", "Filter", "Env", "LFO", "Mod", "Macro", "Global", "Voice",
    ] {
        assert!(has(&large, page), "missing {page}");
    }
    wide_frame(
        &ctx,
        &mut panel,
        &session,
        track,
        click(text(&large, "Filter")),
    );
    let (filters, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    wide_frame(
        &ctx,
        &mut panel,
        &session,
        track,
        click(text(&filters, "Filter 2")),
    );
    let (_, switch) = wide_frame(
        &ctx,
        &mut panel,
        &session,
        track,
        click(text(&filters, "S")),
    );
    let before_size = values(&session);
    session.apply(session.stamp(), &switch).unwrap();
    let after_size = values(&session);
    assert_eq!(after_size[143], 1.0);
    assert_eq!(&before_size[..143], &after_size[..143]);
    assert_eq!(&before_size[144..], &after_size[144..]);

    let (small, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    for label in ["Filter 1", "Cutoff", "Reso", "Attack", "Release"] {
        assert!(has(&small, label), "missing {label}");
    }
    for label in ["Filter 2", "Osc", "Mod wheel", "Voice"] {
        assert!(!has(&small, label), "unexpected {label}");
    }
    let plot = small
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(shape)
                if shape.fill == WELL && (shape.rect.height() - 164.0).abs() < 0.1 =>
            {
                Some(shape.rect)
            }
            _ => None,
        })
        .expect("compact filter response");
    // The whole card is 260 wide (VoltInstrumentCard.cs:52), and its edge and padding take 14.
    assert!((plot.width() - 246.0).abs() < 0.1);

    let from = plot.center();
    let to = egui::pos2(
        plot.left() + plot.width() * 0.25,
        plot.top() + plot.height() * 0.25,
    );
    for events in [
        vec![Event::PointerMoved(from), button(from, true)],
        vec![Event::PointerMoved(to)],
    ] {
        assert!(
            wide_frame(&ctx, &mut panel, &session, track, events)
                .1
                .is_empty()
        );
    }
    let (_, edits) = wide_frame(&ctx, &mut panel, &session, track, vec![button(to, false)]);
    assert_eq!(edits.len(), 2);
    session.apply(session.stamp(), &edits).unwrap();
    let edited = values(&session);
    assert!((edited[16] - 0.25).abs() < 0.001);
    assert!((edited[17] - 0.75).abs() < 0.001);
    assert_eq!(&edited[23..=24], &after_size[23..=24]);

    let (updated, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    assert!(has(&updated, "110 Hz"));
    session.undo(session.stamp()).unwrap();
    assert_eq!(values(&session), after_size);
    let (_, switch) = wide_frame(
        &ctx,
        &mut panel,
        &session,
        track,
        click(text(&updated, "L")),
    );
    session.apply(session.stamp(), &switch).unwrap();
    assert_eq!(values(&session), before_size);
    let (large, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    assert!(has(&large, "Filter 2"));
    assert!(has(&large, "Mod wheel"));
    assert_eq!(
        session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
        match edits[0] {
            Command::SetDeviceParameter { device, .. } => device,
            _ => panic!("filter drag sent a different command"),
        }
    );
}

#[test]
fn large_editor_matrix_drag_and_clear_use_the_signed_routes() {
    let (mut session, track) = project();
    let ctx = editor::test_context();
    let mut panel = DeviceEditor::default();
    let (closed, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    wide_frame(
        &ctx,
        &mut panel,
        &session,
        track,
        click(text(&closed, &device_name("volt"))),
    );
    let (large, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    wide_frame(
        &ctx,
        &mut panel,
        &session,
        track,
        click(text(&large, "Mod")),
    );
    let (matrix, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    for &name in ROUTES.sources.iter().chain(ROUTES.destinations) {
        assert!(has(&matrix, name), "missing route label {name}");
    }

    let row = text(&matrix, "Amp Env");
    let column = matrix
        .iter()
        .rev()
        .filter_map(|shape| editor::find_text_position(std::slice::from_ref(shape), "Pitch"))
        .find(|position| position.x > row.x)
        .expect("matrix Pitch column");
    let from = egui::pos2(column.x, row.y + 8.0);
    let to = from - egui::vec2(0.0, 35.0);
    for events in [
        vec![Event::PointerMoved(from), button(from, true)],
        vec![Event::PointerMoved(to)],
    ] {
        assert!(
            wide_frame(&ctx, &mut panel, &session, track, events)
                .1
                .is_empty()
        );
    }
    let (_, edits) = wide_frame(&ctx, &mut panel, &session, track, vec![button(to, false)]);
    let before = values(&session);
    assert_eq!(edits.len(), 1, "{edits:?}");
    session.apply(session.stamp(), &edits).unwrap();
    let routed = values(&session);
    assert!(routed[64] > 0.65, "drag read back as {}", routed[64]);
    assert_eq!(&routed[65..106], &before[65..106]);

    let (matrix, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    let (_, clear) = wide_frame(
        &ctx,
        &mut panel,
        &session,
        track,
        click(text(&matrix, "Clear all")),
    );
    session.apply(session.stamp(), &clear).unwrap();
    assert_eq!(values(&session), before);
    session.undo(session.stamp()).unwrap();
    assert_eq!(values(&session), routed);
    session.undo(session.stamp()).unwrap();
    assert_eq!(values(&session), before);
}

#[test]
fn all_large_tabs_fit_the_docked_device_strip() {
    let (session, track) = project();
    let ctx = editor::test_context();
    let mut panel = DeviceEditor::default();
    let (closed, _) = editor::frame(&ctx, &mut panel, &session, track, None);
    editor::frame(
        &ctx,
        &mut panel,
        &session,
        track,
        Some(text(&closed, &device_name("volt"))),
    );
    for page in ["Env", "LFO", "Mod", "Macro", "Filter", "Osc"] {
        let (open, _) = editor::frame(&ctx, &mut panel, &session, track, None);
        let (_, commands) =
            editor::frame(&ctx, &mut panel, &session, track, Some(text(&open, page)));
        assert!(commands.is_empty());
    }
}

#[test]
fn volt_filter_displays_only_available_rendered_audio() {
    let (session, _) = project();
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"][0]["midiClips"] = json!([{
        "startBeat":0, "lengthBeats":4, "active":true,
        "notes":[{"pitch":60,"start":0,"length":2,"velocity":0.8}]
    }]);
    let session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut renderer = ndms_engine::Renderer::prepare(session.document(), 44_100).unwrap();
    let stamp = ndms_realtime::GraphStamp {
        generation: session.stamp().generation,
        revision: session.stamp().revision,
    };
    let meters = crate::playback::DeviceMeters::observe(&mut renderer, stamp)
        .unwrap()
        .unwrap();
    let (mut transport, mut renderer) = ndms_realtime::connect(renderer, stamp);
    let mut panel = DeviceEditor {
        device_meters: Some(meters),
        ..Default::default()
    };
    let ctx = editor::test_context();
    let (closed, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    wide_frame(
        &ctx,
        &mut panel,
        &session,
        track,
        click(text(&closed, &device_name("volt"))),
    );
    let (large, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    wide_frame(
        &ctx,
        &mut panel,
        &session,
        track,
        click(text(&large, "Filter")),
    );
    let ink = theme::role("TextAxis").gamma_multiply_u8(0x8C); // FilterGraphBase.cs:30
    let has_spectrum = |shapes: &Shapes| {
        shapes.iter().any(|shape| match &shape.shape {
            Shape::Path(line) => line.stroke.color == egui::epaint::ColorMode::Solid(ink),
            _ => false,
        })
    };
    let (quiet, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    assert!(!has_spectrum(&quiet));

    transport.play();
    for _ in 0..16 {
        renderer.process(&mut [[0.0; 2]; 128]);
    }
    let (playing, _) = wide_frame(&ctx, &mut panel, &session, track, vec![]);
    assert!(has_spectrum(&playing));
}
