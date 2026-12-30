// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, accesskit};
use ndms_project::ProjectDocument;
use ndms_session::{SessionLandingRule, SessionTakeLength};
use serde_json::json;

use super::*;

mod cells;
mod cold_launch;
mod groups;
mod launch_boxes;
mod layout;
mod menus;
mod sections;
mod slot_length;
mod transfer;

const TRACK_MENU: TrackMenu<'static> = TrackMenu {
    language: Language::English,
    recent: &[],
};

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
    view: impl FnMut(&mut egui::Ui) -> StudioInput,
) -> (StudioInput, accesskit::TreeUpdate) {
    frame_with(context, events, egui::Modifiers::NONE, view)
}

fn frame_with(
    context: &egui::Context,
    events: Vec<egui::Event>,
    modifiers: egui::Modifiers,
    mut view: impl FnMut(&mut egui::Ui) -> StudioInput,
) -> (StudioInput, accesskit::TreeUpdate) {
    let mut command = StudioInput::default();
    let output = context.run(
        egui::RawInput {
            events,
            modifiers,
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

/// Turns the wheel over a cell. The grid takes some more frames to come to rest.
fn wheel(tree: &accesskit::TreeUpdate, label: &str, delta: egui::Vec2) -> Vec<egui::Event> {
    let bounds = control(tree, label).1.bounds().unwrap();
    vec![
        egui::Event::PointerMoved(egui::pos2(
            bounds.x0.midpoint(bounds.x1) as f32,
            bounds.y0.midpoint(bounds.y1) as f32,
        )),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta,
            modifiers: egui::Modifiers::NONE,
        },
    ]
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
            sample_rate: 48_000.0,
            bpm: 120.0,
            playing: true,
            ..StudioLaunch::default()
        }),
        session_recording: false,
        connectable: false,
    };

    let (idle, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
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
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert_eq!(clicked.playback, Some(StudioPlayback::LaunchScene(0)));
    let (clicked, _) = frame(&ctx, activate(slot), |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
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
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert!(idle.playback.is_none());
    // A second plain click keeps the launch queued; Alt withdraws it (SessionView.cs:476-477,
    // SessionView.Grid.cs:510-515, 948-951).
    let (scene_queued, _) = control(&tree, "Launch Intro (Queued · Alt-click to cancel)");
    let (slot_queued, _) = control(
        &tree,
        "Launch Held note on Bass in scene 1 (Queued · Alt-click to cancel)",
    );
    for (cell, cancel) in [
        (scene_queued, StudioPlayback::CancelScene(0)),
        (slot_queued, StudioPlayback::CancelSlot { track, scene: 0 }),
    ] {
        for (alt, expected) in [(false, None), (true, Some(cancel))] {
            let modifiers = egui::Modifiers {
                alt,
                ..egui::Modifiers::NONE
            };
            let (clicked, _) = frame_with(&ctx, activate(cell), modifiers, |ui| {
                panel.show_session(ui, &session, &runtime, TRACK_MENU)
            });
            assert_eq!(clicked.playback, expected);
        }
    }

    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    let (stop_all, _) = control(&tree, "Stop All");
    let (clicked, _) = frame(&ctx, activate(stop_all), |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert_eq!(clicked.playback, Some(StudioPlayback::StopAll));
    let (stop, _) = control(&tree, "Stop Bass");
    let (return_to_arrangement, _) = control(&tree, "Return to Arrangement");
    let (clicked, _) = frame(&ctx, activate(stop), |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert_eq!(clicked.playback, Some(StudioPlayback::StopSlot(track)));
    let (clicked, _) = frame(&ctx, activate(return_to_arrangement), |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert_eq!(clicked.playback, Some(StudioPlayback::ReturnToArrangement));
}

#[test]
fn delayed_session_launch_controls_ignore_shifted_rows() {
    let mut session = session();
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let runtime = StudioRuntime {
        launch: Ok(StudioLaunch {
            slots: Some(StudioSlots::default()),
            ..StudioLaunch::default()
        }),
        session_recording: false,
        connectable: false,
    };
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    let (old_scene, _) = control(&tree, "Launch Intro");
    let (old_slot, _) = control(&tree, "Launch Held note on Bass in scene 1");
    session
        .apply(session.stamp(), &[Command::InsertSessionScene { scene: 0 }])
        .unwrap();

    for old in [old_scene, old_slot] {
        let (input, _) = frame(&ctx, activate(old), |ui| {
            panel.show_session(ui, &session, &runtime, TRACK_MENU)
        });
        assert_eq!(input.playback, None);
    }
    let input = click_session(&ctx, &mut panel, &session, &runtime, "Launch Intro");
    assert_eq!(input.playback, Some(StudioPlayback::LaunchScene(1)));
}

#[test]
fn canceling_a_queued_scene_clears_the_control_and_preserves_pcm_and_tempo() {
    use ndms_engine::Renderer;
    use ndms_realtime::{GraphStamp, SessionOutcome, connect};

    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "sceneCount": 2,
                "transport": {"bpm": 120},
                "session": {"launchQuant": 0.01, "scenes": [
                    {"index": 0, "name": "Intro"}, {"index": 1, "name": "Next", "tempo": 90}
                ]},
                "tracks": [{"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                    {"scene": 0, "lengthBeats": 1, "notes": [{"pitch": 60, "length": 0.5}]},
                    {"scene": 1, "lengthBeats": 1, "notes": [{"pitch": 72, "length": 0.5}]}
                ]}]
            }))
            .unwrap(),
    );
    let stamp = GraphStamp {
        generation: session.stamp().generation,
        revision: session.stamp().revision,
    };
    let start = || {
        let (mut control, mut audio) = connect(
            Renderer::prepare(session.document(), 48_000).unwrap(),
            stamp,
        );
        control.play();
        control.queue_scene(stamp, 0).unwrap();
        audio.process(&mut [[0.0; 2]; 1]);
        assert_eq!(control.snapshot().active_scene, Some(0));
        (control, audio)
    };
    let (mut live, mut live_audio) = start();
    let (reference, mut reference_audio) = start();
    let runtime = |snapshot: ndms_realtime::Snapshot| StudioRuntime {
        launch: Ok(StudioLaunch {
            active_scene: snapshot.active_scene,
            pending_scene: snapshot.pending_scene,
            pending_scene_frame: snapshot.pending_scene_frame,
            frame: snapshot.position,
            sample_rate: snapshot.sample_rate,
            bpm: snapshot.session_bpm,
            playing: snapshot.playing,
            ..StudioLaunch::default()
        }),
        session_recording: false,
        connectable: false,
    };
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let input = click_session(
        &ctx,
        &mut panel,
        &session,
        &runtime(live.snapshot()),
        "Launch Next",
    );
    let Some(StudioPlayback::LaunchScene(scene)) = input.playback else {
        panic!("Expected scene launch");
    };
    live.queue_scene(stamp, scene).unwrap();
    live_audio.process(&mut []);
    let queued = live.snapshot();
    let launch_frame = queued.pending_scene_frame.unwrap();
    assert_eq!(queued.pending_scene, Some(1));

    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime(queued), TRACK_MENU)
    });
    // Alt withdraws a queued launch, a plain click keeps it (SessionView.Grid.cs:948-951).
    let (cancel, _) = control(&tree, "Launch Next (Queued · Alt-click to cancel)");
    let (input, _) = frame_with(&ctx, activate(cancel), egui::Modifiers::ALT, |ui| {
        panel.show_session(ui, &session, &runtime(queued), TRACK_MENU)
    });
    let Some(StudioPlayback::CancelScene(scene)) = input.playback else {
        panic!("Expected scene cancellation");
    };
    let request = live.cancel_scene_if_pending(stamp, scene).unwrap();
    live_audio.process(&mut []);

    let mut pcm = [[0.0; 2]; 512];
    let mut expected = [[0.0; 2]; 512];
    live_audio.process(&mut pcm);
    reference_audio.process(&mut expected);
    let canceled = live.snapshot();
    assert!(canceled.position > launch_frame);
    assert_eq!(canceled.pending_scene, None);
    assert_eq!(canceled.pending_scene_frame, None);
    assert_eq!(canceled.active_scene, Some(0));
    assert_eq!(canceled.session_bpm, reference.snapshot().session_bpm);
    assert_eq!(canceled.session_bpm, 120.0);
    assert!(expected.iter().flatten().any(|sample| sample.abs() > 0.01));
    assert_eq!(pcm, expected);
    let receipt = std::iter::from_fn(|| live.poll_session_receipt())
        .find(|receipt| receipt.id == request)
        .unwrap();
    assert_eq!(
        receipt.outcome,
        SessionOutcome::Canceled { was_pending: true }
    );

    let (input, tree) = frame(&ctx, activate(cancel), |ui| {
        panel.show_session(ui, &session, &runtime(canceled), TRACK_MENU)
    });
    assert_eq!(input.playback, None);
    control(&tree, "Launch Next");
    assert!(
        !tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Launch Next (Queued · Alt-click to cancel)"))
    );
}

