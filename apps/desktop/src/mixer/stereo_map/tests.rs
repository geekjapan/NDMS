// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use eframe::egui::{Event, FullOutput, Modifiers, accesskit};
use ndms_engine::{Renderer, StereoMeasureGate, StreamingPolicy};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;
use crate::{Desktop, Workspace, song::Assets};

fn project() -> ProjectDocument {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"name":"Lead", "type":0, "pan":0.2, "volume":0.8},
        {"name":"Room", "type":2, "returnIndex":0, "pan":0.8, "volume":0.8},
        {"name":"Muted", "type":0, "pan":-0.4, "volume":0.8, "mute":true},
        {"name":"Group", "type":3},
    ]);
    doc.with_manifest(manifest).unwrap()
}

fn context() -> Context {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.set_embed_viewports(true);
    ctx
}

fn input(events: Vec<Event>, time: f64, modifiers: Modifiers) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0))),
        events,
        modifiers,
        time: Some(time),
        ..Default::default()
    }
}

fn node<'a>(
    output: &'a FullOutput,
    label: &str,
) -> Option<(accesskit::NodeId, &'a accesskit::Node)> {
    output
        .platform_output
        .accesskit_update
        .as_ref()?
        .nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some((*id, node)))
}

fn action(output: &FullOutput, label: &str) -> Event {
    Event::AccessKitActionRequest(accesskit::ActionRequest {
        target: node(output, label)
            .unwrap_or_else(|| panic!("missing {label}"))
            .0,
        action: accesskit::Action::Click,
        data: None,
    })
}

fn plot_frame(
    ctx: &Context,
    session: &ProjectSession,
    stereo: Option<&StereoReadback>,
    input: egui::RawInput,
) -> (FullOutput, MixerInput) {
    let song = Song::read(session, &Assets::empty(false));
    let mut actions = MixerInput::default();
    let output = ctx.run(input, |ctx| {
        actions = MixerInput::default();
        egui::CentralPanel::default().show(ctx, |ui| {
            let manifest = session.document().manifest();
            show(
                ui,
                &song,
                session,
                None,
                stereo,
                &[],
                true,
                [
                    manifest["master"]["pan"].as_f64().unwrap_or(0.0),
                    manifest["transport"]["masterVolume"]
                        .as_f64()
                        .unwrap_or(1.0),
                ],
                |track, _| Values::base(track),
                &mut actions,
            );
        });
    });
    (output, actions)
}

fn node_center(output: &FullOutput, label: &str) -> Pos2 {
    let bounds = node(output, label).unwrap().1.bounds().unwrap();
    pos2(
        ((bounds.x0 + bounds.x1) / 2.0) as f32,
        ((bounds.y0 + bounds.y1) / 2.0) as f32,
    )
}

fn primary(pos: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }
}

#[test]
fn map_click_selects_and_drag_updates_pan_and_volume_in_one_undo() {
    let ctx = context();
    let mut session = ProjectSession::new(project());
    let track = session.track_id(0).unwrap();
    let frame = |session: &ProjectSession, events| {
        let time = ctx.input(|input| input.time) + 0.1;
        plot_frame(&ctx, session, None, input(events, time, Modifiers::NONE))
    };
    let (output, _) = frame(&session, vec![]);
    let p = node_center(&output, "Stereo Map · Lead");
    frame(
        &session,
        vec![Event::PointerMoved(p), primary(p, true, Modifiers::NONE)],
    );
    let (_, action) = frame(&session, vec![primary(p, false, Modifiers::NONE)]);
    assert_eq!(action.selection, Some(MixerSelection::Track(track)));
    assert!(action.commands.is_empty());
    frame(
        &session,
        vec![Event::PointerMoved(p), primary(p, true, Modifiers::NONE)],
    );
    let drag_target = p + vec2(90.0, -21.0);
    let (preview, action) = frame(&session, vec![Event::PointerMoved(drag_target)]);
    assert!(action.commands.is_empty());
    let previewed = preview.shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Circle(circle)
            if circle.fill == track_color(0) && (circle.center - drag_target).length() < 0.01)
    });
    assert!(previewed, "moving the pointer previews the dot position");
    let (_, action) = frame(&session, vec![primary(drag_target, false, Modifiers::NONE)]);
    assert_eq!(action.commands.len(), 2);
    session
        .apply_manual(session.stamp(), &action.commands)
        .unwrap();
    let edited = &session.document().manifest()["tracks"][0];
    assert!(edited["pan"].as_f64().unwrap() > 0.3);
    assert!(edited["volume"].as_f64().unwrap() > 1.0);
    session.undo(session.stamp()).unwrap();
    let original = &session.document().manifest()["tracks"][0];
    assert_eq!(original["pan"], 0.2);
    assert_eq!(original["volume"], 0.8);
    assert!(!session.can_undo());
}

