// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Event, Modifiers, PointerButton, RawInput, Shape};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::json;

use super::*;
use crate::devices_editor::{Card, Chain, DeviceEditor, filter_graph, parameters, tests as editor};

fn project() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 1, "name": "Operator test", "instrument": {"kind": 9}}]
            }))
            .unwrap(),
    )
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

#[test]
fn routing_drag_commits_once_to_saved_algorithm_and_undo_restores_it() {
    let mut session = project();
    let mut devices = DeviceEditor::default();
    let ctx = editor::test_context();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let (closed, _) = editor::frame(&ctx, &mut devices, &session, track, None);
    let title = editor::text_position(&closed, "Operator");
    editor::frame(&ctx, &mut devices, &session, track, Some(title));
    let mut frame = |session: &ProjectSession, events| {
        editor::frame_with_events(&ctx, &mut devices, session, track, events)
    };
    let (open, _) = frame(&session, vec![]);
    frame(&session, click(editor::text_position(&open, "Algorithm")));
    let (open, _) = frame(&session, vec![]);
    let a = editor::text_position(&open, "A");
    let c = editor::text_position(&open, "C");
    let d = editor::text_position(&open, "D");
    editor::text_position(&open, "11");
    let original = values(&session);
    let start = [Event::PointerMoved(a), button(a, true)];
    let (_, edits) = frame(&session, start.to_vec());
    assert!(edits.is_empty());
    let (preview, edits) = frame(&session, vec![Event::PointerMoved(c)]);
    assert!(edits.is_empty());
    assert!(editor::text_position(&preview, "A").distance(c) < 1.0);
    let (_, edits) = frame(&session, vec![button(c, false)]);
    let algo = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == 9)
        .unwrap()
        .parameters
        .iter()
        .position(|p| p.id == "algo")
        .unwrap();
    assert!(
        matches!(
            edits.as_slice(),
            [Command::SetDeviceParameter { device: id, index, value }]
                if *id == device && *index == algo && (*value - 0.1).abs() < 1e-8
        ),
        "{edits:?}"
    );
    session.apply(session.stamp(), &edits).unwrap();
    let mut updated = original.clone();
    updated[algo] = 0.1;
    assert_eq!(values(&session), updated);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("operator.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(values(&reopened), updated);
    let (new_layout, _) = frame(&session, vec![]);
    let a2 = editor::text_position(&new_layout, "A");
    let c2 = editor::text_position(&new_layout, "C");
    assert!(a2.x < c2.x);
    session.undo(session.stamp()).unwrap();
    assert_eq!(values(&session), original);

    frame(&session, vec![]);
    frame(&session, vec![Event::PointerMoved(d), button(d, true)]);
    frame(&session, vec![Event::PointerMoved(a)]);
    let (_, edits) = frame(&session, vec![button(a, false)]);
    assert!(edits.is_empty(), "backward routes must be rejected");

    frame(&session, start.to_vec());
    frame(&session, vec![Event::PointerMoved(c)]);
    frame(
        &session,
        vec![Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    let (_, edits) = frame(&session, vec![button(c, false)]);
    assert!(edits.is_empty(), "Escape must cancel the captured drag");

    frame(&session, start.to_vec());
    frame(&session, vec![Event::PointerMoved(c)]);
    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "New revision".into(),
            }],
        )
        .unwrap();
    let (_, edits) = frame(&session, vec![button(c, false)]);
    assert!(edits.is_empty(), "stale routing drag must be cancelled");
    assert_eq!(values(&session), original);

    let (panel, _) = frame(&session, vec![]);
    let tenth = editor::text_position(&panel, "10");
    let (_, edits) = frame(
        &session,
        vec![
            Event::PointerMoved(tenth),
            button(tenth, true),
            button(tenth, false),
        ],
    );
    session.apply(session.stamp(), &edits).unwrap();
    assert!((values(&session)[algo] - 0.9).abs() < 1e-6);
    let (panel, _) = frame(&session, vec![]);
    let a = editor::text_position(&panel, "A");
    let out = editor::text_position(&panel, "out");
    frame(&session, vec![Event::PointerMoved(a), button(a, true)]);
    frame(&session, vec![Event::PointerMoved(out)]);
    let (_, edits) = frame(&session, vec![button(out, false)]);
    assert!(matches!(
        edits.as_slice(),
        [Command::SetDeviceParameter { value: 1.0, .. }]
    ));
    session.apply(session.stamp(), &edits).unwrap();
    assert_eq!(values(&session)[algo], 1.0);
}

