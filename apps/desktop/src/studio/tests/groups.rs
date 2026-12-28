// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

const READY: &str = "Launch Band in scene 1 (2 of 3)";
const QUEUED: &str = "Launch Band in scene 2 (2 of 3 · Queued)";

pub(super) fn project() -> ProjectDocument {
    let slot = |scene, quant| {
        json!({"scene":scene,"quant":quant,"lengthBeats":4,"loop":true,
               "notes":[{"pitch":60,"length":0.5}]})
    };
    let member = |name, group| {
        json!({"name":name,"type":1,"groupId":group,"instrument":{"kind":0},
               "sessionSlots":[slot(0, 0), slot(1, 8)]})
    };
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":3,"transport":{"bpm":120},
            "session":{"launchQuant":0},
            "tracks":[
                {"name":"Band","type":3},
                {"name":"Strings","type":3,"groupId":0},
                member("Viola", 1),
                member("Lead", 0),
                {"name":"Idle","type":0,"groupId":0},
                {"name":"Outside","type":1,"instrument":{"kind":0},"sessionSlots":[slot(0, 0)]},
                {"name":"Return","type":2,"returnIndex":0},
            ]
        }))
        .unwrap()
}

#[test]
fn group_columns_summarize_hidden_members_and_never_open_slot_editors() {
    let session = ProjectSession::new(project());
    let group = session.track_id(0).unwrap();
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
    control(&tree, READY);
    control(&tree, "Launch Strings in scene 1 (1 of 1)");
    control(&tree, "Edit slot on Viola in scene 1");
    assert!(!tree.nodes.iter().any(|(_, node)| matches!(
        node.label(),
        Some("Edit slot on Band in scene 1" | "Edit slot on Strings in scene 1")
    )));

    for name in ["Collapse Strings", "Collapse Band"] {
        let input = click_session(&ctx, &mut panel, &session, &runtime, name);
        assert!(input.playback.is_none());
        assert!(input.commands.is_empty());
    }
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    assert!(!tree.nodes.iter().any(|(_, node)| matches!(
        node.label(),
        Some(
            "Expand Strings"
                | "Edit slot on Viola in scene 1"
                | "Edit slot on Lead in scene 1"
                | "Edit slot on Idle in scene 1"
        )
    )));
    control(&tree, "Launch MIDI clip on Outside in scene 1");
    let (launch, _) = control(&tree, READY);
    frame(
        &ctx,
        vec![egui::Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::Focus,
                target: launch,
                data: None,
            },
        )],
        |ui| panel.show_session(ui, &session, &runtime, TRACK_MENU),
    );
    let (input, _) = frame(
        &ctx,
        keyboard(egui::Key::Enter, egui::Modifiers::NONE),
        |ui| panel.show_session(ui, &session, &runtime, TRACK_MENU),
    );
    assert_eq!(
        input.playback,
        Some(StudioPlayback::LaunchSlot {
            track: group,
            scene: 0
        })
    );
    assert_eq!(
        panel.session_selection(&session),
        Some(SessionSelection::Slot {
            track: group,
            scene: 0
        })
    );
    assert!(input.commands.is_empty());

    let empty = click_session(
        &ctx,
        &mut panel,
        &session,
        &runtime,
        "Stop Band in scene 3 (0 of 3)",
    );
    assert_eq!(empty.playback, Some(StudioPlayback::StopSlot(group)));

    click_session(&ctx, &mut panel, &session, &runtime, "Expand Band");
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    control(&tree, "Expand Strings");
    control(&tree, "Edit slot on Lead in scene 1");
    assert!(
        !tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Edit slot on Viola in scene 1"))
    );
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn group_playback_dispatch_cancels_queued_children_and_stops_only_its_members() {
    use std::time::{Duration, Instant};

    use crate::{Action, Desktop, Workspace};

    let ctx = edit_context();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(project(), &ctx, false));
    let workspace = app.workspace.as_ref().unwrap();
    let viola = workspace.session.track_id(2).unwrap();
    let lead = workspace.session.track_id(3).unwrap();
    let outside = workspace.session.track_id(5).unwrap();
    app.playback
        .prepare_test_output(&ctx, &workspace.session, None)
        .unwrap();

    let await_slots =
        |app: &mut Desktop, active: &[(TrackId, usize)], pending: &[(TrackId, usize)]| {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let workspace = app.workspace.as_mut().unwrap();
                app.playback.tick(
                    &ctx,
                    &mut workspace.session,
                    &workspace.song.tempo,
                    256.0,
                    Default::default(),
                    |launch| app.scripts.launched(&ctx, launch),
                );
                assert_eq!(app.playback.error, None);
                let runtime = app.playback.studio_runtime(&workspace.session, false);
                if let Ok(launch) = runtime.launch
                    && let Some(slots) = launch.slots
                    && slots.active == active
                    && slots.pending == pending
                {
                    return launch.playing;
                }
                assert!(
                    Instant::now() < deadline,
                    "Expected active {active:?}, pending {pending:?}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };
    let click = |app: &mut Desktop, name| {
        let session = &app.workspace.as_ref().unwrap().session;
        let runtime = app.playback.studio_runtime(session, false);
        click_session(&ctx, &mut app.studio, session, &runtime, name)
    };
    let dispatch = |app: &mut Desktop, name| {
        let action = click(app, name).playback.expect("Session playback action");
        app.dispatch(Action::Studio(action), &ctx);
    };

    assert!(!await_slots(&mut app, &[], &[]));
    assert!(click(&mut app, "Collapse Band").playback.is_none());
    dispatch(&mut app, READY);
    assert!(await_slots(&mut app, &[(viola, 0), (lead, 0)], &[]));
    dispatch(&mut app, "Launch MIDI clip on Outside in scene 1");
    let active = [(viola, 0), (lead, 0), (outside, 0)];
    await_slots(&mut app, &active, &[]);
    dispatch(&mut app, "Launch Band in scene 2 (2 of 3)");
    await_slots(&mut app, &active, &[(viola, 1), (lead, 1)]);
    assert!(click(&mut app, QUEUED).playback.is_none());

    let workspace = app.workspace.as_ref().unwrap();
    let runtime = app.playback.studio_runtime(&workspace.session, false);
    let mut show = |ui: &mut egui::Ui| {
        app.studio
            .show_session(ui, &workspace.session, &runtime, TRACK_MENU)
    };
    let (_, tree) = frame(&ctx, vec![], &mut show);
    let (_, node) = control(&tree, QUEUED);
    let bounds = node.bounds().unwrap();
    let position = egui::pos2(
        ((bounds.x0 + bounds.x1) / 2.0) as f32,
        ((bounds.y0 + bounds.y1) / 2.0) as f32,
    );
    for pressed in [true, false] {
        frame(
            &ctx,
            vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut show,
        );
    }
    let (_, tree) = frame(&ctx, vec![], &mut show);
    let (cancel, _) = control(&tree, "Cancel launch");
    let (input, _) = frame(&ctx, activate(cancel), &mut show);
    app.dispatch(Action::Studio(input.playback.unwrap()), &ctx);
    await_slots(&mut app, &active, &[]);

    dispatch(&mut app, "Stop Band");
    await_slots(&mut app, &[(outside, 0)], &[]);
    assert!(!app.workspace.as_ref().unwrap().session.is_dirty());
}
