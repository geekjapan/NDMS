// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn menu(
    ctx: &egui::Context,
    show: &mut impl FnMut(&mut egui::Ui) -> StudioInput,
    cell: &str,
) -> accesskit::TreeUpdate {
    let (_, tree) = frame(ctx, vec![], &mut *show);
    let bounds = control(&tree, cell).1.bounds().unwrap();
    let pos = egui::pos2(
        ((bounds.x0 + bounds.x1) / 2.) as f32,
        ((bounds.y0 + bounds.y1) / 2.) as f32,
    );
    for pressed in [true, false] {
        let (input, _) = frame(
            ctx,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut *show,
        );
        assert!(input.commands.is_empty());
        assert!(input.playback.is_none());
    }
    frame(ctx, vec![], show).1
}

#[test]
fn midi_slot_context_menu_changes_only_length_and_undo_restores_the_slot() {
    let before = json!({
        "scene":0, "name":"Kept", "lengthBeats":0.5, "loop":false,
        "notes":[{"pitch":60,"start":0.375,"length":0.125,"velocity":0.625}]
    });
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "sceneCount":1,
            "tracks":[{"type":1,"name":"Bass","sessionSlots":[before]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(project);
    let ctx = edit_context();
    let runtime = edit_runtime();
    let mut panel = StudioState::default();

    for (label, expected) in [("Halve length", 0.25), ("Double length", 0.5)] {
        let mut show = |ui: &mut egui::Ui| panel.show_session(ui, &session, &runtime, TRACK_MENU);
        let tree = menu(
            &ctx,
            &mut show,
            "Kept on Bass in scene 1 · Start playback and wait for the Session audio graph.",
        );
        let (id, control) = control(&tree, label);
        assert!(!control.is_disabled());
        let (input, _) = frame(&ctx, activate(id), &mut show);
        assert!(input.playback.is_none());
        assert_eq!(input.commands.len(), 1);
        session
            .apply_manual(session.stamp(), &input.commands)
            .unwrap();
        let mut expected_slot = before.clone();
        expected_slot["lengthBeats"] = json!(expected);
        assert_eq!(
            session.document().manifest()["tracks"][0]["sessionSlots"][0],
            expected_slot
        );
    }

    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["sessionSlots"][0]["lengthBeats"],
        0.25
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["sessionSlots"][0],
        before
    );
}

#[test]
fn slot_length_menu_uses_current_numerator_and_excludes_audio_and_empty_slots() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":3,
            "transport":{"timeSigNumerator":4,"timeSigDenominator":4},
            "tracks":[
                {"type":1,"name":"Bass","sessionSlots":[
                    {"scene":0,"name":"Long","lengthBeats":512},
                    {"scene":1,"name":"Short","lengthBeats":0.25}
                ]},
                {"type":0,"name":"Audio","sessionSlots":[
                    {"scene":0,"name":"Take","audio":{"sample":"synthetic.wav"}}
                ]}
            ]
        }))
        .unwrap();
    let session = ProjectSession::new(project);
    let mut runtime = StudioRuntime {
        launch: Ok(StudioLaunch {
            slots: Some(StudioSlots::default()),
            audio_slots: true,
            meter_numerator: Some(3),
            ..Default::default()
        }),
        ..edit_runtime()
    };
    for (slot_label, double, halve) in [
        ("Launch Long on Bass in scene 1", true, false),
        ("Launch Short on Bass in scene 2", false, true),
        ("Launch Take on Audio in scene 1", false, false),
        ("Queue a stop on Bass in scene 3", false, false),
    ] {
        let ctx = edit_context();
        let mut panel = StudioState::default();
        let mut show = |ui: &mut egui::Ui| panel.show_session(ui, &session, &runtime, TRACK_MENU);
        let tree = menu(&ctx, &mut show, slot_label);
        if slot_label.starts_with("Launch Long") || slot_label.starts_with("Launch Short") {
            assert_eq!(control(&tree, "Double length").1.is_disabled(), double);
            assert_eq!(control(&tree, "Halve length").1.is_disabled(), halve);
        } else {
            assert!(
                !tree.nodes.iter().any(|(_, node)| matches!(
                    node.label(),
                    Some("Double length" | "Halve length")
                ))
            );
        }
    }
    runtime.launch.as_mut().unwrap().meter_numerator = None;
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let mut show = |ui: &mut egui::Ui| panel.show_session(ui, &session, &runtime, TRACK_MENU);
    let tree = menu(&ctx, &mut show, "Launch Long on Bass in scene 1");
    assert!(!control(&tree, "Double length").1.is_disabled());
}