fn spectrum_frame(
    ctx: &Context,
    session: &ProjectSession,
    audio: &[f32],
    events: Vec<Event>,
) -> egui::FullOutput {
    let node = &session.document().manifest()["tracks"][0];
    let track = session.track_id(0).unwrap();
    let card = Card {
        id: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
        stage: DeviceKind::Instrument,
        slot: 0,
        value: &node["instrument"],
    };
    let chain = Chain {
        session,
        track,
        tracks: std::slice::from_ref(node),
        node,
        len: 1,
        language: Default::default(),
    };
    let values = Ok(values(session));
    let params = parameters(card.stage, card.value, Some(&values)).unwrap();
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(248.0, 500.0))),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut commands = Vec::new();
                show(
                    ui,
                    card,
                    chain,
                    &params,
                    &mut commands,
                    Some((&[], 48_000.0, audio)),
                    None,
                );
                assert!(commands.is_empty());
                assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
            });
        },
    )
}

#[test]
fn filter_amp_draws_measured_harmonics_and_clears_when_silent() {
    let ctx = editor::test_context();
    let session = project();
    let mut audio = [0.0; filter_graph::SPECTRUM_SAMPLES];
    let initial = spectrum_frame(&ctx, &session, &audio, vec![]);
    let filter = editor::text_position(&initial.shapes, "Filter · Amp");
    spectrum_frame(
        &ctx,
        &session,
        &audio,
        vec![
            Event::PointerMoved(filter),
            button(filter, true),
            button(filter, false),
        ],
    );
    for (i, sample) in audio.iter_mut().enumerate() {
        let phase = std::f32::consts::TAU * i as f32 * 32.0 / filter_graph::SPECTRUM_SAMPLES as f32;
        *sample = 0.5 * phase.sin() + 0.25 * (phase * 2.0).sin();
    }
    let sounding = spectrum_frame(&ctx, &session, &audio, vec![]);
    let spectrum = |output: &egui::FullOutput| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Path(path)
                if path.stroke.color
                    == egui::epaint::ColorMode::Solid(theme::SOLO.gamma_multiply(0.7)) =>
            {
                Some(path.points.clone())
            }
            _ => None,
        })
    };
    let points = spectrum(&sounding).expect("missing measured spectrum");
    let first_peak = points[52..63]
        .iter()
        .map(|p| p.y)
        .min_by(f32::total_cmp)
        .unwrap();
    let second_peak = points[69..77]
        .iter()
        .map(|p| p.y)
        .min_by(f32::total_cmp)
        .unwrap();
    assert!(first_peak < second_peak);
    assert!(second_peak + 40.0 < points[65].y);
    assert!(editor::find_text_position(&sounding.shapes, "Routing").is_none());

    audio.fill(0.0);
    let silent = spectrum_frame(&ctx, &session, &audio, vec![]);
    assert!(spectrum(&silent).is_none());
}

#[test]
fn filter_plot_can_show_a_named_lane_and_picker_includes_algorithms() {
    use crate::control_automation::{Request, take};
    let ctx = editor::test_context();
    let session = project();
    let doc = session.document();
    let node = &doc.manifest()["tracks"][0]["instrument"];
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let index = |id| ndms_session::builtin_instrument_parameter_index(9, id).unwrap();
    let indices = parameters::automation_parameters(doc, DeviceKind::Instrument, node)
        .map(|(i, ..)| i)
        .collect::<Vec<_>>();
    for id in ["filfreq", "filreso", "feedback", "drel", "adcurve", "algo"] {
        assert!(indices.contains(&index(id)), "{id}");
    }
    let frame = |events| spectrum_frame(&ctx, &session, &[], events);
    let click = |pos| {
        vec![
            Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]
    };
    let filter = editor::text_position(&frame(vec![]).shapes, "Filter · Amp");
    frame(click(filter));
    let graph = frame(vec![]);
    let pos = graph
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Rect(r) if r.fill == theme::WELL && (r.rect.height() - 104.).abs() < 0.1 => {
                Some(r.rect.center())
            }
            _ => None,
        })
        .unwrap();
    let secondary = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(vec![
        Event::PointerMoved(pos),
        secondary(true),
        secondary(false),
    ]);
    let show = editor::text_position(&frame(vec![]).shapes, "Show automation");
    frame(click(show));
    assert!(
        matches!(take(&ctx),Some((stamp,Request::Show(Some(t),ndms_session::AutomationTarget::Device{device:id,param}))) if stamp == session.stamp() && t == track && id == device && param == index("filfreq"))
    );
}