#[test]
fn switching_views_releases_the_original_held_slot() {
    let mut session = session();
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
        connectable: false,
    };
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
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
        |ui| panel.show_session(ui, &session, &runtime, TRACK_MENU),
    );
    assert_eq!(
        press.playback,
        Some(StudioPlayback::LaunchSlot { track, scene: 2 })
    );
    session
        .apply(
            session.stamp(),
            &[Command::SetSend {
                track,
                bus: 0,
                value: 0.5,
            }],
        )
        .unwrap();
    panel.keep_held_slot_after_routing(session.stamp());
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
        panel.show_modular(
            ui,
            &session,
            Some(track),
            None,
            Language::English,
            ModularCards {
                headers: None,
                shortcuts: None,
                activity: None,
                editor: &mut Default::default(),
                editable: true,
                cv_readback: None,
            },
        )
    });
    let (cue, _) = control(&tree, "Cue this track");
    let (clicked, _) = frame(&ctx, activate(cue), |ui| {
        panel.show_modular(
            ui,
            &session,
            Some(track),
            None,
            Language::English,
            ModularCards {
                headers: None,
                shortcuts: None,
                activity: None,
                editor: &mut Default::default(),
                editable: true,
                cv_readback: None,
            },
        )
    });
    assert_eq!(
        clicked.commands,
        vec![Command::SetCue { track, value: true }]
    );
    session.apply(session.stamp(), &clicked.commands).unwrap();
    assert_eq!(session.document().manifest()["tracks"][0]["cue"], true);
    let (idle, _) = frame(&ctx, vec![], |ui| {
        panel.show_modular(
            ui,
            &session,
            Some(track),
            None,
            Language::English,
            ModularCards {
                headers: None,
                shortcuts: None,
                activity: None,
                editor: &mut Default::default(),
                editable: true,
                cv_readback: None,
            },
        )
    });
    assert!(idle.commands.is_empty());
    session.undo(session.stamp()).unwrap();
    assert_ne!(session.document().manifest()["tracks"][0]["cue"], true);
}

