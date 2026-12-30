// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn project() -> ProjectDocument {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([
        {"type":3,"name":"Outer"},
        {"type":3,"name":"Inner","groupId":0,"editLink":true},
        {"type":1,"name":"Lead","groupId":1,"midiClips":[
            {"name":"Phrase","startBeat":0,"lengthBeats":2,"clipSourceId":41,"notes":[]}
        ],"automation":[{"target":0,"points":[{"beat":1,"value":0.7}]}]},
        {"type":1,"name":"Double","groupId":1,"midiClips":[
            {"name":"Repeat","startBeat":0,"lengthBeats":2,"clipSourceId":41,"notes":[]}
        ]},
        {"type":0,"name":"Audio","groupId":0},
        {"type":1,"name":"Other","armed":true},
        {"type":2,"name":"Room","returnIndex":0}
    ]);
    project.with_manifest(manifest).unwrap()
}

fn checked(output: &egui::FullOutput, label: &str) -> bool {
    control(output, label).1.toggled() == Some(accesskit::Toggled::True)
}

fn has_node(output: &egui::FullOutput, label: &str) -> bool {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
}

fn armed_tracks(dock: &Dock) -> Vec<&str> {
    array(&dock.session().document().manifest()["tracks"])
        .iter()
        .filter(|track| track["armed"] == true)
        .map(|track| track["name"].as_str().unwrap())
        .collect()
}