#[test]
fn instrument_lane_picker_and_engine_agree_on_every_continuous_control() {
    let session = project();
    for kind in [0, 1, 2, 5, 6, 7, 8, 9, 11, 13, 14, 15, 16, 17] {
        let row = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|row| row.kind == kind)
            .unwrap();
        let mut available = parameters::automation_parameters(
            session.document(),
            DeviceKind::Instrument,
            &json!({"kind":kind}),
        )
        .map(|(i, ..)| i)
        .collect::<Vec<_>>();
        available.sort_unstable();
        let named = (0..row.parameters.len())
            .filter(|&i| ndms_instruments::named_automation_parameter(kind, i).is_some())
            .collect::<Vec<_>>();
        assert_eq!(available, named, "{}", row.slug);
    }
}

#[test]
fn implicit_synth_exposes_the_same_lanes_as_an_explicit_synth() {
    let session = project();
    let controls = |node| {
        parameters::automation_parameters(session.document(), DeviceKind::Instrument, &node)
            .collect::<Vec<_>>()
    };
    let explicit = controls(json!({"kind":0}));
    assert!(!explicit.is_empty());
    assert_eq!(controls(json!(null)), explicit);
    assert_eq!(controls(json!({})), explicit);
    assert!(controls(json!({"pluginId":"external"})).is_empty());
}

#[test]
fn operator_physical_units_cover_the_persisted_layout_and_round_like_the_engine() {
    let session = project();
    let synth = &session.document().manifest()["tracks"][0]["instrument"];
    let native = Ok(values(&session));
    let fields = parameters(DeviceKind::Instrument, synth, Some(&native)).unwrap();
    assert_eq!(fields.len(), 64);
    let scale = |id: &str| {
        let index = ndms_session::builtin_instrument_parameter_index(KIND, id).unwrap();
        units::definition(index, 5.).1
    };
    for (i, value) in values(&session).into_iter().enumerate() {
        let (name, unit) = units::definition(i, 2.);
        assert_eq!(fields[i].name(), name);
        let text = unit.format(value.into());
        assert!(unit.parse(&text).is_some(), "{name} {text}");
        for invalid in ["NaN", "∞", "1/0", "2 watts"] {
            assert_eq!(unit.parse(invalid), None, "{name} {invalid}");
        }
    }
    for op in ["a", "b", "c", "d"] {
        let field = |suffix| scale(&format!("{op}{suffix}"));
        for (i, ratio) in [
            0.5, 1., 2., 3., 4., 5., 6., 7., 8., 9., 10., 11., 12., 13., 14., 16.,
        ]
        .into_iter()
        .enumerate()
        {
            let raw = i as f64 / 15.;
            assert_eq!(field("coarse").format(raw), format!("×{ratio}"));
            assert_eq!(field("coarse").parse(&format!("{ratio}")), Some(raw));
        }
        assert_eq!(field("coarse").parse("×15"), None);
        assert_eq!(field("semi").format(0.3125), "−5");
        assert_eq!(field("semi").format(0.6875), "+5");
        assert_eq!(field("semi").parse("−7 st"), Some(0.5 - 7. / 24.));
        assert_eq!(field("fine").format(1.), "+48 c");
        assert_eq!(field("fine").parse("−24 ¢"), Some(0.25));
        assert_eq!(field("level").format(0.), "−∞ dB");
        assert_eq!(field("sus").format(0.5), "−6.0 dB");
        assert_eq!(field("level").parse("-20 dB"), Some(0.1));
        assert_eq!(field("wave").parse("Saw"), Some(2. / 3.));
        assert_eq!(field("atk").format(0.), "1 ms");
        assert_eq!(field("dec").format(1.), "6.00 s");
        assert_eq!(field("rel").parse("8000 ms"), Some(1.));
        assert_eq!(field("dcurve").parse("−50%"), Some(0.25));
        assert_eq!(field("rcurve").format(1.), "+100%");
        assert_eq!(field("envexp").format(1.), "Exp");
    }
    assert_eq!(scale("filtype").parse("bp"), Some(1.));
    assert_eq!(scale("filfreq").parse("18 kHz"), Some(1.));
    assert_eq!(scale("filfreq").format(0.), "60 Hz");
    assert_eq!(scale("fmdepth").format(1.), "200%");
    assert_eq!(scale("bend").parse("−2.5 st"), Some(0.25));
    assert_eq!(scale("bendrange").parse("±5 st"), Some(4. / 11.));
    assert_eq!(scale("glide").format(0.), "off");
    assert_eq!(scale("glide").parse("1.2 s"), Some(1.));
}