#[test]
fn disconnected_session_offers_playback_and_recording_setup() {
    let session = session();
    let ctx = egui::Context::default();
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    let mut panel = StudioState::default();
    let mut runtime = StudioRuntime {
        launch: Err("Start playback to launch Session clips.".into()),
        session_recording: false,
        connectable: true,
    };
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert!(
        !tree
            .nodes
            .iter()
            .any(|(_, node)| { node.label() == Some("Audio Session playback is unavailable.") })
    );
    let (connect, _) = control(&tree, "Start playback");
    let (record, _) = control(&tree, "Record Session…");
    let (input, _) = frame(&ctx, activate(connect), |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert!(input.start_playback);
    assert!(input.playback.is_none());
    let (input, _) = frame(&ctx, activate(record), |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert!(input.open_session_recording);
    runtime.session_recording = true;
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    let (stop, _) = control(&tree, "Stop Session recording");
    let (input, _) = frame(&ctx, activate(stop), |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert!(input.stop_session_recording);
    assert!(!input.open_session_recording);
}

fn large_session() -> ProjectSession {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["sceneCount"] = json!(8);
    manifest["tracks"] = json!((0..64).map(|track| {
        let slots = (0..8).map(|scene| json!({"scene": scene, "name": format!("Clip {}-{}", track + 1, scene + 1)})).collect::<Vec<_>>();
        json!({"type": 1, "name": format!("Track {}",track + 1), "sessionSlots": slots})
    }).collect::<Vec<_>>());
    let first = &mut manifest["tracks"][0];
    first["devices"] = json!([{"builtinKind":4}]);
    first["modulators"] = json!([{"id":1,"kind":4}]);
    first["cvLinks"] = json!([{"source":1,"device":0,"param":0,"depth":0.0}]);
    ProjectSession::new(project.with_manifest(manifest).unwrap())
}

#[test]
fn timing_sixty_four_tracks_eight_scenes_observes_real_changes() {
    use std::time::{Duration, Instant};

    const ITERATIONS: usize = 30;
    const DEPTH: &str = "CV depth from Macro 1 to utility Gain";
    let mut session = large_session();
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
        connectable: false,
        session_recording: false,
    };
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_modular(
            ui,
            &session,
            Some(track),
            None,
            Language::English,
            ModularCards {
                headers: None,
                shortcuts: None,
                activity: None,
                editor: &mut Default::default(),
                editable: true,
                cv_readback: None,
            },
        )
    });
    let (depth_id, before) = control(&tree, DEPTH);
    assert_eq!(before.numeric_value(), Some(0.0));
    let owner = ndms_session::CvOwner::Track { track };
    let (_, parameter) = session.cv_link(owner, 0).unwrap();
    assert_eq!((parameter.minimum, parameter.maximum), (-24.0, 24.0));

    // The eighth row lies below a view this low, and the grid scrolls to it
    // (SessionView.cs:40, SessionView.Axis.cs:99, 111).
    let mut show = |events| {
        frame(&ctx, events, |ui| {
            panel.show_session(ui, &session, &runtime, TRACK_MENU)
        })
        .1
    };
    let tree = show(vec![]);
    show(wheel(&tree, "Launch Scene 1", egui::vec2(0., -2000.)));
    for _ in 0..20 {
        show(vec![]);
    }

    let mut propagation = [Duration::ZERO; ITERATIONS];
    let mut switching = [Duration::ZERO; ITERATIONS];
    for pass in 0..ITERATIONS {
        let value = if pass % 2 == 0 { 0.25 } else { -0.25 };
        let started = Instant::now();
        let before_routing = crate::playback::RoutingEdit::before(&session);
        let (edit, _) = frame(
            &ctx,
            vec![egui::Event::AccessKitActionRequest(
                accesskit::ActionRequest {
                    action: accesskit::Action::SetValue,
                    target: depth_id,
                    data: Some(accesskit::ActionData::NumericValue(value)),
                },
            )],
            |ui| {
                panel.show_modular(
                    ui,
                    &session,
                    Some(track),
                    None,
                    Language::English,
                    ModularCards {
                        headers: None,
                        shortcuts: None,
                        activity: None,
                        editor: &mut Default::default(),
                        editable: true,
                        cv_readback: None,
                    },
                )
            },
        );
        assert!(
            matches!(edit.commands.as_slice(), [Command::SetCvDepth { depth, .. }] if *depth == value)
        );
        session.apply(session.stamp(), &edit.commands).unwrap();
        assert!(
            crate::Desktop::classify_edit(Some(before_routing), &session)
                == crate::GraphChange::Edit
        );
        let (_, updated) = frame(&ctx, vec![], |ui| {
            panel.show_modular(
                ui,
                &session,
                Some(track),
                None,
                Language::English,
                ModularCards {
                    headers: None,
                    shortcuts: None,
                    activity: None,
                    editor: &mut Default::default(),
                    editable: true,
                    cv_readback: None,
                },
            )
        });
        assert_eq!(control(&updated, DEPTH).1.numeric_value(), Some(value));
        propagation[pass] = started.elapsed();

        let started = Instant::now();
        let (_, view) = frame(&ctx, vec![], |ui| {
            panel.show_session(ui, &session, &runtime, TRACK_MENU)
        });
        let (scene, scene_button) = control(&view, "Launch Scene 8");
        assert!(!scene_button.is_disabled());
        switching[pass] = started.elapsed();
        let (launch, _) = frame(&ctx, activate(scene), |ui| {
            panel.show_session(ui, &session, &runtime, TRACK_MENU)
        });
        assert_eq!(launch.playback, Some(StudioPlayback::LaunchScene(7)));
        let (_, _) = frame(&ctx, vec![], |ui| {
            panel.show_modular(
                ui,
                &session,
                Some(track),
                None,
                Language::English,
                ModularCards {
                    headers: None,
                    shortcuts: None,
                    activity: None,
                    editor: &mut Default::default(),
                    editable: true,
                    cv_readback: None,
                },
            )
        });
    }
    propagation.sort_unstable();
    switching.sort_unstable();
    let p95_index = (ITERATIONS * 95).div_ceil(100) - 1;
    let propagation = propagation[p95_index];
    let switching = switching[p95_index];
    eprintln!(
        "64×8, {ITERATIONS} headless frames per measure; update p95 {propagation:?}; view switch p95 {switching:?}"
    );
    if !cfg!(debug_assertions) {
        assert!(propagation < Duration::from_millis(50));
        assert!(switching < Duration::from_millis(300));
    }
}

