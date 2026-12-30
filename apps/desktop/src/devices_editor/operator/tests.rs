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
                    Live {
                        voices: None,
                        actions: None,
                        scope: &[],
                        spectrum: Some((48_000., audio)),
                        pitch_wheel: None,
                    },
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
    // FilterGraphBase.cs:371-376 reads the spectrum every 33 ms and smooths rise (0.6) / fall (0.15).
    for _ in 0..8 {
        spectrum_frame(&ctx, &session, &audio, vec![]);
    }
    let sounding = spectrum_frame(&ctx, &session, &audio, vec![]);
    let ink = theme::role("TextAxis").gamma_multiply_u8(0x8C); // FilterGraphBase.cs:30
    let spectrum = |output: &egui::FullOutput| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Path(path) if path.stroke.color == egui::epaint::ColorMode::Solid(ink) => {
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
    for _ in 0..60 {
        spectrum_frame(&ctx, &session, &audio, vec![]);
    }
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

fn node_point(frame: &egui::FullOutput, name: &str, vertical: f32) -> Pos2 {
    let bounds = frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(_, node)| {
            (node.label() == Some(name) && !node.is_disabled())
                .then(|| node.bounds())
                .flatten()
        })
        .unwrap_or_else(|| panic!("missing control {name}"));
    egui::pos2(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        bounds.y0 as f32 + vertical * (bounds.y1 - bounds.y0) as f32,
    )
}

#[test]
fn rack_operator_shows_live_envelopes_harmonics_and_an_isolated_wheel() {
    use crate::devices_editor::{
        VoltBendPreview,
        window::{ChildAddress, ChildOpen, PageMode},
    };
    let mut rack = ndms_racks::RackState::empty(ndms_racks::RackKind::Instrument);
    for _ in 0..2 {
        rack.chains.push(ndms_racks::Chain {
            instrument: ndms_racks::Child {
                kind: 9,
                ..Default::default()
            },
            ..Default::default()
        });
    }
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":1, "instrument":{"kind":3,"state":state},
            "midiClips":[{"startBeat":0,"lengthBeats":2,"active":true,
            "notes":[{"pitch":69,"start":0,"length":1,"velocity":0.8}]}]}]
        }))
        .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let tracks = crate::devices_editor::array(&session.document().manifest()["tracks"]);
    let parent = crate::devices_editor::find_card(&session, track, &tracks[0], device).unwrap();
    let ctx = editor::test_context();
    ctx.enable_accesskit();
    ctx.set_embed_viewports(true);
    let stamp = session.stamp();
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    let mut devices = DeviceEditor {
        device_meters: crate::playback::DeviceMeters::observe(&mut renderer, graph).unwrap(),
        ..Default::default()
    };
    let meters = devices
        .device_meters
        .as_ref()
        .unwrap()
        .rack(&session, track, ndms_engine::RackAddress::Instrument)
        .unwrap()
        .clone();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
    let mut preview = VoltBendPreview::default();
    control.play();
    devices.open_child(
        &ctx,
        parent,
        Chain {
            session: &session,
            track,
            tracks,
            node: &tracks[0],
            len: 1,
            language: Default::default(),
        },
        ChildOpen {
            address: ChildAddress::Rack {
                outer_chain: None,
                chain: 1,
                stage: DeviceKind::Instrument,
                slot: 0,
            },
            mode: PageMode::Gui,
        },
    );
    let mut frame = |events| {
        let mut edits = vec![];
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280., 920.))),
                events,
                ..Default::default()
            },
            |ctx| {
                edits.clear();
                devices.show_window(
                    ctx,
                    &session,
                    crate::settings::Language::English,
                    false,
                    &mut edits,
                    |_, _| {},
                );
                preview.update(ctx, Some(&mut control), Some(&session), true);
            },
        );
        let mut pcm = [[0.; 2]; 256];
        audio.process(&mut pcm);
        assert!(pcm.iter().any(|frame| frame[0].abs() > 1e-6));
        assert_eq!(control.delivered_controller(0, 128), None);
        (output, edits)
    };
    for _ in 0..3 {
        frame(vec![]);
    }
    let panel = frame(vec![]).0;
    let pos = node_point(&panel, "Pitch bend", 0.16);
    let positions = |slot: usize| {
        [0, 1].map(|chain| {
            let mut row = [0.; 42];
            assert_eq!(meters.instrument_scope(chain, &mut row), 42);
            row[slot]
        })
    };
    assert_eq!(positions(40), [0.5, 0.5]);
    assert!(
        frame(vec![Event::PointerMoved(pos), button(pos, true)])
            .1
            .is_empty()
    );
    assert_eq!(positions(40)[0], 0.5);
    assert!(positions(40)[1] > 0.6);
    frame(vec![button(pos, false)]);
    assert_eq!(positions(40), [0.5, 0.5]);
    let modulator = node_point(&panel, "Mod Wheel control", 0.2);
    assert!(
        frame(vec![
            Event::PointerMoved(modulator),
            button(modulator, true)
        ])
        .1
        .is_empty()
    );
    let held = positions(41);
    assert_eq!(held[0], 0.);
    assert!(held[1] > 0.6, "{held:?}");
    assert_eq!(frame(vec![button(modulator, false)]).1.len(), 1);
    assert_eq!(positions(41), [0., 0.]);
    frame(click(editor::text_position(&panel.shapes, "Env")));
    let env = frame(vec![]).0;
    assert_eq!(
        env.shapes
            .iter()
            .filter(|s| matches!(&s.shape,Shape::Circle(c) if (c.radius-3.2).abs()<0.01))
            .count(),
        1
    );
    frame(click(editor::text_position(&env.shapes, "Filter · Amp")));
    let filter = frame(vec![]).0;
    assert_eq!(filter.shapes.iter().filter(|s|matches!(&s.shape,Shape::LineSegment{stroke, ..} if stroke.color==theme::color(theme::SOLO) && stroke.width>1.)).count(),32);
    let edits = frame(click(editor::text_position(&filter.shapes, "HP"))).1;
    assert_eq!(edits.len(), 1);
    let before = session.rack_state(device).unwrap();
    session.apply_manual(stamp, &edits).unwrap();
    let after = session.rack_state(device).unwrap();
    assert_eq!(before.chains[0], after.chains[0]);
    assert_eq!(
        ndms_instruments::parameter_values(9, after.chains[1].instrument.payload.bytes()).unwrap()
            [34],
        0.5
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(device).unwrap(), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(device).unwrap(), after);
}