fn key(key: egui::Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn map_drag_changes_pcm_before_commit_and_escape_restores_it() {
    use ndms_engine::MixTarget;

    let ctx = context();
    let session = ProjectSession::new(project());
    let mut renderer = Renderer::prepare_with_sources(
        session.document(),
        48_000,
        [(
            0,
            Arc::new(Audio {
                sample_rate: 48_000,
                frames: vec![[0.25, 0.25]; 4096],
            }),
            0,
        )],
        &Default::default(),
        StreamingPolicy::Memory,
        &Default::default(),
    )
    .unwrap();
    let frame = |events| {
        let time = ctx.input(|input| input.time) + 0.1;
        plot_frame(&ctx, &session, None, input(events, time, Modifiers::NONE))
    };
    let render = |renderer: &mut Renderer| renderer.render(128, 64).unwrap().frames[127];
    let original = render(&mut renderer);
    assert!(original[0] > 0.05 && original[1] > 0.05);
    let stamp = session.stamp();
    let (output, _) = frame(vec![]);
    let p = node_center(&output, "Stereo Map · Lead");
    frame(vec![
        Event::PointerMoved(p),
        primary(p, true, Modifiers::NONE),
    ]);
    let target = p - vec2(570.0, 65.0);
    let (_, drag) = frame(vec![Event::PointerMoved(target)]);
    assert!(drag.commands.is_empty());

    let node = NodeId::Track(0);
    let track = session.track_id(0).unwrap();
    let touches: Vec<_> = mix_previews(&ctx, stamp).collect();
    assert_eq!(
        touches,
        [(Fader::Pan(track), -1.0), (Fader::Volume(track), 1.5)]
    );
    for (mix, (_, value)) in [MixTarget::Pan(node), MixTarget::Volume(node)]
        .into_iter()
        .zip(touches)
    {
        renderer.preview_mix(mix, Some(value as f32)).unwrap();
    }
    let preview = render(&mut renderer);
    assert!(
        (preview[0] - 0.375).abs() < 1e-6 && preview[1].abs() < 1e-6,
        "{preview:?}"
    );
    assert!(!session.can_undo());

    let (_, cancel) = frame(vec![key(egui::Key::Escape, Modifiers::NONE)]);
    assert!(cancel.commands.is_empty());
    assert_eq!(mix_previews(&ctx, stamp).count(), 0);
    renderer.preview_mix(MixTarget::Pan(node), None).unwrap();
    renderer.preview_mix(MixTarget::Volume(node), None).unwrap();
    assert_eq!(render(&mut renderer), original);
    let (_, release) = frame(vec![primary(target, false, Modifiers::NONE)]);
    assert!(release.commands.is_empty());
    assert!(!session.can_undo());
}

#[test]
fn option_click_types_pan_then_tabs_to_db_in_one_undo() {
    let ctx = context();
    let mut session = ProjectSession::new(project());
    let frame = |session: &ProjectSession, events, modifiers| {
        let time = ctx.input(|input| input.time) + 0.1;
        plot_frame(&ctx, session, None, input(events, time, modifiers))
    };
    let (output, _) = frame(&session, vec![], Modifiers::NONE);
    let p = node_center(&output, "Stereo Map · Lead");
    frame(
        &session,
        vec![Event::PointerMoved(p), primary(p, true, Modifiers::ALT)],
        Modifiers::ALT,
    );
    let (_, opened) = frame(
        &session,
        vec![primary(p, false, Modifiers::ALT)],
        Modifiers::ALT,
    );
    assert!(opened.commands.is_empty());
    assert!(egui::Popup::is_any_open(&ctx));
    frame(&session, vec![Event::Text("L30".into())], Modifiers::NONE);
    frame(
        &session,
        vec![key(egui::Key::Tab, Modifiers::NONE)],
        Modifiers::NONE,
    );
    frame(
        &session,
        vec![
            key(egui::Key::A, Modifiers::COMMAND),
            Event::Text("−6 dB".into()),
        ],
        Modifiers::COMMAND,
    );
    let (_, action) = frame(
        &session,
        vec![key(egui::Key::Enter, Modifiers::NONE)],
        Modifiers::NONE,
    );
    assert_eq!(action.commands.len(), 2);
    session
        .apply_manual(session.stamp(), &action.commands)
        .unwrap();
    let track = &session.document().manifest()["tracks"][0];
    assert_eq!(track["pan"], -0.3);
    assert!((track["volume"].as_f64().unwrap() - 0.501_187_233_627_272_2).abs() < 1e-12);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
    let track = &session.document().manifest()["tracks"][0];
    assert_eq!(track["pan"], 0.2);
    assert_eq!(track["volume"], 0.8);
}

#[test]
fn master_map_handle_selects_without_editing_at_its_linear_gain_position() {
    let ctx = context();
    let document = project();
    let mut manifest = document.manifest().clone();
    manifest["master"]["pan"] = json!(-0.5);
    manifest["transport"]["masterVolume"] = json!(0.75);
    manifest["tracks"][0]["volume"] = json!(1.5);
    manifest["tracks"][1]["volume"] = json!(0.0);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let frame = |events| {
        let time = ctx.input(|input| input.time) + 0.1;
        plot_frame(&ctx, &session, None, input(events, time, Modifiers::NONE))
    };
    let (output, _) = frame(vec![]);
    let lead = node_center(&output, "Stereo Map · Lead");
    let room = node_center(&output, "Stereo Map · Room");
    let master = node_center(&output, "Stereo Map · Master");
    assert!((master.y - (lead.y + room.y) * 0.5).abs() < 0.01);
    assert!(master.x < lead.x && lead.x < room.x);

    for movement in [Vec2::ZERO, vec2(80.0, 20.0)] {
        let (_, press) = frame(vec![
            Event::PointerMoved(master),
            primary(master, true, Modifiers::NONE),
        ]);
        assert_eq!(press.selection, Some(MixerSelection::Master));
        assert!(press.commands.is_empty());
        let target = master + movement;
        let (_, drag) = frame(vec![Event::PointerMoved(target)]);
        assert!(drag.commands.is_empty());
        let (released, release) = frame(vec![primary(target, false, Modifiers::NONE)]);
        assert!(release.commands.is_empty());
        assert_eq!(node_center(&released, "Stereo Map · Master"), master);
    }
}

#[test]
fn map_shift_locks_the_dominant_axis_and_solo_dims_other_tracks_except_returns() {
    let ctx = context();
    let doc = project();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["solo"] = json!(true);
    manifest["tracks"][2]["mute"] = json!(false);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let (output, _) = plot_frame(&ctx, &session, None, input(vec![], 0.0, Modifiers::SHIFT));
    for (label, expected) in [
        ("Stereo Map · Lead", track_color(0)),
        ("Stereo Map · Room", track_color(27)),
        // StereoMapView.cs:319.
        ("Stereo Map · Muted", role("SurfaceHover")),
    ] {
        let center = node_center(&output, label);
        assert!(
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Circle(circle)
                if circle.center == center && circle.fill == expected)
            }),
            "unexpected handle color for {label}"
        );
    }

    let p = node_center(&output, "Stereo Map · Lead");
    let target = p + vec2(50.0, -40.0);
    plot_frame(
        &ctx,
        &session,
        None,
        input(
            vec![Event::PointerMoved(p), primary(p, true, Modifiers::SHIFT)],
            0.1,
            Modifiers::SHIFT,
        ),
    );
    plot_frame(
        &ctx,
        &session,
        None,
        input(vec![Event::PointerMoved(target)], 0.2, Modifiers::SHIFT),
    );
    let (_, action) = plot_frame(
        &ctx,
        &session,
        None,
        input(
            vec![primary(target, false, Modifiers::SHIFT)],
            0.3,
            Modifiers::SHIFT,
        ),
    );
    assert_eq!(action.commands.len(), 1);
    session
        .apply_manual(session.stamp(), &action.commands)
        .unwrap();
    let track = &session.document().manifest()["tracks"][0];
    assert_eq!(track["pan"], 0.2);
    assert!(track["volume"].as_f64().unwrap() > 1.25);
}