#[test]
fn edited_cv_depth_changes_the_rendered_target_within_its_native_range() {
    use std::sync::Arc;

    use ndms_engine::Renderer;
    use ndms_media::Audio;

    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0,"pan":-1.0,"mainOutput":1},
        {"type":3,"devices":[{"builtinKind":4}],
         "modulators":[{"id":1,"kind":4,"depth":1.0}],
         "cvLinks":[{"source":1,"device":0,"param":0,"depth":0.0}]}
    ]);
    let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
    let track = session.track_id(1).unwrap();
    let owner = ndms_session::CvOwner::Track { track };
    let (expected, info) = session.cv_link(owner, 0).unwrap();
    let render = |session: &ProjectSession| {
        let mut audio = Audio {
            sample_rate: 48_000,
            frames: vec![[0.0; 2]; 64],
        };
        audio.frames[0][0] = 0.01;
        let mut render =
            Renderer::prepare_frozen(session.document(), 48_000, 0, Arc::new(audio)).unwrap();
        let mut output = [[0.0; 2]; 64];
        render.process(&mut output);
        assert!(!render.faulted());
        output[0][0]
    };
    let dry = render(&session);
    let steps = [(0.25, 12.0), (1.0, info.maximum), (-1.0, info.minimum)];
    for (depth, gain_db) in steps {
        session
            .apply(
                session.stamp(),
                &[Command::SetCvDepth {
                    owner,
                    index: 0,
                    expected,
                    depth,
                }],
            )
            .unwrap();
        let expected_gain = 10.0_f32.powf(gain_db / 20.0);
        assert!((render(&session) / dry - expected_gain).abs() < 1e-4);
    }
}

