// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_realtime::GraphStamp;
use ndms_session::ProjectSession;

use super::{Surface, egui, json, project};
use crate::playback::cv_monitors::CvMonitors;

fn trace(surface: &Surface) -> Option<&[egui::Pos2]> {
    surface.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Path(path)
            if path.stroke.color
                == egui::epaint::ColorMode::Solid(super::super::Jack::Cv.color()) =>
        {
            Some(path.points.as_slice())
        }
        _ => None,
    })
}

#[test]
fn cv_scope_draws_observed_waveform_and_ignores_detached_or_late_graphs() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0, "name":"Voltage", "modulators":[
            {"id":1,"kind":0,"rateHz":4.0},
            {"id":2,"kind":6,"inputA":1, "scopeWindowMs":200.0}
        ]}
    ])));
    let track = session.track_id(0).unwrap();
    let stamp = |session: &ProjectSession| {
        let t = session.stamp();
        GraphStamp {
            generation: t.generation,
            revision: t.revision,
        }
    };
    let renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    let monitors = CvMonitors::observe(&renderer, &session).unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp(&session));
    let mut surface = Surface::new(&session);

    let active = monitors.active(&session, control.snapshot(), 120.0);
    surface.frame_with_cv(&session, active, vec![]);
    assert!(trace(&surface).is_none());

    control.play();
    for _ in 0..96 {
        audio.process(&mut [[0.0; 2]; 128]);
    }
    let old_snapshot = control.snapshot();
    let active = monitors.active(&session, old_snapshot, 120.0).unwrap();
    surface.frame_with_cv(&session, Some(active), vec![]);
    let visible = trace(&surface).unwrap();
    assert!(visible.len() > 8);
    let first = visible[0];
    assert!(visible.iter().any(|point| (point.y - first.y).abs() > 4.0));

    let bounds = surface.bounds("Scope 2 · Scope settings");
    assert!(bounds.height() >= 76.0);
    let grip = surface.bounds("Resize Scope 2").center();
    assert!(
        surface
            .drag(&session, grip, grip + egui::vec2(0.0, 26.0))
            .is_empty()
    );
    surface.frame_with_cv(&session, Some(active), vec![]);
    assert!(surface.bounds("Scope 2 · Scope settings").height() > bounds.height() + 20.0);
    let settings = surface.node("Scope 2 · Scope settings").0;
    let click = |target| {
        egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target,
            data: None,
        })
    };
    surface.frame_with_cv(&session, Some(active), vec![click(settings)]);
    surface.frame_with_cv(&session, Some(active), vec![]);
    let freeze = surface.node("Freeze").0;
    surface.frame_with_cv(&session, Some(active), vec![click(freeze)]);
    let frozen = trace(&surface).unwrap().to_vec();
    for _ in 0..31 {
        audio.process(&mut [[0.0; 2]; 128]);
    }
    surface.frame_with_cv(&session, Some(active), vec![]);
    assert_eq!(trace(&surface).unwrap(), frozen);

    surface.frame(&session, vec![]);
    assert!(trace(&surface).is_none());
    assert!(
        surface
            .tree
            .nodes
            .iter()
            .any(|(_, node)| node.label().or(node.value()) == Some("Waiting for audio graph"))
    );

    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::RenameTrack {
                track,
                name: "Updated Voltage".into(),
            }],
        )
        .unwrap();
    let renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    let replacement = CvMonitors::observe(&renderer, &session).unwrap();
    assert!(monitors.active(&session, old_snapshot, 120.0).is_none());
    control.publish(stamp(&session), renderer).unwrap();
    assert!(
        replacement
            .active(&session, control.snapshot(), 120.0)
            .is_none()
    );
    for _ in 0..16 {
        audio.process(&mut [[0.0; 2]; 128]);
    }
    let new_snapshot = control.snapshot();
    assert!(monitors.active(&session, new_snapshot, 120.0).is_none());
    assert!(
        replacement
            .active(
                &session,
                ndms_realtime::Snapshot {
                    closed: true,
                    ..new_snapshot
                },
                120.0
            )
            .is_none()
    );
    surface.frame_with_cv(
        &session,
        replacement.active(&session, new_snapshot, 120.0),
        vec![],
    );
    assert!(trace(&surface).is_some());
    assert_ne!(trace(&surface).unwrap(), frozen);
}