#[test]
fn map_double_click_resets_pan_and_option_double_click_resets_gain() {
    for (modifiers, expected_pan, expected_volume) in
        [(Modifiers::NONE, 0.0, 0.8), (Modifiers::ALT, 0.2, 1.0)]
    {
        let ctx = context();
        let mut session = ProjectSession::new(project());
        let (output, _) = plot_frame(&ctx, &session, None, input(vec![], 0.0, modifiers));
        let p = node_center(&output, "Stereo Map · Lead");
        let mut time = 0.0;
        for pressed in [true, false, true, false] {
            time += 0.06;
            let events = vec![Event::PointerMoved(p), primary(p, pressed, modifiers)];
            let (_, action) = plot_frame(&ctx, &session, None, input(events, time, modifiers));
            if !action.commands.is_empty() {
                session
                    .apply_manual(session.stamp(), &action.commands)
                    .unwrap();
            }
        }
        let track = &session.document().manifest()["tracks"][0];
        assert_eq!(track["pan"], expected_pan);
        assert_eq!(track["volume"], expected_volume);
        assert!(session.can_undo());
    }
}

#[test]
fn map_cloud_uses_post_fader_pcm_and_meter_stops_when_hidden() {
    let ctx = context();
    let session = ProjectSession::new(project());
    let source = Arc::new(Audio {
        sample_rate: 48_000,
        frames: vec![[0.75, -0.25]; 4096],
    });
    let mut renderer = Renderer::prepare_with_sources(
        session.document(),
        48_000,
        [(0, source.clone(), 0), (2, source, 0)],
        &Default::default(),
        StreamingPolicy::Memory,
        &Default::default(),
    )
    .unwrap();
    let gate = StereoMeasureGate::default();
    let stereo = renderer
        .observe_stereo_with_gate(None, Some(gate.clone()))
        .unwrap();
    let mut frames = [[0.0; 2]; 1024];
    let paint = |time| {
        plot_frame(
            &ctx,
            &session,
            Some(&stereo),
            input(vec![], time, Modifiers::NONE),
        )
        .0
    };
    let clouds = |output: FullOutput| {
        output
            .shapes
            .into_iter()
            .filter_map(|shape| match shape.shape {
                // StereoMapView.cs:308.
                egui::Shape::Ellipse(cloud) if cloud.stroke.color == role("Danger") => Some(cloud),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    let reads = |output: &FullOutput, text: &str| {
        let tree = output.platform_output.accesskit_update.as_ref().unwrap();
        tree.nodes
            .iter()
            .any(|(_, node)| node.value() == Some(text))
    };

    renderer.process(&mut frames);
    let silent = paint(0.0);
    // Without a reading the bar rests at mono (StereoMapView.cs:362-363).
    assert!(reads(&silent, "Master correlation +1.00"));
    assert!(clouds(silent).is_empty());
    assert!(stereo.measure(NodeId::Track(0)).is_none());
    assert!(stereo.measure(NodeId::Master).is_none());
    gate.set_enabled(true);
    assert!(clouds(paint(0.1)).is_empty());
    renderer.process(&mut frames);
    let output = paint(0.2);
    let lead_handle = node_center(&output, "Stereo Map · Lead");
    assert!(node(&output, "Stereo Map · Group").is_none());
    assert!(node(&output, "Stereo Map · Room").is_some());
    assert!(node(&output, "Stereo Map · Muted").is_some());
    assert!(
        reads(&output, "Master correlation -1.00"),
        "the master phase reading is exposed to accessibility",
    );
    let clouds_on_screen = clouds(output);
    assert_eq!(
        clouds_on_screen.len(),
        2,
        "only Lead and Master paint clouds"
    );
    assert!(clouds_on_screen[1].center.x < lead_handle.x - 20.0);
    assert!(clouds_on_screen[1].radius.x > 300.0);
    gate.set_enabled(false);
    renderer.process(&mut frames);
    gate.set_enabled(true);
    assert!(
        clouds(paint(0.3)).is_empty(),
        "reopening waits for fresh measurements"
    );
}

#[test]
fn map_and_compact_mode_follow_the_actual_mixer_between_dock_and_window() {
    let ctx = context();
    let mut desktop = Desktop::empty(None, vec![]);
    desktop.workspace = Some(Workspace::new(project(), &ctx, false));
    let mut time = 0.0;
    let mut frame = |event: Option<Event>| {
        time += 0.1;
        let mut frame = eframe::Frame::_new_kittest();
        ctx.run(
            input(event.into_iter().collect(), time, Modifiers::NONE),
            |ctx| {
                eframe::App::update(&mut desktop, ctx, &mut frame);
            },
        )
    };
    let dock = frame(None);
    assert!(node(&dock, "Stereo Map · Lead").is_none());
    let compact = frame(Some(action(&dock, "Compact")));
    let map = frame(Some(action(&compact, "Stereo Map")));
    assert!(node(&map, "Stereo Map · Lead").is_some());
    let detached = frame(Some(action(&map, "Pop out")));
    let detached = if node(&detached, "Dock mixer").is_some() {
        detached
    } else {
        frame(None)
    };
    assert!(node(&detached, "Stereo Map · Lead").is_some());
    frame(Some(action(&detached, "Stereo Map · Lead")));
    let detached = frame(None);
    frame(Some(action(&detached, "Stereo Map · Master")));
    let detached = frame(None);
    // StereoMapView.cs:316.
    let master_ring = |output: &FullOutput| {
        let center = node_center(output, "Stereo Map · Master");
        output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Circle(circle)
                if circle.center == center && circle.radius == 11.0 && circle.stroke.color == role("Accent"))
        })
    };
    assert!(master_ring(&detached));
    assert_eq!(
        node(&detached, "Compact").unwrap().1.toggled(),
        Some(accesskit::Toggled::True)
    );
    frame(Some(action(&detached, "Dock mixer")));
    let redocked = frame(None);
    assert!(node(&redocked, "Stereo Map · Lead").is_some());
    assert!(master_ring(&redocked));
    let strips = frame(Some(action(&redocked, "Strips")));
    assert!(node(&strips, "Stereo Map · Lead").is_none());
    assert_eq!(
        node(&strips, "Compact").unwrap().1.toggled(),
        Some(accesskit::Toggled::True)
    );
}

