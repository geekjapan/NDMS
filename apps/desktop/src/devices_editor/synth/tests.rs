// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, CentralPanel, Context, Event, Modifiers, PointerButton, Pos2, RawInput};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::{Value, json};

use crate::devices_editor::{DeviceEditor, tests};

fn legacy_project() -> ProjectSession {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "name": "Keys", "instrument": {"kind": 0}}]
        }))
        .unwrap();
    ProjectSession::new(document)
}

fn frame(
    ctx: &Context,
    editor: &mut DeviceEditor,
    session: &ProjectSession,
    width: f32,
    events: Vec<Event>,
) -> (Vec<egui::epaint::ClippedShape>, Vec<Command>) {
    let track = session.track_id(0).unwrap();
    editor.refresh(session, Some(track));
    let mut commands = Vec::new();
    let output = ctx.run(
        RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(width, 900.0),
            )),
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
                    "{} exceeds {right} at panel width {width}",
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

fn click(shapes: &[egui::epaint::ClippedShape], label: &str) -> Vec<Event> {
    let pos = tests::text_position(shapes, label);
    vec![
        Event::PointerMoved(pos),
        pointer(pos, true),
        pointer(pos, false),
    ]
}

fn instrument(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["instrument"]
}

#[test]
fn legacy_synth_compact_and_large_views_remain_editable_in_a_narrow_panel() {
    let mut session = legacy_project();
    let mut editor = DeviceEditor::default();
    let ctx = tests::test_context();
    let width = 248.0;
    let (shapes, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    frame(&ctx, &mut editor, &session, width, click(&shapes, "Synth"));
    let (compact, _) = frame(&ctx, &mut editor, &session, width, Vec::new());

    for control in ["Cutoff", "Resonance", "Attack", "Release"] {
        tests::text_position(&compact, control);
    }
    assert!(tests::find_text_position(&compact, "Osc").is_none());
    let (_, edits) = frame(&ctx, &mut editor, &session, width, click(&compact, "L"));
    assert!(matches!(
        edits.as_slice(),
        [Command::SetDeviceParameter {
            index: 19,
            value: 0.0,
            ..
        }]
    ));
    session.apply(session.stamp(), &edits).unwrap();

    let (large, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    for control in [
        "Osc",
        "Env",
        "Filter",
        "Wave",
        "Pulse width",
        "Unison",
        "Voices",
    ] {
        tests::text_position(&large, control);
    }
    assert_eq!(instrument(&session)["kind"], 0);
}

#[test]
fn legacy_synth_preset_and_graph_edits_survive_project_save() {
    let mut session = legacy_project();
    let mut editor = DeviceEditor::default();
    let ctx = tests::test_context();
    let width = 940.0;
    let (shapes, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    frame(&ctx, &mut editor, &session, width, click(&shapes, "Synth"));
    let (compact, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    // The whole card is 260 wide (SynthInstrumentCard.cs:41), and its edge and padding take 14.
    assert!((filter_plot(&compact).width() - 246.0).abs() < 1.0);

    let (_, edits) = frame(&ctx, &mut editor, &session, width, click(&compact, "L"));
    session.apply(session.stamp(), &edits).unwrap();
    let (large, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    frame(&ctx, &mut editor, &session, width, click(&large, "Presets"));
    let (menu, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    let (_, edits) = frame(&ctx, &mut editor, &session, width, click(&menu, "Warm Pad"));
    assert!(matches!(&edits[..], [Command::ApplyDevicePreset { .. }]));
    session.apply(session.stamp(), &edits).unwrap();
    let original = values(&session);
    assert_eq!(original[19], 0.0);
    assert_eq!(instrument(&session)["preset"]["id"], "synth/Warm Pad");

    let (osc, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    tests::text_position(&osc, "Warm Pad");
    // The L card is 700 wide, which leaves the wave 480.
    assert!(osc.iter().any(|shape| matches!(&shape.shape,
        egui::Shape::Path(path) if path.points.len() == 481
            && (path.points.last().unwrap().x - path.points[0].x - 480.0).abs() < 0.5
    )));
    frame(&ctx, &mut editor, &session, width, click(&osc, "Env"));
    let (env, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    tests::text_position(&env, "Amplitude envelope");
    let decay = envelope_handles(&env)[1];
    let moved = decay + egui::vec2(16.0, 12.0);
    let edits = drag(
        &ctx,
        &mut editor,
        &session,
        width,
        decay,
        moved,
        |preview| {
            assert!(envelope_handles(preview)[1].distance(moved) < 0.2);
        },
    );
    assert!(matches!(
        &edits[..],
        [
            Command::SetDeviceParameter { index: 2, .. },
            Command::SetDeviceParameter { index: 3, .. }
        ]
    ));
    session.apply(session.stamp(), &edits).unwrap();
    let after_env = values(&session);
    assert!(after_env[2] > original[2]);
    assert!(after_env[3] < original[3]);

    let (env, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    frame(&ctx, &mut editor, &session, width, click(&env, "Filter"));
    let (filter, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    let plot = filter_plot(&filter);
    assert!(plot.width() > 480.0);
    let end = plot.left_top() + egui::vec2(0.35 * plot.width(), 0.3 * plot.height());
    let edits = drag(
        &ctx,
        &mut editor,
        &session,
        width,
        plot.center(),
        end,
        |preview| {
            assert!(preview.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Circle(circle) if circle.radius == 3.5 && (circle.center.x - end.x).abs() < 0.2
        )));
        },
    );
    assert!(matches!(
        &edits[..],
        [
            Command::SetDeviceParameter { index: 5, .. },
            Command::SetDeviceParameter { index: 6, .. }
        ]
    ));
    session.apply(session.stamp(), &edits).unwrap();
    let after_filter = values(&session);
    assert!((after_filter[5] - 0.35).abs() < 1e-5);
    assert!((after_filter[6] - 0.7).abs() < 1e-5);
    session.undo(session.stamp()).unwrap();
    assert_eq!(values(&session), after_env);
    session.redo(session.stamp()).unwrap();

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("synth.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(instrument(&reopened)["kind"], 0);
    assert_eq!(instrument(&reopened)["preset"]["id"], "synth/Warm Pad");
    assert_eq!(values(&reopened), after_filter);
    let state = ndms_session::preset::state(
        &reopened,
        reopened.track_id(0).unwrap(),
        DeviceKind::Instrument,
        0,
    );
    assert!(state.modified);
}

fn values(session: &ProjectSession) -> Vec<f32> {
    ndms_instruments::read_parameter_values(session.document(), instrument(session)).unwrap()
}

fn filter_plot(shapes: &[egui::epaint::ClippedShape]) -> egui::Rect {
    shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect)
                if rect.fill == crate::theme::WELL && (rect.rect.height() - 104.0).abs() < 0.1 =>
            {
                Some(rect.rect)
            }
            _ => None,
        })
        .expect("filter plot")
}

fn envelope_handles(shapes: &[egui::epaint::ClippedShape]) -> Vec<Pos2> {
    let handles = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Circle(circle) if circle.radius == 3.5 => Some(circle.center),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(handles.len(), 3);
    handles
}

fn drag(
    ctx: &Context,
    editor: &mut DeviceEditor,
    session: &ProjectSession,
    width: f32,
    start: Pos2,
    end: Pos2,
    inspect_preview: impl FnOnce(&[egui::epaint::ClippedShape]),
) -> Vec<Command> {
    frame(
        ctx,
        editor,
        session,
        width,
        vec![Event::PointerMoved(start)],
    );
    let (_, edits) = frame(ctx, editor, session, width, vec![pointer(start, true)]);
    assert!(edits.is_empty());
    let (preview, edits) = frame(ctx, editor, session, width, vec![Event::PointerMoved(end)]);
    assert!(edits.is_empty());
    inspect_preview(&preview);
    frame(ctx, editor, session, width, vec![pointer(end, false)]).1
}

#[test]
fn f1916_synth_oscillator_wears_field_radius_and_restores_its_bounds() {
    use crate::theme;
    use ndms_mcp::{AppearanceLook, ThemeDraft};

    let mut session = legacy_project();
    let mut editor = DeviceEditor::default();
    let ctx = tests::test_context();
    theme::install_offscreen(&ctx, false);
    let width = 940.0;
    let (shapes, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    frame(&ctx, &mut editor, &session, width, click(&shapes, "Synth"));
    let (compact, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    let (_, edits) = frame(&ctx, &mut editor, &session, width, click(&compact, "L"));
    session.apply(session.stamp(), &edits).unwrap();

    let mut oscillator = || {
        frame(&ctx, &mut editor, &session, width, Vec::new())
            .0
            .into_iter()
            .find_map(|shape| match shape.shape {
                // NotaGraph.cs:36
                egui::Shape::Rect(rect)
                    if rect.rect.height() == 104.0 && rect.fill == theme::role("BgSunken") =>
                {
                    Some((rect.rect, rect.corner_radius))
                }
                _ => None,
            })
            .expect("Synth oscillator plot")
    };
    let stock = oscillator();
    assert_eq!(stock.1, egui::CornerRadius::same(3));

    let mut draft = theme::templates().studio.data().clone();
    draft["id"] = json!("synthetic-oscillator-roundness");
    for (roundness, expected) in [
        (json!({"scale":0}), 0),
        (json!({"scale":2}), 12), // SkinGeometry.cs:36,61
        (json!({"scale":0,"steps":{"field":12}}), 12),
    ] {
        draft["radius"] = roundness;
        let theme = ThemeDraft::parse(&draft.to_string()).unwrap();
        let worn = theme::SkinPreview::wear_user(&ctx, AppearanceLook::New, &theme, true).unwrap();
        assert_eq!(oscillator(), (stock.0, egui::CornerRadius::same(expected)));
        drop(worn);
        assert_eq!(oscillator(), stock);
    }
}

/// How strongly a label is drawn. A dimmed control keeps its place with less ink.
fn ink(shapes: &[egui::epaint::ClippedShape], label: &str) -> u8 {
    shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                let color = text.galley.job.sections[0].format.color;
                Some(if color == egui::Color32::PLACEHOLDER {
                    text.fallback_color.a()
                } else {
                    color.a()
                })
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {label}"))
}

/// SynthInstrumentCard.cs:147-184: what a tab says, what it dims and the velocity switch.
#[test]
fn legacy_synth_tabs_dim_what_is_silent_and_the_switch_keeps_its_amount() {
    let mut session = legacy_project();
    let mut editor = DeviceEditor::default();
    let ctx = tests::test_context();
    let width = 940.0;
    let set = |session: &mut ProjectSession, values: &[(usize, f64)]| {
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let commands: Vec<_> = values
            .iter()
            .map(|&(index, value)| Command::SetDeviceParameter {
                device,
                index,
                value,
            })
            .collect();
        session.apply(session.stamp(), &commands).unwrap();
    };
    let index = |id: &str| {
        ndms_instruments::REGISTRATIONS[0]
            .parameters
            .iter()
            .position(|parameter| parameter.id == id)
            .unwrap()
    };
    let (wave, filter, velocity) = (index("wave"), index("filtype"), index("velamp"));
    set(
        &mut session,
        &[(19, 0.), (wave, 0.), (filter, 0.), (velocity, 0.6)],
    );
    let (shapes, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    frame(&ctx, &mut editor, &session, width, click(&shapes, "Synth"));

    let (osc, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    tests::text_position(&osc, "wave · pulse width · detune");
    assert!(ink(&osc, "Pulse width") < ink(&osc, "Unison"));
    set(&mut session, &[(wave, 1. / 3.)]);
    let (osc, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    assert_eq!(ink(&osc, "Pulse width"), ink(&osc, "Unison"));

    frame(&ctx, &mut editor, &session, width, click(&osc, "Filter"));
    let (page, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    for label in ["Cutoff", "Resonance", "Env → Cutoff"] {
        assert!(ink(&page, label) < ink(&page, "Type"), "{label}");
    }
    set(&mut session, &[(filter, 1. / 3.)]);
    let (page, _) = frame(&ctx, &mut editor, &session, width, Vec::new());
    assert_eq!(ink(&page, "Cutoff"), ink(&page, "Type"));

    frame(&ctx, &mut editor, &session, width, click(&page, "Env"));
    let mut switch = |session: &mut ProjectSession, label: &str| {
        let (env, _) = frame(&ctx, &mut editor, session, width, Vec::new());
        let (_, edits) = frame(&ctx, &mut editor, session, width, click(&env, label));
        let [Command::SetDeviceParameter { index, value, .. }] = edits[..] else {
            panic!("{edits:?}");
        };
        assert_eq!(index, velocity);
        session.apply(session.stamp(), &edits).unwrap();
        value
    };
    assert_eq!(switch(&mut session, "Vel → Vol 60%"), 0.);
    assert!((switch(&mut session, "Vel → Vol off") - 0.6).abs() < 1e-6);
}