fn edit_runtime() -> StudioRuntime {
    StudioRuntime {
        launch: Err("Start playback to launch Session clips.".into()),
        session_recording: false,
        connectable: true,
    }
}

fn edit_context() -> egui::Context {
    let ctx = egui::Context::default();
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    ctx
}

fn click_session(
    ctx: &egui::Context,
    panel: &mut StudioState,
    session: &ProjectSession,
    runtime: &StudioRuntime,
    label: &str,
) -> StudioInput {
    let (_, tree) = frame(ctx, vec![], |ui| {
        panel.show_session(ui, session, runtime, TRACK_MENU)
    });
    let (id, _) = control(&tree, label);
    frame(ctx, activate(id), |ui| {
        panel.show_session(ui, session, runtime, TRACK_MENU)
    })
    .0
}

fn keyboard(key: egui::Key, modifiers: egui::Modifiers) -> Vec<egui::Event> {
    [true, false]
        .into_iter()
        .map(|pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        })
        .collect()
}

#[test]
fn session_scene_authoring_works_disconnected_and_undoes_each_action() {
    let mut session = session();
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let runtime = edit_runtime();
    let result = click_session(&ctx, &mut panel, &session, &runtime, "New scene");
    assert!(matches!(
        &result.commands[..],
        [Command::InsertSessionScene { scene: 8 }]
    ));
    session.apply(session.stamp(), &result.commands).unwrap();
    assert_eq!(session.document().manifest()["sceneCount"], 9);
    session.undo(session.stamp()).unwrap();

    assert!(
        click_session(&ctx, &mut panel, &session, &runtime, "Edit scene 1")
            .commands
            .is_empty()
    );
    let mut events = keyboard(egui::Key::A, egui::Modifiers::COMMAND);
    events.push(egui::Event::Text("Reprise".into()));
    assert!(
        frame(&ctx, events, |ui| panel
            .show_session(ui, &session, &runtime, TRACK_MENU))
        .0
        .commands
        .is_empty()
    );
    for text in ["126.5", "7/8", "12"] {
        frame(
            &ctx,
            keyboard(egui::Key::Tab, egui::Modifiers::NONE),
            |ui| panel.show_session(ui, &session, &runtime, TRACK_MENU),
        );
        frame(&ctx, vec![egui::Event::Text(text.into())], |ui| {
            panel.show_session(ui, &session, &runtime, TRACK_MENU)
        });
    }
    let result = click_session(&ctx, &mut panel, &session, &runtime, "Save scene");
    session.apply(session.stamp(), &result.commands).unwrap();
    let scene = &session.document().manifest()["session"]["scenes"][0];
    assert_eq!(scene["name"], "Reprise");
    assert_eq!(scene["tempo"], 126.5);
    assert_eq!(scene["sigNum"], 7);
    assert_eq!(scene["sigDen"], 8);
    assert_eq!(scene["follow"], true);
    assert_eq!(scene["followBeats"], 12.0);

    click_session(&ctx, &mut panel, &session, &runtime, "Edit scene 1");
    let result = click_session(&ctx, &mut panel, &session, &runtime, "Duplicate scene");
    assert!(matches!(
        &result.commands[..],
        [Command::DuplicateSessionScene { scene: 0 }]
    ));
    session.apply(session.stamp(), &result.commands).unwrap();
    let rows = &session.document().manifest()["session"]["scenes"];
    assert_eq!(rows[1]["name"], "Reprise");
    assert_eq!(rows[1]["index"], 1);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest()["sceneCount"], 8);
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["session"]["scenes"][0]["name"],
        "Intro"
    );
}

#[test]
fn f1933_an_empty_slots_panel_sets_beats_and_a_quantum_of_its_own() {
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let at = |length, rule| {
        [
            Command::SetSessionSlotTakeLength {
                track,
                scene: 3,
                length,
            },
            Command::SetSessionSlotLandingRule {
                track,
                scene: 3,
                rule,
            },
        ]
    };
    let bars = SessionTakeLength::Fixed { bars: 2, beats: 0 };
    let next = SessionLandingRule::NextScene { quant_beats: -1. };
    session.apply(session.stamp(), &at(bars, next)).unwrap();
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let runtime = edit_runtime();
    let open = "Edit slot on Bass in scene 4";
    click_session(&ctx, &mut panel, &session, &runtime, open);
    // New clip length, New MIDI clip, Take length, Bars, Beats, When the take lands, its beats.
    for text in ["", "", "", "2", "3", "", "0.5"] {
        if !text.is_empty() {
            for input in [
                keyboard(egui::Key::A, egui::Modifiers::COMMAND),
                vec![egui::Event::Text(text.into())],
            ] {
                frame(&ctx, input, |ui| {
                    panel.show_session(ui, &session, &runtime, TRACK_MENU)
                });
            }
        }
        frame(
            &ctx,
            keyboard(egui::Key::Tab, egui::Modifiers::NONE),
            |ui| panel.show_session(ui, &session, &runtime, TRACK_MENU),
        );
    }
    let save = "Save take settings";
    let result = click_session(&ctx, &mut panel, &session, &runtime, save);
    let bars = SessionTakeLength::Fixed { bars: 2, beats: 3 };
    let next = SessionLandingRule::NextScene { quant_beats: 0.5 };
    assert_eq!(result.commands, at(bars, next));
    let before = session.stamp();
    session.apply(before, &result.commands).unwrap();
    panel.keep_selection_after_edit(before, &session, &result.commands);
    let kept = SessionSelection::Slot { track, scene: 3 };
    assert_eq!(panel.session_selection(&session), Some(kept));
}