#[test]
fn mixer_and_session_share_nested_group_links_through_undo_and_nota_reopen() {
    let mut dock = Dock::new(project(), vec2(1700.0, 850.0));
    let baseline = dock.session().document().manifest().clone();
    let stamp = dock.session().stamp();
    let group = dock.session().track_id(0).unwrap();
    let start = dock.frame(vec![]);
    assert!(dock.ctx.fonts_mut(|fonts| {
        fonts.has_glyph(&numeric(11.0), '🔗') && fonts.has_glyph(&readable(12.0), '🔗')
    }));
    assert!(!checked(&start, "Link tracks in Outer"));
    assert!(checked(&start, "Link tracks in Inner"));
    assert!(has_node(&start, "Linked track Lead"));
    assert!(!has_node(&start, "Linked track Audio"));
    assert!(!has_node(&start, "Link tracks in Room"));

    dock.frame(vec![click(&start, "Compact")]);
    let compact = dock.frame(vec![]);
    dock.frame(vec![click(&compact, "Link tracks in Outer")]);
    let mut linked = baseline.clone();
    linked["tracks"][0]["editLink"] = json!(true);
    assert_eq!(dock.session().document().manifest(), &linked);
    assert_eq!(dock.session().stamp().revision, stamp.revision + 1);
    assert_eq!(dock.session().track_id(0), Some(group));

    dock.app.view = crate::View::Session;
    dock.app.show_mixer = false;
    let session = dock.frame(vec![]);
    assert!(checked(&session, "Link tracks in Outer"));
    assert!(checked(&session, "Link tracks in Inner"));
    assert!(has_node(&session, "Linked track Audio"));
    dock.frame(vec![click(&session, "Link tracks in Outer")]);
    assert_eq!(dock.session().document().manifest(), &baseline);

    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(dock.session().document().manifest(), &linked);
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(dock.session().document().manifest(), &baseline);
    assert!(!dock.session().can_undo());
    dock.app.dispatch(crate::Action::Redo, &dock.ctx);
    assert_eq!(dock.session().document().manifest(), &linked);

    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Groups.nota");
    ndms_storage::save_as(dock.session().document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(reopened.manifest()["tracks"], linked["tracks"]);
    let mut reopened = Dock::new(reopened, vec2(1700.0, 850.0));
    let mixer = reopened.frame(vec![]);
    assert!(checked(&mixer, "Link tracks in Outer"));
    assert!(has_node(&mixer, "Linked track Audio"));
}

#[test]
fn strip_arming_uses_the_outer_link_set_with_alt_bypass_and_no_undo_step() {
    let mut dock = Dock::new(project(), vec2(1700.0, 850.0));
    let mixer = dock.frame(vec![]);
    dock.frame(vec![click(&mixer, "Link tracks in Outer")]);
    let linked_stamp = dock.session().stamp();
    let mixer = dock.frame(vec![]);
    dock.frame(vec![click(&mixer, "Arm Lead")]);
    assert_eq!(armed_tracks(&dock), ["Lead", "Double", "Audio"]);
    assert_eq!(dock.session().stamp().revision, linked_stamp.revision + 1);
    // Undo takes back the link, not the arms (EngineRecordingInputs.cpp:36-45).
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(armed_tracks(&dock), ["Lead", "Double", "Audio"]);
    dock.app.dispatch(crate::Action::Redo, &dock.ctx);
    let mixer = dock.frame(vec![]);
    dock.frame(vec![click(&mixer, "Arm Other")]);
    assert_eq!(armed_tracks(&dock), ["Other"]);

    dock.app.view = crate::View::Session;
    dock.app.show_mixer = false;
    dock.app.settings.current.session_grid = crate::settings::SessionGridOrientation::Across;
    let session = dock.frame(vec![]);
    assert!(!checked(&session, "Arm Lead"));
    let event = click(&session, "Arm Lead");
    dock.frame_with_modifiers(
        vec![event],
        egui::Modifiers {
            alt: true,
            command: true,
            ..Default::default()
        },
    );
    assert_eq!(armed_tracks(&dock), ["Lead", "Other"]);
    let session = dock.frame(vec![]);
    assert!(checked(&session, "Arm Lead"));
    assert!(!checked(&session, "Arm Double"));
    dock.frame(vec![click(&session, "Arm Lead")]);
    assert_eq!(armed_tracks(&dock), ["Other"]);
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(armed_tracks(&dock), ["Other"]);
    dock.app.dispatch(crate::Action::Redo, &dock.ctx);

    let session = dock.frame(vec![]);
    dock.frame_with_modifiers(vec![click(&session, "Arm Double")], egui::Modifiers::ALT);
    assert_eq!(armed_tracks(&dock), ["Double"]);
}

#[test]
fn stale_group_link_click_does_not_apply_after_track_order_changes() {
    let mut dock = Dock::new(project(), vec2(1700.0, 850.0));
    let start = dock.frame(vec![]);
    let stale = click(&start, "Link tracks in Outer");
    let stamp = dock.session().stamp();
    let group = dock.session().track_id(0).unwrap();
    let other = dock.session().track_id(5).unwrap();
    dock.app.dispatch(
        crate::Action::PanelCommands(
            stamp,
            vec![Command::MoveTrack {
                track: other,
                index: 0,
            }],
        ),
        &dock.ctx,
    );
    assert_eq!(dock.session().track_id(1), Some(group));
    let reordered = dock.session().document().manifest().clone();
    let reordered_stamp = dock.session().stamp();
    dock.frame(vec![stale]);
    dock.app.dispatch(
        crate::Action::PanelCommands(
            stamp,
            vec![Command::SetGroupLink {
                track: group,
                on: true,
            }],
        ),
        &dock.ctx,
    );
    assert_eq!(dock.session().stamp(), reordered_stamp);
    assert_eq!(dock.session().document().manifest(), &reordered);
    let current = dock.frame(vec![]);
    dock.frame(vec![click(&current, "Link tracks in Outer")]);
    let mut linked = reordered;
    linked["tracks"][1]["editLink"] = json!(true);
    assert_eq!(dock.session().document().manifest(), &linked);
}

#[test]
fn arrangement_group_context_menu_edits_the_shared_link_flag() {
    let mut dock = Dock::new(project(), vec2(1700.0, 850.0));
    let start = dock.frame(vec![]);
    let bounds = control(&start, "Outer").1.bounds().unwrap();
    let pos = pos2(
        ((bounds.x0 + bounds.x1) / 2.0) as f32,
        ((bounds.y0 + bounds.y1) / 2.0) as f32,
    );
    let pointer = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    dock.frame(vec![egui::Event::PointerMoved(pos), pointer(true)]);
    dock.frame(vec![pointer(false)]);
    let menu = dock.frame(vec![]);
    assert!(!checked(&menu, "Link tracks"));
    dock.frame(vec![click(&menu, "Link tracks")]);
    let linked = dock.frame(vec![]);
    assert!(checked(&linked, "Link tracks in Outer"));
    assert!(checked(&linked, "Arrangement link tracks in Outer"));
}

#[test]
fn f0377_arrangement_arm_uses_shared_linked_buttons_and_no_undo_step() {
    let mut dock = Dock::new(project(), vec2(1700.0, 850.0));
    dock.app.show_mixer = false;
    let output = dock.frame(vec![]);
    assert!(!checked(&output, "Arrangement arm Lead"));
    assert!(has_node(&output, "Arrangement arm Audio"));
    assert!(!has_node(&output, "Arrangement arm Outer"));
    assert!(!has_node(&output, "Arrangement arm Room"));
    let previous = dock.session().stamp();
    dock.frame(vec![click(&output, "Arrangement arm Lead")]);
    assert_eq!(armed_tracks(&dock), ["Lead", "Double"]);
    assert_eq!(dock.session().stamp().revision, previous.revision + 1);

    // Arming writes the live track (EngineRecordingInputs.cpp:36-45).
    assert!(!dock.session().can_undo());
    let output = dock.frame(vec![]);
    dock.frame(vec![click(&output, "Arrangement arm Other")]);
    assert_eq!(armed_tracks(&dock), ["Other"]);
    let output = dock.frame(vec![]);
    dock.frame_with_modifiers(
        vec![click(&output, "Arrangement arm Double")],
        egui::Modifiers {
            alt: true,
            command: true,
            ..Default::default()
        },
    );
    assert_eq!(armed_tracks(&dock), ["Double", "Other"]);
    dock.app.view = crate::View::Session;
    let session = dock.frame(vec![]);
    assert!(!checked(&session, "Arm Lead"));
    assert!(checked(&session, "Arm Double"));
    assert!(checked(&session, "Arm Other"));
}

#[test]
fn f0377_auto_arm_follows_instrument_selection_and_respects_manual_arms() {
    let project = project();
    let mut manifest = project.manifest().clone();
    manifest["tracks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":1,"name":"Spare"}));
    let mut dock = Dock::new(
        project.with_manifest(manifest).unwrap(),
        vec2(1700.0, 1050.0),
    );
    dock.app.show_mixer = false;
    dock.app.settings.current.show_menu_bar = true;
    let arrangement = dock.frame(vec![]);
    dock.frame(vec![click(&arrangement, "Lead")]);
    assert_eq!(armed_tracks(&dock), ["Other"]);

    let arrangement = dock.frame(vec![]);
    dock.frame(vec![click(&arrangement, "Transport")]);
    let menu = dock.frame(vec![]);
    assert!(!checked(&menu, "Auto-arm selected track"));
    dock.frame(vec![click(&menu, "Auto-arm selected track")]);
    assert!(dock.app.settings.current.arm_on_select);
    assert_eq!(armed_tracks(&dock), ["Other"]);

    let arrangement = dock.frame(vec![]);
    dock.frame(vec![click(&arrangement, "Double")]);
    assert_eq!(armed_tracks(&dock), ["Lead", "Double"]);

    let arrangement = dock.frame(vec![]);
    dock.frame(vec![click(&arrangement, "Audio")]);
    assert_eq!(armed_tracks(&dock), ["Lead", "Double"]);
    let arrangement = dock.frame(vec![]);
    dock.frame(vec![click(&arrangement, "Other")]);
    assert_eq!(armed_tracks(&dock), ["Other"]);

    let arrangement = dock.frame(vec![]);
    dock.frame(vec![click(&arrangement, "Arrangement arm Other")]);
    assert!(armed_tracks(&dock).is_empty());
    let arrangement = dock.frame(vec![]);
    dock.frame(vec![click(&arrangement, "Other")]);
    assert!(armed_tracks(&dock).is_empty());

    let arrangement = dock.frame(vec![]);
    dock.frame(vec![click(&arrangement, "Arrangement arm Audio")]);
    let arrangement = dock.frame(vec![]);
    dock.frame(vec![click(&arrangement, "Lead")]);
    assert_eq!(armed_tracks(&dock), ["Audio"]);

    let arrangement = dock.frame(vec![]);
    dock.frame_with_modifiers(
        vec![click(&arrangement, "Arrangement arm Other")],
        egui::Modifiers::COMMAND,
    );
    let arrangement = dock.frame(vec![]);
    dock.frame(vec![click(&arrangement, "Arrangement arm Audio")]);
    let arrangement = dock.frame(vec![]);
    dock.frame_with_modifiers(
        vec![click(&arrangement, "Arrangement arm Lead")],
        egui::Modifiers::COMMAND,
    );
    let arrangement = dock.frame(vec![]);
    dock.frame(vec![click(&arrangement, "Spare")]);
    assert_eq!(armed_tracks(&dock), ["Lead", "Double", "Other"]);
}

