// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::Shortcut;
use crate::studio::StudioSlots;

fn runtime() -> StudioRuntime {
    StudioRuntime {
        launch: Ok(StudioLaunch {
            slots: Some(StudioSlots::default()),
            ..Default::default()
        }),
        session_recording: false,
        connectable: false,
    }
}

fn view(session: &ProjectSession, runtime: &StudioRuntime, panel: &mut StudioState) -> StudioInput {
    let ctx = edit_context();
    frame(&ctx, vec![], |ui| {
        panel.show_session(ui, session, runtime, TRACK_MENU)
    })
    .0
}

/// SessionView.Grid.cs:803-815 and 941-955: only the launch box plays, the rest selects.
#[test]
fn the_name_of_a_scene_or_group_selects_it_and_only_its_launch_box_plays() {
    let session = ProjectSession::new(groups::project());
    let group = session.track_id(0).unwrap();
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let runtime = runtime();
    let slot = |scene| SessionSelection::Slot {
        track: group,
        scene,
    };
    for (name, selection) in [
        ("Scene 2", SessionSelection::Scene(1)),
        ("Band · Scene 1 · 2 of 3", slot(0)),
        ("Band · Scene 3 · 0 of 3", slot(2)),
    ] {
        let input = click_session(&ctx, &mut panel, &session, &runtime, name);
        assert_eq!(input.playback, None, "{name}");
        assert!(input.commands.is_empty());
        assert_eq!(panel.session_selection(&session), Some(selection));
    }
    for (name, playback) in [
        ("Launch Scene 1", StudioPlayback::LaunchScene(0)),
        (
            "Launch Band in scene 1 (2 of 3)",
            StudioPlayback::LaunchSlot {
                track: group,
                scene: 0,
            },
        ),
        (
            "Stop Band in scene 3 (0 of 3)",
            StudioPlayback::StopSlot(group),
        ),
    ] {
        let input = click_session(&ctx, &mut panel, &session, &runtime, name);
        assert_eq!(input.playback, Some(playback));
    }
}

/// SessionView.cs:460-465: the row below is selected, and the last row stays selected.
#[test]
fn launching_a_scene_can_select_the_next_one() {
    let session = ProjectSession::new(groups::project());
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let runtime = runtime();
    let recording = crate::record::RecordingState::default();
    click_session(&ctx, &mut panel, &session, &runtime, "Launch Scene 1");
    assert_eq!(
        panel.session_selection(&session),
        Some(SessionSelection::Scene(0))
    );

    let layout = crate::studio::SessionLayout {
        inspector: true,
        ..Default::default()
    };
    let mut show = |ui: &mut egui::Ui| {
        panel.show_session_with_layout(
            ui,
            &session,
            &runtime,
            TRACK_MENU,
            layout,
            &crate::mixer::CueOutput::Disabled,
        )
    };
    let (_, tree) = frame(&ctx, vec![], &mut show);
    let (next, _) = control(&tree, "Select next scene on launch");
    let (input, _) = frame(&ctx, activate(next), &mut show);
    assert!(input.commands.is_empty() && input.playback.is_none());

    // Enter in the grid plays the selected scene, so pressing it again plays the row below.
    for (launched, selected) in [(0, 1), (1, 2), (2, 2)] {
        let action = panel.launch_selection(&session, egui::Key::Enter, &recording);
        assert!(matches!(
            action,
            Some(crate::Action::Studio(StudioPlayback::LaunchScene(scene))) if scene == launched
        ));
        assert_eq!(
            panel.session_selection(&session),
            Some(SessionSelection::Scene(selected))
        );
    }
    click_session(&ctx, &mut panel, &session, &runtime, "Launch Scene 1");
    assert_eq!(
        panel.session_selection(&session),
        Some(SessionSelection::Scene(1))
    );
}