#[test]
fn session_slot_creation_duplicate_and_arrangement_copy_use_typed_commands() {
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let runtime = edit_runtime();
    let open = "Edit slot on Bass in scene 4";
    click_session(&ctx, &mut panel, &session, &runtime, open);
    let result = click_session(&ctx, &mut panel, &session, &runtime, "New MIDI clip");
    assert!(
        matches!(&result.commands[..], [Command::CreateSessionMidiClip {
        track: id, scene: 3, length_beats: 4.,
    }] if *id == track)
    );
    session.apply(session.stamp(), &result.commands).unwrap();

    click_session(&ctx, &mut panel, &session, &runtime, open);
    let result = click_session(&ctx, &mut panel, &session, &runtime, "Duplicate slot");
    assert!(matches!(
        &result.commands[..],
        [Command::CopySessionSlot {
            source_scene: 3,
            scene: 4,
            move_slot: false,
            ..
        }]
    ));
    session.apply(session.stamp(), &result.commands).unwrap();

    click_session(
        &ctx,
        &mut panel,
        &session,
        &runtime,
        "Edit slot on Bass in scene 5",
    );
    let result = click_session(&ctx, &mut panel, &session, &runtime, "Copy to Arrangement");
    assert!(
        matches!(&result.commands[..], [Command::SessionSlotToArrangement {
        track: id, scene: 4, start_beat: 0.
    }] if *id == track)
    );
    session.apply(session.stamp(), &result.commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["midiClips"][0]["lengthBeats"],
        4.0
    );
    session.undo(session.stamp()).unwrap();
    assert!(array(&session.document().manifest()["tracks"][0]["midiClips"]).is_empty());
    assert_eq!(
        array(&session.document().manifest()["tracks"][0]["sessionSlots"]).len(),
        4
    );
}

#[test]
fn session_editor_rejects_invalid_keyboard_input_and_stale_scene_targets() {
    let mut session = session();
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let runtime = edit_runtime();
    click_session(&ctx, &mut panel, &session, &runtime, "Edit scene 1");
    frame(
        &ctx,
        keyboard(egui::Key::Tab, egui::Modifiers::NONE),
        |ui| panel.show_session(ui, &session, &runtime, TRACK_MENU),
    );
    frame(&ctx, vec![egui::Event::Text("NaN".into())], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert!(
        click_session(&ctx, &mut panel, &session, &runtime, "Save scene")
            .commands
            .is_empty()
    );

    session
        .apply(session.stamp(), &[Command::InsertSessionScene { scene: 0 }])
        .unwrap();
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert!(control(&tree, "Save scene").1.is_disabled());
    let result = click_session(&ctx, &mut panel, &session, &runtime, "Save scene");
    assert!(result.commands.is_empty());
    assert_eq!(
        session.document().manifest()["session"]["scenes"][0]["index"],
        1
    );
}

#[test]
fn session_slot_length_and_loop_are_saved_in_one_undo_step() {
    let mut session = session();
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let runtime = edit_runtime();
    click_session(
        &ctx,
        &mut panel,
        &session,
        &runtime,
        "Edit slot on Bass in scene 1",
    );

    frame(
        &ctx,
        keyboard(egui::Key::Tab, egui::Modifiers::NONE),
        |ui| panel.show_session(ui, &session, &runtime, TRACK_MENU),
    );
    let mut events = keyboard(egui::Key::A, egui::Modifiers::COMMAND);
    events.push(egui::Event::Text("8".into()));
    frame(&ctx, events, |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    let pending = click_session(&ctx, &mut panel, &session, &runtime, "Loop clip");
    assert!(pending.commands.is_empty());

    let result = click_session(&ctx, &mut panel, &session, &runtime, "Save slot");
    assert!(matches!(&result.commands[..], [
        Command::SetSessionSlot { settings, .. },
        Command::SetSessionSlotLength { length_beats: 8., .. }
    ] if settings.loop_enabled == Some(false)));
    session.apply(session.stamp(), &result.commands).unwrap();
    let slot = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(slot["lengthBeats"], 8.0);
    assert_eq!(slot["loop"], false);
    session.undo(session.stamp()).unwrap();
    let slot = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
    assert!(slot["lengthBeats"].is_null());
    assert!(slot["loop"].is_null());
}

#[test]
fn f2228_a_recording_slot_of_an_unarmed_track_stops_from_its_cell() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":1,
            "tracks":[{"type":1,"name":"Synthetic"}]
        }))
        .unwrap();
    let session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let ctx = egui::Context::default();
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    let mut panel = StudioState::default();
    let runtime = StudioRuntime {
        launch: Ok(StudioLaunch {
            slots: Some(StudioSlots::default()),
            recording_slots: vec![(track, 0, false)],
            ..StudioLaunch::default()
        }),
        session_recording: true,
        connectable: false,
    };
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    let (stop, _) = control(&tree, "Stop recording into this Session slot.");
    let (clicked, _) = frame(&ctx, activate(stop), |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert_eq!(clicked.stop_slot_recording, Some(track));
    assert!(clicked.record_slot.is_none());
}