#[test]
fn f1028_returning_a_dot_takes_over_both_automated_lanes_and_no_others() {
    let lane = |target, value| json!({"target":target,"points":[{"beat":0,"value":value}]});
    for automation in [
        json!([lane(0, 0.8), lane(1, 0.2)]),
        json!([lane(1, 0.2)]),
        json!([]),
    ] {
        let doc = project();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["automation"] = automation;
        let count = manifest["tracks"][0]["automation"]
            .as_array()
            .unwrap()
            .len();
        let mut session = ProjectSession::new(doc.with_manifest(manifest.clone()).unwrap());
        let track = session.track_id(0).unwrap();
        for (cancel, held) in [(true, count), (false, count), (false, 0)] {
            let ctx = context();
            let frame = |events| {
                let time = ctx.input(|input| input.time) + 0.1;
                plot_frame(&ctx, &session, None, input(events, time, Modifiers::NONE)).1
            };
            let (output, _) = plot_frame(&ctx, &session, None, input(vec![], 0.1, Modifiers::NONE));
            let p = node_center(&output, "Stereo Map · Lead");
            frame(vec![
                Event::PointerMoved(p),
                primary(p, true, Modifiers::NONE),
            ]);
            let previews = || mix_previews(&ctx, session.stamp()).count();
            frame(vec![Event::PointerMoved(p + vec2(60., -20.))]);
            assert_eq!(previews(), 2);
            frame(vec![Event::PointerMoved(p)]);
            // A held dot keeps its value while the lane moves on underneath.
            assert_eq!(previews(), held);
            if cancel {
                frame(vec![key(egui::Key::Escape, Modifiers::NONE)]);
                assert_eq!(previews(), 0);
            }
            let released = frame(vec![primary(p, false, Modifiers::NONE)]);
            assert_eq!(previews(), 0);
            assert_eq!(released.commands.len(), if cancel { 0 } else { held });
            session
                .apply_manual(session.stamp(), &released.commands)
                .unwrap();
            assert_eq!(
                session
                    .track_mix_overrides(track)
                    .iter()
                    .filter(|held| **held)
                    .count(),
                if cancel { 0 } else { count }
            );
        }
        assert_eq!(session.document().manifest(), &manifest);
        assert!(!session.can_undo());
    }
}