/// SessionView.cs:724-748: a group slot stands for every clip below the group in that scene.
#[test]
fn copying_a_group_slot_places_each_clip_of_its_tracks_on_the_arrangement() {
    let mut session = ProjectSession::new(groups::project());
    let mut panel = StudioState::default();
    view(&session, &runtime(), &mut panel);
    let group = session.track_id(0).unwrap();
    panel.set_session_selection(
        &session,
        SessionSelection::Slot {
            track: group,
            scene: 1,
        },
    );
    let mut clipboard = Default::default();
    let copies = panel
        .edit_selection(&session, &mut clipboard, Shortcut::EditCopyAcross, 6.)
        .unwrap();
    // SessionView.cs:732-739: Copy to Arrangement pastes the group's clips so existing clips stay.
    let clips = [Command::PasteSessionSlots {
        slots: [2, 3]
            .into_iter()
            .map(|index| {
                let track = session.track_id(index).unwrap();
                (track, 1, track)
            })
            .collect(),
        start_beat: 6.,
        move_slots: false,
    }];
    assert_eq!(copies, clips);
    session.apply(session.stamp(), &copies).unwrap();
    let starts = |session: &ProjectSession| {
        array(&session.document().manifest()["tracks"])
            .iter()
            .map(|track| array(&track["midiClips"]).len())
            .collect::<Vec<_>>()
    };
    assert_eq!(starts(&session), [0, 0, 1, 1, 0, 0, 0]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(starts(&session), [0; 7]);

    panel.set_session_selection(
        &session,
        SessionSelection::Slot {
            track: group,
            scene: 2,
        },
    );
    assert_eq!(
        panel.edit_selection(&session, &mut clipboard, Shortcut::EditCopyAcross, 6.),
        Err("Select a Session clip first.")
    );
}

/// SessionView.Toolbar.cs:17, 252-253: Off, 1, 2, 4 and 8 bars of four beats.
#[test]
fn the_fixed_record_length_is_off_or_whole_bars() {
    let session = ProjectSession::new(groups::project());
    let runtime = edit_runtime();
    for (label, beats) in [
        ("Off", 0.),
        ("1 bar", 4.),
        ("2 bars", 8.),
        ("4 bars", 16.),
        ("8 bars", 32.),
    ] {
        let ctx = edit_context();
        let mut panel = StudioState::default();
        let mut show = |ui: &mut egui::Ui| panel.show_session(ui, &session, &runtime, TRACK_MENU);
        let (_, tree) = frame(&ctx, vec![], &mut show);
        let (combo, _) = tree
            .nodes
            .iter()
            .find(|(_, node)| node.value() == Some("Record · open"))
            .expect("record length");
        frame(&ctx, activate(*combo), &mut show);
        let (_, tree) = frame(&ctx, vec![], &mut show);
        let (choice, _) = control(&tree, label);
        let (input, _) = frame(&ctx, activate(choice), &mut show);
        assert_eq!(input.commands, [Command::SetSessionRecordLength { beats }]);
    }
}

/// SessionView.Grid.cs:868-872: the tempo without trailing zeros, then the signature.
#[test]
fn a_scene_row_names_its_tempo_and_time_signature() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":4,
            "session":{"scenes":[
                {"index":0,"name":"Verse","tempo":92.5,"sigNum":7,"sigDen":8},
                {"index":1,"sigNum":3,"sigDen":4},
                {"index":2,"name":"Bridge","tempo":140}]},
            "tracks":[{"type":1,"name":"Bass"}]
        }))
        .unwrap();
    let session = ProjectSession::new(document);
    let ctx = edit_context();
    let mut panel = StudioState::default();
    let runtime = runtime();
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    let detail = |name| {
        control(&tree, name)
            .1
            .description()
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(detail("Verse · Scene 1"), "92.5 · 7/8");
    assert_eq!(detail("Scene 2"), "3/4");
    assert_eq!(detail("Bridge · Scene 3"), "140");
    assert_eq!(detail("Scene 4"), "");
}