#[test]
fn f0377_arm_during_a_take_keeps_the_other_tracks_armed() {
    let mut dock = Dock::new(project(), vec2(1700., 1050.));
    let root = tempfile::tempdir().unwrap();
    dock.app.recording = crate::record::RecordingState::with_recovery_root(Some(root.path()));
    dock.app.show_mixer = false;
    dock.app.dispatch(
        crate::Action::Recording(crate::record::RecordingAction::Toggle),
        &dock.ctx,
    );
    assert!(dock.app.recording.accepts_live_input());
    dock.app.settings.current.arm_on_select = true;
    let start = dock.frame(vec![]);
    dock.frame(vec![click(&start, "Lead")]);
    let selected = dock.frame(vec![]);
    assert!(!checked(&selected, "Arrangement arm Lead"));
    assert!(checked(&selected, "Arrangement arm Other"));
    dock.frame(vec![click(&selected, "Arrangement arm Lead")]);
    let armed = dock.frame(vec![]);
    for name in ["Lead", "Double", "Other"] {
        assert!(
            checked(&armed, &format!("Arrangement arm {name}")),
            "{name} was not armed"
        );
    }
    assert!(dock.app.recording.accepts_live_input());
    dock.app.dispatch(
        crate::Action::Recording(crate::record::RecordingAction::Stop),
        &dock.ctx,
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while dock.app.recording.capturing() {
        dock.app.recording_tick(&dock.ctx);
        assert!(std::time::Instant::now() < until);
        std::thread::yield_now();
    }
    assert_eq!(armed_tracks(&dock), ["Lead", "Double", "Other"]);
    // Arming writes the live track (EngineRecordingInputs.cpp:36-45).
    assert!(!dock.session().can_undo());
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(armed_tracks(&dock), ["Lead", "Double", "Other"]);
}

/// Every strip but a Return's has an arm key, and a Group's stands before its Link
/// (MixerView.cs:1195-1196, MixerView.Compact.cs:212-213).
#[test]
fn f0383_a_group_strip_arms_the_group_itself() {
    let mut dock = Dock::new(project(), vec2(1700.0, 850.0));
    let bounds =
        |output: &egui::FullOutput, label: &str| control(output, label).1.bounds().unwrap();
    let mixer = dock.frame(vec![]);
    assert!(!checked(&mixer, "Arm Outer") && !checked(&mixer, "Arm Inner"));
    assert!(!has_node(&mixer, "Arm Room"));
    dock.frame(vec![click(&mixer, "Compact")]);
    dock.frame(vec![]);
    let compact = dock.frame(vec![]);
    for output in [&mixer, &compact] {
        for name in ["Outer", "Inner"] {
            let arm = bounds(output, &format!("Arm {name}"));
            let link = bounds(output, &format!("Link tracks in {name}"));
            assert!(
                arm.width() >= 16.0 && link.width() >= 16.0,
                "{arm:?} {link:?}"
            );
            assert!(arm.x1 <= link.x0 && arm.y0 == link.y0, "{arm:?} {link:?}");
        }
        // The keys of a strip end before the next strip begins.
        let next = bounds(output, "Mixer · Inner");
        assert!(bounds(output, "Link tracks in Outer").x1 < next.x0);
    }

    // A plain click arms the group alone, as on any track (TrackArm.cs:24-41).
    let stamp = dock.session().stamp();
    dock.frame(vec![click(&compact, "Arm Outer")]);
    assert_eq!(armed_tracks(&dock), ["Outer"]);
    assert_eq!(dock.session().stamp().revision, stamp.revision + 1);
    assert!(!dock.session().can_undo());
    // Its Link ties the tracks inside, not the groups (GroupLink.cs, Build).
    let armed = dock.frame(vec![]);
    assert!(checked(&armed, "Arm Outer"));
    dock.frame(vec![click(&armed, "Arm Lead")]);
    assert_eq!(armed_tracks(&dock), ["Lead", "Double"]);
    let linked = dock.frame(vec![]);
    dock.frame_with_modifiers(
        vec![click(&linked, "Arm Inner")],
        egui::Modifiers {
            command: true,
            ..Default::default()
        },
    );
    assert_eq!(armed_tracks(&dock), ["Inner", "Lead", "Double"]);

    // The Session columns and the Arrangement headers keep the key to tracks with an input
    // (SessionView.Mixer.cs:230-243, ArrangementView.cs:2462-2465).
    dock.app.show_mixer = false;
    let arrangement = dock.frame(vec![]);
    assert!(!has_node(&arrangement, "Arrangement arm Inner"));
    dock.app.view = crate::View::Session;
    dock.frame(vec![]);
    let session = dock.frame(vec![]);
    assert!(has_node(&session, "Arm Lead") && !has_node(&session, "Arm Inner"));
}

#[test]
fn f0383_a_group_arms_and_disarms_during_a_take_without_stopping_it() {
    let mut dock = Dock::new(project(), vec2(1700., 1050.));
    let root = tempfile::tempdir().unwrap();
    dock.app.recording = crate::record::RecordingState::with_recovery_root(Some(root.path()));
    dock.app.dispatch(
        crate::Action::Recording(crate::record::RecordingAction::Toggle),
        &dock.ctx,
    );
    assert!(dock.app.recording.accepts_live_input());
    for armed in [true, false, true] {
        let mixer = dock.frame(vec![]);
        dock.frame(vec![click(&mixer, "Arm Outer")]);
        let mixer = dock.frame(vec![]);
        assert_eq!(checked(&mixer, "Arm Outer"), armed);
        assert!(checked(&mixer, "Arm Other"));
        assert!(dock.app.recording.accepts_live_input());
    }
    dock.app.dispatch(
        crate::Action::Recording(crate::record::RecordingAction::Stop),
        &dock.ctx,
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while dock.app.recording.capturing() {
        dock.app.recording_tick(&dock.ctx);
        assert!(std::time::Instant::now() < until);
        std::thread::yield_now();
    }
    assert_eq!(armed_tracks(&dock), ["Outer", "Other"]);
}