#[test]
fn scope_window_in_beats_follows_the_audible_tempo() {
    let milliseconds = super::super::scope::Config::read(&json!({"scopeWindowMs":250.0}));
    assert_eq!(milliseconds.seconds(90.0), 0.25);
    let beats =
        super::super::scope::Config::read(&json!({"scopeSync":true,"scopeWindowBeats":2.0}));
    assert_eq!(beats.seconds(120.0), 1.0);
    assert_eq!(beats.seconds(60.0), 2.0);
}

#[test]
fn track_port_drag_drives_a_live_scope_and_undo_detaches_its_trace() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0, "name":"Voltage", "modulators":[
            {"id":1,"kind":0,"rateHz":4.0},
            {"id":2,"kind":6,"scopeWindowMs":100.0}
        ]}
    ])));
    let mut surface = Surface::new(&session);
    surface.click(&session, "Track diagram");
    surface.frame(&session, vec![]);
    let edit = surface.patch(&session, "LFO 1 · CV out", "Scope 2 · CV A in");
    assert_eq!(edit.len(), 1);
    session.apply(session.stamp(), &edit).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["modulators"][1]["inputA"],
        1
    );

    let renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    let monitors = CvMonitors::observe(&renderer, &session).unwrap();
    let stamp = session.stamp();
    let (mut control, mut audio) = ndms_realtime::connect(
        renderer,
        GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        },
    );
    surface.frame_with_cv(
        &session,
        monitors.active(&session, control.snapshot(), 120.0),
        vec![],
    );
    assert!(trace(&surface).is_none());
    let cable_width = |surface: &Surface| {
        surface.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::CubicBezier(cable)
                if cable.stroke.color
                    == egui::epaint::ColorMode::Solid(super::super::Jack::Cv.color()) =>
            {
                Some(cable.stroke.width)
            }
            _ => None,
        })
    };
    let idle_width = cable_width(&surface).unwrap();

    control.play();
    let frame = |surface: &mut Surface, session: &ProjectSession| {
        surface.frame_with_cv(
            session,
            monitors.active(session, control.snapshot(), 120.0),
            vec![],
        );
    };
    for _ in 0..80 {
        audio.process(&mut [[0.0; 2]; 128]);
    }
    frame(&mut surface, &session);
    let first = trace(&surface).unwrap().to_vec();
    assert!(cable_width(&surface).unwrap() > idle_width);
    assert!(first.iter().any(|point| (point.y - first[0].y).abs() > 4.0));
    for _ in 0..23 {
        audio.process(&mut [[0.0; 2]; 128]);
    }
    frame(&mut surface, &session);
    assert_ne!(trace(&surface).unwrap(), first);

    session.undo(session.stamp()).unwrap();
    frame(&mut surface, &session);
    assert!(trace(&surface).is_none());
    assert!(cable_width(&surface).is_none());
    assert!(
        surface
            .tree
            .nodes
            .iter()
            .any(|(_, node)| node.label().or(node.value()) == Some("Patch CV A to read a trace"))
    );
}

#[test]
fn modular_scope_opens_its_own_view_of_the_same_settings() {
    let session = ProjectSession::new(project(json!([{
        "type": 0,
        "modulators": [{"id": 2, "kind": 6, "scopeHeight": 130.0}]
    }])));
    let mut surface = Surface::new(&session);
    surface.ctx.set_embed_viewports(true);
    assert_eq!(surface.bounds("Scope 2 · Scope settings").height(), 130.0);
    surface.click(&session, "Scope 2 · Scope settings");
    surface.frame(&session, vec![]);
    assert!(
        surface
            .click(&session, "Open Scope window")
            .commands
            .is_empty()
    );
    surface.frame(&session, vec![]);
    let count = surface
        .tree
        .nodes
        .iter()
        .filter(|(_, node)| node.label() == Some("Scope 2 · Scope settings"))
        .count();
    assert_eq!(count, 2);
    assert!(!session.is_dirty());
}