#[test]
fn f1028_pressing_a_dot_takes_over_its_automated_lanes_before_it_moves() {
    let doc = project();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["automation"] = json!([
        {"target":0,"points":[{"beat":0,"value":0.8}]},
        {"target":1,"points":[{"beat":0,"value":0.2}]}
    ]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    for (modifiers, held) in [(Modifiers::ALT, 0), (Modifiers::NONE, 2)] {
        let ctx = context();
        let frame = |events| {
            let time = ctx.input(|input| input.time) + 0.1;
            plot_frame(&ctx, &session, None, input(events, time, modifiers)).1
        };
        let (output, _) = plot_frame(&ctx, &session, None, input(vec![], 0.1, modifiers));
        let p = node_center(&output, "Stereo Map · Lead");
        frame(vec![Event::PointerMoved(p), primary(p, true, modifiers)]);
        frame(vec![]);
        assert_eq!(mix_previews(&ctx, session.stamp()).count(), held);
        let released = frame(vec![primary(p, false, modifiers)]);
        assert_eq!(mix_previews(&ctx, session.stamp()).count(), 0);
        assert_eq!(released.selection, Some(MixerSelection::Track(track)));
        assert_eq!(released.commands.len(), held);
        session
            .apply_manual(session.stamp(), &released.commands)
            .unwrap();
        assert_eq!(session.track_mix_overrides(track), [held == 2; 2]);
    }
}
