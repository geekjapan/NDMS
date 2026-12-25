// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, accesskit};
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;

fn session() -> ProjectSession {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["sceneCount"] = json!(8);
    manifest["session"] = json!({"launchQuant":4,"scenes":[{"index":0,"name":"Intro"}]});
    manifest["tracks"] = json!([
        {"type":1, "name":"Bass", "sessionSlots":[{"scene":0, "name":"Held note"}, {"scene":2, "name":"Gate", "launchMode":1}]},
        {"type":0, "name":"Audio", "sessionSlots":[{"scene":1, "name":"Take", "audio":{"sample":"take.wav"}}]},
        {"type":2, "name":"Room", "returnIndex":0},
        {"type":2, "name":"Echo", "returnIndex":1}
    ]);
    ProjectSession::new(project.with_manifest(manifest).expect("valid test project"))
}

fn frame(
    context: &egui::Context,
    events: Vec<egui::Event>,
    mut view: impl FnMut(&mut egui::Ui) -> StudioInput,
) -> (StudioInput, accesskit::TreeUpdate) {
    let mut command = StudioInput::default();
    let output = context.run(
        egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(940.0, 620.0),
            )),
            ..Default::default()
        },
        |context| {
            egui::CentralPanel::default().show(context, |ui| command = view(ui));
        },
    );
    (
        command,
        output
            .platform_output
            .accesskit_update
            .expect("accessibility tree"),
    )
}

fn control<'a>(
    tree: &'a accesskit::TreeUpdate,
    name: &str,
) -> (accesskit::NodeId, &'a accesskit::Node) {
    tree.nodes
        .iter()
        .find(|(_, node)| node.label() == Some(name))
        .map(|(id, node)| (*id, node))
        .unwrap_or_else(|| panic!("Missing control {name}"))
}

fn activate(target: accesskit::NodeId) -> Vec<egui::Event> {
    vec![egui::Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target,
            data: None,
        },
    )]
}

#[test]
fn scene_and_slot_controls_use_acknowledged_state() {
    let session = session();
    let track = session.track_id(0).unwrap();
    let ctx = egui::Context::default();
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    let mut panel = StudioState::default();
    let mut runtime = StudioRuntime {
        launch: Ok(StudioLaunch {
            slots: Some(StudioSlots::default()),
            sample_rate: 48_000,
            bpm: 120.0,
            playing: true,
            ..StudioLaunch::default()
        }),
        session_recording: false,
    };

    let (idle, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime)
    });
    assert!(idle.playback.is_none());
    let (scene, scene_node) = control(&tree, "Launch Intro");
    let (slot, slot_node) = control(&tree, "Launch Held note on Bass in scene 1");
    let (_, disabled_audio) = control(&tree, "Audio Session playback is unavailable.");
    assert!(disabled_audio.is_disabled());
    let scene_bounds = scene_node.bounds().unwrap();
    let slot_bounds = slot_node.bounds().unwrap();
    assert!(scene_bounds.x1 <= slot_bounds.x0 && slot_bounds.x1 < 940.0);
    assert!(slot_bounds.y1 < 620.0);

    let (clicked, _) = frame(&ctx, activate(scene), |ui| {
        panel.show_session(ui, &session, &runtime)
    });
    assert_eq!(clicked.playback, Some(StudioPlayback::LaunchScene(0)));
    let (clicked, _) = frame(&ctx, activate(slot), |ui| {
        panel.show_session(ui, &session, &runtime)
    });
    assert_eq!(
        clicked.playback,
        Some(StudioPlayback::LaunchSlot { track, scene: 0 })
    );
    assert_eq!(clicked.select_track, Some(track));

    let launch = runtime.launch.as_mut().unwrap();
    launch.pending_scene = Some(0);
    launch.pending_scene_frame = Some(48_000);
    launch.slots.as_mut().unwrap().pending.push((track, 0));
    let (idle, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime)
    });
    assert!(idle.playback.is_none());
    let (scene_cancel, _) = control(&tree, "Cancel launch Intro");
    let (slot_cancel, _) = control(&tree, "Cancel Held note on Bass in scene 1");
    let (clicked, _) = frame(&ctx, activate(scene_cancel), |ui| {
        panel.show_session(ui, &session, &runtime)
    });
    assert_eq!(clicked.playback, Some(StudioPlayback::CancelScene));
    let (clicked, _) = frame(&ctx, activate(slot_cancel), |ui| {
        panel.show_session(ui, &session, &runtime)
    });
    assert_eq!(clicked.playback, Some(StudioPlayback::CancelSlot(track)));

    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime)
    });
    let (stop, _) = control(&tree, "Stop Bass");
    let (return_to_arrangement, _) = control(&tree, "Return to Arrangement");
    let (clicked, _) = frame(&ctx, activate(stop), |ui| {
        panel.show_session(ui, &session, &runtime)
    });
    assert_eq!(clicked.playback, Some(StudioPlayback::StopSlot(track)));
    let (clicked, _) = frame(&ctx, activate(return_to_arrangement), |ui| {
        panel.show_session(ui, &session, &runtime)
    });
    assert_eq!(clicked.playback, Some(StudioPlayback::ReturnToArrangement));
}

#[test]
fn switching_views_releases_the_original_held_slot() {
    let session = session();
    let track = session.track_id(0).unwrap();
    let ctx = egui::Context::default();
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    let mut panel = StudioState::default();
    let runtime = StudioRuntime {
        launch: Ok(StudioLaunch {
            slots: Some(StudioSlots::default()),
            ..StudioLaunch::default()
        }),
        session_recording: false,
    };
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime)
    });
    let (_, button) = control(&tree, "Hold Gate on Bass in scene 3");
    let bounds = button.bounds().unwrap();
    let position = egui::pos2(
        ((bounds.x0 + bounds.x1) / 2.0) as f32,
        ((bounds.y0 + bounds.y1) / 2.0) as f32,
    );
    let (press, _) = frame(
        &ctx,
        vec![
            egui::Event::PointerMoved(position),
            egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        |ui| panel.show_session(ui, &session, &runtime),
    );
    assert_eq!(
        press.playback,
        Some(StudioPlayback::LaunchSlot { track, scene: 2 })
    );
    assert_eq!(
        panel.release_hidden_session(&session),
        Some(StudioPlayback::ReleaseSlot { track, scene: 2 })
    );
    assert_eq!(panel.release_hidden_session(&session), None);
}

#[test]
fn cue_edit_is_a_stamped_command_and_not_repeated_on_redraw() {
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let ctx = egui::Context::default();
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    let mut panel = StudioState::default();
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_modular(ui, &session, Some(track), None)
    });
    let (cue, _) = control(&tree, "Cue this track");
    let (clicked, _) = frame(&ctx, activate(cue), |ui| {
        panel.show_modular(ui, &session, Some(track), None)
    });
    assert_eq!(
        clicked.commands,
        vec![Command::SetCue { track, value: true }]
    );
    session.apply(session.stamp(), &clicked.commands).unwrap();
    assert_eq!(session.document().manifest()["tracks"][0]["cue"], true);
    let (idle, _) = frame(&ctx, vec![], |ui| {
        panel.show_modular(ui, &session, Some(track), None)
    });
    assert!(idle.commands.is_empty());
    session.undo(session.stamp()).unwrap();
    assert_ne!(session.document().manifest()["tracks"][0]["cue"], true);
}