#[test]
fn played_track_follows_the_performance_wheels_and_centering_does_not_edit_the_patch() {
    let mut session = project();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .apply_manual(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 42,
                value: 1.,
            }],
        )
        .unwrap();
    let stamp = session.stamp();
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let ctx = editor::test_context();
    ctx.enable_accesskit();
    let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    let mut devices = DeviceEditor {
        device_meters: crate::playback::DeviceMeters::observe(&mut renderer, graph).unwrap(),
        ..Default::default()
    };
    let mut preview = crate::devices_editor::VoltBendPreview::default();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
    control.play();
    let events = [
        ndms_midi::MidiEventKind::NoteOn {
            note_id: 1,
            pitch: 69,
            velocity: 1.,
        },
        ndms_midi::MidiEventKind::ControlChange {
            controller: 1,
            value: 64,
        },
    ]
    .map(|kind| {
        ndms_engine::LiveMidiEvent::new(ndms_midi::MidiEvent {
            track: 0,
            frame_offset: 0,
            role: 0,
            channel: 0,
            kind,
        })
    });
    control.enqueue_live_midi(graph, &events).unwrap();
    let mut draw = |events| {
        devices.refresh(&session, Some(track));
        let out = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(760., 840.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut commands = vec![];
                    devices.show(ui, &session, Some(track), &mut commands);
                    assert!(commands.is_empty());
                });
                preview.update(ctx, Some(&mut control), Some(&session), true);
            },
        );
        let mut pcm = [[0.; 2]; 512];
        audio.process(&mut pcm);
        assert!(pcm.iter().any(|s| s[0].abs() > 1e-6));
        // The wheel writes `bend` itself, not a MIDI wheel (OperatorInstrumentCard.cs:273).
        assert_eq!(control.delivered_controller(0, 128), None);
        let mut scope = [0.; ndms_instruments::GRAIN_SCOPE_VALUES];
        let mut tap = [0.; crate::devices_editor::filter_graph::SPECTRUM_SAMPLES];
        let meters = devices.device_meters.as_ref().unwrap();
        let (scope, ..) = meters.read(&session, track, &mut scope, &mut tap).unwrap();
        (out, scope[40])
    };
    let closed = draw(vec![]).0;
    draw(click(editor::text_position(&closed.shapes, "Operator")));
    let panel = draw(vec![]).0;
    editor::text_position(&panel.shapes, "50%");
    editor::text_position(&panel.shapes, "1/1");
    let pos = node_point(&panel, "Pitch bend", 0.15);
    assert!(draw(vec![Event::PointerMoved(pos), button(pos, true)]).1 > 0.6);
    assert_eq!(draw(vec![button(pos, false)]).1, 0.5);
    assert_eq!(session.stamp(), stamp);
    assert_eq!(values(&session)[43..46], [0.5, 1. / 11., 0.]);
}