fn click(pos: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        button(pos, true),
        button(pos, false),
    ]
}

#[test]
fn four_operators_and_global_controls_use_the_patch_and_one_history_entry_per_click() {
    let mut session = project();
    let ctx = editor::test_context();
    let mut devices = DeviceEditor::default();
    let track = session.track_id(0).unwrap();
    let mut frame = |session: &ProjectSession, events| {
        let (output, edits) =
            editor::frame_with_events_at_height(&ctx, &mut devices, session, track, events, 1500.);
        (output.shapes, edits)
    };
    let closed = frame(&session, vec![]).0;
    frame(&session, click(editor::text_position(&closed, "Operator")));
    let initial = frame(&session, vec![]).0;
    for text in [
        "Operators",
        "Algorithm",
        "Env",
        "Filter · Amp",
        "A → B",
        "B → C",
        "C → D",
        "D out",
        "×1",
        "−∞ dB",
        "0 c",
        "Pitch",
        "Mod",
        "±2 st",
        "Global",
        "100%",
        "off",
        "Mono",
    ] {
        editor::text_position(&initial, text);
    }
    let original = values(&session);
    for (text, id, raw) in [
        ("±5", "bendrange", 4. / 11.),
        ("±12", "bendrange", 1.),
        ("±2", "bendrange", 1. / 11.),
        ("Mono", "mono", 1.),
        ("Vel → FM", "veltofm", 1.),
        ("Filter · Amp", "", 0.),
        ("HP", "filtype", 0.5),
        ("BP", "filtype", 1.),
        ("½", "filkeytrk", 0.5),
        ("Env", "", 0.),
        ("Exp", "denvexp", 1.),
        ("A", "", 0.),
        ("Exp", "aenvexp", 1.),
        ("B", "", 0.),
        ("Exp", "benvexp", 1.),
        ("C", "", 0.),
        ("Exp", "cenvexp", 1.),
    ] {
        let before = values(&session);
        let panel = frame(&session, vec![]).0;
        let (_, edits) = frame(&session, click(editor::text_position(&panel, text)));
        if id.is_empty() {
            assert!(edits.is_empty());
            continue;
        }
        let index = ndms_session::builtin_instrument_parameter_index(9, id).unwrap();
        assert!(
            matches!(edits.as_slice(), [Command::SetDeviceParameter {index: i, value, ..}] if *i == index && (*value-raw).abs()<1e-6),
            "{text}: {edits:?}"
        );
        session.apply_manual(session.stamp(), &edits).unwrap();
        let mut edited = before.clone();
        edited[index] = raw as f32;
        assert_eq!(values(&session), edited);
        session.undo(session.stamp()).unwrap();
        assert_eq!(values(&session), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(values(&session), edited);
    }
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("operator.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_ne!(values(&reopened), original);
    assert_eq!(values(&reopened), values(&session));
}