#[test]
fn slot_editor_saves_legato_and_velocity_and_keeps_an_untouched_amount() {
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let amount = |value| Command::SetSessionSlot {
        track,
        scene: 0,
        settings: ndms_session::SessionSlotPatch {
            velocity_amount: Some(value),
            ..Default::default()
        },
    };
    session
        .apply(session.stamp(), &[amount(0.123_456)])
        .unwrap();
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let runtime = edit_runtime();
    let open = "Edit slot on Bass in scene 1";
    click_session(&ctx, &mut panel, &session, &runtime, open);
    click_session(&ctx, &mut panel, &session, &runtime, "Legato");
    let result = click_session(&ctx, &mut panel, &session, &runtime, "Save slot");
    session.apply(session.stamp(), &result.commands).unwrap();
    let slot = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(slot["legato"], true);
    assert_eq!(slot["velocityAmount"], 0.123_456);
}

#[test]
fn armed_empty_slot_exposes_record_and_cancel_actions() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":1,
            "tracks":[{"type":1,"armed":true,"name":"Synthetic"}]
        }))
        .unwrap();
    let session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let ctx = egui::Context::default();
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    let mut panel = StudioState::default();
    let mut runtime = StudioRuntime {
        launch: Ok(StudioLaunch {
            slots: Some(StudioSlots::default()),
            playing: false,
            ..StudioLaunch::default()
        }),
        session_recording: false,
        connectable: false,
    };
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    let (record, node) = control(
        &tree,
        "Record into this armed slot at the Session launch boundary.",
    );
    assert!(!node.is_disabled());
    let (clicked, _) = frame(&ctx, activate(record), |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert_eq!(clicked.record_slot, Some((track, 0)));
    runtime.launch.as_mut().unwrap().recording_slots = vec![(track, 0, true)];
    runtime.session_recording = true;
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    let (cancel, node) = control(
        &tree,
        "Record into this armed slot at the Session launch boundary.",
    );
    assert!(!node.is_disabled());
    let (clicked, _) = frame(&ctx, activate(cancel), |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert_eq!(clicked.stop_slot_recording, Some(track));
    assert!(clicked.record_slot.is_none());
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[test]
fn mcp_controller_reports_the_slot_and_scene_selected_by_session_editor_events() {
    let session = session();
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let runtime = edit_runtime();
    assert_eq!(panel.mcp_selection(&session)["kind"], "none");
    click_session(
        &ctx,
        &mut panel,
        &session,
        &runtime,
        "Edit slot on Bass in scene 4",
    );
    assert_eq!(
        panel.mcp_selection(&session),
        json!({
            "kind":"slot", "track":session.track_id(0).unwrap(), "scene":3,
        })
    );
    let ctx = edit_context();
    let mut panel = StudioState::default();
    click_session(&ctx, &mut panel, &session, &runtime, "Edit scene 1");
    assert_eq!(
        panel.mcp_selection(&session),
        json!({"kind":"scene", "track":null, "scene":0})
    );
}

#[test]
fn localized_session_stop_all_keeps_the_same_control_and_playback_action() {
    let session = session();
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let mut runtime = StudioRuntime {
        launch: Ok(StudioLaunch {
            slots: Some(StudioSlots::default()),
            ..StudioLaunch::default()
        }),
        ..edit_runtime()
    };
    let (_, english) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    let (_, japanese) = frame(&ctx, vec![], |ui| {
        panel.show_session(
            ui,
            &session,
            &runtime,
            TrackMenu {
                language: Language::Japanese,
                recent: &[],
            },
        )
    });
    let (stop, node) = control(&japanese, "すべて停止");
    assert_eq!(stop, control(&english, "Stop All").0);
    assert!(!node.is_disabled());
    let (clicked, _) = frame(&ctx, activate(stop), |ui| {
        panel.show_session(
            ui,
            &session,
            &runtime,
            TrackMenu {
                language: Language::Japanese,
                recent: &[],
            },
        )
    });
    assert_eq!(clicked.playback, Some(StudioPlayback::StopAll));

    runtime.launch = Err("Synthetic audio graph error".into());
    let (_, fallback) = frame(&ctx, vec![], |ui| {
        panel.show_session(
            ui,
            &session,
            &runtime,
            TrackMenu {
                language: Language::Japanese,
                recent: &[],
            },
        )
    });
    assert!(
        fallback
            .nodes
            .iter()
            .any(|(_, node)| node.value() == Some("Synthetic audio graph error"))
    );
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[test]
fn session_launch_learn_clicks_arm_a_target_without_launching_it() {
    use crate::midi_monitor::session_launch::{prepare, take_pick};
    use ndms_session::LaunchTarget;

    let session = session();
    let track = session.track_id(0).unwrap();
    let ctx = egui::Context::default();
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    prepare(&ctx, true);
    let mut panel = StudioState::default();
    let runtime = StudioRuntime {
        launch: Err("No playback graph".into()),
        session_recording: false,
        connectable: false,
    };
    let mut show = |ui: &mut egui::Ui| panel.show_session(ui, &session, &runtime, TRACK_MENU);
    let (_, tree) = frame(&ctx, vec![], &mut show);
    for (name, target) in [
        ("MIDI Learn · Launch · Intro", LaunchTarget::Scene(0)),
        (
            "MIDI Learn · Launch · Bass · Scene 3",
            LaunchTarget::Slot { track, scene: 2 },
        ),
        (
            "MIDI Learn · Launch · Bass · Scene 2",
            LaunchTarget::Slot { track, scene: 1 },
        ),
        (
            "MIDI Learn · Launch · Audio · Scene 1",
            LaunchTarget::Slot {
                track: session.track_id(1).unwrap(),
                scene: 0,
            },
        ),
    ] {
        let (button, _) = control(&tree, name);
        let (clicked, _) = frame(&ctx, activate(button), &mut show);
        assert!(clicked.playback.is_none());
        assert!(clicked.record_slot.is_none());
        let pick = take_pick(&ctx).unwrap();
        assert_eq!(pick.stamp, session.stamp());
        assert_eq!(pick.target, target);
    }
}

#[test]
fn enabling_session_follow_on_screen_continues_the_playing_slot_at_its_original_deadline() {
    use crate::{Desktop, GraphChange, RoutingEdit};
    use ndms_engine::Renderer;
    use ndms_realtime::{GraphStamp, SessionEventKind, connect};

    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "sceneCount":2, "session":{"follow":false, "launchQuant":0},
                "tracks":[{"type":1, "instrument":{"kind":0}, "sessionSlots":[
                    {"scene":0,"lengthBeats":4,"followA":4,"notes":[{"pitch":60,"length":3}]},
                    {"scene":1,"lengthBeats":4,"notes":[]}
                ]}]
            }))
            .unwrap(),
    );
    let graph = |session: &ProjectSession| GraphStamp {
        generation: session.stamp().generation,
        revision: session.stamp().revision,
    };
    let (mut live, mut audio) = connect(
        Renderer::prepare(session.document(), 48000).unwrap(),
        graph(&session),
    );
    live.play();
    live.queue_slot(graph(&session), 0, 0).unwrap();
    for _ in 0..100 {
        audio.process(&mut [[0.; 2]; 480]);
    }
    let mut panel = StudioState::default();
    let ctx = edit_context();
    let mut click = |label| click_session(&ctx, &mut panel, &session, &edit_runtime(), label);
    click("Session settings…");
    click("Enable follow actions");
    let change = click("Save Session settings");
    let before = RoutingEdit::before(&session);
    let old = session.document().clone();
    session
        .apply_manual(session.stamp(), &change.commands)
        .unwrap();
    assert_eq!(session.document().manifest()["session"]["follow"], true);
    assert!(matches!(
        Desktop::classify_edit(Some(before), &session),
        GraphChange::Edit
    ));
    live.publish_edit(
        graph(&session),
        Renderer::prepare(session.document(), 48000).unwrap(),
        ndms_engine::GraphMap::in_place(&old, session.document()),
    )
    .unwrap();
    for _ in 0..101 {
        audio.process(&mut [[0.; 2]; 480]);
    }
    let starts = std::iter::from_fn(|| live.poll_session_event())
        .filter_map(|event| match event.kind {
            SessionEventKind::Transition(change) if change.started => {
                Some((change.scene, change.frame))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(starts, [(0, 0), (1, 96000)]);
}