fn audition(session: &ProjectSession) -> [[f32; 2]; 1024] {
    let doc = session.document();
    let mut op =
        ndms_instruments::Instrument::prepare(doc, &doc.manifest()["tracks"][0], 48_000).unwrap();
    let mut pcm = [[0.; 2]; 1024];
    op.process(
        &mut pcm,
        &[ndms_midi::MidiEvent {
            track: 0,
            role: 0,
            frame_offset: 0,
            channel: 0,
            kind: ndms_midi::MidiEventKind::NoteOn {
                note_id: 1,
                pitch: 69,
                velocity: 0.75,
            },
        }],
    );
    assert!(pcm.iter().any(|s| s[0].abs() > 1e-5));
    pcm
}

#[test]
fn physical_input_drives_the_selected_operator_and_survives_save_undo_and_redo() {
    let mut session = project();
    let track = session.track_id(0).unwrap();
    let mut devices = DeviceEditor::default();
    let ctx = editor::test_context();
    ctx.enable_accesskit();
    ctx.options_mut(|opts| opts.input_options.max_double_click_delay = 0.01);
    let mut frame = |session: &ProjectSession, events| {
        editor::frame_with_events_at_height(&ctx, &mut devices, session, track, events, 1400.)
    };
    let original = audition(&session);
    let first = frame(&session, vec![]).0;
    frame(
        &session,
        click(editor::text_position(&first.shapes, "Operator")),
    );
    for (name, text, index, expected) in [
        ("A Coarse", "×2", 2, 2. / 15.),
        ("B Semi", "−7 st", 61, 0.5 - 7. / 24.),
        ("C Fine", "+24 c", 19, 0.75),
        ("D Level", "-20 dB", 28, 0.1),
        ("Mod Wheel", "75%", 45, 0.75),
        ("Glide", "1.20 s", 39, 1.),
        ("FM Depth", "150%", 38, 0.75),
        ("Env", "", 0, 0.),
        ("B", "", 0, 0.),
        ("B Attack", "4 s", 14, 1.),
        ("B Decay", "2 ms", 15, 0.),
        ("B Sustain", "-20 dB", 16, 0.1),
        ("B Release", "8 s", 17, 1.),
        ("B Decay Curve", "-50%", 51, 0.25),
        ("B Release Curve", "+50%", 52, 0.75),
        ("Key to Level", "80%", 41, 0.8),
        ("Vel to Level", "15%", 47, 0.15),
    ] {
        let panel = frame(&session, vec![]).0;
        if text.is_empty() {
            frame(&session, click(editor::text_position(&panel.shapes, name)));
            continue;
        }
        let before = values(&session);
        let pos = node_point(&panel, name, 0.5);
        frame(&session, vec![Event::PointerMoved(pos), button(pos, true)]);
        frame(&session, vec![button(pos, false)]);
        frame(&session, vec![]);
        assert!(ctx.wants_keyboard_input(), "{name}");
        assert!(frame(&session, vec![Event::Text(text.into())]).1.is_empty());
        let enter = [true, false].map(|pressed| Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let edits = frame(&session, enter.to_vec()).1;
        assert!(
            matches!(edits.as_slice(), [Command::SetDeviceParameter {index:i,value,..}] if *i==index && (*value-expected).abs()<1e-6),
            "{name} {edits:?}"
        );
        session.apply_manual(session.stamp(), &edits).unwrap();
        let mut after = before.clone();
        after[index] = expected as f32;
        assert_eq!(values(&session), after);
        session.undo(session.stamp()).unwrap();
        assert_eq!(values(&session), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(values(&session), after);
    }
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("typed.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(values(&reopened), values(&session));
    let played = audition(&session);
    assert_ne!(played, original);
    assert_eq!(audition(&reopened), played);
}

#[test]
fn wave_buttons_and_algorithm_tiles_show_the_actual_outlets() {
    let mut session = project();
    let track = session.track_id(0).unwrap();
    let mut devices = DeviceEditor::default();
    let ctx = editor::test_context();
    ctx.enable_accesskit();
    let mut frame = |session: &ProjectSession, events| {
        editor::frame_with_events_at_height(&ctx, &mut devices, session, track, events, 1400.)
    };
    let first = frame(&session, vec![]).0;
    frame(
        &session,
        click(editor::text_position(&first.shapes, "Operator")),
    );
    for (op, letter) in NAMES.iter().enumerate() {
        for (name, wave) in [("Tri", 1), ("Saw", 2), ("Sqr", 3), ("Sin", 0)] {
            let panel = frame(&session, vec![]).0;
            let pos = node_point(&panel, &format!("{letter} {name}"), 0.5);
            let edits = frame(&session, click(pos)).1;
            let mut expected = values(&session);
            expected[5 + op * 8] = wave as f32 / 3.;
            session.apply_manual(session.stamp(), &edits).unwrap();
            assert_eq!(values(&session), expected);
        }
    }
    let outlets = [
        "BCDo", "CCDo", "BDDo", "BDoo", "DDDo", "BoDo", "Dooo", "BCoo", "oDoo", "Cooo", "oooo",
    ];
    for algo in (1..11).chain([0]) {
        let ops = frame(&session, vec![]).0;
        frame(
            &session,
            click(editor::text_position(&ops.shapes, "Algorithm")),
        );
        let panel = frame(&session, vec![]).0;
        let tile = editor::text_position(&panel.shapes, &(algo + 1).to_string());
        let edits = frame(&session, click(tile)).1;
        assert!(
            matches!(edits.as_slice(), [Command::SetDeviceParameter{index:0,value,..}] if *value==algo as f64/10.),
            "{edits:?}"
        );
        session.apply_manual(session.stamp(), &edits).unwrap();
        frame(
            &session,
            click(editor::text_position(&panel.shapes, "Operators")),
        );
        let ops = frame(&session, vec![]).0;
        for (op, dest) in "ABCD".chars().zip(outlets[algo].chars()) {
            let text = if dest == 'o' {
                format!("{op} out")
            } else {
                format!("{op} → {dest}")
            };
            editor::text_position(&ops.shapes, &text);
        }
    }
}

#[test]
fn coarse_knob_level_and_modulation_have_one_commit_and_cancel_stale_drags() {
    let mut session = project();
    let track = session.track_id(0).unwrap();
    let mut devices = DeviceEditor::default();
    let ctx = editor::test_context();
    ctx.enable_accesskit();
    ctx.options_mut(|opts| opts.input_options.max_double_click_delay = 0.01);
    let mut frame = |session: &ProjectSession, events| {
        editor::frame_with_events_at_height(&ctx, &mut devices, session, track, events, 1400.)
    };
    let first = frame(&session, vec![]).0;
    frame(
        &session,
        click(editor::text_position(&first.shapes, "Operator")),
    );
    for (name, index, delta) in [
        ("A Coarse control", 2, egui::vec2(0., -30.)),
        ("D Level control", 28, egui::vec2(-15., 0.)),
        ("Mod Wheel control", 45, egui::vec2(0., -16.)),
    ] {
        let before = values(&session);
        let panel = frame(&session, vec![]).0;
        let pos = node_point(&panel, name, 0.5);
        let end = pos + delta;
        let start = vec![Event::PointerMoved(pos), button(pos, true)];
        let drag = vec![Event::PointerMoved(end)];
        let release = vec![button(end, false)];
        for events in [start.clone(), drag.clone()] {
            assert!(frame(&session, events).1.is_empty(), "{name}");
        }
        let edits = frame(&session, release.clone()).1;
        assert!(
            matches!(edits.as_slice(),[Command::SetDeviceParameter{index:i,..}] if *i==index),
            "{name} {edits:?}"
        );
        session.apply_manual(session.stamp(), &edits).unwrap();
        let updated = values(&session);
        match index {
            2 => assert_eq!(updated[index], 4. / 15.),
            28 => assert!(updated[index] < 0.5),
            _ => assert!(updated[index] > 0.5),
        }
        for events in [start, drag] {
            assert!(frame(&session, events).1.is_empty(), "{name}");
        }
        session.undo(session.stamp()).unwrap();
        assert!(frame(&session, release).1.is_empty(), "{name}");
        assert_eq!(values(&session), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(values(&session), updated);
    }
}

#[test]
fn every_control_that_accepts_a_value_edits_the_patch_and_the_spring_wheel_accepts_none() {
    use egui::accesskit::{Action, ActionData, ActionRequest};
    let mut session = project();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let mut devices = DeviceEditor::default();
    let ctx = editor::test_context();
    ctx.enable_accesskit();
    let mut frame = |session: &ProjectSession, events| {
        editor::frame_with_events_at_height(&ctx, &mut devices, session, track, events, 1400.)
    };
    let first = frame(&session, vec![]).0;
    frame(
        &session,
        click(editor::text_position(&first.shapes, "Operator")),
    );
    let request = |action, target, value| {
        vec![Event::AccessKitActionRequest(ActionRequest {
            action,
            target,
            data: Some(ActionData::NumericValue(value)),
        })]
    };
    let nodes = frame(&session, vec![])
        .0
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes;
    let original = values(&session);
    let mut edited = std::collections::BTreeSet::new();
    for (id, node) in &nodes {
        if !node.supports_action(Action::SetValue) {
            continue;
        }
        let name = node.label().unwrap();
        let (min, max) = (
            node.min_numeric_value().unwrap(),
            node.max_numeric_value().unwrap(),
        );
        let wanted = if node.numeric_value().unwrap() <= (min + max) * 0.5 {
            max
        } else {
            min
        };
        let edits = frame(&session, request(Action::SetValue, *id, wanted)).1;
        let [
            Command::SetDeviceParameter {
                device: owner,
                index,
                value,
            },
        ] = edits.as_slice()
        else {
            panic!("{name}: {edits:?}");
        };
        assert_eq!((*owner, *value), (device, wanted), "{name}");
        edited.insert(*index);
        session.apply_manual(session.stamp(), &edits).unwrap();
        let mut expected = original.clone();
        expected[*index] = wanted as f32;
        assert_eq!(values(&session), expected, "{name}");
        session.undo(session.stamp()).unwrap();
        assert_eq!(values(&session), original, "{name}");
    }
    let operators = (0..OUT).flat_map(|op| [2 + op * 8, 3 + op * 8, 4 + op * 8, 60 + op]);
    assert_eq!(
        edited,
        operators.chain([1, 35, 37, 38, 39, 40, 45]).collect()
    );

    let (wheel, node) = nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Pitch bend"))
        .unwrap();
    assert!(!node.is_disabled() && node.supports_action(Action::Focus));
    for action in [Action::SetValue, Action::Increment, Action::Decrement] {
        assert!(!node.supports_action(action), "{action:?}");
        let (output, edits) = frame(&session, request(action, *wheel, 0.));
        assert!(edits.is_empty(), "{action:?}: {edits:?}");
        let nodes = output.platform_output.accesskit_update.unwrap().nodes;
        let (_, after) = nodes.iter().find(|(id, _)| id == wheel).unwrap();
        assert_eq!(after.numeric_value(), node.numeric_value(), "{action:?}");
    }
}

#[test]
fn factory_operator_patches_display_ratios_and_preserve_all_controls_and_audio() {
    use ndms_session::preset::{PresetTarget, factory_catalog};
    let folder = tempfile::tempdir().unwrap();
    let presets = factory_catalog()
        .iter()
        .filter(|p| p.kind == DeviceKind::Instrument && p.builtin_kind == KIND);
    let mut count = 0;
    for preset in presets {
        let mut session = project();
        let initial = values(&session);
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::ApplyDevicePreset {
                    target: PresetTarget::InPlace { track, index: 0 },
                    patch: preset.patch(true).unwrap(),
                    tag: Some((preset.id.clone(), preset.name().into())),
                }],
            )
            .unwrap();
        let loaded = values(&session);
        let pcm = audition(&session);
        let panel = spectrum_frame(&editor::test_context(), &session, &[], vec![]);
        for index in [2, 10, 18, 26] {
            let ratio = ndms_instruments::OPERATOR_RATIOS[(loaded[index] * 15.).round() as usize];
            editor::text_position(&panel.shapes, &format!("×{ratio}"));
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(values(&session), initial);
        session.redo(session.stamp()).unwrap();
        assert_eq!(values(&session), loaded);
        let path = folder.path().join(format!("patch-{count}.nota"));
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert_eq!(values(&reopened), loaded);
        assert_eq!(audition(&reopened), pcm);
        count += 1;
    }
    assert_eq!(count, 25);
}
